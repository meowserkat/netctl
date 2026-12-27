//! Proxmox VE, through the REST API on port 8006 with an API token, or over SSH.
//!
//! API: Datacenter → Permissions → API Tokens. The PVEAuditor role is enough to monitor;
//! VM.PowerMgmt and Sys.PowerMgmt are needed for power actions. The token goes in
//! `api_token` as `user@realm!tokenid=secret`.
//!
//! SSH: as root (or a user with passwordless `sudo pvesh`), netctl runs `pvesh` for the
//! same data the API gives. Any other user still gets CPU, memory, disk and interface
//! traffic from /proc; only the VM list needs pvesh. Interface traffic always comes from
//! /proc/net/dev when SSH is set up, because the API has no interface counters.

use super::{CliOps, Driver, base_url, http_client, j, method, raw_request, unsupported};
use crate::config::DeviceConfig;
use crate::model::{Action, ActionResult, Guest, Interface, Processor, Snapshot, Usage};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::collections::HashMap;

pub struct Proxmox {
    http: reqwest::Client,
    base: String,
    token: Option<String>,
    cli: Option<CliOps>,
}

/// One node's data in the API's JSON shapes (`/nodes/{n}/status`, `/storage`, `/network`).
struct NodeData {
    name: String,
    status: Value,
    storage: Value,
    network: Value,
}

