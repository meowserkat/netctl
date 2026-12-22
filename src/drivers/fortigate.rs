//! FortiGate via the FortiOS REST API (`Authorization: Bearer <api token>`).
//! Create the token under System → Administrators → Create New → REST API Admin.

use super::{Driver, base_url, enc, http_client, j, method, raw_request, unsupported};
use crate::config::DeviceConfig;
use crate::model::{Action, ActionResult, Client, FirewallRule, Interface, ManagedDevice, Neighbor, Snapshot};
use anyhow::{Result, bail};
use async_trait::async_trait;
use serde_json::{Value, json};

pub struct FortiGate {
    http: reqwest::Client,
    base: String,
    token: Option<String>,
}

impl FortiGate {
    pub fn new(cfg: &DeviceConfig) -> Result<Self> {
        Ok(FortiGate {
            http: http_client(cfg, false)?,
            base: base_url(cfg, 443),
            token: cfg.api_token.as_ref().map(|s| s.resolve()).transpose()?,
        })
    }

    fn req(&self, m: reqwest::Method, path: &str) -> Result<reqwest::RequestBuilder> {
        let Some(t) = &self.token else { return unsupported() };
        // The slash matters: "https://fw" + ".evil.com/" would send the token elsewhere.
        Ok(self.http.request(m, format!("{}/{}", self.base, path.trim_start_matches('/'))).bearer_auth(t))
    }

    async fn get(&self, path: &str) -> Result<Value> {
        let r = self.req(reqwest::Method::GET, path)?.send().await?;
        let status = r.status();
        if !status.is_success() {
            bail!("GET {path}: HTTP {status}");
        }
        Ok(r.json().await?)
    }

    async fn write(&self, m: reqwest::Method, path: &str, body: Value) -> Result<ActionResult> {
        let r = self.req(m, path)?.json(&body).send().await?;
        let status = r.status();
        let v: Value = r.json().await.unwrap_or(Value::Null);
        let ok = status.is_success() && v.get("status").and_then(|s| s.as_str()).unwrap_or("success") == "success";
        if !ok {
            bail!("FortiOS rejected {path}: HTTP {status} {v}");
        }
        Ok(ActionResult::ok(format!("{path}: {}", v.get("status").and_then(|s| s.as_str()).unwrap_or("ok"))))
    }
}

