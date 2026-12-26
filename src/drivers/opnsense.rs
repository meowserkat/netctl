//! OPNsense via its REST API (HTTP basic auth with an API key + secret, created under
//! System → Access → Users → API keys).

use super::{Driver, base_url, enc, http_client, j, method, raw_request, unsupported};
use crate::config::DeviceConfig;
use crate::model::{Action, ActionResult, FirewallRule, Interface, Snapshot};
use anyhow::{Result, bail};
use async_trait::async_trait;
use serde_json::{Value, json};

pub struct Opnsense {
    http: reqwest::Client,
    base: String,
    creds: Option<(String, String)>,
    has_ssh: bool,
}

impl Opnsense {
    pub fn new(cfg: &DeviceConfig) -> Result<Self> {
        let creds = match (&cfg.api_key, &cfg.api_secret) {
            (Some(k), Some(s)) => Some((k.resolve()?, s.resolve()?)),
            _ => None,
        };
        Ok(Opnsense { http: http_client(cfg, false)?, base: base_url(cfg, 443), creds, has_ssh: cfg.ssh.is_some() })
    }

    fn req(&self, m: reqwest::Method, path: &str) -> Result<reqwest::RequestBuilder> {
        let Some((k, s)) = &self.creds else { return unsupported() };
        Ok(self.http.request(m, format!("{}/api/{}", self.base, path.trim_start_matches('/').trim_start_matches("api/"))).basic_auth(k, Some(s)))
    }

    async fn get(&self, path: &str) -> Result<Value> {
        let r = self.req(reqwest::Method::GET, path)?.send().await?;
        if !r.status().is_success() {
            bail!("GET /api/{path}: HTTP {}{}", r.status(), auth_hint(r.status()));
        }
        Ok(r.json().await?)
    }

    async fn post(&self, path: &str, body: Value) -> Result<Value> {
        let r = self.req(reqwest::Method::POST, path)?.json(&body).send().await?;
        if !r.status().is_success() {
            bail!("POST /api/{path}: HTTP {}{}", r.status(), auth_hint(r.status()));
        }
        Ok(r.json().await.unwrap_or(Value::Null))
    }
}

/// What to do about a refused API key; empty for other statuses.
fn auth_hint(s: reqwest::StatusCode) -> &'static str {
    match s.as_u16() {
        401 => ". The firewall doesn't accept the API key: create a new one under System → Access → Users and enter it in this device's settings",
        403 => ". The API key's user lacks the privilege for this: check it under System → Access → Users",
        _ => "",
    }
}

/// Interface statistics keys look like "[igb0] (wan) / 00:11:22:33:44:55" or "igb0".
fn split_stat_key(k: &str) -> (String, Option<String>) {
    let dev = k.split(']').next().unwrap_or(k).trim_start_matches('[').trim().to_string();
    let desc = k.split('(').nth(1).and_then(|r| r.split(')').next()).map(|s| s.to_string());
    (dev, desc)
}

