//! SQLite storage: latest snapshot per device, time series for graphs, events, audit log
//! and versioned configuration backups.

use crate::model::Snapshot;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::path::Path;
use std::sync::Mutex;

pub struct Store {
    db: Mutex<Connection>,
}

#[derive(Debug, Serialize)]
pub struct DeviceState {
    pub device: String,
    pub ts: i64,
    pub ok: bool,
    pub error: Option<String>,
    pub snapshot: Option<Snapshot>,
}

#[derive(Debug, Serialize)]
pub struct RatePoint {
    pub ts: i64,
    pub in_bps: f64,
    pub out_bps: f64,
    pub in_err: f64,
    pub out_err: f64,
}

#[derive(Debug, Serialize)]
pub struct DevPoint {
    pub ts: i64,
    pub cpu: Option<f64>,
    pub mem: Option<f64>,
    pub clients: Option<i64>,
    pub up: bool,
}

#[derive(Debug, Serialize)]
pub struct BackupMeta {
    pub id: i64,
    pub device: String,
    pub ts: i64,
    pub size: i64,
    pub hash: String,
    pub trigger: String,
    pub changed: bool,
}

#[derive(Debug, Serialize)]
pub struct Event {
    pub id: i64,
    pub ts: i64,
    pub device: String,
    pub severity: String,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct AuditEntry {
    pub id: i64,
    pub ts: i64,
    pub device: String,
    pub action: String,
    pub ok: bool,
    pub output: String,
    pub actor: String,
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// FNV-1a, enough to tell config versions apart.
pub fn hash(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

impl Store {
    pub fn open(path: &Path) -> Result<Store> {
        let db = Connection::open(path)?;
        db.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            CREATE TABLE IF NOT EXISTS state (
                device TEXT PRIMARY KEY, ts INTEGER NOT NULL, ok INTEGER NOT NULL,
                error TEXT, snapshot TEXT);
            CREATE TABLE IF NOT EXISTS if_samples (
                device TEXT NOT NULL, ifname TEXT NOT NULL, ts INTEGER NOT NULL,
                in_oct INTEGER, out_oct INTEGER, in_err INTEGER, out_err INTEGER);
            CREATE INDEX IF NOT EXISTS if_samples_idx ON if_samples(device, ifname, ts);
            CREATE TABLE IF NOT EXISTS dev_samples (
                device TEXT NOT NULL, ts INTEGER NOT NULL, cpu REAL, mem REAL, clients INTEGER, up INTEGER NOT NULL);
            CREATE INDEX IF NOT EXISTS dev_samples_idx ON dev_samples(device, ts);
            CREATE TABLE IF NOT EXISTS backups (
                id INTEGER PRIMARY KEY AUTOINCREMENT, device TEXT NOT NULL, ts INTEGER NOT NULL,
                size INTEGER NOT NULL, hash TEXT NOT NULL, trigger TEXT NOT NULL, content TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS backups_idx ON backups(device, ts);
            CREATE TABLE IF NOT EXISTS events (
                id INTEGER PRIMARY KEY AUTOINCREMENT, ts INTEGER NOT NULL, device TEXT NOT NULL,
                severity TEXT NOT NULL, message TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS audit (
                id INTEGER PRIMARY KEY AUTOINCREMENT, ts INTEGER NOT NULL, device TEXT NOT NULL,
                action TEXT NOT NULL, ok INTEGER NOT NULL, output TEXT NOT NULL, actor TEXT NOT NULL);
            "#,
        )?;
        Ok(Store { db: Mutex::new(db) })
    }

    pub fn state(&self, device: &str) -> Result<Option<DeviceState>> {
        let db = self.db.lock().unwrap();
        Ok(db
            .query_row("SELECT device, ts, ok, error, snapshot FROM state WHERE device = ?1", [device], |r| {
                Ok(DeviceState {
                    device: r.get(0)?,
                    ts: r.get(1)?,
                    ok: r.get(2)?,
                    error: r.get(3)?,
                    snapshot: r.get::<_, Option<String>>(4)?.and_then(|s| serde_json::from_str(&s).ok()),
                })
            })
            .optional()?)
    }

    /// Record a poll result, its samples, and up/down + port change events.
    pub fn record_poll(&self, device: &str, result: &Result<Snapshot>) -> Result<()> {
        let ts = now();
        let prev = self.state(device)?;
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        match result {
            Ok(snap) => {
                tx.execute(
                    "INSERT INTO state(device, ts, ok, error, snapshot) VALUES (?1, ?2, 1, NULL, ?3)
                     ON CONFLICT(device) DO UPDATE SET ts = excluded.ts, ok = 1, error = NULL, snapshot = excluded.snapshot",
                    params![device, ts, serde_json::to_string(snap)?],
                )?;
                {
                    let mut st = tx.prepare_cached(
                        "INSERT INTO if_samples(device, ifname, ts, in_oct, out_oct, in_err, out_err) VALUES (?1,?2,?3,?4,?5,?6,?7)",
                    )?;
                    for i in &snap.interfaces {
                        if i.in_octets.is_none() && i.out_octets.is_none() {
                            continue;
                        }
                        st.execute(params![
                            device,
                            i.name,
                            ts,
                            i.in_octets.map(|v| v as i64),
                            i.out_octets.map(|v| v as i64),
                            i.in_errors.map(|v| v as i64),
                            i.out_errors.map(|v| v as i64)
                        ])?;
                    }
                }
                let clients = if snap.clients.is_empty() { None } else { Some(snap.clients.len() as i64) };
                tx.execute(
                    "INSERT INTO dev_samples(device, ts, cpu, mem, clients, up) VALUES (?1, ?2, ?3, ?4, ?5, 1)",
                    params![device, ts, snap.facts.cpu_pct, snap.facts.mem_pct, clients],
                )?;
                if let Some(p) = &prev {
                    if !p.ok {
                        ev(&tx, ts, device, "ok", "device is reachable again")?;
                    }
                    if let Some(ps) = &p.snapshot {
                        for i in &snap.interfaces {
                            if let Some(old) = ps.interfaces.iter().find(|o| o.name == i.name) {
                                if old.oper_up != i.oper_up && i.oper_up.is_some() && old.oper_up.is_some() && i.admin_up != Some(false) {
                                    let up = i.oper_up == Some(true);
                                    ev(&tx, ts, device, if up { "ok" } else { "warning" }, &format!("port {} went {}", i.name, if up { "up" } else { "down" }))?;
                                }
                            }
                        }
                        for m in &snap.managed {
                            if let Some(old) = ps.managed.iter().find(|o| o.name == m.name) {
                                if old.online != m.online && m.online.is_some() {
                                    let up = m.online == Some(true);
                                    ev(&tx, ts, device, if up { "ok" } else { "critical" }, &format!("{} {} went {}", m.kind.as_deref().unwrap_or("device"), m.name, if up { "online" } else { "offline" }))?;
                                }
                            }
                        }
                    }
                }
            }
            Err(e) => {
                let msg = format!("{e:#}");
                tx.execute(
                    "INSERT INTO state(device, ts, ok, error, snapshot) VALUES (?1, ?2, 0, ?3, NULL)
                     ON CONFLICT(device) DO UPDATE SET ts = excluded.ts, ok = 0, error = excluded.error",
                    params![device, ts, msg],
                )?;
                tx.execute("INSERT INTO dev_samples(device, ts, up) VALUES (?1, ?2, 0)", params![device, ts])?;
                if prev.as_ref().is_none_or(|p| p.ok) {
                    ev(&tx, ts, device, "critical", &format!("device unreachable: {msg}"))?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn event(&self, device: &str, severity: &str, message: &str) -> Result<()> {
        let db = self.db.lock().unwrap();
        ev(&db, now(), device, severity, message)
    }

    pub fn port_rates(&self, device: &str, ifname: &str, since: i64) -> Result<Vec<RatePoint>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare(
            "SELECT ts, in_oct, out_oct, in_err, out_err FROM if_samples WHERE device=?1 AND ifname=?2 AND ts>=?3 ORDER BY ts",
        )?;
        let rows: Vec<(i64, Option<i64>, Option<i64>, Option<i64>, Option<i64>)> = st
            .query_map(params![device, ifname, since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect::<Result<_, _>>()?;
        Ok(rates(&rows))
    }

    pub fn dev_series(&self, device: &str, since: i64) -> Result<Vec<DevPoint>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare("SELECT ts, cpu, mem, clients, up FROM dev_samples WHERE device=?1 AND ts>=?2 ORDER BY ts")?;
        let v = st
            .query_map(params![device, since], |r| {
                Ok(DevPoint { ts: r.get(0)?, cpu: r.get(1)?, mem: r.get(2)?, clients: r.get(3)?, up: r.get(4)? })
            })?
            .collect::<Result<_, _>>()?;
        Ok(v)
    }

    /// Latest in/out bps per interface (from the last two samples).
    pub fn current_rates(&self, device: &str) -> Result<std::collections::HashMap<String, (f64, f64)>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare(
            "SELECT ifname, ts, in_oct, out_oct FROM if_samples WHERE device=?1 AND ts >= (SELECT MAX(ts) FROM if_samples WHERE device=?1) - 3600 ORDER BY ifname, ts",
        )?;
        let rows: Vec<(String, i64, Option<i64>, Option<i64>)> =
            st.query_map([device], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<_, _>>()?;
        let mut out = std::collections::HashMap::new();
        for w in rows.windows(2) {
            let (a, b) = (&w[0], &w[1]);
            if a.0 != b.0 {
                continue;
            }
            let dt = (b.1 - a.1) as f64;
            if dt <= 0.0 {
                continue;
            }
            let r = |x: Option<i64>, y: Option<i64>| match (x, y) {
                (Some(x), Some(y)) if y >= x => (y - x) as f64 * 8.0 / dt,
                _ => 0.0,
            };
            out.insert(b.0.clone(), (r(a.2, b.2), r(a.3, b.3)));
        }
        Ok(out)
    }

    pub fn add_backup(&self, device: &str, content: &str, trigger: &str, skip_unchanged: bool) -> Result<Option<i64>> {
        let h = hash(content);
        let db = self.db.lock().unwrap();
        if skip_unchanged {
            let last: Option<String> = db
                .query_row("SELECT hash FROM backups WHERE device=?1 ORDER BY ts DESC, id DESC LIMIT 1", [device], |r| r.get(0))
                .optional()?;
            if last.as_deref() == Some(&h) {
                return Ok(None);
            }
        }
        db.execute(
            "INSERT INTO backups(device, ts, size, hash, trigger, content) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![device, now(), content.len() as i64, h, trigger, content],
        )?;
        Ok(Some(db.last_insert_rowid()))
    }

    pub fn last_backup_ts(&self, device: &str) -> Result<Option<i64>> {
        let db = self.db.lock().unwrap();
        Ok(db.query_row("SELECT MAX(ts) FROM backups WHERE device=?1", [device], |r| r.get(0))?)
    }

    pub fn list_backups(&self, device: Option<&str>) -> Result<Vec<BackupMeta>> {
        let db = self.db.lock().unwrap();
        let sql = "SELECT id, device, ts, size, hash, trigger FROM backups WHERE (?1 IS NULL OR device = ?1) ORDER BY device, ts DESC, id DESC";
        let mut st = db.prepare(sql)?;
        let mut v: Vec<BackupMeta> = st
            .query_map([device], |r| {
                Ok(BackupMeta { id: r.get(0)?, device: r.get(1)?, ts: r.get(2)?, size: r.get(3)?, hash: r.get(4)?, trigger: r.get(5)?, changed: false })
            })?
            .collect::<Result<_, _>>()?;
        // Mark versions whose content differs from the next-older backup of the same device.
        for i in 0..v.len() {
            v[i].changed = match v.get(i + 1) {
                Some(older) if older.device == v[i].device => older.hash != v[i].hash,
                _ => true,
            };
        }
        Ok(v)
    }

    pub fn get_backup(&self, id: i64) -> Result<Option<(BackupMeta, String)>> {
        let db = self.db.lock().unwrap();
        Ok(db
            .query_row("SELECT id, device, ts, size, hash, trigger, content FROM backups WHERE id=?1", [id], |r| {
                Ok((
                    BackupMeta { id: r.get(0)?, device: r.get(1)?, ts: r.get(2)?, size: r.get(3)?, hash: r.get(4)?, trigger: r.get(5)?, changed: true },
                    r.get(6)?,
                ))
            })
            .optional()?)
    }

    pub fn delete_backup(&self, id: i64) -> Result<bool> {
        let db = self.db.lock().unwrap();
        Ok(db.execute("DELETE FROM backups WHERE id=?1", [id])? > 0)
    }

    /// Apply retention: keep the newest `keep_last` (0 = unlimited) and drop anything older
    /// than `max_age_days` (0 = never). The newest backup is always kept.
    pub fn prune_backups(&self, device: &str, keep_last: u32, max_age_days: u32) -> Result<usize> {
        let db = self.db.lock().unwrap();
        let newest: Option<i64> =
            db.query_row("SELECT id FROM backups WHERE device=?1 ORDER BY ts DESC, id DESC LIMIT 1", [device], |r| r.get(0)).optional()?;
        let Some(newest) = newest else { return Ok(0) };
        let mut n = 0;
        if keep_last > 0 {
            n += db.execute(
                "DELETE FROM backups WHERE device=?1 AND id NOT IN (SELECT id FROM backups WHERE device=?1 ORDER BY ts DESC, id DESC LIMIT ?2)",
                params![device, keep_last],
            )?;
        }
        if max_age_days > 0 {
            let cutoff = now() - max_age_days as i64 * 86400;
            n += db.execute("DELETE FROM backups WHERE device=?1 AND ts < ?2 AND id != ?3", params![device, cutoff, newest])?;
        }
        Ok(n)
    }

    pub fn events(&self, device: Option<&str>, limit: i64) -> Result<Vec<Event>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare("SELECT id, ts, device, severity, message FROM events WHERE (?1 IS NULL OR device=?1) ORDER BY id DESC LIMIT ?2")?;
        let v = st
            .query_map(params![device, limit], |r| Ok(Event { id: r.get(0)?, ts: r.get(1)?, device: r.get(2)?, severity: r.get(3)?, message: r.get(4)? }))?
            .collect::<Result<_, _>>()?;
        Ok(v)
    }

    pub fn audit(&self, device: &str, action: &str, ok: bool, output: &str, actor: &str) -> Result<()> {
        let db = self.db.lock().unwrap();
        let out: String = output.chars().take(20_000).collect();
        db.execute(
            "INSERT INTO audit(ts, device, action, ok, output, actor) VALUES (?1,?2,?3,?4,?5,?6)",
            params![now(), device, action, ok, out, actor],
        )?;
        Ok(())
    }

    pub fn audit_log(&self, limit: i64) -> Result<Vec<AuditEntry>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare("SELECT id, ts, device, action, ok, output, actor FROM audit ORDER BY id DESC LIMIT ?1")?;
        let v = st
            .query_map([limit], |r| {
                Ok(AuditEntry { id: r.get(0)?, ts: r.get(1)?, device: r.get(2)?, action: r.get(3)?, ok: r.get(4)?, output: r.get(5)?, actor: r.get(6)? })
            })?
            .collect::<Result<_, _>>()?;
        Ok(v)
    }

    /// Drop time series and events older than `days`.
    pub fn prune_samples(&self, days: u32) -> Result<()> {
        let cutoff = now() - days as i64 * 86400;
        let db = self.db.lock().unwrap();
        db.execute("DELETE FROM if_samples WHERE ts < ?1", [cutoff])?;
        db.execute("DELETE FROM dev_samples WHERE ts < ?1", [cutoff])?;
        db.execute("DELETE FROM events WHERE ts < ?1", [cutoff])?;
        Ok(())
    }
}

fn ev(db: &Connection, ts: i64, device: &str, sev: &str, msg: &str) -> Result<()> {
    db.execute("INSERT INTO events(ts, device, severity, message) VALUES (?1,?2,?3,?4)", params![ts, device, sev, msg])?;
    Ok(())
}

/// Counter samples to per-second rates (bits/s for octets). Resets/wraps are skipped.
fn rates(rows: &[(i64, Option<i64>, Option<i64>, Option<i64>, Option<i64>)]) -> Vec<RatePoint> {
    rows.windows(2)
        .filter_map(|w| {
            let (a, b) = (&w[0], &w[1]);
            let dt = (b.0 - a.0) as f64;
            if dt <= 0.0 {
                return None;
            }
            let d = |x: Option<i64>, y: Option<i64>| match (x, y) {
                (Some(x), Some(y)) if y >= x => Some((y - x) as f64 / dt),
                (Some(_), Some(_)) => None, // counter reset or wrap
                _ => Some(0.0),
            };
            Some(RatePoint {
                ts: b.0,
                in_bps: d(a.1, b.1)? * 8.0,
                out_bps: d(a.2, b.2)? * 8.0,
                in_err: d(a.3, b.3).unwrap_or(0.0),
                out_err: d(a.4, b.4).unwrap_or(0.0),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> Store {
        Store::open(Path::new(":memory:")).unwrap()
    }

    #[test]
    fn rate_math() {
        let r = rates(&[(0, Some(0), Some(0), Some(0), Some(0)), (10, Some(1250), Some(2500), Some(0), Some(0)), (20, Some(10), Some(10), Some(0), Some(0))]);
        assert_eq!(r.len(), 1); // second interval is a counter reset
        assert_eq!(r[0].in_bps, 1000.0);
        assert_eq!(r[0].out_bps, 2000.0);
    }

    #[test]
    fn backups_retention() {
        let s = tmp();
        for i in 0..5 {
            s.add_backup("sw1", &format!("hostname sw1\n! v{i}\n"), "test", true).unwrap();
        }
        assert!(s.add_backup("sw1", "hostname sw1\n! v4\n", "test", true).unwrap().is_none(), "unchanged config is skipped");
        assert_eq!(s.list_backups(Some("sw1")).unwrap().len(), 5);
        assert_eq!(s.prune_backups("sw1", 3, 0).unwrap(), 2);
        let left = s.list_backups(Some("sw1")).unwrap();
        assert_eq!(left.len(), 3);
        let (_, newest) = s.get_backup(left[0].id).unwrap().unwrap();
        assert!(newest.contains("v4"));
        // age-based: make everything old, newest must survive
        s.db.lock().unwrap().execute("UPDATE backups SET ts = 0", []).unwrap();
        s.prune_backups("sw1", 0, 7).unwrap();
        assert_eq!(s.list_backups(Some("sw1")).unwrap().len(), 1);
    }
}
