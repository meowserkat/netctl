//! Aruba Instant (IAP clusters) through the Instant REST API on the virtual controller
//! (`https://<vc>:4343/rest/...`). Enable it with `allow-rest-api` on the VC.
//! Monitoring uses `show` commands over `/rest/show-cmd`; configuration changes use the
//! SSH CLI fallback (`configure terminal` ... `commit apply`).

use super::{Driver, base_url, http_client, method, raw_request, unsupported};
use crate::config::DeviceConfig;
use crate::model::{Action, ActionResult, Client, ManagedDevice, Snapshot};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tokio::sync::Mutex;

pub struct ArubaInstant {
    http: reqwest::Client,
    base: String,
    vc_ip: String,
    creds: Option<(String, String)>,
    sid: Mutex<Option<String>>,
    /// Every access point listed so far, by serial number.
    /// shortcut: kept in memory, so a restart (or saving the device) forgets the missing ones; store it if that hides outages.
    seen: Mutex<BTreeMap<String, ManagedDevice>>,
}

/// The controller lists only the access points that work. Add the ones seen earlier as offline.
fn with_missing(seen: &mut BTreeMap<String, ManagedDevice>, listed: Vec<ManagedDevice>) -> Vec<ManagedDevice> {
    // A replacement often gets the name of the old one, which is then gone for good.
    seen.retain(|_, d| !listed.iter().any(|l| l.name == d.name));
    for d in seen.values_mut() {
        *d = ManagedDevice { online: Some(false), clients: None, cpu_pct: None, uptime: None, ..d.clone() };
    }
    seen.extend(listed.into_iter().map(|d| (d.mac.clone().unwrap_or_else(|| d.name.clone()), d)));
    seen.values().cloned().collect()
}

impl ArubaInstant {
    pub fn new(cfg: &DeviceConfig) -> Result<Self> {
        let creds = match (&cfg.api_username, &cfg.api_password) {
            (Some(u), Some(p)) => Some((u.clone(), p.resolve()?)),
            _ => None,
        };
        Ok(ArubaInstant {
            http: http_client(cfg, true)?,
            base: base_url(cfg, 4343),
            vc_ip: cfg.host.clone(),
            creds,
            sid: Mutex::new(None),
            seen: Default::default(),
        })
    }

    async fn login(&self) -> Result<String> {
        let (u, p) = self.creds.as_ref().context("no api credentials")?;
        let r: Value = self
            .http
            .post(format!("{}/rest/login", self.base))
            .json(&json!({"user": u, "passwd": p}))
            .send()
            .await?
            .json()
            .await?;
        if r.get("Status").and_then(|s| s.as_str()) != Some("Success") {
            bail!("Aruba Instant login failed: {r}");
        }
        r.get("sid").and_then(|s| s.as_str()).map(String::from).context("no sid in login reply")
    }

    async fn sid(&self, fresh: bool) -> Result<String> {
        let mut g = self.sid.lock().await;
        if fresh || g.is_none() {
            *g = Some(self.login().await?);
        }
        Ok(g.clone().unwrap())
    }

    /// Run a `show` command through the REST API and return its text output.
    pub async fn show(&self, cmd: &str) -> Result<String> {
        for attempt in 0..2 {
            let sid = self.sid(attempt > 0).await?;
            let r = self
                .http
                .get(format!("{}/rest/show-cmd", self.base))
                .query(&[("iap_ip_addr", self.vc_ip.as_str()), ("cmd", cmd), ("sid", sid.as_str())])
                .send()
                .await
                // The URL carries the session id; keep it out of events and logs.
                .map_err(|e| e.without_url())?;
            let v: Value = r.json().await.unwrap_or(Value::Null);
            if v.get("Status").and_then(|s| s.as_str()) == Some("Success") {
                return Ok(v.get("Command output").and_then(|s| s.as_str()).unwrap_or("").to_string());
            }
            tracing::debug!("aruba show-cmd {cmd:?} failed (attempt {attempt}): {v}");
        }
        bail!("Aruba Instant show-cmd {cmd:?} failed")
    }
}

/// Parse an Aruba fixed-width table: header line, a line of dash groups, then rows until
/// a blank line. Column boundaries come from the dash groups.
pub fn parse_table(text: &str) -> Vec<Vec<(String, String)>> {
    let lines: Vec<&str> = text.lines().collect();
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim();
        let groups = t.split_whitespace().count();
        if i == 0 || groups < 2 || !t.chars().all(|c| c == '-' || c == ' ') {
            continue;
        }
        let header = lines[i - 1];
        // column starts = positions where a dash run begins
        let bytes = l.as_bytes();
        let mut starts = vec![];
        for (p, b) in bytes.iter().enumerate() {
            if *b == b'-' && (p == 0 || bytes[p - 1] == b' ') {
                starts.push(p);
            }
        }
        let cut = |s: &str, k: usize| -> String {
            let a = starts[k];
            let b = if k + 1 < starts.len() { starts[k + 1] } else { usize::MAX };
            let chars: Vec<char> = s.chars().collect();
            if a >= chars.len() {
                return String::new();
            }
            chars[a..b.min(chars.len())].iter().collect::<String>().trim().to_string()
        };
        let names: Vec<String> = (0..starts.len()).map(|k| cut(header, k)).collect();
        let mut rows = vec![];
        for row in &lines[i + 1..] {
            if row.trim().is_empty() {
                break;
            }
            rows.push(names.iter().enumerate().map(|(k, n)| (n.clone(), cut(row, k))).collect());
        }
        return rows;
    }
    vec![]
}

fn col(row: &[(String, String)], names: &[&str]) -> Option<String> {
    row.iter()
        .find(|(k, _)| names.iter().any(|n| k.eq_ignore_ascii_case(n)))
        .map(|(_, v)| v.clone())
        .filter(|v| !v.is_empty() && v != "--")
}

