//! Device drivers. Each managed device is a [`Node`]: a vendor driver (REST API and/or
//! CLI) plus optional SNMP and SSH access. Monitoring merges driver data with SNMP data;
//! actions go to the driver first, then fall back to the CLI, then to SNMP SET.

pub mod aruba;
pub mod cisco;
pub mod fortigate;
pub mod generic;
pub mod omada;
pub mod opnsense;
pub mod proxmox;
pub mod tplink;

use crate::config::{DeviceConfig, DeviceKind};
use crate::model::{Action, ActionResult, Snapshot};
use crate::snmp::SnmpClient;
use crate::ssh::{Dialect, SshTarget};
use anyhow::{Result, bail};
use async_trait::async_trait;
use std::time::Duration;

/// Returned by a driver for an action it cannot do itself, so the node can fall back.
#[derive(Debug, thiserror::Error)]
#[error("not supported by this driver")]
pub struct Unsupported;

pub fn unsupported<T>() -> Result<T> {
    Err(Unsupported.into())
}

#[async_trait]
pub trait Driver: Send + Sync {
    /// Human-readable list of what the driver adds on top of SNMP/CLI.
    fn features(&self) -> Vec<&'static str>;
    /// Collect a snapshot from the vendor API/CLI. May be empty when SNMP covers it.
    async fn collect(&self) -> Result<Snapshot>;
    async fn execute(&self, action: &Action) -> Result<ActionResult>;
    /// Collect over the CLI when SNMP is configured but not answering.
    async fn collect_fallback(&self) -> Result<Snapshot> {
        unsupported()
    }
}

pub struct Node {
    pub cfg: DeviceConfig,
    pub driver: Box<dyn Driver>,
    pub snmp: Option<SnmpClient>,
    pub cli: Option<CliOps>,
    /// Slow-changing SNMP data (inventory, VLANs) and when to read it again.
    discovery: tokio::sync::Mutex<Option<(std::time::Instant, Discovery)>>,
}

type Discovery = (Vec<crate::model::InventoryItem>, Vec<crate::model::Vlan>);
const DISCOVERY_TTL: Duration = Duration::from_secs(6 * 3600);
/// Sooner when the device didn't answer everything, but not every poll: it can take minutes.
const DISCOVERY_RETRY: Duration = Duration::from_secs(3600);

impl Node {
    pub fn new(cfg: DeviceConfig) -> Result<Node> {
        let snmp = cfg.snmp.as_ref().map(|s| SnmpClient::new(&cfg.host, s));
        let dialect = match cfg.kind {
            DeviceKind::CiscoIos => Some(Dialect::CiscoIos),
            DeviceKind::TplinkSwitch => Some(Dialect::TplinkJetstream),
            DeviceKind::Fortigate => Some(Dialect::FortiOs),
            DeviceKind::ArubaInstant => Some(Dialect::ArubaInstant),
            DeviceKind::Opnsense | DeviceKind::TplinkAp | DeviceKind::Snmp | DeviceKind::Proxmox => Some(Dialect::Shell),
            DeviceKind::Omada => None,
        };
        let cli = match (&cfg.ssh, dialect) {
            (Some(s), Some(d)) => Some(CliOps { target: SshTarget::new(&cfg.host, s), dialect: d }),
            _ => None,
        };
        let driver: Result<Box<dyn Driver>> = (|| -> Result<Box<dyn Driver>> { Ok(match cfg.kind {
            DeviceKind::CiscoIos => Box::new(cisco::Cisco::new(&cfg, cli.clone(), snmp.is_some())?),
            DeviceKind::Fortigate => Box::new(fortigate::FortiGate::new(&cfg)?),
            DeviceKind::Opnsense => Box::new(opnsense::Opnsense::new(&cfg)?),
            DeviceKind::Omada => Box::new(omada::Omada::new(&cfg)?),
            DeviceKind::Proxmox => Box::new(proxmox::Proxmox::new(&cfg, cli.clone())?),
            DeviceKind::TplinkSwitch => Box::new(tplink::TplinkSwitch::new(cli.clone(), snmp.is_some())),
            DeviceKind::ArubaInstant => Box::new(aruba::ArubaInstant::new(&cfg)?),
            DeviceKind::TplinkAp | DeviceKind::Snmp => Box::new(generic::Generic),
        })})();
        let driver = driver.unwrap_or_else(|e| {
            tracing::error!("{}: {e:#}", cfg.name);
            Box::new(generic::Failed(format!("{e:#}")))
        });
        Ok(Node { cfg, driver, snmp, cli, discovery: tokio::sync::Mutex::new(None) })
    }

