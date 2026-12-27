//! SQLite storage: latest snapshot per device, time series for graphs, events, audit log
//! and versioned configuration backups.

use crate::model::Snapshot;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};

/// Newest syslog rows kept, so a flood of messages can't fill the disk.
const SYSLOG_MAX_ROWS: i64 = 1_000_000;

pub type Rates = HashMap<String, RatePoint>;

pub struct Store {
    db: Mutex<Connection>,
    /// Days of raw (per-poll) samples kept; older ranges are served from hourly rollups.
    raw_days: i64,
    /// Latest poll result per device. The dashboard reads these constantly, and parsing the
    /// stored JSON each time is slow. Only changed while `db` is locked.
    states: RwLock<HashMap<String, Arc<DeviceState>>>,
    /// Current port rates per device, dropped on every poll.
    rates: RwLock<HashMap<String, Arc<Rates>>>,
}

/// Longest span served from raw samples before switching to hourly rollups.
const RAW_SPAN: i64 = 8 * 86400;
/// Graphs are thinned to about this many points.
pub const MAX_POINTS: usize = 600;

#[derive(Debug, Clone)]
pub struct DeviceState {
    pub ts: i64,
    pub ok: bool,
    pub error: Option<String>,
    pub snapshot: Option<Arc<Snapshot>>,
}

#[derive(Debug, Serialize, Clone, Default)]
pub struct RatePoint {
    pub ts: i64,
    pub in_bps: f64,
    pub out_bps: f64,
    /// Packets per second (unicast).
    pub in_pps: f64,
    pub out_pps: f64,
    /// Errors per second.
    pub in_err: f64,
    pub out_err: f64,
}

#[derive(Debug, Serialize, Clone)]
pub struct DevPoint {
    pub ts: i64,
    pub cpu: Option<f64>,
    pub mem: Option<f64>,
    pub clients: Option<f64>,
    /// Fraction of polls that succeeded in this point (1 = reachable).
    pub up: f64,
}

#[derive(Debug, Serialize, Clone)]
pub struct ValuePoint {
    pub ts: i64,
    pub v: f64,
}

#[derive(Debug, Serialize)]
pub struct Availability {
    /// Percent reachable over the whole window (None when never polled).
    pub pct: Option<f64>,
    /// One entry per day, oldest first.
    pub days: Vec<DayAvail>,
}

#[derive(Debug, Serialize)]
pub struct DayAvail {
    pub ts: i64,
    pub pct: Option<f64>,
}

/// One raw counter sample of an interface.
#[derive(Clone)]
struct IfRow {
    ts: i64,
    in_oct: Option<i64>,
    out_oct: Option<i64>,
    in_err: Option<i64>,
    out_err: Option<i64>,
    in_pkts: Option<i64>,
    out_pkts: Option<i64>,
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

/// A received syslog message, ready to store.
pub struct SyslogMsg {
    pub ts: i64,
    pub device: String,
    pub source: String,
    pub parsed: crate::syslog::Parsed,
}

#[derive(Debug, Serialize)]
pub struct SyslogEntry {
    pub id: i64,
    pub ts: i64,
    pub device: String,
    pub source: String,
    pub facility: u8,
    pub severity: u8,
    pub level: &'static str,
    pub program: String,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct ActiveAlert {
    pub device: String,
    pub key: String,
    pub severity: String,
    pub message: String,
    pub since: i64,
    /// Set while someone has acknowledged the alert. Cleared when it recovers or gets worse.
    pub ack_ts: Option<i64>,
    pub ack_by: Option<String>,
    pub ack_note: Option<String>,
}

impl ActiveAlert {
    pub fn acked(&self) -> bool {
        self.ack_ts.is_some()
    }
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
        restrict_permissions(path)?;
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
            CREATE TABLE IF NOT EXISTS sensor_samples (
                device TEXT NOT NULL, sensor TEXT NOT NULL, ts INTEGER NOT NULL, value REAL NOT NULL);
            CREATE INDEX IF NOT EXISTS sensor_samples_idx ON sensor_samples(device, sensor, ts);
            CREATE TABLE IF NOT EXISTS if_hourly (
                device TEXT NOT NULL, ifname TEXT NOT NULL, ts INTEGER NOT NULL,
                in_bps REAL, out_bps REAL, in_pps REAL, out_pps REAL, in_err REAL, out_err REAL,
                PRIMARY KEY(device, ifname, ts));
            CREATE TABLE IF NOT EXISTS dev_hourly (
                device TEXT NOT NULL, ts INTEGER NOT NULL, cpu REAL, mem REAL, clients REAL,
                up REAL NOT NULL, n INTEGER NOT NULL, PRIMARY KEY(device, ts));
            CREATE TABLE IF NOT EXISTS sensor_hourly (
                device TEXT NOT NULL, sensor TEXT NOT NULL, ts INTEGER NOT NULL, value REAL NOT NULL,
                PRIMARY KEY(device, sensor, ts));
            CREATE TABLE IF NOT EXISTS devices_meta (device TEXT PRIMARY KEY, first_seen INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS syslog (
                id INTEGER PRIMARY KEY AUTOINCREMENT, ts INTEGER NOT NULL, device TEXT NOT NULL, source TEXT NOT NULL,
                facility INTEGER NOT NULL, severity INTEGER NOT NULL, program TEXT NOT NULL, message TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS syslog_dev_idx ON syslog(device, id);
            CREATE TABLE IF NOT EXISTS alerts (
                device TEXT NOT NULL, key TEXT NOT NULL, severity TEXT NOT NULL, message TEXT NOT NULL,
                since INTEGER NOT NULL, PRIMARY KEY(device, key));
            "#,
        )?;
        // 0.0.7: acknowledgement on alerts.
        let has_ack: bool = db.prepare_cached("SELECT 1 FROM pragma_table_info('alerts') WHERE name = 'ack_ts'")?.exists([])?;
        if !has_ack {
            db.execute_batch("ALTER TABLE alerts ADD COLUMN ack_ts INTEGER; ALTER TABLE alerts ADD COLUMN ack_by TEXT; ALTER TABLE alerts ADD COLUMN ack_note TEXT;")?;
        }
        // 0.0.3: packet counters on interface samples.
        let has_pkts: bool = db
            .prepare("SELECT 1 FROM pragma_table_info('if_samples') WHERE name = 'in_pkts'")?
            .exists([])?;
        if !has_pkts {
            db.execute_batch("ALTER TABLE if_samples ADD COLUMN in_pkts INTEGER; ALTER TABLE if_samples ADD COLUMN out_pkts INTEGER;")?;
        }
        // 0.0.11: the hourly rollup and pruning select by time alone; without these they read
        // every sample ever stored.
        db.execute_batch(
            "CREATE INDEX IF NOT EXISTS if_samples_ts ON if_samples(ts);
             CREATE INDEX IF NOT EXISTS dev_samples_ts ON dev_samples(ts);
             CREATE INDEX IF NOT EXISTS sensor_samples_ts ON sensor_samples(ts);
             CREATE INDEX IF NOT EXISTS events_dev_idx ON events(device, id);",
        )?;
        // Devices polled before 0.0.3: "first seen" is their oldest sample.
        db.execute(
            "INSERT INTO devices_meta(device, first_seen) SELECT device, MIN(ts) FROM dev_samples WHERE true GROUP BY device
             ON CONFLICT(device) DO UPDATE SET first_seen = MIN(first_seen, excluded.first_seen)",
            [],
        )?;
        db.set_prepared_statement_cache_capacity(64);
        Ok(Store { db: Mutex::new(db), raw_days: 30, states: Default::default(), rates: Default::default() })
    }