#[async_trait]
impl Driver for ArubaInstant {
    fn features(&self) -> Vec<&'static str> {
        if self.creds.is_some() { vec!["aruba-instant-api", "managed-devices", "wireless-clients"] } else { vec![] }
    }

    async fn collect(&self) -> Result<Snapshot> {
        if self.creds.is_none() {
            return Ok(Snapshot::default());
        }
        let mut snap = Snapshot { sources: vec!["aruba-instant-api".into()], ..Default::default() };
        snap.facts.vendor = Some("Aruba".into());
        snap.facts.model = Some("Instant virtual controller".into());
        let ver = self.show("show version").await?;
        snap.facts.os_version = regex::Regex::new(r"Version\s+([\w.\-]+)").unwrap().captures(&ver).map(|c| c[1].to_string());
        if let Ok(up) = regex::Regex::new(r"(?m)uptime is (.+)$").map(|re| re.captures(&ver).map(|c| c[1].to_string())) {
            snap.facts.uptime_secs = up.and_then(|u| super::cisco::parse_uptime(&u));
        }
        let mut listed = Vec::new();
        for row in parse_table(&self.show("show aps").await.unwrap_or_default()) {
            listed.push(ManagedDevice {
                name: col(&row, &["Name"]).unwrap_or_default(),
                ip: col(&row, &["IP Address"]).map(|s| s.trim_end_matches('*').to_string()),
                kind: Some("ap".into()),
                model: col(&row, &["Type"]),
                online: Some(true),
                clients: col(&row, &["Clients"]).and_then(|c| c.parse().ok()),
                cpu_pct: col(&row, &["CPU Utilization"]).and_then(|c| c.trim_end_matches('%').trim().parse().ok()),
                uptime: col(&row, &["Uptime"]),
                mac: col(&row, &["Serial #"]).map(|s| format!("serial {s}")),
                ..Default::default()
            });
        }
        let mut seen = self.seen.lock().await;
        // The controller is an access point itself, so an empty list is a failed request.
        snap.managed = if listed.is_empty() {
            snap.warnings.push("the access point list couldn't be read; showing the last one".into());
            seen.values().cloned().collect()
        } else {
            with_missing(&mut seen, listed)
        };
        drop(seen);
        for row in parse_table(&self.show("show clients").await.unwrap_or_default()) {
            snap.clients.push(Client {
                mac: col(&row, &["MAC Address"]).unwrap_or_default(),
                name: col(&row, &["Name"]),
                ip: col(&row, &["IP Address"]),
                ssid: col(&row, &["ESSID"]),
                ap: col(&row, &["Access Point"]),
                signal: col(&row, &["Signal"]).and_then(|s| s.split('(').next().and_then(|n| n.trim().parse().ok())),
                channel: col(&row, &["Channel"]),
                wireless: Some(true),
            });
        }
        Ok(snap)
    }

    async fn execute(&self, action: &Action) -> Result<ActionResult> {
        if self.creds.is_none() {
            return unsupported();
        }
        match action {
            Action::RunCommand { command } if command.trim_start().starts_with("show") => Ok(ActionResult::ok(self.show(command).await?)),
            Action::BackupConfig => {
                let cfg = self.show("show running-config").await?;
                if cfg.trim().is_empty() {
                    bail!("empty running-config");
                }
                Ok(ActionResult::config(crate::ssh::Dialect::ArubaInstant.clean_config(&cfg)))
            }
            Action::ApiRequest { method: m, path, body } => {
                let sid = self.sid(false).await?;
                let sep = if path.contains('?') { '&' } else { '?' };
                let req = self.http.request(method(m)?, format!("{}/{}{sep}sid={sid}", self.base, path.trim_start_matches('/')));
                raw_request(req, body).await
            }
            _ => unsupported(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_ap_is_offline() {
        let ap = |n: &str| ManagedDevice { name: n.into(), online: Some(true), clients: Some(3), ..Default::default() };
        let mut seen = BTreeMap::new();
        with_missing(&mut seen, vec![ap("lobby"), ap("shop")]);
        let now = with_missing(&mut seen, vec![ap("lobby")]);
        assert_eq!(now.iter().map(|d| (d.name.as_str(), d.online, d.clients)).collect::<Vec<_>>(), [("lobby", Some(true), Some(3)), ("shop", Some(false), None)]);
        assert!(with_missing(&mut seen, vec![ap("lobby"), ap("shop")]).iter().all(|d| d.online == Some(true)));
    }
    #[test]
    fn replaced_ap_is_not_missing() {
        let ap = |serial: &str| ManagedDevice { name: "lobby".into(), mac: Some(serial.into()), online: Some(true), ..Default::default() };
        let mut seen = BTreeMap::new();
        with_missing(&mut seen, vec![ap("serial A1")]);
        let now = with_missing(&mut seen, vec![ap("serial B2")]);
        assert_eq!(now.iter().map(|d| (d.mac.as_deref(), d.online)).collect::<Vec<_>>(), [(Some("serial B2"), Some(true))]);
    }
    #[test]
    fn table() {
        let t = "\n2 Access Points\n---------------\nName      IP Address   Mode    Clients  Type\n----      ----------   ----    -------  ----\nap-lobby  10.0.0.21*   access  5        515\nap-shop   10.0.0.22    access  12       505\n\n";
        let rows = parse_table(t);
        assert_eq!(rows.len(), 2);
        assert_eq!(col(&rows[0], &["Name"]).as_deref(), Some("ap-lobby"));
        assert_eq!(col(&rows[1], &["Clients"]).as_deref(), Some("12"));
        assert_eq!(col(&rows[1], &["Type"]).as_deref(), Some("505"));
    }
}