impl Proxmox {
    pub fn new(cfg: &DeviceConfig, cli: Option<CliOps>) -> Result<Self> {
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
        Ok(Proxmox { http: http_client(cfg, false)?, base: base_url(cfg, 8006), token, cli })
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
            let hint = if st == reqwest::StatusCode::UNAUTHORIZED {
                " (check the API token)"
            } else if st == reqwest::StatusCode::FORBIDDEN {
                " (the token lacks permission: give the PVEAuditor role on / to the token itself, not only its user, when Privilege Separation is on)"
            } else {
                ""
            };
            bail!("GET {path}: HTTP {st}{hint}");
        }
        let v: Value = r.json().await?;
        Ok(v.get("data").cloned().unwrap_or(Value::Null))
    }

    async fn post(&self, path: &str, form: &[(&str, &str)]) -> Result<Value> {
        let body: serde_json::Map<String, Value> = form.iter().map(|(k, v)| (k.to_string(), Value::String(v.to_string()))).collect();
        let r = self.req(reqwest::Method::POST, path)?.json(&body).send().await?;
        let st = r.status();
        if !st.is_success() {
            let body = r.text().await.unwrap_or_default();
            bail!("POST {path}: HTTP {st} {}", body.chars().take(200).collect::<String>());
        }
        let v: Value = r.json().await.unwrap_or(Value::Null);
        Ok(v.get("data").cloned().unwrap_or(Value::Null))
    }

    async fn nodes(&self) -> Result<Vec<(String, bool)>> {
        Ok(node_list(&self.get("nodes").await?))
    }

    async fn guests(&self) -> Result<Vec<Guest>> {
        Ok(guest_list(&self.get("cluster/resources?type=vm").await?))
    }

    async fn collect_api(&self) -> Result<Snapshot> {
        let mut snap = Snapshot { sources: vec!["proxmox-api".into()], ..Default::default() };
        let nodes = self.nodes().await.context("listing nodes")?;
        let cluster = if nodes.len() > 1 { self.get("cluster/status").await.ok().and_then(|c| cluster_name(&c)) } else { None };
        let mut data = Vec::new();
        for (node, up) in &nodes {
            if !up {
                continue;
            }
            match self.get(&format!("nodes/{node}/status")).await {
                Ok(status) => data.push(NodeData {
                    name: node.clone(),
                    status,
                    storage: self.get(&format!("nodes/{node}/storage")).await.unwrap_or_default(),
                    network: self.get(&format!("nodes/{node}/network")).await.unwrap_or_default(),
                }),
                Err(e) => snap.warnings.push(format!("{node}: {e:#}")),
            }
        }
        build(&mut snap, &nodes, data, cluster);
        match self.guests().await {
            Ok(g) => snap.guests = g,
            Err(e) => snap.warnings.push(format!("guests: {e:#}")),
        }
        Ok(snap)
    }

    /// Everything in one SSH exec: pvesh output (as root or via sudo) plus /proc and /sys.
    async fn collect_ssh(&self, cli: &CliOps, with_pvesh: bool) -> Result<(Snapshot, Sections)> {
        let script = if with_pvesh { format!("{PVESH_FN}\n{PVESH_SCRIPT}\n{PROC_SCRIPT}") } else { PROC_SCRIPT.to_string() };
        let out = cli.target.exec(&script).await.context("SSH")?;
        let sec = sections(&out);
        let mut snap = Snapshot { sources: vec!["ssh".into()], ..Default::default() };
        if !with_pvesh {
            return Ok((snap, sec));
        }
        let host = sec.get("host").map(|s| s.trim().to_string()).unwrap_or_default();
        let js = |k: &str| sec.get(k).and_then(|s| serde_json::from_str::<Value>(s.trim()).ok());
        let mut nodes = js("nodes").map(|v| node_list(&v)).unwrap_or_default();
        if nodes.is_empty() {
            nodes = vec![(host.clone(), true)];
        }
        // pvesh answers for the node we're logged in to; others in a cluster need the API.
        let local = match nodes.as_slice() {
            [only] => only.0.clone(),
            _ => nodes.iter().find(|n| n.0 == host).map(|n| n.0.clone()).unwrap_or_else(|| host.clone()),
        };
        let data = vec![NodeData {
            name: local.clone(),
            status: js("status").unwrap_or_else(|| proc_status(&sec)),
            storage: js("storage").unwrap_or_default(),
            network: js("network").unwrap_or_else(|| proc_network(&sec)),
        }];
        let cluster = if nodes.len() > 1 { js("cluster").and_then(|c| cluster_name(&c)) } else { None };
        let shown: Vec<(String, bool)> = if nodes.len() > 1 { nodes.clone() } else { vec![(local, true)] };
        build(&mut snap, &shown, data, cluster);
        if snap.facts.os_version.is_none() {
            snap.facts.os_version = sec.get("version").and_then(|v| v.split_whitespace().next()).map(pve_version);
        }
        match js("resources") {
            Some(r) => snap.guests = guest_list(&r),
            None => snap.warnings.push(
                "proxmox: VMs and containers need pvesh, which runs as root. Log in as root, allow \"sudo -n pvesh\" for this user, or add an API token"
                    .into(),
            ),
        }
        Ok((snap, sec))
    }

    async fn pvesh(&self, cli: &CliOps, args: &str) -> Result<String> {
        cli.target.exec(&format!("{PVESH_FN}\nP {args}")).await
    }

    /// Run a pvesh command that changes something: exactly once, with its error message.
    async fn pvesh_do(&self, cli: &CliOps, args: &str) -> Result<String> {
        cli.target.exec(&format!(r#"if [ "$(id -u)" = 0 ]; then pvesh {args} --output-format json; else sudo -n pvesh {args} --output-format json; fi"#)).await
    }
}

/// Run pvesh directly (root) or through passwordless sudo.
const PVESH_FN: &str = r#"P() { pvesh "$@" --output-format json 2>/dev/null || sudo -n pvesh "$@" --output-format json 2>/dev/null; }"#;
const PVESH_SCRIPT: &str = r#"echo @@host; hostname
echo @@nodes; P get /nodes
echo @@cluster; P get /cluster/status
echo @@status; P get /nodes/localhost/status
echo @@storage; P get /nodes/localhost/storage
echo @@network; P get /nodes/localhost/network
echo @@resources; P get /cluster/resources --type vm
echo @@version; pveversion 2>/dev/null"#;
const PROC_SCRIPT: &str = r#"echo @@stat; head -1 /proc/stat; sleep 1; head -1 /proc/stat
echo @@cpus; nproc 2>/dev/null
echo @@cpumodel; grep -m1 'model name' /proc/cpuinfo 2>/dev/null
echo @@meminfo; cat /proc/meminfo
echo @@uptime; cat /proc/uptime
echo @@df; df -kP / 2>/dev/null
echo @@netdev; cat /proc/net/dev
echo @@links; for d in /sys/class/net/*; do echo "$(basename "$d") $(cat "$d/operstate" 2>/dev/null) $(cat "$d/speed" 2>/dev/null) $(cat "$d/address" 2>/dev/null)"; done
echo @@addrs; ip -o -4 addr show 2>/dev/null
echo @@end; true"#;

type Sections = HashMap<String, String>;

fn sections(out: &str) -> Sections {
    let mut m = Sections::new();
    let mut cur: Option<String> = None;
    for line in out.lines() {
        if let Some(name) = line.strip_prefix("@@") {
            cur = Some(name.trim().to_string());
            m.entry(name.trim().to_string()).or_default();
        } else if let Some(c) = &cur {
            let e = m.entry(c.clone()).or_default();
            e.push_str(line);
            e.push('\n');
        }
    }
    m
}

fn node_list(v: &Value) -> Vec<(String, bool)> {
    v.as_array().into_iter().flatten().filter_map(|n| Some((j::s(n, "node")?, j::s(n, "status").as_deref() == Some("online")))).collect()
}

fn cluster_name(v: &Value) -> Option<String> {
    v.as_array().into_iter().flatten().find(|x| j::s(x, "type").as_deref() == Some("cluster")).and_then(|x| j::s(x, "name"))
}

fn guest_list(v: &Value) -> Vec<Guest> {
    let mut g: Vec<Guest> = v.as_array().into_iter().flatten().filter_map(guest_from).collect();
    g.sort_by_key(|g| g.id);
    g
}

/// Fill a snapshot from node data in the API's shapes.
fn build(snap: &mut Snapshot, nodes: &[(String, bool)], data: Vec<NodeData>, cluster: Option<String>) {
    snap.facts.vendor = Some("Proxmox".into());
    let multi = nodes.len() > 1;
    if multi {
        snap.facts.hostname = cluster;
        let online = nodes.iter().filter(|n| n.1).count();
        snap.facts.description = Some(format!("cluster of {} nodes ({online} online)", nodes.len()));
    }
    for (n, up) in nodes {
        if !up {
            snap.warnings.push(format!("cluster node {n} is offline"));
        }
    }
    let (mut cpu_sum, mut cpu_n, mut mem_used, mut mem_total) = (0.0, 0.0, 0u64, 0u64);
    for nd in data {
        let node = nd.name.as_str();
        let label = |what: &str| if multi { format!("{what} ({node})") } else { what.to_string() };
        let st = &nd.status;
        if snap.facts.hostname.is_none() && !node.is_empty() {
            snap.facts.hostname = Some(node.to_string());
        }
        if snap.facts.os_version.is_none() {
            snap.facts.os_version = j::s(st, "pveversion").map(|v| pve_version(&v));
        }
        if snap.facts.model.is_none() {
            snap.facts.model = st.pointer("/cpuinfo/model").and_then(|v| v.as_str()).map(String::from);
        }
        snap.facts.uptime_secs = snap.facts.uptime_secs.or_else(|| u(st, "uptime"));
        let cpus = st.pointer("/cpuinfo/cpus").and_then(|v| v.as_f64()).unwrap_or(1.0);
        if let Some(c) = f(st, "cpu") {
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
        for s in nd.storage.as_array().into_iter().flatten() {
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
        for i in nd.network.as_array().into_iter().flatten() {
            let Some(name) = j::s(i, "iface") else { continue };
            let name = if multi { format!("{node}:{name}") } else { name };
            let active = i.get("active").map(|a| a == 1 || a == true);
            snap.interfaces.push(Interface {
                description: j::s(i, "comments").map(|c| c.trim().to_string()).filter(|c| !c.is_empty()),
                admin_up: i.get("autostart").map(|a| a == 1 || a == true).or(active),
                oper_up: active,
                ip: j::s(i, "cidr").or_else(|| j::s(i, "address")),
                mac: j::s(i, "mac"),
                speed_mbps: u(i, "speed").filter(|s| *s > 0),
                if_type: j::s(i, "type").map(|t| match t.as_str() {
                    "eth" => "ethernet".into(),
                    "bridge" | "OVSBridge" => "bridge".into(),
                    "bond" | "OVSBond" => "lag".into(),
                    "vlan" | "OVSIntPort" => "l2vlan".into(),
                    other => other.to_string(),
                }),
                name,
                ..Default::default()
            });
        }
    }
    if cpu_n > 0.0 {
        snap.facts.cpu_pct = Some(cpu_sum / cpu_n);
    }
    if mem_total > 0 {
        snap.facts.mem_pct = Some(mem_used as f64 * 100.0 / mem_total as f64);
    }
}

/// Node status in the API's shape, from /proc (for users who can't run pvesh).
fn proc_status(sec: &Sections) -> Value {
    let mut st = serde_json::Map::new();
    if let Some(c) = sec.get("stat").and_then(|s| cpu_busy(s)) {
        st.insert("cpu".into(), json!(c));
    }
    let cpus: f64 = sec.get("cpus").and_then(|s| s.trim().parse().ok()).unwrap_or(1.0);
    let model = sec.get("cpumodel").and_then(|s| s.split_once(':')).map(|(_, m)| m.trim().to_string());
    st.insert("cpuinfo".into(), json!({"cpus": cpus, "model": model}));
    if let Some(m) = sec.get("meminfo") {
        let kb = |k: &str| {
            m.lines()
                .find(|l| l.starts_with(&format!("{k}:")))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse::<u64>().ok())
                .map(|v| v * 1024)
        };
        if let (Some(t), Some(a)) = (kb("MemTotal"), kb("MemAvailable")) {
            st.insert("memory".into(), json!({"total": t, "used": t.saturating_sub(a)}));
        }
        if let (Some(t), Some(fr)) = (kb("SwapTotal"), kb("SwapFree")) {
            st.insert("swap".into(), json!({"total": t, "used": t.saturating_sub(fr)}));
        }
    }
    if let Some(up) = sec.get("uptime").and_then(|s| s.split_whitespace().next()).and_then(|v| v.parse::<f64>().ok()) {
        st.insert("uptime".into(), json!(up as u64));
    }
    if let Some((used, total)) = df_root(sec) {
        st.insert("rootfs".into(), json!({"used": used, "total": total}));
    }
    Value::Object(st)
}

/// CPU busy fraction from two /proc/stat "cpu" lines taken a second apart.
fn cpu_busy(s: &str) -> Option<f64> {
    let rows: Vec<Vec<u64>> = s.lines().filter(|l| l.starts_with("cpu ")).map(|l| l.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect()).collect();
    let [a, b] = rows.as_slice() else { return None };
    let tot = |v: &Vec<u64>| v.iter().take(8).sum::<u64>();
    let idle = |v: &Vec<u64>| v.get(3).copied().unwrap_or(0) + v.get(4).copied().unwrap_or(0);
    let dt = tot(b).checked_sub(tot(a))?;
    if dt == 0 {
        return None;
    }
    let di = idle(b).saturating_sub(idle(a));
    Some(dt.saturating_sub(di) as f64 / dt as f64)
}

fn df_root(sec: &Sections) -> Option<(u64, u64)> {
    let line = sec.get("df")?.lines().nth(1)?.to_string();
    let f: Vec<&str> = line.split_whitespace().collect();
    Some((f.get(2)?.parse::<u64>().ok()? * 1024, f.get(1)?.parse::<u64>().ok()? * 1024))
}

/// Interfaces worth showing: physical NICs, bonds, bridges and VLANs, not each guest's
/// tap/veth/firewall plumbing.
fn host_iface(name: &str) -> bool {
    !(name == "lo" || ["tap", "veth", "fwbr", "fwpr", "fwln", "docker", "virbr"].iter().any(|p| name.starts_with(p)))
}

/// Link state, speed and MAC per interface from /sys/class/net.
fn links(sec: &Sections) -> Vec<(String, bool, Option<u64>, Option<String>)> {
    sec.get("links")
        .map(|s| {
            s.lines()
                .filter_map(|l| {
                    let f: Vec<&str> = l.split_whitespace().collect();
                    let speed = f.get(2).and_then(|x| x.parse::<i64>().ok()).filter(|x| *x > 0).map(|x| x as u64);
                    // speed is empty for bridges, which shifts the MAC into the third field
                    let mac = f.iter().skip(2).find(|x| x.contains(':')).map(|x| x.to_string());
                    Some((f.first()?.to_string(), f.get(1) == Some(&"up"), speed, mac))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Interface list in the API's `/network` shape, from /sys and `ip addr`.
fn proc_network(sec: &Sections) -> Value {
    let addrs = addr_map(sec);
    let list: Vec<Value> = links(sec)
        .into_iter()
        .filter(|l| host_iface(&l.0))
        .map(|(name, up, _, _)| {
            let ty = if name.starts_with("vmbr") { "bridge" } else if name.starts_with("bond") { "bond" } else if name.contains('.') { "vlan" } else { "eth" };
            json!({"iface": name, "type": ty, "active": if up { 1 } else { 0 }, "cidr": addrs.get(&name)})
        })
        .collect();
    Value::Array(list)
}

fn addr_map(sec: &Sections) -> HashMap<String, String> {
    // "3: vmbr0    inet 172.30.0.20/24 brd ... scope global vmbr0"
    sec.get("addrs")
        .map(|s| {
            s.lines()
                .filter_map(|l| {
                    let f: Vec<&str> = l.split_whitespace().collect();
                    let i = f.iter().position(|x| *x == "inet")?;
                    Some((f.get(1)?.trim_end_matches(':').to_string(), f.get(i + 1)?.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Byte, packet and error counters per interface from /proc/net/dev.
fn netdev(sec: &Sections) -> HashMap<String, [u64; 6]> {
    let mut m = HashMap::new();
    for l in sec.get("netdev").map(|s| s.as_str()).unwrap_or("").lines() {
        let Some((name, rest)) = l.split_once(':') else { continue };
        let v: Vec<u64> = rest.split_whitespace().filter_map(|x| x.parse().ok()).collect();
        if v.len() >= 11 {
            m.insert(name.trim().to_string(), [v[0], v[1], v[2], v[8], v[9], v[10]]);
        }
    }
    m
}

/// Put /proc/net/dev counters (and link state from /sys) on the node's interfaces.
fn apply_counters(snap: &mut Snapshot, sec: &Sections) {
    if snap.interfaces.is_empty() {
        let mut tmp = Snapshot::default();
        build(&mut tmp, &[], vec![NodeData { name: String::new(), status: Value::Null, storage: Value::Null, network: proc_network(sec) }], None);
        snap.interfaces = tmp.interfaces;
    }
    let counters = netdev(sec);
    let links: HashMap<String, (bool, Option<u64>, Option<String>)> = links(sec).into_iter().map(|(n, up, sp, mac)| (n, (up, sp, mac))).collect();
    for i in &mut snap.interfaces {
        let key = i.name.rsplit(':').next().unwrap_or(&i.name).to_string();
        if let Some(c) = counters.get(&key) {
            i.in_octets = Some(c[0]);
            i.in_pkts = Some(c[1]);
            i.in_errors = Some(c[2]);
            i.out_octets = Some(c[3]);
            i.out_pkts = Some(c[4]);
            i.out_errors = Some(c[5]);
        }
        if let Some((up, speed, mac)) = links.get(&key) {
            i.oper_up = Some(*up);
            i.speed_mbps = i.speed_mbps.or(*speed);
            i.mac = i.mac.take().or_else(|| mac.clone());
        }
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

const GUEST_OPS: [&str; 6] = ["start", "shutdown", "stop", "reboot", "suspend", "resume"];

/// Host and cluster configuration files, each under a "==> path <==" header.
const SSH_BACKUP: &str = r#"for f in /etc/pve/datacenter.cfg /etc/pve/storage.cfg /etc/pve/corosync.conf /etc/pve/firewall/cluster.fw /etc/network/interfaces /etc/hosts /etc/pve/nodes/*/qemu-server/*.conf /etc/pve/nodes/*/lxc/*.conf; do [ -r "$f" ] && { echo "==> $f <=="; cat "$f"; echo; }; done; true"#;

#[async_trait]
impl Driver for Proxmox {
    fn features(&self) -> Vec<&'static str> {
        match (&self.token, &self.cli) {
            (Some(_), _) => vec!["proxmox-api", "guests"],
            (None, Some(_)) => vec!["proxmox-ssh", "guests"],
            _ => vec![],
        }
    }

    async fn collect(&self) -> Result<Snapshot> {
        match (&self.token, &self.cli) {
            (Some(_), None) => self.collect_api().await,
            (Some(_), Some(cli)) => {
                let api = self.collect_api().await;
                // What the API couldn't give (no permission, unreachable) comes over SSH.
                let api_ok = api.as_ref().is_ok_and(|s| !s.processors.is_empty());
                let guests_ok = api.as_ref().is_ok_and(|s| !s.warnings.iter().any(|w| w.starts_with("guests:")));
                if api_ok && guests_ok {
                    // The API has no interface counters; read them over SSH.
                    let mut snap = api?;
                    match self.collect_ssh(cli, false).await {
                        Ok((_, sec)) => {
                            apply_counters(&mut snap, &sec);
                            snap.sources.push("ssh".into());
                        }
                        Err(e) => snap.warnings.push(format!("ssh (interface traffic): {e:#}")),
                    }
                    return Ok(snap);
                }
                let (mut ssh, sec) = match self.collect_ssh(cli, true).await {
                    Ok(x) => x,
                    // SSH failed too: report the API result (or both errors).
                    Err(e) => {
                        return match api {
                            Ok(mut s) => {
                                s.warnings.push(format!("ssh fallback: {e:#}"));
                                Ok(s)
                            }
                            Err(a) => bail!("API: {a:#}; SSH: {e:#}"),
                        };
                    }
                };
                apply_counters(&mut ssh, &sec);
                let mut snap = match api {
                    Ok(mut a) if api_ok => {
                        // Host data from the API, guests from SSH.
                        a.warnings.retain(|w| !w.starts_with("guests:") || ssh.guests.is_empty());
                        if !ssh.guests.is_empty() {
                            a.guests = std::mem::take(&mut ssh.guests);
                        }
                        apply_counters(&mut a, &sec);
                        a.sources.push("ssh".into());
                        a.warnings.extend(ssh.warnings);
                        a
                    }
                    Ok(a) => {
                        ssh.warnings.extend(a.warnings.into_iter().map(|w| format!("proxmox api: {w}")));
                        ssh
                    }
                    Err(e) => {
                        ssh.warnings.push(format!("proxmox api: {e:#}; using SSH instead"));
                        ssh
                    }
                };
                snap.warnings.dedup();
                Ok(snap)
            }
            (None, Some(cli)) => {
                let (mut snap, sec) = self.collect_ssh(cli, true).await?;
                apply_counters(&mut snap, &sec);
                Ok(snap)
            }
            (None, None) => Ok(Snapshot::default()),
        }
    }

    async fn execute(&self, action: &Action) -> Result<ActionResult> {
        if self.token.is_none() {
            let Some(cli) = &self.cli else { return unsupported() };
            return self.execute_ssh(cli, action).await;
        }
        match (self.execute_api(action).await, &self.cli) {
            // The token may not be allowed to do this; SSH as root may be.
            (Err(e), Some(cli)) if format!("{e:#}").contains("HTTP 403") && matches!(action, Action::GuestPower { .. } | Action::BackupConfig) => {
                self.execute_ssh(cli, action).await.map_err(|s| anyhow::anyhow!("API: {e:#}; SSH: {s:#}"))
            }
            (r, _) => r,
        }
    }
}

impl Proxmox {
    async fn execute_ssh(&self, cli: &CliOps, action: &Action) -> Result<ActionResult> {
        match action {
            Action::GuestPower { id, op } => {
                if !GUEST_OPS.contains(&op.as_str()) {
                    bail!("unknown power action {op:?}");
                }
                let res = self.pvesh(cli, "get /cluster/resources --type vm").await?;
                let all: Value = serde_json::from_str(res.trim()).map_err(|_| anyhow::anyhow!("pvesh didn't run: log in as root, allow \"sudo -n pvesh\", or add an API token"))?;
                let g = guest_list(&all).into_iter().find(|g| g.id == *id).with_context(|| format!("no VM or container {id}"))?;
                let kind = if g.kind == "VM" { "qemu" } else { "lxc" };
                if g.node.is_empty() || !g.node.chars().all(|c| c.is_ascii_alphanumeric() || "-._".contains(c)) {
                    bail!("unexpected node name {:?}", g.node);
                }
                let out = self.pvesh_do(cli, &format!("create /nodes/{}/{kind}/{id}/status/{op}", g.node)).await?;
                Ok(ActionResult::ok(format!("{op} {} {id} ({}) on {}: {}", g.kind, g.name, g.node, out.trim().trim_matches('"'))))
            }
            Action::BackupConfig => {
                let text = cli.target.exec(SSH_BACKUP).await?;
                if !text.contains("==> /etc/pve/") {
                    bail!("nothing readable under /etc/pve (log in as root to back up the configuration)");
                }
                Ok(ActionResult::config(text))
            }
            _ => unsupported(),
        }
    }

    async fn execute_api(&self, action: &Action) -> Result<ActionResult> {
        match action {
            Action::GuestPower { id, op } => {
                let op = op.as_str();
                if !GUEST_OPS.contains(&op) {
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
                // A failed request fails the backup; only nodes that are switched off are left out, and marked.
                let mut doc = serde_json::Map::new();
                doc.insert("version".into(), self.get("version").await?);
                doc.insert("storage".into(), self.get("storage").await?);
                doc.insert("cluster_options".into(), self.get("cluster/options").await?);
                let mut nodes = serde_json::Map::new();
                let mut offline = Vec::new();
                for (node, up) in self.nodes().await? {
                    if !up {
                        nodes.insert(node.clone(), json!({"offline": true}));
                        offline.push(node);
                        continue;
                    }
                    let mut n = serde_json::Map::new();
                    n.insert("network".into(), self.get(&format!("nodes/{node}/network")).await?);
                    n.insert("dns".into(), self.get(&format!("nodes/{node}/dns")).await?);
                    n.insert("hosts".into(), self.get(&format!("nodes/{node}/hosts")).await?);
                    nodes.insert(node, Value::Object(n));
                }
                doc.insert("nodes".into(), Value::Object(nodes));
                let mut guests = serde_json::Map::new();
                for g in self.guests().await? {
                    let kind = if g.kind == "VM" { "qemu" } else { "lxc" };
                    let cfg = if offline.contains(&g.node) { Value::Null } else { self.get(&format!("nodes/{}/{kind}/{}/config", g.node, g.id)).await? };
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

    #[tokio::test]
    async fn backup_is_complete_or_fails() {
        // pve2 is switched off. `denied` is a path the token may not read.
        async fn backup(denied: &'static str) -> Result<ActionResult> {
            let app = axum::Router::new().fallback(move |uri: axum::http::Uri| async move {
                let path = uri.path().trim_start_matches("/api2/json/").to_string();
                if path == denied || path.starts_with("nodes/pve2/") {
                    return Err(axum::http::StatusCode::FORBIDDEN);
                }
                Ok(axum::Json(json!({"data": match path.as_str() {
                    "nodes" => json!([{"node": "pve1", "status": "online"}, {"node": "pve2", "status": "offline"}]),
                    "cluster/resources" => json!([{"type": "qemu", "vmid": 101, "name": "web", "node": "pve1", "status": "running"}, {"type": "lxc", "vmid": 102, "name": "db", "node": "pve2", "status": "unknown"}]),
                    _ => json!({"path": path}),
                }})))
            });
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", l.local_addr().unwrap());
            tokio::spawn(async move { axum::serve(l, app).await });
            let p = Proxmox { http: reqwest::Client::new(), base, token: Some("a@pam!t=s".into()), cli: None };
            p.execute_api(&Action::BackupConfig).await
        }
        let doc: Value = serde_json::from_str(&backup("").await.unwrap().config.unwrap()).unwrap();
        assert_eq!(doc["guests"]["101"]["config"]["path"], "nodes/pve1/qemu/101/config");
        assert_eq!(doc["nodes"]["pve2"]["offline"], true);
        for denied in ["storage", "nodes/pve1/dns", "nodes/pve1/qemu/101/config"] {
            assert!(backup(denied).await.is_err(), "{denied}");
        }
    }

    #[test]
    fn proc_parsing() {
        let out = "@@stat\ncpu  100 0 100 800 0 0 0 0 0 0\ncpu  150 0 150 1700 0 0 0 0 0 0\n@@cpus\n4\n@@meminfo\nMemTotal:       16000000 kB\nMemFree:  1000 kB\nMemAvailable:   12000000 kB\nSwapTotal: 0 kB\nSwapFree: 0 kB\n@@uptime\n12345.67 1000.0\n@@df\nFilesystem 1024-blocks Used Available Capacity Mounted on\n/dev/mapper/pve-root 98559220 12345678 81163992 14% /\n@@netdev\nInter-|   Receive\n face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n    lo: 100 1 0 0 0 0 0 0 100 1 0 0 0 0 0 0\n vmbr0: 5000 50 1 0 0 0 0 0 7000 70 2 0 0 0 0 0\ntap101i0: 9 9 0 0 0 0 0 0 9 9 0 0 0 0 0 0\n@@links\nlo unknown  00:00:00:00:00:00\nenp5s0 up 1000 bc:24:11:00:00:aa\nvmbr0 up  bc:24:11:00:00:aa\ntap101i0 up 10000 aa:bb:cc:dd:ee:ff\n@@addrs\n3: vmbr0    inet 172.30.0.20/24 brd 172.30.0.255 scope global vmbr0\n@@end\n";
        let sec = sections(out);
        let st = proc_status(&sec);
        assert!((st["cpu"].as_f64().unwrap() - 0.1).abs() < 1e-9);
        assert_eq!(st["memory"]["used"], json!(4000000u64 * 1024));
        assert_eq!(st["rootfs"]["total"], json!(98559220u64 * 1024));
        let mut snap = Snapshot::default();
        apply_counters(&mut snap, &sec);
        let names: Vec<_> = snap.interfaces.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["enp5s0", "vmbr0"]);
        let br = &snap.interfaces[1];
        assert_eq!((br.in_octets, br.out_octets, br.ip.as_deref(), br.if_type.as_deref()), (Some(5000), Some(7000), Some("172.30.0.20/24"), Some("bridge")));
        assert_eq!(br.mac.as_deref(), Some("bc:24:11:00:00:aa"));
        assert_eq!(snap.interfaces[0].speed_mbps, Some(1000));
    }
}