#[async_trait]
impl Driver for FortiGate {
    fn features(&self) -> Vec<&'static str> {
        if self.token.is_some() { vec!["fortios-api", "firewall-policies", "fortiap"] } else { vec![] }
    }

    async fn collect(&self) -> Result<Snapshot> {
        if self.token.is_none() {
            return Ok(Snapshot::default());
        }
        let status = self.get("/api/v2/monitor/system/status").await?;
        let mut snap = Snapshot { sources: vec!["fortios-api".into()], ..Default::default() };
        let r = status.get("results").cloned().unwrap_or_default();
        snap.facts.vendor = Some("Fortinet".into());
        snap.facts.hostname = j::s(&r, "hostname");
        snap.facts.model = j::s(&r, "model_name")
            .map(|m| format!("{m} {}", j::s(&r, "model_number").unwrap_or_default()).trim().to_string());
        snap.facts.serial = j::s(&status, "serial");
        snap.facts.os_version = j::s(&status, "version").map(|v| match j::s(&status, "build") {
            Some(b) => format!("{v} build {b}"),
            None => v,
        });

        if let Ok(u) = self.get("/api/v2/monitor/system/resource/usage?resource=cpu,mem&interval=1-min").await {
            let cur = |k: &str| u.pointer(&format!("/results/{k}/0/current")).and_then(|v| v.as_f64());
            snap.facts.cpu_pct = cur("cpu");
            snap.facts.mem_pct = cur("mem");
        }

        // Live interface state and counters.
        let live = self.get("/api/v2/monitor/system/interface?include_vlan=true").await.unwrap_or_default();
        // Configured admin status and descriptions.
        let conf = self.get("/api/v2/cmdb/system/interface").await.unwrap_or_default();
        let conf_list = conf.get("results").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        if let Some(map) = live.get("results").and_then(|v| v.as_object()) {
            for (name, i) in map {
                let c = conf_list.iter().find(|c| j::s(c, "name").as_deref() == Some(name));
                snap.interfaces.push(Interface {
                    name: name.clone(),
                    description: c.and_then(|c| j::s(c, "description")).or_else(|| j::s(i, "alias")),
                    admin_up: c.and_then(|c| j::s(c, "status")).map(|s| s == "up"),
                    oper_up: j::b(i, "link"),
                    speed_mbps: j::u(i, "speed"),
                    mac: j::s(i, "mac"),
                    ip: match (j::s(i, "ip"), j::u(i, "mask")) {
                        (Some(ip), Some(m)) if ip != "0.0.0.0" => Some(format!("{ip}/{m}")),
                        _ => None,
                    },
                    vlan: c.and_then(|c| j::u(c, "vlanid")).filter(|v| *v > 0).map(|v| v as u16),
                    in_octets: j::u(i, "rx_bytes"),
                    out_octets: j::u(i, "tx_bytes"),
                    in_errors: j::u(i, "rx_errors"),
                    out_errors: j::u(i, "tx_errors"),
                    ..Default::default()
                });
            }
        }

        if let Ok(p) = self.get("/api/v2/cmdb/firewall/policy").await {
            let hits = self.get("/api/v2/monitor/firewall/policy").await.unwrap_or_default();
            let hit_list = hits.get("results").and_then(|v| v.as_array()).cloned().unwrap_or_default();
            let names = |v: &Value, k: &str| {
                v.get(k).and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| j::s(x, "name")).collect::<Vec<_>>().join(", "))
            };
            for r in p.get("results").and_then(|v| v.as_array()).into_iter().flatten() {
                let id = j::s(r, "policyid").unwrap_or_default();
                snap.firewall_rules.push(FirewallRule {
                    hits: hit_list.iter().find(|h| j::s(h, "policyid").as_deref() == Some(&id)).and_then(|h| j::u(h, "hit_count")),
                    id,
                    name: j::s(r, "name"),
                    enabled: j::s(r, "status").map(|s| s == "enable"),
                    action: j::s(r, "action"),
                    source: names(r, "srcaddr"),
                    destination: names(r, "dstaddr"),
                    service: names(r, "service"),
                    interfaces: Some(format!(
                        "{} → {}",
                        names(r, "srcintf").unwrap_or_default(),
                        names(r, "dstintf").unwrap_or_default()
                    )),
                });
            }
        }

        if let Ok(l) = self.get("/api/v2/monitor/network/lldp/neighbors").await {
            for n in l.get("results").and_then(|v| v.as_array()).into_iter().flatten() {
                snap.neighbors.push(Neighbor {
                    local_port: j::s(n, "port").unwrap_or_default(),
                    remote_name: j::s(n, "system_name").or_else(|| j::s(n, "chassis_id")).unwrap_or_default(),
                    remote_port: j::s(n, "port_id").or_else(|| j::s(n, "port_description")),
                    remote_ip: n.pointer("/addresses/0/address").and_then(|v| v.as_str()).map(String::from),
                    protocol: "lldp".into(),
                });
            }
        }

        // FortiAPs managed by this FortiGate, and their wireless clients.
        if let Ok(aps) = self.get("/api/v2/monitor/wifi/managed_ap").await {
            for a in aps.get("results").and_then(|v| v.as_array()).into_iter().flatten() {
                snap.managed.push(ManagedDevice {
                    name: j::s(a, "name").or_else(|| j::s(a, "wtp_id")).unwrap_or_default(),
                    ip: j::s(a, "connecting_from"),
                    kind: Some("ap".into()),
                    model: j::s(a, "os_version").and_then(|v| v.split('-').next().map(String::from)),
                    firmware: j::s(a, "os_version"),
                    online: j::s(a, "status").map(|s| s == "connected"),
                    clients: j::u(a, "clients").map(|c| c as u32),
                    ..Default::default()
                });
            }
        }
        if let Ok(cl) = self.get("/api/v2/monitor/wifi/client").await {
            for c in cl.get("results").and_then(|v| v.as_array()).into_iter().flatten() {
                snap.clients.push(Client {
                    mac: j::s(c, "mac").unwrap_or_default(),
                    name: j::s(c, "hostname"),
                    ip: j::s(c, "ip"),
                    ssid: j::s(c, "ssid"),
                    ap: j::s(c, "wtp_name"),
                    signal: j::f(c, "signal").map(|s| s as i32),
                    channel: j::s(c, "channel"),
                    wireless: Some(true),
                });
            }
        }
        Ok(snap)
    }

    async fn execute(&self, action: &Action) -> Result<ActionResult> {
        use reqwest::Method;
        if self.token.is_none() {
            return unsupported();
        }
        match action {
            Action::SetInterfaceAdmin { interface, up } => {
                self.write(
                    Method::PUT,
                    &format!("/api/v2/cmdb/system/interface/{}", enc(interface)),
                    json!({ "status": if *up { "up" } else { "down" } }),
                )
                .await
            }
            Action::SetInterfaceDescription { interface, description } => {
                self.write(
                    Method::PUT,
                    &format!("/api/v2/cmdb/system/interface/{}", enc(interface)),
                    json!({ "description": description }),
                )
                .await
            }
            Action::SetFirewallRuleEnabled { id, enabled } => {
                self.write(
                    Method::PUT,
                    &format!("/api/v2/cmdb/firewall/policy/{}", enc(id)),
                    json!({ "status": if *enabled { "enable" } else { "disable" } }),
                )
                .await
            }
            Action::BackupConfig => {
                let r = self.req(Method::GET, "/api/v2/monitor/system/config/backup?scope=global")?.send().await?;
                if !r.status().is_success() {
                    bail!("config backup: HTTP {}", r.status());
                }
                let text = r.text().await?;
                Ok(ActionResult::config(crate::ssh::Dialect::FortiOs.clean_config(&text)))
            }
            Action::Reboot { target: None } => {
                self.write(Method::POST, "/api/v2/monitor/system/os/reboot", json!({ "event_log_message": "netctl reboot" })).await
            }
            Action::Reboot { target: Some(ap) } => {
                self.write(Method::POST, "/api/v2/monitor/wifi/managed_ap/restart", json!({ "wtpname": ap })).await
            }
            Action::ApiRequest { method: m, path, body } => raw_request(self.req(method(m)?, path)?, body).await,
            _ => unsupported(),
        }
    }
}