    pub fn capabilities(&self) -> Vec<String> {
        let mut c: Vec<String> = self.driver.features().into_iter().map(String::from).collect();
        if self.snmp.is_some() {
            c.push("snmp".into());
            if self.cfg.snmp.as_ref().is_some_and(|s| s.write_community.is_some()) {
                c.push("snmp-set".into());
            }
        }
        if self.cli.is_some() {
            c.push("ssh-cli".into());
        }
        c
    }

    /// Poll the device: driver and SNMP in parallel, merged. Fails only if every source failed.
    pub async fn poll(&self) -> Result<Snapshot> {
        let budget = Duration::from_secs(120);
        let drv = tokio::time::timeout(budget, self.driver.collect());
        let snmp = async {
            match &self.snmp {
                Some(s) => Some(tokio::time::timeout(budget, s.collect()).await),
                None => None,
            }
        };
        let (d, s) = tokio::join!(drv, snmp);
        let d = d.unwrap_or_else(|_| Err(anyhow::anyhow!("driver poll timed out")));
        let s = s.map(|r| r.unwrap_or_else(|_| Err(anyhow::anyhow!("SNMP poll timed out"))));
        let snmp_ok = matches!(s, Some(Ok(_)));
        // SNMP is set up but silent and the driver left monitoring to it: use the CLI instead.
        let d = match (&d, &s) {
            (Ok(a), Some(Err(_))) if a.sources.is_empty() => match tokio::time::timeout(budget, self.driver.collect_fallback()).await {
                Ok(Ok(f)) => Ok(f),
                _ => d,
            },
            _ => d,
        };
        let mut snap = self.combine(d, s)?;
        if self.cfg.kind != DeviceKind::Proxmox && snap.facts.description.as_deref().is_some_and(|d| d.contains("-pve ") || d.contains("-pve#") || d.ends_with("-pve")) {
            snap.warnings.push("this looks like a Proxmox VE host: set its type to Proxmox VE in Settings to see VMs, storage and host stats".into());
        }
        if snmp_ok {
            let (inv, vlans) = self.discovery().await;
            if snap.inventory.is_empty() {
                snap.inventory = inv;
            }
            if snap.vlans.is_empty() {
                snap.vlans = vlans;
            }
        }
        Ok(snap)
    }

    /// Inventory and VLANs change rarely; walk them at most every few hours.
    async fn discovery(&self) -> Discovery {
        let Some(snmp) = &self.snmp else { return Default::default() };
        let mut cache = self.discovery.lock().await;
        if let Some((due, d)) = cache.as_ref() {
            if std::time::Instant::now() < *due {
                return d.clone();
            }
        }
        let (d, wait) = match tokio::time::timeout(Duration::from_secs(120), snmp.discover()).await {
            Ok((inv, vlans, all)) => ((inv, vlans), if all { DISCOVERY_TTL } else { DISCOVERY_RETRY }),
            Err(_) => (cache.take().map(|c| c.1).unwrap_or_default(), DISCOVERY_RETRY),
        };
        *cache = Some((std::time::Instant::now() + wait, d.clone()));
        d
    }

    fn combine(&self, d: Result<Snapshot>, s: Option<Result<Snapshot>>) -> Result<Snapshot> {
        match (d, s) {
            (Ok(mut a), Some(Ok(b))) => {
                a.merge(b);
                Ok(a)
            }
            (Ok(mut a), Some(Err(e))) => {
                if a.sources.is_empty() {
                    return Err(e);
                }
                a.warnings.push(format!("snmp: {e:#}"));
                Ok(a)
            }
            (Ok(a), None) => Ok(a),
            (Err(e), Some(Ok(mut b))) => {
                b.warnings.push(format!("{:?} driver: {e:#}", self.cfg.kind));
                Ok(b)
            }
            (Err(e), Some(Err(e2))) => bail!("driver: {e:#}; snmp: {e2:#}"),
            (Err(e), None) => Err(e),
        }
    }

