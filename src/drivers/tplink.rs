//! Standalone TP-Link JetStream / Omada-series switches. SNMP does the monitoring; the
//! CLI (Cisco-like) does control. Without SNMP, basic facts come from `show system-info`.

use super::{CliOps, Driver, unsupported};
use crate::model::{Action, ActionResult, DeviceFacts, Snapshot};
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

#[async_trait]
impl Driver for TplinkSwitch {
    fn features(&self) -> Vec<&'static str> {
        vec![]
    }
    async fn collect(&self) -> Result<Snapshot> {
        if self.has_snmp {
            return Ok(Snapshot::default());
        }
        let Some(cli) = &self.cli else { bail!("no monitoring method configured") };
        let out = cli.show("show system-info").await?;
        Ok(Snapshot { facts: facts_from_system_info(&out), sources: vec!["cli".into()], ..Default::default() })
    }
    async fn execute(&self, _action: &Action) -> Result<ActionResult> {
        unsupported()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn system_info() {
        let t = " Device Description   - JetStream 24-Port Gigabit L2+ Managed Switch\n Device Name          - SW-Office\n Hardware Version     - T2600G-28TS 3.0\n Firmware Version     - 3.0.0 Build 20210203 Rel.38440(s)\n Serial Number        - 2201234567890\n Running Time         - 12 day - 3 hour - 4 minute - 5 second\n";
        let f = facts_from_system_info(t);
        assert_eq!(f.hostname.as_deref(), Some("SW-Office"));
        assert_eq!(f.model.as_deref(), Some("T2600G-28TS 3.0"));
        assert_eq!(f.serial.as_deref(), Some("2201234567890"));
    }
}
