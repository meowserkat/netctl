//! Cisco IOS / IOS-XE. Monitoring: RESTCONF (IOS-XE, optional) or CLI parsing when
//! SNMP is not configured. Control: CLI over SSH (see `CliOps`).

use super::{CliOps, Driver, http_client, j, method, raw_request, unsupported};
use crate::config::DeviceConfig;
use crate::model::{Action, ActionResult, DeviceFacts, Interface, Neighbor, Snapshot};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

pub struct Cisco {
    cli: Option<CliOps>,
    has_snmp: bool,
    restconf: Option<Restconf>,
}

struct Restconf {
    http: reqwest::Client,
    base: String,
    user: String,
    password: String,
}

impl Cisco {
    pub fn new(cfg: &DeviceConfig, cli: Option<CliOps>, has_snmp: bool) -> Result<Self> {
        let restconf = if cfg.restconf {
            let ssh = cfg.ssh.as_ref().context("restconf uses the ssh username/password; add [device.ssh]")?;
            Some(Restconf {
                http: http_client(cfg, false)?,
                base: super::base_url(cfg, 443),
                user: ssh.username.clone(),
                password: ssh.password.as_ref().context("restconf needs ssh.password")?.resolve()?,
            })
        } else {
            None
        };
        Ok(Cisco { cli, has_snmp, restconf })
    }

    async fn collect_restconf(&self, rc: &Restconf) -> Result<Snapshot> {
        let get = |path: &str| {
            rc.http
                .get(format!("{}/restconf/data/{path}", rc.base))
                .basic_auth(&rc.user, Some(&rc.password))
                .header("Accept", "application/yang-data+json")
        };
        let v: Value = get("ietf-interfaces:interfaces-state").send().await?.error_for_status()?.json().await?;
        let mut snap = Snapshot { sources: vec!["restconf".into()], ..Default::default() };
        let list = v.pointer("/ietf-interfaces:interfaces-state/interface").and_then(|x| x.as_array()).cloned().unwrap_or_default();
        for i in list {
            let st = i.get("statistics").cloned().unwrap_or_default();
            snap.interfaces.push(Interface {
                name: j::s(&i, "name").unwrap_or_default(),
                if_index: j::u(&i, "if-index").map(|x| x as u32),
                admin_up: j::s(&i, "admin-status").map(|s| s == "up"),
                oper_up: j::s(&i, "oper-status").map(|s| s == "up"),
                speed_mbps: j::u(&i, "speed").map(|b| b / 1_000_000),
                mac: j::s(&i, "phys-address"),
                in_octets: j::u(&st, "in-octets"),
                out_octets: j::u(&st, "out-octets"),
                in_errors: j::u(&st, "in-errors"),
                out_errors: j::u(&st, "out-errors"),
                ..Default::default()
            });
        }
        // Descriptions live in the config tree.
        if let Ok(r) = get("ietf-interfaces:interfaces").send().await {
            if let Ok(cfgv) = r.json::<Value>().await {
                for c in cfgv.pointer("/ietf-interfaces:interfaces/interface").and_then(|x| x.as_array()).into_iter().flatten() {
                    if let (Some(n), Some(d)) = (j::s(c, "name"), j::s(c, "description")) {
                        if let Some(i) = snap.interfaces.iter_mut().find(|i| i.name == n) {
                            i.description = Some(d);
                        }
                    }
                }
            }
        }
        if let Ok(r) = get("Cisco-IOS-XE-native:native/hostname").send().await {
            if let Ok(h) = r.json::<Value>().await {
                snap.facts.hostname = j::s(&h, "Cisco-IOS-XE-native:hostname");
            }
        }
        if let Ok(r) = get("Cisco-IOS-XE-process-cpu-oper:cpu-usage/cpu-utilization").send().await {
            if let Ok(c) = r.json::<Value>().await {
                snap.facts.cpu_pct = c
                    .get("Cisco-IOS-XE-process-cpu-oper:cpu-utilization")
                    .and_then(|x| j::f(x, "five-minutes"));
            }
        }
        snap.facts.vendor = Some("Cisco".into());
        Ok(snap)
    }

    async fn collect_cli(&self, cli: &CliOps) -> Result<Snapshot> {
        let mut s = cli.target.cli(cli.dialect).await?;
        let ver = s.send("show version").await?;
        let ifs = s.send("show interfaces").await?;
        let cdp = s.send("show cdp neighbors detail").await.unwrap_or_default();
        let lldp = s.send("show lldp neighbors detail").await.unwrap_or_default();
        let mut snap = Snapshot { sources: vec!["cli".into()], ..Default::default() };
        snap.facts = parse_show_version(&ver);
        snap.interfaces = parse_show_interfaces(&ifs);
        snap.neighbors = parse_cdp_detail(&cdp);
        snap.neighbors.extend(parse_lldp_detail(&lldp));
        Ok(snap)
    }
}