#[async_trait]
impl Driver for Opnsense {
    fn features(&self) -> Vec<&'static str> {
        if self.creds.is_some() { vec!["opnsense-api", "firewall-rules"] } else { vec![] }
    }

    async fn collect(&self) -> Result<Snapshot> {
        if self.creds.is_none() {
            return Ok(Snapshot::default());
        }
        let mut snap = Snapshot { sources: vec!["opnsense-api".into()], ..Default::default() };
        snap.facts.vendor = Some("Deciso / OPNsense".into());

        let info = self.get("diagnostics/system/systemInformation").await?;
        snap.facts.hostname = j::s(&info, "name");
        snap.facts.os_version = info.get("versions").and_then(|v| v.as_array()).and_then(|a| a.first()).and_then(|v| v.as_str()).map(String::from);
        snap.facts.model = Some("OPNsense".into());

        if let Ok(r) = self.get("diagnostics/system/systemResources").await {
            if let (Some(t), Some(u)) = (r.pointer("/memory/total").and_then(num), r.pointer("/memory/used").and_then(num)) {
                if t > 0.0 {
                    snap.facts.mem_pct = Some(u * 100.0 / t);
                }
            }
        }
        if let Ok(t) = self.get("diagnostics/system/systemTime").await {
            snap.facts.uptime_secs = j::s(&t, "uptime").and_then(|u| parse_uptime(&u));
        }

        let names = self.get("diagnostics/interface/getInterfaceNames").await.unwrap_or_default();
        let config = self.get("diagnostics/interface/getInterfaceConfig").await.unwrap_or_default();
        if let Ok(stats) = self.get("diagnostics/interface/getInterfaceStatistics").await {
            let map = stats.get("statistics").and_then(|v| v.as_object()).cloned().unwrap_or_default();
            for (key, s) in map {
                let (dev, desc) = split_stat_key(&key);
                let name = j::s(&s, "name").unwrap_or(dev);
                if snap.interfaces.iter().any(|i| i.name == name) {
                    continue; // one entry per address family; keep the first
                }
                let c = config.get(&name);
                snap.interfaces.push(Interface {
                    description: names.get(&name).and_then(|v| v.as_str()).map(String::from).or(desc),
                    admin_up: c.and_then(|c| c.get("flags")).and_then(|f| f.as_array()).map(|f| f.iter().any(|x| x == "up")),
                    oper_up: c
                        .and_then(|c| j::s(c, "status"))
                        .map(|s| s == "active" || s == "associated")
                        .or_else(|| c.and_then(|c| c.get("flags")).and_then(|f| f.as_array()).map(|f| f.iter().any(|x| x == "running"))),
                    mac: c.and_then(|c| j::s(c, "macaddr")),
                    ip: c.and_then(|c| c.pointer("/ipv4/0/ipaddr")).and_then(|v| v.as_str()).map(String::from),
                    speed_mbps: c.and_then(|c| j::s(c, "media")).and_then(|m| parse_media_speed(&m)),
                    in_octets: j::u(&s, "received-bytes"),
                    out_octets: j::u(&s, "sent-bytes"),
                    in_errors: j::u(&s, "received-errors"),
                    out_errors: j::u(&s, "send-errors"),
                    name,
                    ..Default::default()
                });
            }
        }

        if let Ok(rules) = self.post("firewall/filter/searchRule", json!({"current": 1, "rowCount": -1})).await {
            for r in rules.get("rows").and_then(|v| v.as_array()).into_iter().flatten() {
                snap.firewall_rules.push(FirewallRule {
                    id: j::s(r, "uuid").unwrap_or_default(),
                    name: j::s(r, "description"),
                    enabled: j::b(r, "enabled"),
                    action: j::s(r, "action"),
                    source: j::s(r, "source_net").or_else(|| j::s(r, "source")),
                    destination: j::s(r, "destination_net").or_else(|| j::s(r, "destination")),
                    service: j::s(r, "destination_port").or_else(|| j::s(r, "protocol")),
                    interfaces: j::s(r, "interface"),
                    hits: None,
                });
            }
        }
        Ok(snap)
    }

    async fn execute(&self, action: &Action) -> Result<ActionResult> {
        if self.creds.is_none() {
            return unsupported();
        }
        match action {
            Action::SetFirewallRuleEnabled { id, enabled } => {
                let r = self.post(&format!("firewall/filter/toggleRule/{}/{}", enc(id), if *enabled { 1 } else { 0 }), json!({})).await?;
                let a = self.post("firewall/filter/apply", json!({})).await?;
                Ok(ActionResult::ok(format!("toggle: {r}\napply: {a}")))
            }
            Action::BackupConfig => {
                let r = self.req(reqwest::Method::GET, "core/backup/download/this")?.send().await?;
                let hint = auth_hint(r.status());
                if !hint.is_empty() && !self.has_ssh {
                    bail!("backup: HTTP {}{hint}", r.status());
                }
                if !r.status().is_success() {
                    // Older releases lack this endpoint; the SSH fallback can cat /conf/config.xml.
                    return unsupported();
                }
                Ok(ActionResult::config(r.text().await?))
            }
            Action::Reboot { target: None } => Ok(ActionResult::ok(self.post("core/system/reboot", json!({})).await?.to_string())),
            Action::ApiRequest { method: m, path, body } => raw_request(self.req(method(m)?, path)?, body).await,
            _ => unsupported(),
        }
    }
}

fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().split_whitespace().next()?.parse().ok(),
        _ => None,
    }
}

fn parse_uptime(s: &str) -> Option<u64> {
    // e.g. "12 days, 03:04:05" or "03:04:05"
    let mut days = 0;
    let mut rest = s.trim();
    if let Some((d, r)) = rest.split_once("day") {
        days = d.trim().parse().ok()?;
        rest = r.trim_start_matches('s').trim_start_matches(',').trim();
    }
    let parts: Vec<u64> = rest.split(':').filter_map(|p| p.trim().parse().ok()).collect();
    let hms = match parts.as_slice() {
        [h, m, s] => h * 3600 + m * 60 + s,
        [h, m] => h * 3600 + m * 60,
        _ => 0,
    };
    Some(days * 86400 + hms)
}

fn parse_media_speed(m: &str) -> Option<u64> {
    let re = regex::Regex::new(r"(?i)(\d+)(G|base)").ok()?;
    let c = re.captures(m)?;
    let n: u64 = c[1].parse().ok()?;
    Some(if c[2].eq_ignore_ascii_case("g") { n * 1000 } else { n })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keys() {
        assert_eq!(split_stat_key("[igb0] (wan) / 00:11:22:33:44:55"), ("igb0".into(), Some("wan".into())));
    }
    #[test]
    fn uptime() {
        assert_eq!(parse_uptime("2 days, 01:00:05"), Some(2 * 86400 + 3605));
    }
    #[test]
    fn media() {
        assert_eq!(parse_media_speed("Ethernet autoselect (1000baseT <full-duplex>)"), Some(1000));
        assert_eq!(parse_media_speed("Ethernet autoselect (10Gbase-T <full-duplex>)"), Some(10000));
    }
}