    /// How many days of raw samples `prune_samples` keeps; used to pick raw vs. hourly data.
    pub fn with_raw_days(mut self, days: u32) -> Store {
        self.raw_days = days.max(1) as i64;
        self
    }

    fn hourly(&self, from: i64, to: i64) -> bool {
        to - from > RAW_SPAN || from < now() - self.raw_days * 86400 + 3600
    }

    /// When this device was first polled.
    pub fn first_seen(&self, device: &str) -> Result<Option<i64>> {
        let db = self.db.lock().unwrap();
        Ok(db.query_row("SELECT first_seen FROM devices_meta WHERE device=?1", [device], |r| r.get(0)).optional()?)
    }

    /// The latest poll result of a device (None before its first poll).
    pub fn state(&self, device: &str) -> Result<Option<Arc<DeviceState>>> {
        if let Some(s) = self.states.read().unwrap().get(device) {
            return Ok(Some(s.clone()));
        }
        let db = self.db.lock().unwrap();
        self.load_state(&db, device)
    }

    fn load_state(&self, db: &Connection, device: &str) -> Result<Option<Arc<DeviceState>>> {
        if let Some(s) = self.states.read().unwrap().get(device) {
            return Ok(Some(s.clone()));
        }
        let st = db
            .query_row("SELECT ts, ok, error, snapshot FROM state WHERE device = ?1", [device], |r| {
                Ok(DeviceState {
                    ts: r.get(0)?,
                    ok: r.get(1)?,
                    error: r.get(2)?,
                    snapshot: r.get::<_, Option<String>>(3)?.and_then(|s| serde_json::from_str(&s).ok()).map(Arc::new),
                })
            })
            .optional()?
            .map(Arc::new);
        if let Some(s) = &st {
            self.states.write().unwrap().insert(device.to_string(), s.clone());
        }
        Ok(st)
    }

    /// Drop a deleted device's last state and active alerts. History and backups stay.
    pub fn forget(&self, device: &str) -> Result<()> {
        let db = self.db.lock().unwrap();
        db.execute("DELETE FROM state WHERE device=?1", [device])?;
        db.execute("DELETE FROM alerts WHERE device=?1", [device])?;
        self.states.write().unwrap().remove(device);
        self.rates.write().unwrap().remove(device);
        Ok(())
    }