#[async_trait]
impl Driver for Cisco {
    fn features(&self) -> Vec<&'static str> {
        let mut f = vec![];
        if self.restconf.is_some() {
            f.push("restconf");
        }
        f
    }

    async fn collect(&self) -> Result<Snapshot> {
        if let Some(rc) = &self.restconf {
            return self.collect_restconf(rc).await;
        }
        if self.has_snmp {
            // SNMP covers monitoring; avoid opening an SSH session every poll.
            return Ok(Snapshot::default());
        }
        match &self.cli {
            Some(cli) => self.collect_cli(cli).await,
            None => bail!("no monitoring method configured"),
        }
    }
    async fn collect_fallback(&self) -> Result<Snapshot> {
        match &self.cli {
            Some(cli) => self.collect_cli(cli).await,
            None => super::unsupported(),
        }
    }

    async fn execute(&self, action: &Action) -> Result<ActionResult> {
        match (action, &self.restconf) {
            (Action::ApiRequest { method: m, path, body }, Some(rc)) => {
                let req = rc
                    .http
                    .request(method(m)?, format!("{}/{}", rc.base, path.trim_start_matches('/')))
                    .basic_auth(&rc.user, Some(&rc.password))
                    .header("Accept", "application/yang-data+json")
                    .header("Content-Type", "application/yang-data+json");
                raw_request(req, body).await
            }
            _ => unsupported(),
        }
    }
}

// --- CLI parsers ----------------------------------------------------------------------

pub fn parse_show_version(t: &str) -> DeviceFacts {
    static HOST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^(\S+) uptime is (.+)$").unwrap());
    static VER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)Version\s+([\w.()\-:]+)").unwrap());
    static SER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?mi)^(?:System serial number|Processor board ID)\s*:?\s*(\S+)").unwrap());
    static MODEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?mi)^(?:Model number\s*:\s*(\S+)|cisco (\S+) \()").unwrap());
    let mut f = DeviceFacts { vendor: Some("Cisco".into()), ..Default::default() };
    if let Some(c) = HOST.captures(t) {
        f.hostname = Some(c[1].to_string());
        f.uptime_secs = parse_uptime(&c[2]);
    }
    f.os_version = VER.captures(t).map(|c| c[1].trim_end_matches(',').to_string());
    f.serial = SER.captures(t).map(|c| c[1].to_string());
    f.model = MODEL.captures(t).and_then(|c| c.get(1).or(c.get(2)).map(|m| m.as_str().to_string()));
    f.description = t.lines().next().map(|l| l.trim().to_string());
    f
}

pub fn parse_uptime(s: &str) -> Option<u64> {
    static PART: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+)\s+(year|week|day|hour|minute|second)s?").unwrap());
    let mut secs = 0u64;
    let mut any = false;
    for c in PART.captures_iter(s) {
        any = true;
        let n: u64 = c[1].parse().ok()?;
        secs += n * match &c[2] {
            "year" => 365 * 86400,
            "week" => 7 * 86400,
            "day" => 86400,
            "hour" => 3600,
            "minute" => 60,
            _ => 1,
        };
    }
    any.then_some(secs)
}

pub fn parse_show_interfaces(t: &str) -> Vec<Interface> {
    static HEAD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(\S+) is (administratively down|up|down|deleted)[^,]*, line protocol is (\w+)").unwrap());
    static DESC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s+Description: (.*)$").unwrap());
    static MAC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"address is ([0-9a-f]{4}\.[0-9a-f]{4}\.[0-9a-f]{4})").unwrap());
    static BW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"BW (\d+) Kbit").unwrap());
    static IN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+) packets input, (\d+) bytes").unwrap());
    static OUT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+) packets output, (\d+) bytes").unwrap());
    static INERR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+) input errors").unwrap());
    static OUTERR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+) output errors").unwrap());
    static IP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Internet address is (\S+)").unwrap());
    let mut out: Vec<Interface> = Vec::new();
    for line in t.lines() {
        if let Some(c) = HEAD.captures(line) {
            out.push(Interface {
                name: c[1].to_string(),
                admin_up: Some(&c[2] != "administratively down"),
                oper_up: Some(&c[3] == "up"),
                ..Default::default()
            });
            continue;
        }
        let Some(cur) = out.last_mut() else { continue };
        if let Some(c) = DESC.captures(line) {
            cur.description = Some(c[1].trim().to_string());
        }
        if let Some(c) = MAC.captures(line) {
            let h = c[1].replace('.', "");
            cur.mac = Some(h.as_bytes().chunks(2).map(|p| String::from_utf8_lossy(p).to_string()).collect::<Vec<_>>().join(":"));
        }
        if let Some(c) = BW.captures(line) {
            cur.speed_mbps = c[1].parse::<u64>().ok().map(|k| k / 1000);
        }
        if let Some(c) = IP.captures(line) {
            cur.ip = Some(c[1].to_string());
        }
        if let Some(c) = IN.captures(line) {
            cur.in_octets = c[2].parse().ok();
        }
        if let Some(c) = OUT.captures(line) {
            cur.out_octets = c[2].parse().ok();
        }
        if let Some(c) = INERR.captures(line) {
            cur.in_errors = c[1].parse().ok();
        }
        if let Some(c) = OUTERR.captures(line) {
            cur.out_errors = c[1].parse().ok();
        }
    }
    out
}

