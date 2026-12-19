//! TP-Link Omada controller (OC200/OC300, software controller or cloud) through the Omada
//! Open API, client-credentials mode. One inventory entry = one controller; the EAPs,
//! switches and gateways it manages show up as managed devices.
//!
//! Create the app under Global → Settings → Platform Integration → Open API.

use super::{Driver, http_client, j, method, raw_request, unsupported};
use crate::config::{DeviceConfig, OmadaConfig};
use crate::model::{Action, ActionResult, Client, ManagedDevice, Neighbor, Snapshot};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

pub struct Omada {
    http: reqwest::Client,
    cfg: OmadaConfig,
    secret: String,
    token: Mutex<Option<(String, Instant)>>,
}

impl Omada {
    pub fn new(dc: &DeviceConfig) -> Result<Self> {
        let cfg = dc.omada.clone().context("missing [device.omada]")?;
        let secret = cfg.client_secret.resolve()?;
        Ok(Omada { http: http_client(dc, false)?, cfg, secret, token: Mutex::new(None) })
    }

    fn base(&self) -> &str {
        self.cfg.base_url.trim_end_matches('/')
    }

    async fn token(&self) -> Result<String> {
        let mut g = self.token.lock().await;
        if let Some((t, exp)) = &*g {
            if Instant::now() < *exp {
                return Ok(t.clone());
            }
        }
        let r: Value = self
            .http
            .post(format!("{}/openapi/authorize/token?grant_type=client_credentials", self.base()))
            .json(&json!({"omadacId": self.cfg.omadac_id, "client_id": self.cfg.client_id, "client_secret": self.secret}))
            .send()
            .await?
            .json()
            .await?;
        check(&r).context("Omada token request")?;
        let t = r.pointer("/result/accessToken").and_then(|v| v.as_str()).context("no accessToken in reply")?.to_string();
        let ttl = r.pointer("/result/expiresIn").and_then(|v| v.as_u64()).unwrap_or(7200);
        *g = Some((t.clone(), Instant::now() + Duration::from_secs(ttl.saturating_sub(120).max(60))));
        Ok(t)
    }

    fn url(&self, path: &str) -> String {
        if path.starts_with("/openapi") {
            format!("{}{path}", self.base())
        } else {
            format!("{}/openapi/v1/{}/{}", self.base(), self.cfg.omadac_id, path.trim_start_matches('/'))
        }
    }

    async fn call(&self, m: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value> {
        let t = self.token().await?;
        let mut req = self.http.request(m, self.url(path)).header("Authorization", format!("AccessToken={t}"));
        if let Some(b) = body {
            req = req.json(&b);
        }
        let r: Value = req.send().await?.json().await?;
        if r.get("errorCode").and_then(|v| v.as_i64()) == Some(-44112) {
            // token expired early: drop it so the next call re-authenticates
            *self.token.lock().await = None;
        }
        check(&r).with_context(|| format!("Omada {path}"))?;
        Ok(r.get("result").cloned().unwrap_or(Value::Null))
    }

    async fn get_all(&self, path: &str) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        for page in 1..=50 {
            let sep = if path.contains('?') { '&' } else { '?' };
            let r = self.call(reqwest::Method::GET, &format!("{path}{sep}page={page}&pageSize=1000"), None).await?;
            let data = r.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default();
            let total = r.get("totalRows").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let n = data.len();
            out.extend(data);
            if n == 0 || out.len() >= total {
                break;
            }
        }
        Ok(out)
    }

    async fn sites(&self) -> Result<Vec<(String, String)>> {
        let sites = self.get_all("sites").await?;
        Ok(sites
            .iter()
            .filter_map(|s| Some((j::s(s, "siteId")?, j::s(s, "name").unwrap_or_default())))
            .filter(|(_, n)| self.cfg.sites.is_empty() || self.cfg.sites.iter().any(|w| w == n))
            .collect())
    }

    /// Find which site a device MAC belongs to.
    async fn site_of(&self, mac: &str) -> Result<String> {
        let want = norm_mac(mac);
        for (sid, _) in self.sites().await? {
            for d in self.get_all(&format!("sites/{sid}/devices")).await? {
                if j::s(&d, "mac").map(|m| norm_mac(&m)) == Some(want.clone()) {
                    return Ok(sid);
                }
            }
        }
        bail!("device {mac} not found on the Omada controller")
    }
}

fn check(r: &Value) -> Result<()> {
    match r.get("errorCode").and_then(|v| v.as_i64()) {
        Some(0) => Ok(()),
        Some(code) => bail!("error {code}: {}", r.get("msg").and_then(|v| v.as_str()).unwrap_or("")),
        None => bail!("unexpected reply: {r}"),
    }
}

/// Omada writes MACs as AA-BB-CC-DD-EE-FF.
fn norm_mac(m: &str) -> String {
    m.to_ascii_uppercase().replace(':', "-")
}

/// Find `profileId` of a port anywhere in a switch-info document.
fn find_port_profile(v: &Value, port: u64) -> Option<String> {
    match v {
        Value::Object(o) => {
            if o.get("port").and_then(|p| p.as_u64()) == Some(port) {
                if let Some(p) = o.get("profileId").and_then(|p| p.as_str()) {
                    return Some(p.to_string());
                }
            }
            o.values().find_map(|x| find_port_profile(x, port))
        }
        Value::Array(a) => a.iter().find_map(|x| find_port_profile(x, port)),
        _ => None,
    }
}

