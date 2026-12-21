//! Proxmox VE via its REST API on port 8006, with an API token
//! (Datacenter → Permissions → API Tokens; the PVEAuditor role is enough to monitor,
//! VM.PowerMgmt and Sys.PowerMgmt are needed for power actions).
//!
//! The token goes in `api_token` as `user@realm!tokenid=secret`.

use super::{Driver, base_url, http_client, j, method, raw_request, unsupported};
use crate::config::DeviceConfig;
use crate::model::{Action, ActionResult, Guest, Interface, Processor, Snapshot, Usage};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde_json::{Value, json};

pub struct Proxmox {
    http: reqwest::Client,
    base: String,
    token: Option<String>,
}

impl Proxmox {
    pub fn new(cfg: &DeviceConfig) -> Result<Self> {
        let token = match &cfg.api_token {
            Some(t) => {
                let t = t.resolve()?.trim().trim_start_matches("PVEAPIToken=").to_string();
                if !t.contains('!') || !t.contains('=') {
                    bail!("the Proxmox API token must look like user@realm!tokenid=secret");
                }
                Some(t)
            }
            None => None,
        };
        Ok(Proxmox { http: http_client(cfg, false)?, base: base_url(cfg, 8006), token })
    }

    fn req(&self, m: reqwest::Method, path: &str) -> Result<reqwest::RequestBuilder> {
        let Some(t) = &self.token else { return unsupported() };
        let path = path.trim_start_matches('/').trim_start_matches("api2/json/");
        Ok(self.http.request(m, format!("{}/api2/json/{path}", self.base)).header("Authorization", format!("PVEAPIToken={t}")))
    }

    /// GET and unwrap Proxmox's `{"data": ...}` envelope.
    async fn get(&self, path: &str) -> Result<Value> {
        let r = self.req(reqwest::Method::GET, path)?.send().await?;
        let st = r.status();
        if !st.is_success() {
            let hint = if st == reqwest::StatusCode::UNAUTHORIZED { " (check the API token)" } else if st == reqwest::StatusCode::FORBIDDEN { " (the token lacks permission; give it the PVEAuditor role on /)" } else { "" };
            bail!("GET {path}: HTTP {st}{hint}");
        }
        let v: Value = r.json().await?;
        Ok(v.get("data").cloned().unwrap_or(Value::Null))
    }

    async fn post(&self, path: &str, form: &[(&str, &str)]) -> Result<Value> {
        let r = self.req(reqwest::Method::POST, path)?.json(&form.iter().map(|(k, v)| (k.to_string(), Value::String(v.to_string()))).collect::<serde_json::Map<_, _>>()).send().await?;
        let st = r.status();
        if !st.is_success() {
            let body = r.text().await.unwrap_or_default();
            bail!("POST {path}: HTTP {st} {}", body.chars().take(200).collect::<String>());
        }
        let v: Value = r.json().await.unwrap_or(Value::Null);
        Ok(v.get("data").cloned().unwrap_or(Value::Null))
    }

    async fn nodes(&self) -> Result<Vec<(String, bool)>> {
        let list = self.get("nodes").await?;
        Ok(list
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|n| Some((j::s(n, "node")?, j::s(n, "status").as_deref() == Some("online"))))
            .collect())
    }

    async fn guests(&self) -> Result<Vec<Guest>> {
        let res = self.get("cluster/resources?type=vm").await?;
        let mut v: Vec<Guest> = res.as_array().into_iter().flatten().filter_map(guest_from).collect();
        v.sort_by_key(|g| g.id);
        Ok(v)
    }
}

fn f(v: &Value, k: &str) -> Option<f64> {
    match v.get(k)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}
fn u(v: &Value, k: &str) -> Option<u64> {
    f(v, k).map(|x| x.max(0.0) as u64)
}

fn guest_from(r: &Value) -> Option<Guest> {
    let kind = j::s(r, "type")?;
    if kind != "qemu" && kind != "lxc" {
        return None;
    }
    Some(Guest {
        id: u(r, "vmid")? as u32,
        name: j::s(r, "name").unwrap_or_default(),
        kind: if kind == "qemu" { "VM".into() } else { "Container".into() },
        node: j::s(r, "node").unwrap_or_default(),
        status: j::s(r, "status").unwrap_or_else(|| "unknown".into()),
        cpu_pct: f(r, "cpu").map(|c| c * 100.0),
        cpus: f(r, "maxcpu"),
        mem_used: u(r, "mem"),
        mem_total: u(r, "maxmem"),
        disk_total: u(r, "maxdisk"),
        uptime_secs: u(r, "uptime"),
        net_in: u(r, "netin"),
        net_out: u(r, "netout"),
        template: r.get("template").is_some_and(|t| t == 1 || t == true),
        tags: j::s(r, "tags"),
    })
}

