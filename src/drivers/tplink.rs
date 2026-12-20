//! Standalone TP-Link JetStream / Omada-series switches. SNMP does the monitoring; the
//! CLI (Cisco-like) does control. Without SNMP, basic facts come from `show system-info`.

use super::{CliOps, Driver, unsupported};
use crate::model::{Action, ActionResult, DeviceFacts, Processor, Snapshot};
use anyhow::{Result, bail};
use async_trait::async_trait;

pub struct TplinkSwitch {
    cli: Option<CliOps>,
    has_snmp: bool,
}

impl TplinkSwitch {
    pub fn new(cli: Option<CliOps>, has_snmp: bool) -> Self {
        TplinkSwitch { cli, has_snmp }
    }
}

/// Parse "Key   - Value" / "Key : Value" lines.
pub fn parse_kv(t: &str) -> Vec<(String, String)> {
    t.lines()
        .filter_map(|l| {
            let (k, v) = l.split_once(" - ").or_else(|| l.split_once(':'))?;
            let (k, v) = (k.trim(), v.trim());
            (!k.is_empty() && !v.is_empty()).then(|| (k.to_lowercase(), v.to_string()))
        })
        .collect()
}

pub fn facts_from_system_info(t: &str) -> DeviceFacts {
    let kv = parse_kv(t);
    let get = |keys: &[&str]| kv.iter().find(|(k, _)| keys.iter().any(|w| k.contains(w))).map(|(_, v)| v.clone());
    DeviceFacts {
        vendor: Some("TP-Link".into()),
        hostname: get(&["device name", "system name"]),
        description: get(&["device description"]),
        model: get(&["hardware version"]),
        os_version: get(&["firmware version", "software version"]),
        serial: get(&["serial number"]),
        uptime_secs: get(&["running time", "system time"]).and_then(|u| super::cisco::parse_uptime(&u.replace("day", " day").replace("hour", " hour").replace("minute", " minute").replace("second", " second"))),
        ..Default::default()
    }
}

impl TplinkSwitch {
    /// System info, CPU and memory over one SSH session.
    async fn collect_cli(&self) -> Result<Snapshot> {
        let Some(cli) = &self.cli else { bail!("no monitoring method configured") };
        let mut s = cli.target.cli(cli.dialect).await?;
        let info = s.send("show system-info").await?;
        let mut snap = Snapshot { facts: facts_from_system_info(&info), sources: vec!["cli".into()], ..Default::default() };
        if let Ok(out) = s.send("show cpu-utilization").await {
            for (unit, pcts) in percent_rows(&out) {
                // columns are 5 s, 1 min, 5 min; use 1 min like the SNMP collector
                if let Some(l) = pcts.get(1).or(pcts.first()) {
                    snap.processors.push(Processor { name: format!("Unit {unit} CPU"), load_pct: *l });
                }
            }
            if snap.processors.len() == 1 {
                snap.processors[0].name = "CPU".into();
            }
            if !snap.processors.is_empty() {
                snap.facts.cpu_pct = Some(snap.processors.iter().map(|p| p.load_pct).sum::<f64>() / snap.processors.len() as f64);
            }
        }
        if let Ok(out) = s.send("show memory-utilization").await {
            let v: Vec<f64> = percent_rows(&out).into_iter().filter_map(|(_, p)| p.first().copied()).collect();
            if !v.is_empty() {
                snap.facts.mem_pct = Some(v.iter().sum::<f64>() / v.len() as f64);
            }
        }
        Ok(snap)
    }
}

/// Rows that start with a unit number, with every "NN%" on the row.
pub fn percent_rows(t: &str) -> Vec<(u32, Vec<f64>)> {
    t.lines()
        .filter_map(|l| {
            let l = l.trim();
            let unit: u32 = l.split_whitespace().next()?.parse().ok()?;
            let pcts: Vec<f64> = l.split_whitespace().skip(1).filter_map(|w| w.strip_suffix('%')?.parse().ok()).collect();
            (!pcts.is_empty()).then_some((unit, pcts))
        })
        .collect()
}

#[async_trait]
impl Driver for TplinkSwitch {
    fn features(&self) -> Vec<&'static str> {
        vec![]
    }
    async fn collect(&self) -> Result<Snapshot> {
        if self.has_snmp {
            return Ok(Snapshot::default());
        }
        self.collect_cli().await
    }
    async fn collect_fallback(&self) -> Result<Snapshot> {
        self.collect_cli().await
    }
    async fn execute(&self, _action: &Action) -> Result<ActionResult> {
        unsupported()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn utilization() {
        let cpu = "Unit     CPU Utilization\n         5 seconds   1 minute   5 minutes\n------   ---------   --------   ---------\n1        12%         9%         8%\n";
        assert_eq!(percent_rows(cpu), vec![(1, vec![12.0, 9.0, 8.0])]);
        let mem = "Unit    Current Memory Utilization\n------  --------------------------\n1       63%\n";
        assert_eq!(percent_rows(mem), vec![(1, vec![63.0])]);
    }

    #[test]
    fn system_info() {
        let t = " Device Description   - JetStream 24-Port Gigabit L2+ Managed Switch\n Device Name          - SW-Office\n Hardware Version     - T2600G-28TS 3.0\n Firmware Version     - 3.0.0 Build 20210203 Rel.38440(s)\n Serial Number        - 2201234567890\n Running Time         - 12 day - 3 hour - 4 minute - 5 second\n";
        let f = facts_from_system_info(t);
        assert_eq!(f.hostname.as_deref(), Some("SW-Office"));
        assert_eq!(f.model.as_deref(), Some("T2600G-28TS 3.0"));
        assert_eq!(f.serial.as_deref(), Some("2201234567890"));
    }
}
