//! Standalone TP-Link JetStream / Omada-series switches. SNMP does the monitoring; the
//! CLI (Cisco-like) does control. Without SNMP, basic facts come from `show system-info`.

use super::{CliOps, Driver, unsupported};
use crate::model::{Action, ActionResult, DeviceFacts, Processor, Snapshot};
use anyhow::{Result, bail};
use async_trait::async_trait;
use std::time::{Duration, Instant};

/// The model and firmware rarely change, so don't log in over SSH for them on every poll.
const DETAILS_TTL: Duration = Duration::from_secs(6 * 3600);
const DETAILS_RETRY: Duration = Duration::from_secs(3600);

pub struct TplinkSwitch {
    cli: Option<CliOps>,
    has_snmp: bool,
    /// When to read the details again, and the last ones read.
    details: tokio::sync::Mutex<Option<(Instant, DeviceFacts)>>,
}

impl TplinkSwitch {
    pub fn new(cli: Option<CliOps>, has_snmp: bool) -> Self {
        TplinkSwitch { cli, has_snmp, details: Default::default() }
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
        description: get(&["device description", "system description"]),
        model: get(&["hardware version"]),
        os_version: get(&["firmware version", "software version"]),
        serial: get(&["serial number"]),
        uptime_secs: get(&["running time", "system time"]).and_then(|u| super::cisco::parse_uptime(&u.replace("day", " day").replace("hour", " hour").replace("minute", " minute").replace("second", " second"))),
        ..Default::default()
    }
}

/// Only what stays the same between reads: the name and uptime come from SNMP on every poll.
fn details_from_system_info(t: &str) -> DeviceFacts {
    let f = facts_from_system_info(t);
    DeviceFacts { model: f.model, os_version: f.os_version, serial: f.serial, ..Default::default() }
}

impl TplinkSwitch {
    /// Model, firmware and serial number, which these switches don't give over SNMP. Empty
    /// without SSH. A failed login keeps the last answer and is retried later.
    async fn details(&self) -> DeviceFacts {
        let Some(cli) = &self.cli else { return Default::default() };
        let mut cache = self.details.lock().await;
        if let Some((until, f)) = cache.as_ref() {
            if Instant::now() < *until {
                return f.clone();
            }
        }
        let read = async { cli.target.cli(cli.dialect).await?.send("show system-info").await };
        let (ttl, facts) = match read.await.map(|t| details_from_system_info(&t)) {
            Ok(f) if f.model.is_some() || f.os_version.is_some() => (DETAILS_TTL, f),
            other => {
                if let Err(e) = other {
                    tracing::debug!("show system-info: {e:#}");
                }
                (DETAILS_RETRY, cache.take().map(|(_, f)| f).unwrap_or_default())
            }
        };
        *cache = Some((Instant::now() + ttl, facts.clone()));
        facts
    }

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
            // No source is named, so that a silent SNMP agent still leads to `collect_fallback`.
            return Ok(Snapshot { facts: self.details().await, ..Default::default() });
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

    #[test]
    fn details_leave_live_values_to_snmp() {
        let t = " System Description   - Omada 8-Port 2.5GBASE-T Smart Switch\n System Name          - SG2210XMP-M2\n Hardware Version     - SG2210XMP-M2 1.0\n Software Version     - 1.0.26 Build 20260509 Rel.24803\n Bootloader Version   - TP-Link  BOOTUTIL(v1.0.0)\n Running Time         - 1 day - 0 hour - 0 min - 0 sec\n";
        let f = details_from_system_info(t);
        assert_eq!(f.model.as_deref(), Some("SG2210XMP-M2 1.0"));
        assert_eq!(f.os_version.as_deref(), Some("1.0.26 Build 20260509 Rel.24803"));
        assert_eq!((f.hostname, f.uptime_secs), (None, None));
    }
}