#[async_trait]
impl Driver for Omada {
    fn features(&self) -> Vec<&'static str> {
        vec!["omada-openapi", "managed-devices", "wireless-clients"]
    }

    async fn collect(&self) -> Result<Snapshot> {
        let mut snap = Snapshot { sources: vec!["omada-openapi".into()], ..Default::default() };
        snap.facts.vendor = Some("TP-Link".into());
        snap.facts.model = Some("Omada Controller".into());
        if let Ok(info) = self.call(reqwest::Method::GET, "/openapi/v1/info", None).await {
            snap.facts.os_version = j::s(&info, "controllerVer");
        }
        for (sid, sname) in self.sites().await? {
            for d in self.get_all(&format!("sites/{sid}/devices")).await.unwrap_or_default() {
                let name = j::s(&d, "name").or_else(|| j::s(&d, "mac")).unwrap_or_default();
                let md = ManagedDevice {
                    name: name.clone(),
                    mac: j::s(&d, "mac"),
                    ip: j::s(&d, "ip"),
                    kind: j::s(&d, "type"),
                    model: j::s(&d, "model").or_else(|| j::s(&d, "modelName")),
                    firmware: j::s(&d, "firmwareVersion").or_else(|| j::s(&d, "version")),
                    online: j::u(&d, "status").map(|s| s == 1),
                    clients: j::u(&d, "clientNum").map(|c| c as u32),
                    cpu_pct: j::f(&d, "cpuUtil"),
                    mem_pct: j::f(&d, "memUtil"),
                    uptime: j::s(&d, "uptime"),
                    uplink: j::s(&d, "uplinkDeviceName"),
                    site: Some(sname.clone()),
                };
                if let Some(up) = &md.uplink {
                    snap.neighbors.push(Neighbor {
                        local_port: name.clone(),
                        remote_name: up.clone(),
                        remote_port: j::s(&d, "uplinkDevicePort"),
                        remote_ip: None,
                        protocol: "omada-uplink".into(),
                    });
                }
                snap.managed.push(md);
            }
            for c in self.get_all(&format!("sites/{sid}/clients")).await.unwrap_or_default() {
                snap.clients.push(Client {
                    mac: j::s(&c, "mac").unwrap_or_default(),
                    name: j::s(&c, "name").or_else(|| j::s(&c, "hostName")),
                    ip: j::s(&c, "ip"),
                    ssid: j::s(&c, "ssid").or_else(|| j::s(&c, "networkName")),
                    ap: j::s(&c, "apName").or_else(|| j::s(&c, "switchName")).or_else(|| j::s(&c, "gatewayName")),
                    signal: j::f(&c, "rssi").or_else(|| j::f(&c, "signalLevel")).map(|v| v as i32),
                    channel: j::s(&c, "channel").or_else(|| j::s(&c, "portName")),
                    wireless: j::b(&c, "wireless"),
                });
            }
        }
        Ok(snap)
    }

    async fn execute(&self, action: &Action) -> Result<ActionResult> {
        use reqwest::Method;
        match action {
            Action::Reboot { target: Some(mac) } => {
                let mac = norm_mac(mac);
                let sid = self.site_of(&mac).await?;
                let r = self.call(Method::POST, &format!("sites/{sid}/devices/{mac}/reboot"), Some(json!({}))).await?;
                Ok(ActionResult::ok(format!("reboot requested for {mac}: {r}")))
            }
            Action::SetInterfaceAdmin { interface, .. } | Action::SetInterfaceDescription { interface, .. } if interface.contains('/') => {
                // interface = "<switch MAC>/<port number>"
                let (mac, port) = interface.rsplit_once('/').unwrap();
                let mac = norm_mac(mac);
                let port: u64 = port.parse().context("port must be a number, e.g. AA-BB-CC-DD-EE-FF/5")?;
                let sid = self.site_of(&mac).await?;
                let info = self.call(Method::GET, &format!("sites/{sid}/switches/{mac}"), None).await?;
                let mut body = serde_json::Map::new();
                if let Some(p) = find_port_profile(&info, port) {
                    body.insert("profileId".into(), json!(p));
                }
                match action {
                    Action::SetInterfaceAdmin { up, .. } => {
                        body.insert("disable".into(), json!(!*up));
                    }
                    Action::SetInterfaceDescription { description, .. } => {
                        body.insert("name".into(), json!(description));
                    }
                    _ => unreachable!(),
                }
                let r = self.call(Method::PATCH, &format!("sites/{sid}/switches/{mac}/ports/{port}"), Some(Value::Object(body))).await?;
                Ok(ActionResult::ok(format!("port {port} on {mac} updated: {r}")))
            }
            Action::ApiRequest { method: m, path, body } => {
                let t = self.token().await?;
                let req = self.http.request(method(m)?, self.url(path)).header("Authorization", format!("AccessToken={t}"));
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
    fn profile_lookup() {
        let v = json!({"portList": [{"port": 1, "profileId": "a"}, {"port": 5, "profileId": "b"}]});
        assert_eq!(find_port_profile(&v, 5).as_deref(), Some("b"));
        assert_eq!(norm_mac("aa:bb:cc:dd:ee:ff"), "AA-BB-CC-DD-EE-FF");
    }
}
