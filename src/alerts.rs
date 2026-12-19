//! Built-in alert rules, evaluated on every poll (LibreNMS-style defaults). The store keeps
//! the active set per device, raising an event when an alert starts and when it clears.

use crate::model::Snapshot;
use anyhow::Result;

pub const CPU_PCT: f64 = 90.0;
pub const MEM_PCT: f64 = 90.0;
pub const STORAGE_WARN_PCT: f64 = 90.0;
pub const STORAGE_CRIT_PCT: f64 = 95.0;
pub const POE_BUDGET_PCT: f64 = 90.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Alert {
    /// Stable identity of the condition, e.g. "storage:flash".
    pub key: String,
    /// warning | critical
    pub severity: &'static str,
    pub message: String,
}

fn pct(used: u64, total: u64) -> Option<f64> {
    (total > 0).then(|| used as f64 / total as f64 * 100.0)
}

pub fn evaluate(result: &Result<Snapshot>) -> Vec<Alert> {
    let snap = match result {
        Ok(s) => s,
        Err(e) => {
            return vec![Alert { key: "device_down".into(), severity: "critical", message: format!("device unreachable: {e:#}") }];
        }
    };
    let mut out = Vec::new();
    let mut add = |key: String, severity: &'static str, message: String| out.push(Alert { key, severity, message });
    for p in &snap.processors {
        if p.load_pct >= CPU_PCT {
            add(format!("cpu:{}", p.name), "warning", format!("processor {} at {:.0}%", p.name, p.load_pct));
        }
    }
    if snap.processors.is_empty() {
        if let Some(c) = snap.facts.cpu_pct.filter(|c| *c >= CPU_PCT) {
            add("cpu".into(), "warning", format!("CPU at {c:.0}%"));
        }
    }
    for m in &snap.mempools {
        if let Some(p) = pct(m.used, m.total).filter(|p| *p >= MEM_PCT) {
            add(format!("mem:{}", m.name), "warning", format!("memory {} at {p:.0}%", m.name));
        }
    }
    if snap.mempools.is_empty() {
        if let Some(m) = snap.facts.mem_pct.filter(|m| *m >= MEM_PCT) {
            add("mem".into(), "warning", format!("memory at {m:.0}%"));
        }
    }
    for s in &snap.storage {
        if let Some(p) = pct(s.used, s.total).filter(|p| *p >= STORAGE_WARN_PCT) {
            let sev = if p >= STORAGE_CRIT_PCT { "critical" } else { "warning" };
            add(format!("storage:{}", s.name), sev, format!("storage {} at {p:.0}%", s.name));
        }
    }
    for s in &snap.sensors {
        let sev = match s.status.as_str() {
            "critical" => "critical",
            "warning" => "warning",
            _ => continue,
        };
        let val = match (&s.state, s.value) {
            (Some(st), _) => st.clone(),
            (None, Some(v)) => format!("{v}{}", s.unit.as_deref().map(|u| format!(" {u}")).unwrap_or_default()),
            _ => "out of range".into(),
        };
        add(format!("sensor:{}:{}", s.class, s.name), sev, format!("{} {} is {val}", s.class, s.name));
    }
    for m in &snap.managed {
        if m.online == Some(false) {
            add(format!("managed:{}", m.name), "critical", format!("{} {} is offline", m.kind.as_deref().unwrap_or("device"), m.name));
        }
    }
    if let Some(p) = &snap.poe {
        if let (Some(b), Some(c)) = (p.budget_w, p.consumption_w) {
            if b > 0.0 && c / b * 100.0 >= POE_BUDGET_PCT {
                add("poe_budget".into(), "warning", format!("PoE draw {c:.0} W of {b:.0} W budget"));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Sensor, Usage};

    #[test]
    fn rules() {
        let mut s = Snapshot::default();
        s.storage.push(Usage { name: "flash".into(), used: 96, total: 100 });
        s.mempools.push(Usage { name: "Processor".into(), used: 10, total: 100 });
        s.sensors.push(Sensor { class: "fan".into(), name: "Fan 1".into(), state: Some("failed".into()), status: "critical".into(), ..Default::default() });
        let a = evaluate(&Ok(s));
        assert_eq!(a.len(), 2);
        assert_eq!(a[0].severity, "critical");
        assert_eq!(a[1].message, "fan Fan 1 is failed");
        let down = evaluate(&Err(anyhow::anyhow!("timeout")));
        assert_eq!(down[0].key, "device_down");
    }
}