/// "pve-manager/8.2.4/faa83925c9641325" -> "8.2.4"
fn pve_version(s: &str) -> String {
    s.split('/').nth(1).unwrap_or(s).to_string()
}

#[async_trait]
impl Driver for Proxmox {
    fn features(&self) -> Vec<&'static str> {
        if self.token.is_some() { vec!["proxmox-api", "guests"] } else { vec![] }
    }

    async fn collect(&self) -> Result<Snapshot> {
        if self.token.is_none() {
            return Ok(Snapshot::default());
        }
        let mut snap = Snapshot { sources: vec!["proxmox-api".into()], ..Default::default() };
        snap.facts.vendor = Some("Proxmox".into());
        let nodes = self.nodes().await.context("listing nodes")?;
        let online: Vec<&String> = nodes.iter().filter(|n| n.1).map(|n| &n.0).collect();
        let multi = nodes.len() > 1;
        if multi {
            if let Ok(cs) = self.get("cluster/status").await {
                snap.facts.hostname = cs.as_array().into_iter().flatten().find(|x| j::s(x, "type").as_deref() == Some("cluster")).and_then(|x| j::s(x, "name"));
            }
            snap.facts.description = Some(format!("cluster of {} nodes ({} online)", nodes.len(), online.len()));
        }
        let (mut cpu_sum, mut cpu_n, mut mem_used, mut mem_total) = (0.0, 0.0, 0u64, 0u64);
        for node in &online {
            let label = |what: &str| if multi { format!("{what} ({node})") } else { what.to_string() };
            let st = match self.get(&format!("nodes/{node}/status")).await {
                Ok(s) => s,
                Err(e) => {
                    snap.warnings.push(format!("{node}: {e:#}"));
                    continue;
                }
            };
            if snap.facts.hostname.is_none() {
                snap.facts.hostname = Some(node.to_string());
            }
            snap.facts.os_version = snap.facts.os_version.take().or_else(|| j::s(&st, "pveversion").map(|v| pve_version(&v)));
            snap.facts.model = snap.facts.model.take().or_else(|| st.pointer("/cpuinfo/model").and_then(|v| v.as_str()).map(String::from));
            snap.facts.uptime_secs = snap.facts.uptime_secs.or_else(|| u(&st, "uptime"));
            let cpus = st.pointer("/cpuinfo/cpus").and_then(|v| v.as_f64()).unwrap_or(1.0);
            if let Some(c) = f(&st, "cpu") {
                snap.processors.push(Processor { name: label(&format!("CPU, {cpus} threads")), load_pct: c * 100.0 });
                cpu_sum += c * 100.0 * cpus;
                cpu_n += cpus;
            }
            if let Some(m) = st.get("memory") {
                if let (Some(used), Some(total)) = (u(m, "used"), u(m, "total")) {
                    snap.mempools.push(Usage { name: label("Memory"), used, total });
                    mem_used += used;
                    mem_total += total;
                }
            }
            if let Some(sw) = st.get("swap") {
                if let (Some(used), Some(total)) = (u(sw, "used"), u(sw, "total")) {
                    if total > 0 {
                        snap.mempools.push(Usage { name: label("Swap"), used, total });
                    }
                }
            }
            if let Some(rf) = st.get("rootfs") {
                if let (Some(used), Some(total)) = (u(rf, "used"), u(rf, "total")) {
                    snap.storage.push(Usage { name: label("Root filesystem"), used, total });
                }
            }
            if let Ok(stores) = self.get(&format!("nodes/{node}/storage")).await {
                for s in stores.as_array().into_iter().flatten() {
                    if s.get("active").is_some_and(|a| a == 0) || s.get("enabled").is_some_and(|a| a == 0) {
                        continue;
                    }
                    // Shared storage shows on every node; list it once.
                    let name = j::s(s, "storage").unwrap_or_default();
                    let shared = s.get("shared").is_some_and(|x| x == 1);
                    let label = if shared || !multi { name.clone() } else { format!("{name} ({node})") };
                    if let (Some(used), Some(total)) = (u(s, "used"), u(s, "total")) {
                        if total > 0 && !snap.storage.iter().any(|x| x.name == label) {
                            snap.storage.push(Usage { name: label, used, total });
                        }
                    }
                }
            }
            if let Ok(net) = self.get(&format!("nodes/{node}/network")).await {
                for i in net.as_array().into_iter().flatten() {
                    let Some(name) = j::s(i, "iface") else { continue };
                    let name = if multi { format!("{node}:{name}") } else { name };
                    let active = i.get("active").map(|a| a == 1 || a == true);
                    snap.interfaces.push(Interface {
                        description: j::s(i, "comments").map(|c| c.trim().to_string()).filter(|c| !c.is_empty()),
                        admin_up: i.get("autostart").map(|a| a == 1 || a == true).or(active),
                        oper_up: active,
                        ip: j::s(i, "cidr").or_else(|| j::s(i, "address")),
                        if_type: j::s(i, "type").map(|t| match t.as_str() {
                            "eth" => "ethernetCsmacd".into(),
                            "bridge" | "OVSBridge" => "bridge".into(),
                            "bond" | "OVSBond" => "ieee8023adLag".into(),
                            "vlan" | "OVSIntPort" => "l2vlan".into(),
                            other => other.to_string(),
                        }),
                        name,
                        ..Default::default()
                    });
                }
            }
        }
        for (n, up) in &nodes {
            if !up {
                snap.warnings.push(format!("cluster node {n} is offline"));
            }
        }
        if cpu_n > 0.0 {
            snap.facts.cpu_pct = Some(cpu_sum / cpu_n);
        }
        if mem_total > 0 {
            snap.facts.mem_pct = Some(mem_used as f64 * 100.0 / mem_total as f64);
        }
        match self.guests().await {
            Ok(g) => snap.guests = g,
            Err(e) => snap.warnings.push(format!("guests: {e:#}")),
        }
        Ok(snap)
    }

    async fn execute(&self, action: &Action) -> Result<ActionResult> {
        if self.token.is_none() {
            return unsupported();
        }
        match action {
            Action::GuestPower { id, op } => {
                let op = op.as_str();
                if !["start", "shutdown", "stop", "reboot", "suspend", "resume"].contains(&op) {
                    bail!("unknown power action {op:?}");
                }
                let g = self.guests().await?.into_iter().find(|g| g.id == *id).with_context(|| format!("no VM or container {id}"))?;
                let kind = if g.kind == "VM" { "qemu" } else { "lxc" };
                let task = self.post(&format!("nodes/{}/{kind}/{id}/status/{op}", g.node), &[]).await?;
                Ok(ActionResult::ok(format!("{op} {} {id} ({}) on {}: task {}", g.kind, g.name, g.node, task.as_str().unwrap_or("started"))))
            }
            Action::Reboot { target: None } => {
                let nodes = self.nodes().await?;
                if nodes.len() != 1 {
                    bail!("this is a cluster; reboot a node from its own device entry or with an API request");
                }
                let r = self.post(&format!("nodes/{}/status", nodes[0].0), &[("command", "reboot")]).await?;
                Ok(ActionResult::ok(format!("reboot requested: {r}")))
            }
            Action::BackupConfig => {
                // Cluster, storage, network and every guest's definition, as one JSON document.
                let mut doc = serde_json::Map::new();
                doc.insert("version".into(), self.get("version").await.unwrap_or_default());
                doc.insert("storage".into(), self.get("storage").await.unwrap_or_default());
                doc.insert("cluster_options".into(), self.get("cluster/options").await.unwrap_or_default());
                let mut nodes = serde_json::Map::new();
                for (node, up) in self.nodes().await? {
                    if !up {
                        continue;
                    }
                    let mut n = serde_json::Map::new();
                    n.insert("network".into(), self.get(&format!("nodes/{node}/network")).await.unwrap_or_default());
                    n.insert("dns".into(), self.get(&format!("nodes/{node}/dns")).await.unwrap_or_default());
                    n.insert("hosts".into(), self.get(&format!("nodes/{node}/hosts")).await.unwrap_or_default());
                    nodes.insert(node, Value::Object(n));
                }
                doc.insert("nodes".into(), Value::Object(nodes));
                let mut guests = serde_json::Map::new();
                for g in self.guests().await? {
                    let kind = if g.kind == "VM" { "qemu" } else { "lxc" };
                    let cfg = self.get(&format!("nodes/{}/{kind}/{}/config", g.node, g.id)).await.unwrap_or_default();
                    guests.insert(g.id.to_string(), json!({"name": g.name, "type": kind, "node": g.node, "config": cfg}));
                }
                doc.insert("guests".into(), Value::Object(guests));
                Ok(ActionResult::config(serde_json::to_string_pretty(&Value::Object(doc))? + "\n"))
            }
            Action::ApiRequest { method: m, path, body } => raw_request(self.req(method(m)?, path)?, body).await,
            _ => unsupported(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_guest() {
        let r = json!({"id":"qemu/101","type":"qemu","vmid":101,"name":"web01","node":"pve1","status":"running","cpu":0.0525,"maxcpu":4,"mem":2147483648u64,"maxmem":4294967296u64,"maxdisk":34359738368u64,"uptime":3600,"netin":1000,"netout":2000,"template":0});
        let g = guest_from(&r).unwrap();
        assert_eq!((g.id, g.kind.as_str(), g.node.as_str(), g.status.as_str()), (101, "VM", "pve1", "running"));
        assert!((g.cpu_pct.unwrap() - 5.25).abs() < 1e-9);
        assert!(!g.template);
        assert!(guest_from(&json!({"type":"storage","storage":"local"})).is_none());
        assert_eq!(pve_version("pve-manager/8.2.4/faa83925c9641325"), "8.2.4");
    }
}