    /// Record a poll result, its samples, and up/down + port change events.
    pub fn record_poll(&self, device: &str, result: &Result<Snapshot>) -> Result<()> {
        let ts = now();
        let mut db = self.db.lock().unwrap();
        let prev = self.load_state(&db, device)?;
        let tx = db.transaction()?;
        tx.execute("INSERT OR IGNORE INTO devices_meta(device, first_seen) VALUES (?1, ?2)", params![device, ts])?;
        match result {
            Ok(snap) => {
                tx.execute(
                    "INSERT INTO state(device, ts, ok, error, snapshot) VALUES (?1, ?2, 1, NULL, ?3)
                     ON CONFLICT(device) DO UPDATE SET ts = excluded.ts, ok = 1, error = NULL, snapshot = excluded.snapshot",
                    params![device, ts, serde_json::to_string(snap)?],
                )?;
                {
                    let mut st = tx.prepare_cached(
                        "INSERT INTO if_samples(device, ifname, ts, in_oct, out_oct, in_err, out_err, in_pkts, out_pkts) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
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
                            i.out_errors.map(|v| v as i64),
                            i.in_pkts.map(|v| v as i64),
                            i.out_pkts.map(|v| v as i64)
                        ])?;
                    }
                    let mut st = tx.prepare_cached("INSERT INTO sensor_samples(device, sensor, ts, value) VALUES (?1,?2,?3,?4)")?;
                    for s in &snap.sensors {
                        if let Some(v) = s.value.filter(|v| v.is_finite()) {
                            st.execute(params![device, sensor_key(s), ts, v])?;
                        }
                    }
                }
                // An empty list can also be a failed request; the access points' own counts tell a real zero.
                let clients = if snap.clients.is_empty() {
                    snap.managed.iter().filter_map(|m| m.clients.map(i64::from)).reduce(|a, b| a + b)
                } else {
                    Some(snap.clients.len() as i64)
                };
                tx.execute(
                    "INSERT INTO dev_samples(device, ts, cpu, mem, clients, up) VALUES (?1, ?2, ?3, ?4, ?5, 1)",
                    params![device, ts, snap.facts.cpu_pct, snap.facts.mem_pct, clients],
                )?;
                if let Some(p) = &prev {
                    if !p.ok {
                        ev(&tx, ts, device, "ok", "device is reachable again")?;
                    }
                    if let Some(ps) = &p.snapshot {
                        let before: HashMap<&str, &crate::model::Interface> = ps.interfaces.iter().map(|o| (o.name.as_str(), o)).collect();
                        for i in &snap.interfaces {
                            if let Some(old) = before.get(i.name.as_str()) {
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
        sync_alerts(&tx, ts, device, &crate::alerts::evaluate(result))?;
        tx.commit()?;
        let state = match result {
            Ok(snap) => DeviceState { ts, ok: true, error: None, snapshot: Some(Arc::new(snap.clone())) },
            Err(e) => DeviceState { ts, ok: false, error: Some(format!("{e:#}")), snapshot: prev.and_then(|p| p.snapshot.clone()) },
        };
        self.states.write().unwrap().insert(device.to_string(), Arc::new(state));
        self.rates.write().unwrap().remove(device);
        Ok(())
    }

    /// Store a batch of syslog messages in one transaction.
    pub fn add_syslog(&self, batch: &[SyslogMsg]) -> Result<()> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        {
            let mut st = tx.prepare_cached(
                "INSERT INTO syslog(ts, device, source, facility, severity, program, message) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            )?;
            for m in batch {
                let msg: String = m.parsed.message.chars().take(4000).collect();
                let prog: String = m.parsed.program.chars().take(64).collect();
                st.execute(params![m.ts, m.device, m.source, m.parsed.facility, m.parsed.severity, prog, msg])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Keep only the newest messages.
    pub fn trim_syslog(&self) -> Result<()> {
        self.trim_syslog_to(SYSLOG_MAX_ROWS)
    }

    fn trim_syslog_to(&self, rows: i64) -> Result<()> {
        let db = self.db.lock().unwrap();
        db.execute("DELETE FROM syslog WHERE id <= (SELECT MAX(id) FROM syslog) - ?1", [rows])?;
        Ok(())
    }

    /// Newest syslog messages, optionally for one device, at or above a severity
    /// (0 = emergency … 7 = debug) and containing `q`.
    pub fn syslog(&self, device: Option<&str>, max_severity: u8, q: Option<&str>, limit: i64) -> Result<Vec<SyslogEntry>> {
        let db = self.db.lock().unwrap();
        let like = q.filter(|q| !q.is_empty()).map(|q| format!("%{}%", q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")));
        let mut st = db.prepare_cached(
            "SELECT id, ts, device, source, facility, severity, program, message FROM syslog
             WHERE (?1 IS NULL OR device=?1) AND severity <= ?2
               AND (?3 IS NULL OR message LIKE ?3 ESCAPE '\\' OR program LIKE ?3 ESCAPE '\\' OR device LIKE ?3 ESCAPE '\\')
             ORDER BY id DESC LIMIT ?4",
        )?;
        let v = st
            .query_map(params![device, max_severity, like, limit], |r| {
                let sev: u8 = r.get(5)?;
                Ok(SyslogEntry {
                    id: r.get(0)?,
                    ts: r.get(1)?,
                    device: r.get(2)?,
                    source: r.get(3)?,
                    facility: r.get(4)?,
                    severity: sev,
                    level: crate::syslog::LEVELS[(sev as usize).min(7)],
                    program: r.get(6)?,
                    message: r.get(7)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(v)
    }

    /// When the device last answered a poll.
    pub fn last_up(&self, device: &str) -> Result<Option<i64>> {
        if let Some(s) = self.state(device)?.filter(|s| s.ok) {
            return Ok(Some(s.ts));
        }
        let db = self.db.lock().unwrap();
        let mut st = db.prepare_cached("SELECT ts FROM dev_samples WHERE device=?1 AND up=1 ORDER BY ts DESC LIMIT 1")?;
        Ok(st.query_row([device], |r| r.get(0)).optional()?)
    }

    /// Active alerts, worst first.
    pub fn alerts(&self, device: Option<&str>) -> Result<Vec<ActiveAlert>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare_cached(
            "SELECT device, key, severity, message, since, ack_ts, ack_by, ack_note FROM alerts WHERE (?1 IS NULL OR device=?1)
             ORDER BY ack_ts IS NOT NULL, severity = 'critical' DESC, since DESC",
        )?;
        let v = st
            .query_map([device], |r| {
                Ok(ActiveAlert {
                    device: r.get(0)?,
                    key: r.get(1)?,
                    severity: r.get(2)?,
                    message: r.get(3)?,
                    since: r.get(4)?,
                    ack_ts: r.get(5)?,
                    ack_by: r.get(6)?,
                    ack_note: r.get(7)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(v)
    }

    /// Acknowledge (or with `ack = false`, un-acknowledge) an active alert. Returns false if
    /// the alert isn't active any more.
    pub fn ack_alert(&self, device: &str, key: &str, ack: bool, by: &str, note: &str) -> Result<bool> {
        let db = self.db.lock().unwrap();
        let n = if ack {
            db.execute(
                "UPDATE alerts SET ack_ts=?3, ack_by=?4, ack_note=?5 WHERE device=?1 AND key=?2",
                params![device, key, now(), by, (!note.trim().is_empty()).then(|| note.trim())],
            )?
        } else {
            db.execute("UPDATE alerts SET ack_ts=NULL, ack_by=NULL, ack_note=NULL WHERE device=?1 AND key=?2", params![device, key])?
        };
        if n > 0 {
            let msg = db.query_row("SELECT message FROM alerts WHERE device=?1 AND key=?2", params![device, key], |r| r.get::<_, String>(0))?;
            let what = if ack { format!("alert acknowledged by {by}: {msg}") } else { format!("alert acknowledgement removed: {msg}") };
            let what = if ack && !note.trim().is_empty() { format!("{what} ({})", note.trim()) } else { what };
            ev(&db, now(), device, "info", &what)?;
        }
        Ok(n > 0)
    }

    pub fn event(&self, device: &str, severity: &str, message: &str) -> Result<()> {
        let db = self.db.lock().unwrap();
        ev(&db, now(), device, severity, message)
    }

    /// In/out rates of one port between `from` and `to` (unix seconds).
    pub fn port_rates(&self, device: &str, ifname: &str, from: i64, to: i64) -> Result<Vec<RatePoint>> {
        let pts = self.port_rates_full(device, ifname, from, to)?;
        Ok(thin(pts, from, to, MAX_POINTS, |p| p.ts, avg_rates))
    }

    fn port_rates_full(&self, device: &str, ifname: &str, from: i64, to: i64) -> Result<Vec<RatePoint>> {
        let db = self.db.lock().unwrap();
        if self.hourly(from, to) {
            let mut st = db.prepare_cached(
                "SELECT ts, in_bps, out_bps, in_pps, out_pps, in_err, out_err FROM if_hourly
                 WHERE device=?1 AND ifname=?2 AND ts>=?3 AND ts<=?4 ORDER BY ts",
            )?;
            let v = st
                .query_map(params![device, ifname, from, to], |r| {
                    let f = |i| r.get::<_, Option<f64>>(i).map(|v| v.unwrap_or(0.0));
                    Ok(RatePoint { ts: r.get(0)?, in_bps: f(1)?, out_bps: f(2)?, in_pps: f(3)?, out_pps: f(4)?, in_err: f(5)?, out_err: f(6)? })
                })?
                .collect::<Result<_, _>>()?;
            return Ok(v);
        }
        let mut st = db.prepare_cached(
            "SELECT ts, in_oct, out_oct, in_err, out_err, in_pkts, out_pkts FROM if_samples
             WHERE device=?1 AND ifname=?2 AND ts>=?3 AND ts<=?4 ORDER BY ts",
        )?;
        let rows: Vec<IfRow> = st.query_map(params![device, ifname, from, to], if_row)?.collect::<Result<_, _>>()?;
        Ok(rates(&rows))
    }

    /// Summed traffic of the given ports (the device's "overall traffic").
    pub fn traffic(&self, device: &str, ifnames: &[String], from: i64, to: i64) -> Result<Vec<RatePoint>> {
        let mut acc: std::collections::BTreeMap<i64, RatePoint> = Default::default();
        for n in ifnames {
            for p in self.port_rates_full(device, n, from, to)? {
                let e = acc.entry(p.ts).or_insert_with(|| RatePoint { ts: p.ts, ..Default::default() });
                e.in_bps += p.in_bps;
                e.out_bps += p.out_bps;
                e.in_pps += p.in_pps;
                e.out_pps += p.out_pps;
                e.in_err += p.in_err;
                e.out_err += p.out_err;
            }
        }
        Ok(thin(acc.into_values().collect(), from, to, MAX_POINTS, |p| p.ts, avg_rates))
    }

    pub fn dev_series(&self, device: &str, from: i64, to: i64) -> Result<Vec<DevPoint>> {
        let db = self.db.lock().unwrap();
        let sql = if self.hourly(from, to) {
            "SELECT ts, cpu, mem, clients, up FROM dev_hourly WHERE device=?1 AND ts>=?2 AND ts<=?3 ORDER BY ts"
        } else {
            "SELECT ts, cpu, mem, clients, up FROM dev_samples WHERE device=?1 AND ts>=?2 AND ts<=?3 ORDER BY ts"
        };
        let mut st = db.prepare_cached(sql)?;
        let v: Vec<DevPoint> = st
            .query_map(params![device, from, to], |r| {
                Ok(DevPoint { ts: r.get(0)?, cpu: r.get(1)?, mem: r.get(2)?, clients: r.get(3)?, up: r.get(4)? })
            })?
            .collect::<Result<_, _>>()?;
        Ok(thin(v, from, to, MAX_POINTS, |p| p.ts, |b| DevPoint {
            ts: b.last().unwrap().ts,
            cpu: mean(b.iter().filter_map(|p| p.cpu)),
            mem: mean(b.iter().filter_map(|p| p.mem)),
            clients: mean(b.iter().filter_map(|p| p.clients)),
            up: mean(b.iter().map(|p| p.up)).unwrap_or(0.0),
        }))
    }

    pub fn sensor_series(&self, device: &str, sensor: &str, from: i64, to: i64, points: usize) -> Result<Vec<ValuePoint>> {
        let db = self.db.lock().unwrap();
        let sql = if self.hourly(from, to) {
            "SELECT ts, value FROM sensor_hourly WHERE device=?1 AND sensor=?2 AND ts>=?3 AND ts<=?4 ORDER BY ts"
        } else {
            "SELECT ts, value FROM sensor_samples WHERE device=?1 AND sensor=?2 AND ts>=?3 AND ts<=?4 ORDER BY ts"
        };
        let mut st = db.prepare_cached(sql)?;
        let v: Vec<ValuePoint> =
            st.query_map(params![device, sensor, from, to], |r| Ok(ValuePoint { ts: r.get(0)?, v: r.get(1)? }))?.collect::<Result<_, _>>()?;
        Ok(thin(v, from, to, points, |p| p.ts, |b| ValuePoint { ts: b.last().unwrap().ts, v: mean(b.iter().map(|p| p.v)).unwrap_or(0.0) }))
    }

    /// Daily reachability for the last `days` days (24-hour windows ending now).
    pub fn availability(&self, device: &str, days: i64) -> Result<Availability> {
        let end = now();
        let from = end - days * 86400;
        let db = self.db.lock().unwrap();
        let rolled: i64 = db.query_row("SELECT value FROM meta WHERE key='rollup_until'", [], |r| r.get(0)).optional()?.unwrap_or(0);
        // (ts, up fraction, weight)
        let mut pts: Vec<(i64, f64, f64)> = Vec::new();
        {
            let mut st = db.prepare_cached("SELECT ts, up, n FROM dev_hourly WHERE device=?1 AND ts>=?2 AND ts<?3")?;
            for r in st.query_map(params![device, from, rolled], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? as f64)))? {
                pts.push(r?);
            }
            let mut st = db.prepare_cached("SELECT ts, up FROM dev_samples WHERE device=?1 AND ts>=?2")?;
            for r in st.query_map(params![device, from.max(rolled)], |r| Ok((r.get(0)?, r.get::<_, f64>(1)?, 1.0)))? {
                pts.push(r?);
            }
        }
        let mut sum = vec![(0.0f64, 0.0f64); days as usize];
        for (ts, up, w) in &pts {
            let i = ((ts - from) / 86400).clamp(0, days - 1) as usize;
            sum[i].0 += up * w;
            sum[i].1 += w;
        }
        let (tu, tw) = sum.iter().fold((0.0, 0.0), |a, b| (a.0 + b.0, a.1 + b.1));
        Ok(Availability {
            pct: (tw > 0.0).then(|| tu / tw * 100.0),
            days: sum
                .iter()
                .enumerate()
                .map(|(i, (u, w))| DayAvail { ts: from + i as i64 * 86400, pct: (*w > 0.0).then(|| u / w * 100.0) })
                .collect(),
        })
    }

    /// Roll completed hours of raw samples up into the hourly tables, which outlive the
    /// raw samples so graphs can reach back years. Safe to call repeatedly.
    pub fn rollup(&self) -> Result<usize> {
        let mut db = self.db.lock().unwrap();
        let end = now() / 3600 * 3600;
        let done: Option<i64> = db.query_row("SELECT value FROM meta WHERE key='rollup_until'", [], |r| r.get(0)).optional()?;
        let mut h = match done {
            Some(d) => d,
            None => db
                .query_row("SELECT MIN(ts) FROM dev_samples", [], |r| r.get::<_, Option<i64>>(0))?
                .map(|t| t / 3600 * 3600)
                .unwrap_or(end),
        };
        let mut n = 0;
        // Bound the work per call; a long backlog is worked off over several calls.
        while h < end && n < 24 * 14 {
            let tx = db.transaction()?;
            rollup_hour(&tx, h)?;
            h += 3600;
            n += 1;
            tx.execute("INSERT INTO meta(key, value) VALUES ('rollup_until', ?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value", [h])?;
            tx.commit()?;
        }
        Ok(n)
    }

    /// Latest rates per interface (from the last two samples within the last hour).
    pub fn current_rates(&self, device: &str) -> Result<Arc<Rates>> {
        if let Some(r) = self.rates.read().unwrap().get(device) {
            return Ok(r.clone());
        }
        let db = self.db.lock().unwrap();
        let mut last: Vec<(String, Vec<IfRow>)> = Vec::new();
        if let Some(snap) = self.load_state(&db, device)?.and_then(|s| s.snapshot.clone()) {
            // Newest samples of each port, straight from the index. One spare in case two polls
            // ran within the same second.
            let mut st = db.prepare_cached(
                "SELECT ts, in_oct, out_oct, in_err, out_err, in_pkts, out_pkts FROM if_samples
                 WHERE device=?1 AND ifname=?2 ORDER BY ts DESC LIMIT 3",
            )?;
            for i in &snap.interfaces {
                let mut rows: Vec<IfRow> = st.query_map([device, i.name.as_str()], if_row)?.collect::<Result<_, _>>()?;
                rows.dedup_by_key(|r| r.ts);
                rows.truncate(2);
                rows.reverse();
                last.push((i.name.clone(), rows));
            }
        }
        let newest = last.iter().filter_map(|(_, r)| r.last()).map(|r| r.ts).max().unwrap_or(0);
        let out: Rates = last
            .into_iter()
            .filter(|(_, r)| r.first().is_some_and(|r| r.ts >= newest - 3600))
            .filter_map(|(name, r)| Some((name, rates(&r).pop()?)))
            .collect();
        let out = Arc::new(out);
        self.rates.write().unwrap().insert(device.to_string(), out.clone());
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
        let mut st = db.prepare_cached(sql)?;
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
        let mut st = db.prepare_cached("SELECT id, ts, device, severity, message FROM events WHERE (?1 IS NULL OR device=?1) ORDER BY id DESC LIMIT ?2")?;
        let v = st
            .query_map(params![device, limit], |r| Ok(Event { id: r.get(0)?, ts: r.get(1)?, device: r.get(2)?, severity: r.get(3)?, message: r.get(4)? }))?
            .collect::<Result<_, _>>()?;
        Ok(v)
    }

    pub fn audit(&self, device: &str, action: &str, ok: bool, output: &str, actor: &str) -> Result<()> {
        let db = self.db.lock().unwrap();
        let out: String = crate::secrets::redact(&output.chars().take(20_000).collect::<String>());
        db.execute(
            "INSERT INTO audit(ts, device, action, ok, output, actor) VALUES (?1,?2,?3,?4,?5,?6)",
            params![now(), device, action, ok, out, actor],
        )?;
        Ok(())
    }

    pub fn audit_log(&self, limit: i64) -> Result<Vec<AuditEntry>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare_cached("SELECT id, ts, device, action, ok, output, actor FROM audit ORDER BY id DESC LIMIT ?1")?;
        let v = st
            .query_map([limit], |r| {
                Ok(AuditEntry { id: r.get(0)?, ts: r.get(1)?, device: r.get(2)?, action: r.get(3)?, ok: r.get(4)?, output: r.get(5)?, actor: r.get(6)? })
            })?
            .collect::<Result<_, _>>()?;
        Ok(v)
    }

    /// Drop raw samples, events and syslog older than `days`.
    pub fn prune_samples(&self, days: u32) -> Result<()> {
        let cutoff = now() - days as i64 * 86400;
        let db = self.db.lock().unwrap();
        db.execute("DELETE FROM if_samples WHERE ts < ?1", [cutoff])?;
        db.execute("DELETE FROM dev_samples WHERE ts < ?1", [cutoff])?;
        db.execute("DELETE FROM sensor_samples WHERE ts < ?1", [cutoff])?;
        db.execute("DELETE FROM events WHERE ts < ?1", [cutoff])?;
        db.execute("DELETE FROM syslog WHERE ts < ?1", [cutoff])?;
        db.execute("DELETE FROM syslog WHERE id <= (SELECT MAX(id) FROM syslog) - ?1", [SYSLOG_MAX_ROWS])?;
        Ok(())
    }

    /// Drop hourly rollups and audit entries older than `history_days`. These tables have no
    /// index on time alone, so this reads them in full; run it daily.
    pub fn prune_history(&self, days: u32, history_days: u32) -> Result<()> {
        let hist = now() - history_days.max(days) as i64 * 86400;
        let db = self.db.lock().unwrap();
        db.execute("DELETE FROM if_hourly WHERE ts < ?1", [hist])?;
        db.execute("DELETE FROM dev_hourly WHERE ts < ?1", [hist])?;
        db.execute("DELETE FROM sensor_hourly WHERE ts < ?1", [hist])?;
        db.execute("DELETE FROM audit WHERE ts < ?1", [hist])?;
        Ok(())
    }
}

/// The database holds configuration backups, which contain password hashes and keys: make it
/// readable by the owner only (SQLite gives its -wal and -shm files the same mode).
fn restrict_permissions(path: &Path) -> Result<()> {
    #[cfg(unix)]
    if path != Path::new(":memory:") {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(path)?;
        for suffix in ["", "-wal", "-shm"] {
            let mut p = path.as_os_str().to_owned();
            p.push(suffix);
            if let Err(e) = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!("cannot restrict permissions of {}: {e}", Path::new(&p).display());
                }
            }
        }
    }
    let _ = path;
    Ok(())
}

/// Replace a device's active alert set, logging an event for each alert that starts or
/// clears. Reachability already has its own events, so `device_down` is silent here.
/// An unreachable device says nothing about its other alerts, so those stay as they are.
fn sync_alerts(db: &Connection, ts: i64, device: &str, now_active: &[crate::alerts::Alert]) -> Result<()> {
    let old: Vec<(String, String, String)> = {
        let mut st = db.prepare_cached("SELECT key, severity, message FROM alerts WHERE device=?1")?;
        st.query_map([device], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?
    };
    let down = now_active.iter().any(|a| a.key == "device_down");
    for (key, _, msg) in &old {
        if !down && !now_active.iter().any(|a| &a.key == key) {
            db.execute("DELETE FROM alerts WHERE device=?1 AND key=?2", params![device, key])?;
            if key != "device_down" {
                ev(db, ts, device, "ok", &format!("recovered: {msg}"))?;
            }
        }
    }
    for a in now_active {
        match old.iter().find(|o| o.0 == a.key) {
            None => {
                db.execute(
                    "INSERT INTO alerts(device, key, severity, message, since) VALUES (?1,?2,?3,?4,?5)",
                    params![device, a.key, a.severity, a.message, ts],
                )?;
                if a.key != "device_down" {
                    ev(db, ts, device, a.severity, &format!("alert: {}", a.message))?;
                }
            }
            Some(o) => {
                if o.1 != a.severity && a.key != "device_down" {
                    ev(db, ts, device, a.severity, &format!("alert now {}: {}", a.severity, a.message))?;
                }
                // An acknowledged warning that turns critical needs attention again.
                if o.1 != "critical" && a.severity == "critical" {
                    db.execute("UPDATE alerts SET ack_ts=NULL, ack_by=NULL, ack_note=NULL WHERE device=?1 AND key=?2", params![device, a.key])?;
                }
                db.execute("UPDATE alerts SET severity=?3, message=?4 WHERE device=?1 AND key=?2", params![device, a.key, a.severity, a.message])?;
            }
        }
    }
    Ok(())
}

fn ev(db: &Connection, ts: i64, device: &str, sev: &str, msg: &str) -> Result<()> {
    db.execute("INSERT INTO events(ts, device, severity, message) VALUES (?1,?2,?3,?4)", params![ts, device, sev, msg])?;
    Ok(())
}

/// Stable key for a sensor's history: "class:name".
pub fn sensor_key(s: &crate::model::Sensor) -> String {
    format!("{}:{}", s.class, s.name)
}

fn if_row(r: &rusqlite::Row) -> rusqlite::Result<IfRow> {
    Ok(IfRow { ts: r.get(0)?, in_oct: r.get(1)?, out_oct: r.get(2)?, in_err: r.get(3)?, out_err: r.get(4)?, in_pkts: r.get(5)?, out_pkts: r.get(6)? })
}

fn rollup_hour(db: &Connection, h: i64) -> Result<()> {
    let to = h + 3600;
    // Interfaces: rates need the sample before the hour too.
    let mut st = db.prepare_cached(
        "SELECT device, ifname, ts, in_oct, out_oct, in_err, out_err, in_pkts, out_pkts FROM if_samples
         WHERE ts >= ?1 AND ts < ?2 ORDER BY device, ifname, ts",
    )?;
    let rows: Vec<(String, String, IfRow)> = st
        .query_map(params![h - 3600, to], |r| {
            Ok((r.get(0)?, r.get(1)?, IfRow { ts: r.get(2)?, in_oct: r.get(3)?, out_oct: r.get(4)?, in_err: r.get(5)?, out_err: r.get(6)?, in_pkts: r.get(7)?, out_pkts: r.get(8)? }))
        })?
        .collect::<Result<_, _>>()?;
    let mut ins = db.prepare_cached(
        "INSERT OR REPLACE INTO if_hourly(device, ifname, ts, in_bps, out_bps, in_pps, out_pps, in_err, out_err) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
    )?;
    let mut i = 0;
    while i < rows.len() {
        let mut j = i;
        while j < rows.len() && rows[j].0 == rows[i].0 && rows[j].1 == rows[i].1 {
            j += 1;
        }
        let group: Vec<IfRow> = rows[i..j]
            .iter()
            .map(|(_, _, r)| IfRow { ts: r.ts, in_oct: r.in_oct, out_oct: r.out_oct, in_err: r.in_err, out_err: r.out_err, in_pkts: r.in_pkts, out_pkts: r.out_pkts })
            .collect();
        // keep only the sample just before the hour plus the hour itself
        let first = group.iter().rposition(|r| r.ts < h).unwrap_or(0);
        let pts: Vec<RatePoint> = rates(&group[first..]).into_iter().filter(|p| p.ts >= h).collect();
        if !pts.is_empty() {
            let a = avg_rates(&pts);
            ins.execute(params![rows[i].0, rows[i].1, h, a.in_bps, a.out_bps, a.in_pps, a.out_pps, a.in_err, a.out_err])?;
        }
        i = j;
    }
    db.execute(
        "INSERT OR REPLACE INTO dev_hourly(device, ts, cpu, mem, clients, up, n)
         SELECT device, ?1, AVG(cpu), AVG(mem), AVG(clients), AVG(up), COUNT(*) FROM dev_samples
         WHERE ts >= ?1 AND ts < ?2 GROUP BY device",
        params![h, to],
    )?;
    db.execute(
        "INSERT OR REPLACE INTO sensor_hourly(device, sensor, ts, value)
         SELECT device, sensor, ?1, AVG(value) FROM sensor_samples WHERE ts >= ?1 AND ts < ?2 GROUP BY device, sensor",
        params![h, to],
    )?;
    Ok(())
}

fn mean(it: impl Iterator<Item = f64>) -> Option<f64> {
    let (s, n) = it.fold((0.0, 0usize), |a, v| (a.0 + v, a.1 + 1));
    (n > 0).then(|| s / n as f64)
}

fn avg_rates(b: &[RatePoint]) -> RatePoint {
    let n = b.len().max(1) as f64;
    let mut a = RatePoint { ts: b.last().map(|p| p.ts).unwrap_or(0), ..Default::default() };
    for p in b {
        a.in_bps += p.in_bps / n;
        a.out_bps += p.out_bps / n;
        a.in_pps += p.in_pps / n;
        a.out_pps += p.out_pps / n;
        a.in_err += p.in_err / n;
        a.out_err += p.out_err / n;
    }
    a
}

/// Thin a time-ordered series to at most `n` points by averaging equal-width time buckets.
fn thin<T>(v: Vec<T>, from: i64, to: i64, n: usize, ts: impl Fn(&T) -> i64, avg: impl Fn(&[T]) -> T) -> Vec<T> {
    if v.len() <= n || n == 0 {
        return v;
    }
    let span = (to - from).max(1) as i128;
    let mut out = Vec::with_capacity(n);
    let mut start = 0;
    let bucket = |t: i64| (t - from) as i128 * n as i128 / span;
    for i in 1..=v.len() {
        if i == v.len() || bucket(ts(&v[i])) != bucket(ts(&v[start])) {
            out.push(avg(&v[start..i]));
            start = i;
        }
    }
    out
}

/// Counter samples to per-second rates (bits/s for octets). Resets/wraps are skipped.
fn rates(rows: &[IfRow]) -> Vec<RatePoint> {
    rows.windows(2)
        .filter_map(|w| {
            let (a, b) = (&w[0], &w[1]);
            let dt = (b.ts - a.ts) as f64;
            if dt <= 0.0 {
                return None;
            }
            let d = |x: Option<i64>, y: Option<i64>| match (x, y) {
                (Some(x), Some(y)) if y >= x => Some((y - x) as f64 / dt),
                (Some(_), Some(_)) => None, // counter reset or wrap
                _ => Some(0.0),
            };
            Some(RatePoint {
                ts: b.ts,
                in_bps: d(a.in_oct, b.in_oct)? * 8.0,
                out_bps: d(a.out_oct, b.out_oct)? * 8.0,
                in_pps: d(a.in_pkts, b.in_pkts).unwrap_or(0.0),
                out_pps: d(a.out_pkts, b.out_pkts).unwrap_or(0.0),
                in_err: d(a.in_err, b.in_err).unwrap_or(0.0),
                out_err: d(a.out_err, b.out_err).unwrap_or(0.0),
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
        let row = |ts, i, o, p| IfRow { ts, in_oct: Some(i), out_oct: Some(o), in_err: Some(0), out_err: Some(0), in_pkts: Some(p), out_pkts: None };
        let r = rates(&[row(0, 0, 0, 0), row(10, 1250, 2500, 50), row(20, 10, 10, 60)]);
        assert_eq!(r.len(), 1); // second interval is a counter reset
        assert_eq!(r[0].in_bps, 1000.0);
        assert_eq!(r[0].out_bps, 2000.0);
        assert_eq!(r[0].in_pps, 5.0);
    }

    #[test]
    fn alerts_survive_an_outage() {
        let s = tmp();
        let mut full = Snapshot::default();
        full.storage.push(crate::model::Usage { name: "flash".into(), used: 96, total: 100 });
        let recovered = || s.events(None, 50).unwrap().iter().filter(|e| e.message.starts_with("recovered")).count();
        s.record_poll("sw", &Ok(full.clone())).unwrap();
        s.ack_alert("sw", "storage:flash", true, "me", "known").unwrap();
        s.record_poll("sw", &Err(anyhow::anyhow!("timeout"))).unwrap();
        assert_eq!(s.alerts(None).unwrap().len(), 2, "unreachable is added, the disk alert stays");
        s.record_poll("sw", &Ok(full)).unwrap();
        let a = s.alerts(None).unwrap();
        assert!(a.len() == 1 && a[0].acked());
        assert_eq!(recovered(), 0);
        s.record_poll("sw", &Ok(Snapshot::default())).unwrap();
        assert!(s.alerts(None).unwrap().is_empty());
        assert_eq!(recovered(), 1);
    }

    #[test]
    fn zero_clients_is_not_a_gap() {
        let s = tmp();
        let ap = |clients| Snapshot { managed: vec![crate::model::ManagedDevice { clients, ..Default::default() }], ..Default::default() };
        for (device, snap) in [("quiet", ap(Some(0))), ("unknown", ap(None)), ("switch", Snapshot::default())] {
            s.record_poll(device, &Ok(snap)).unwrap();
        }
        let clients = |d| s.dev_series(d, now() - 60, now() + 60).unwrap()[0].clients;
        assert_eq!((clients("quiet"), clients("unknown"), clients("switch")), (Some(0.0), None, None));
    }

    #[test]
    fn thinning() {
        let v: Vec<ValuePoint> = (0..1000).map(|i| ValuePoint { ts: i, v: 1.0 }).collect();
        let t = thin(v, 0, 1000, 100, |p| p.ts, |b| ValuePoint { ts: b[0].ts, v: b.len() as f64 });
        assert_eq!(t.len(), 100);
        assert!(t.iter().all(|p| p.v == 10.0));
    }

    #[test]
    fn rollup_and_availability() {
        let s = tmp();
        let h = (now() / 3600 - 3) * 3600;
        {
            let db = s.db.lock().unwrap();
            for k in 0..12 {
                let ts = h + k * 300;
                db.execute(
                    "INSERT INTO if_samples(device, ifname, ts, in_oct, out_oct, in_pkts, out_pkts) VALUES ('sw','g1',?1,?2,?3,?4,?4)",
                    params![ts, k * 300 * 1000, k * 300 * 500, k * 300 * 10],
                )
                .unwrap();
                db.execute("INSERT INTO dev_samples(device, ts, cpu, up) VALUES ('sw', ?1, 10, ?2)", params![ts, (k % 4 != 0) as i64]).unwrap();
                db.execute("INSERT INTO sensor_samples(device, sensor, ts, value) VALUES ('sw','temperature:cpu',?1,40)", [ts]).unwrap();
            }
        }
        assert!(s.rollup().unwrap() >= 3);
        assert_eq!(s.rollup().unwrap(), 0, "nothing left to roll up");
        let db = s.db.lock().unwrap();
        let (bps, pps): (f64, f64) = db.query_row("SELECT in_bps, in_pps FROM if_hourly WHERE ts=?1", [h], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(bps.round(), 8000.0);
        assert_eq!(pps.round(), 10.0);
        let up: f64 = db.query_row("SELECT up FROM dev_hourly WHERE ts=?1", [h], |r| r.get(0)).unwrap();
        assert_eq!(up, 0.75);
        drop(db);
        let a = s.availability("sw", 90).unwrap();
        assert_eq!(a.days.len(), 90);
        assert_eq!(a.pct.map(|p| p.round()), Some(75.0));
        // 2-week range comes from the hourly table
        let long = s.port_rates("sw", "g1", now() - 14 * 86400, now()).unwrap();
        assert_eq!(long.len(), 1);
        assert_eq!(s.sensor_series("sw", "temperature:cpu", now() - 14 * 86400, now(), 100).unwrap()[0].v, 40.0);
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