pub fn parse_cdp_detail(t: &str) -> Vec<Neighbor> {
    static DEV: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^Device ID:\s*(\S+)").unwrap());
    static IP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)IP(?:v4)? [Aa]ddress:\s*(\S+)").unwrap());
    static PORTS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?m)^Interface:\s*([^,]+),\s*Port ID \(outgoing port\):\s*(\S+)").unwrap());
    t.split("-------------------------")
        .filter_map(|blk| {
            let dev = DEV.captures(blk)?[1].split('(').next()?.to_string();
            let p = PORTS.captures(blk)?;
            Some(Neighbor {
                local_port: p[1].trim().to_string(),
                remote_name: dev,
                remote_port: Some(p[2].to_string()),
                remote_ip: IP.captures(blk).map(|c| c[1].to_string()),
                protocol: "cdp".into(),
            })
        })
        .collect()
}

pub fn parse_lldp_detail(t: &str) -> Vec<Neighbor> {
    static LOCAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^Local Intf:\s*(\S+)").unwrap());
    static PORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^Port id:\s*(\S+)").unwrap());
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^System Name:\s*(\S+)").unwrap());
    static IP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\s+IP:\s*(\S+)").unwrap());
    t.split("------------------------------------------------")
        .filter_map(|blk| {
            Some(Neighbor {
                local_port: LOCAL.captures(blk)?[1].to_string(),
                remote_name: NAME.captures(blk)?[1].to_string(),
                remote_port: PORT.captures(blk).map(|c| c[1].to_string()),
                remote_ip: IP.captures(blk).map(|c| c[1].to_string()),
                protocol: "lldp".into(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHOW_INT: &str = "GigabitEthernet1/0/1 is up, line protocol is up (connected)
  Hardware is Gigabit Ethernet, address is 0011.2233.4455 (bia 0011.2233.4455)
  Description: uplink to core
  MTU 1500 bytes, BW 1000000 Kbit/sec, DLY 10 usec,
     5 minute input rate 1000 bits/sec, 2 packets/sec
     12345 packets input, 9876543 bytes, 0 no buffer
     3 input errors, 0 CRC, 0 frame, 0 overrun, 0 ignored
     22222 packets output, 1234567 bytes, 0 underruns
     0 output errors, 0 collisions, 1 interface resets
GigabitEthernet1/0/2 is administratively down, line protocol is down (disabled)
  Hardware is Gigabit Ethernet, address is 0011.2233.4456 (bia 0011.2233.4456)
  MTU 1500 bytes, BW 10000 Kbit/sec, DLY 1000 usec,
";

    #[test]
    fn show_interfaces() {
        let ifs = parse_show_interfaces(SHOW_INT);
        assert_eq!(ifs.len(), 2);
        assert_eq!(ifs[0].name, "GigabitEthernet1/0/1");
        assert_eq!(ifs[0].description.as_deref(), Some("uplink to core"));
        assert_eq!(ifs[0].in_octets, Some(9876543));
        assert_eq!(ifs[0].out_octets, Some(1234567));
        assert_eq!(ifs[0].in_errors, Some(3));
        assert_eq!(ifs[0].speed_mbps, Some(1000));
        assert_eq!(ifs[0].mac.as_deref(), Some("00:11:22:33:44:55"));
        assert_eq!(ifs[1].admin_up, Some(false));
        assert_eq!(ifs[1].oper_up, Some(false));
    }

    #[test]
    fn show_version() {
        let t = "Cisco IOS Software, C2960X Software (C2960X-UNIVERSALK9-M), Version 15.2(7)E8, RELEASE SOFTWARE (fc3)\nsw-access-1 uptime is 1 year, 2 weeks, 3 days, 4 hours, 5 minutes\nModel number                    : WS-C2960X-48FPD-L\nSystem serial number            : FOC1234X0AB\n";
        let f = parse_show_version(t);
        assert_eq!(f.hostname.as_deref(), Some("sw-access-1"));
        assert_eq!(f.os_version.as_deref(), Some("15.2(7)E8"));
        assert_eq!(f.serial.as_deref(), Some("FOC1234X0AB"));
        assert_eq!(f.model.as_deref(), Some("WS-C2960X-48FPD-L"));
        assert_eq!(f.uptime_secs, Some(365 * 86400 + 14 * 86400 + 3 * 86400 + 4 * 3600 + 300));
    }

    #[test]
    fn cdp() {
        let t = "-------------------------\nDevice ID: core-sw.lab(ABC123)\nEntry address(es): \n  IP address: 10.0.0.1\nPlatform: cisco WS-C3850,  Capabilities: Switch IGMP \nInterface: GigabitEthernet1/0/48,  Port ID (outgoing port): TenGigabitEthernet1/1/1\n";
        let n = parse_cdp_detail(t);
        assert_eq!(n.len(), 1);
        assert_eq!(n[0].remote_name, "core-sw.lab");
        assert_eq!(n[0].local_port, "GigabitEthernet1/0/48");
        assert_eq!(n[0].remote_ip.as_deref(), Some("10.0.0.1"));
    }
}