    pub async fn execute(&self, action: &Action) -> Result<ActionResult> {
        match self.driver.execute(action).await {
            Err(e) if e.is::<Unsupported>() => {}
            other => return other,
        }
        if let Some(cli) = &self.cli {
            match cli.execute(action).await {
                Err(e) if e.is::<Unsupported>() => {}
                other => return other,
            }
        }
        if let (Some(snmp), Action::SetInterfaceAdmin { interface, up }) = (&self.snmp, action) {
            if self.cfg.snmp.as_ref().is_some_and(|s| s.write_community.is_some()) {
                let idx = snmp.if_index_by_name(interface).await?;
                snmp.set_if_admin(idx, *up).await?;
                return Ok(ActionResult::ok(format!("ifAdminStatus.{idx} set to {} via SNMP", if *up { "up" } else { "down" })));
            }
        }
        bail!("{} is not supported for {} with the configured access methods", action.name(), self.cfg.name)
    }
}

fn is_missing_file(e: &anyhow::Error) -> bool {
    format!("{e:#}").to_lowercase().contains("no such file")
}

/// CLI-based actions shared by every SSH-capable driver.
#[derive(Clone)]
pub struct CliOps {
    pub target: SshTarget,
    pub dialect: Dialect,
}

impl CliOps {
    /// The device's own log buffer (show logging and equivalents).
    pub async fn device_log(&self) -> Result<String> {
        match self.dialect {
            Dialect::Shell => {
                self.target
                    .exec("tail -n 300 /var/log/system/latest.log 2>/dev/null || tail -n 300 /var/log/system.log 2>/dev/null || journalctl -n 300 --no-pager 2>/dev/null || tail -n 300 /var/log/messages")
                    .await
            }
            Dialect::FortiOs => {
                let mut c = self.target.cli(self.dialect).await?;
                let _ = c.send_raw("execute log filter category event").await;
                let _ = c.send_raw("execute log filter view-lines 200").await;
                c.send_raw("execute log display").await
            }
            d => {
                let mut c = self.target.cli(d).await?;
                c.send_raw(d.log_command()).await
            }
        }
    }

    /// Log in and report where we landed (for "Test connection").
    pub async fn login_check(&self) -> Result<String> {
        if self.dialect == Dialect::Shell {
            self.target.exec("echo ok").await?;
            return Ok("logged in, commands run".into());
        }
        let cli = self.target.cli(self.dialect).await?;
        let p = cli.prompt();
        Ok(if p.ends_with('#') { format!("logged in, privileged prompt {p}") } else { format!("logged in, prompt {p}") })
    }

    pub async fn run(&self, cmds: &[String]) -> Result<String> {
        if self.dialect == Dialect::Shell {
            return self.target.exec(&cmds.join("\n")).await;
        }
        let mut cli = self.target.cli(self.dialect).await?;
        cli.send_all(cmds).await
    }

    pub async fn show(&self, cmd: &str) -> Result<String> {
        if self.dialect == Dialect::Shell {
            return self.target.exec(cmd).await;
        }
        let mut cli = self.target.cli(self.dialect).await?;
        cli.send(cmd).await
    }

    pub async fn execute(&self, action: &Action) -> Result<ActionResult> {
        let d = self.dialect;
        let cfg = |lines: Vec<String>| d.config_block(&lines, true);
        let out = match action {
            Action::SetInterfaceAdmin { interface, up } => self.run(&cfg(d.interface_admin(interface, *up)?)).await?,
            Action::SetInterfaceDescription { interface, description } => {
                self.run(&cfg(d.interface_description(interface, description)?)).await?
            }
            Action::SetAccessVlan { interface, vlan } => self.run(&cfg(d.access_vlan(interface, *vlan)?)).await?,
            Action::RunCommand { command } => {
                // Show what the device said even when it rejects the command.
                let out = if self.dialect == Dialect::Shell {
                    self.target.exec(command).await?
                } else {
                    self.target.cli(self.dialect).await?.send_raw(command).await?
                };
                let ok = !crate::ssh::looks_like_error(&out);
                return Ok(ActionResult { ok, output: out, config: None });
            }
            Action::PushConfig { lines, save } => self.run(&d.config_block(lines, *save)).await?,
            Action::BackupConfig => {
                let raw = match self.show(d.running_config()).await {
                    // Only OPNsense and pfSense have this file; other hosts have no config to export.
                    Err(e) if d == Dialect::Shell && is_missing_file(&e) => return unsupported(),
                    r => r?,
                };
                if raw.trim().len() < 20 {
                    bail!("device returned an empty configuration");
                }
                return Ok(ActionResult::config(d.clean_config(&raw)));
            }
            Action::Reboot { target: None } => {
                if d == Dialect::Shell {
                    self.target.exec("reboot").await.unwrap_or_default()
                } else {
                    let mut cli = self.target.cli(d).await?;
                    cli.send_and_drop(d.reboot()).await?
                }
            }
            _ => return unsupported(),
        };
        Ok(ActionResult::ok(out))
    }
}

/// Build an HTTP client for a device API (per-device TLS verification, never proxied).
pub fn http_client(cfg: &DeviceConfig, cookies: bool) -> Result<reqwest::Client> {
    let mut b = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .connect_timeout(Duration::from_secs(10))
        .no_proxy()
        .cookie_store(cookies)
        // Never follow a device to another host: some requests carry credentials in the body.
        .redirect(reqwest::redirect::Policy::custom(|a| {
            let same = a.previous().last().is_some_and(|p| p.scheme() == a.url().scheme() && p.host_str() == a.url().host_str() && p.port_or_known_default() == a.url().port_or_known_default());
            if a.previous().len() < 5 && same { a.follow() } else { a.stop() }
        }))
        .user_agent(concat!("netctl/", env!("CARGO_PKG_VERSION")));
    if !cfg.verify_tls {
        b = b.danger_accept_invalid_certs(true).danger_accept_invalid_hostnames(true);
    }
    Ok(b.build()?)
}

pub fn base_url(cfg: &DeviceConfig, default_port: u16) -> String {
    let port = cfg.api_port.unwrap_or(default_port);
    if port == 443 { format!("https://{}", cfg.host) } else { format!("https://{}:{port}", cfg.host) }
}

/// Shared helper for the `api_request` escape hatch.
pub async fn raw_request(
    req: reqwest::RequestBuilder,
    body: &Option<serde_json::Value>,
) -> Result<ActionResult> {
    let req = match body {
        Some(b) => req.json(b),
        None => req,
    };
    let resp = req.send().await.map_err(|e| e.without_url())?;
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.without_url())?;
    let pretty = serde_json::from_str::<serde_json::Value>(&text)
        .map(|v| serde_json::to_string_pretty(&v).unwrap_or(text.clone()))
        .unwrap_or(text);
    Ok(ActionResult { ok: status.is_success(), output: format!("HTTP {status}\n{pretty}"), config: None })
}

/// Escape one path segment or query value.
pub fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

pub fn method(m: &str) -> Result<reqwest::Method> {
    Ok(reqwest::Method::from_bytes(m.to_ascii_uppercase().as_bytes())?)
}

/// JSON helpers for tolerant parsing of vendor responses.
pub mod j {
    use serde_json::Value;
    pub fn s(v: &Value, k: &str) -> Option<String> {
        match v.get(k)? {
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            Value::Bool(b) => Some(b.to_string()),
            _ => None,
        }
    }
    pub fn u(v: &Value, k: &str) -> Option<u64> {
        match v.get(k)? {
            Value::Number(n) => n.as_u64().or_else(|| n.as_f64().map(|f| f as u64)),
            Value::String(s) => s.trim().parse().ok(),
            _ => None,
        }
    }
    pub fn f(v: &Value, k: &str) -> Option<f64> {
        match v.get(k)? {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().trim_end_matches('%').parse().ok(),
            _ => None,
        }
    }
    pub fn b(v: &Value, k: &str) -> Option<bool> {
        match v.get(k)? {
            Value::Bool(b) => Some(*b),
            Value::Number(n) => Some(n.as_i64()? != 0),
            Value::String(s) => match s.to_ascii_lowercase().as_str() {
                "1" | "true" | "up" | "enable" | "enabled" | "yes" | "on" => Some(true),
                "0" | "false" | "down" | "disable" | "disabled" | "no" | "off" => Some(false),
                _ => None,
            },
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_missing_file_means_no_config() {
        let e = |m: &str| anyhow::anyhow!("command exited with status 1: {m}");
        assert!(is_missing_file(&e("cat: /conf/config.xml: No such file or directory")));
        assert!(is_missing_file(&e("cat: can't open '/conf/config.xml': No such file or directory")), "busybox");
        assert!(!is_missing_file(&e("cat: /conf/config.xml: Permission denied")));
    }
}
