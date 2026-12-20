//! Shared application state plus the background poller and the backup scheduler.

use crate::config::{BackupPolicy, Config};
use crate::drivers::Node;
use crate::model::{Action, ActionResult};
use crate::store::{self, Store};
use anyhow::{Context, Result, bail};
use chrono::{Local, NaiveTime, TimeZone};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::sync::{Mutex, Semaphore};

pub struct Engine {
    pub cfg: Config,
    nodes: RwLock<BTreeMap<String, Arc<Node>>>,
    /// Devices added in the dashboard (stored encrypted in `<data_dir>/devices.toml`).
    app_devices: RwLock<BTreeSet<String>>,
    pub store: Arc<Store>,
    /// Last scheduled backup attempt per device (unix seconds), to space out retries.
    backup_attempts: Mutex<HashMap<String, i64>>,
    /// Serialises actions per device so two changes never interleave on one CLI.
    locks: std::sync::Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// Serialises writes of devices.toml.
    save_lock: Mutex<()>,
}

#[derive(serde::Deserialize, serde::Serialize, Default)]
struct DeviceFile {
    #[serde(default, rename = "device")]
    devices: Vec<crate::config::DeviceConfig>,
}

impl Engine {
    pub fn new(cfg: Config) -> Result<Arc<Engine>> {
        std::fs::create_dir_all(&cfg.server.data_dir).with_context(|| format!("creating {}", cfg.server.data_dir.display()))?;
        crate::ssh::init_known_hosts(&cfg.server.data_dir);
        crate::crypto::init(&cfg.server.data_dir)?;
        let store = Arc::new(Store::open(&cfg.server.data_dir.join("netctl.db"))?.with_raw_days(cfg.server.retention_days));
        let mut nodes = BTreeMap::new();
        for d in &cfg.devices {
            let node = Node::new(d.clone()).with_context(|| format!("device {}", d.name))?;
            nodes.insert(d.name.clone(), Arc::new(node));
        }
        let mut app_devices = BTreeSet::new();
        let path = cfg.server.data_dir.join("devices.toml");
        if path.exists() {
            let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
            let file: DeviceFile = toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
            for d in file.devices {
                if nodes.contains_key(&d.name) {
                    bail!("device {:?} is defined both in the config file and in {}", d.name, path.display());
                }
                app_devices.insert(d.name.clone());
                let name = d.name.clone();
                nodes.insert(name.clone(), Arc::new(Node::new(d).with_context(|| format!("device {name}"))?));
            }
        }
        Ok(Arc::new(Engine {
            cfg,
            nodes: RwLock::new(nodes),
            app_devices: RwLock::new(app_devices),
            store,
            backup_attempts: Mutex::new(HashMap::new()),
            locks: std::sync::Mutex::new(HashMap::new()),
            save_lock: Mutex::new(()),
        }))
    }

    pub fn node(&self, name: &str) -> Result<Arc<Node>> {
        self.nodes.read().unwrap().get(name).cloned().with_context(|| format!("unknown device {name:?}"))
    }

    pub fn names(&self) -> Vec<String> {
        self.nodes.read().unwrap().keys().cloned().collect()
    }

    pub fn all_nodes(&self) -> Vec<(String, Arc<Node>)> {
        self.nodes.read().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    pub fn is_app_device(&self, name: &str) -> bool {
        self.app_devices.read().unwrap().contains(name)
    }

    fn lock_for(&self, name: &str) -> Arc<Mutex<()>> {
        self.locks.lock().unwrap().entry(name.to_string()).or_default().clone()
    }

    pub fn backup_policy(&self, name: &str) -> BackupPolicy {
        self.node(name).ok().and_then(|n| n.cfg.backup.clone()).unwrap_or_else(|| self.cfg.server.backup.clone())
    }

    // ----------------------------------------------------------------------------- devices

    /// Turn a device JSON from the dashboard into a stored config: plaintext secrets
    /// (`{"value": "..."}`) are encrypted, blank ones keep the previous value.
    fn prepare_device(&self, mut input: Value, existing: Option<&crate::config::DeviceConfig>) -> Result<crate::config::DeviceConfig> {
        let old = existing.map(serde_json::to_value).transpose()?;
        crate::secrets::seal(&mut input, old.as_ref())?;
        let d: crate::config::DeviceConfig = serde_json::from_value(input).context("invalid device settings")?;
        crate::config::validate_device(&d)?;
        Ok(d)
    }

    async fn save_app_devices(&self) -> Result<()> {
        let _g = self.save_lock.lock().await;
        let file = {
            let nodes = self.nodes.read().unwrap();
            let apps = self.app_devices.read().unwrap();
            DeviceFile { devices: apps.iter().filter_map(|n| nodes.get(n)).map(|n| n.cfg.clone()).collect() }
        };
        let text = format!(
            "# Devices added in the netctl dashboard. Secrets are encrypted with the master key.\n# Edit in the dashboard; hand edits are fine while netctl is stopped.\n\n{}",
            toml::to_string_pretty(&file)?
        );
        crate::crypto::write_private(&self.cfg.server.data_dir.join("devices.toml"), text.as_bytes())
    }

    pub async fn add_device(self: &Arc<Self>, input: Value, actor: &str) -> Result<String> {
        let d = self.prepare_device(input, None)?;
        let name = d.name.clone();
        let node = Arc::new(Node::new(d)?);
        {
            let mut nodes = self.nodes.write().unwrap();
            if nodes.contains_key(&name) {
                bail!("a device named {name:?} already exists");
            }
            nodes.insert(name.clone(), node);
            self.app_devices.write().unwrap().insert(name.clone());
        }
        self.save_app_devices().await?;
        self.store.audit(&name, "add device", true, "", actor)?;
        self.store.event(&name, "info", &format!("device added by {actor}"))?;
        let me = self.clone();
        let n = name.clone();
        tokio::spawn(async move { let _ = me.poll_one(&n).await; });
        Ok(name)
    }

    pub async fn update_device(self: &Arc<Self>, name: &str, input: Value, actor: &str) -> Result<()> {
        if !self.is_app_device(name) {
            bail!("{name} is defined in the config file; edit it there");
        }
        let old = self.node(name)?;
        let d = self.prepare_device(input, Some(&old.cfg))?;
        if d.name != name {
            bail!("renaming is not supported; delete and add the device instead");
        }
        let node = Arc::new(Node::new(d)?);
        self.nodes.write().unwrap().insert(name.to_string(), node);
        self.save_app_devices().await?;
        self.store.audit(name, "edit device", true, "", actor)?;
        let me = self.clone();
        let n = name.to_string();
        tokio::spawn(async move { let _ = me.poll_one(&n).await; });
        Ok(())
    }

    pub async fn delete_device(&self, name: &str, actor: &str) -> Result<()> {
        if !self.is_app_device(name) {
            bail!("{name} is defined in the config file; remove it there");
        }
        self.nodes.write().unwrap().remove(name);
        self.app_devices.write().unwrap().remove(name);
        self.save_app_devices().await?;
        self.store.audit(name, "delete device", true, "", actor)?;
        Ok(())
    }

    /// Try the settings without saving them. `existing` lets blank secrets reuse stored ones.
    /// Poll with the given settings and, separately, try the SSH login, so the result
    /// says whether SSH works even when SNMP or the API supplied the data.
    pub async fn test_device(&self, input: Value, existing: Option<&str>) -> Result<(Result<crate::model::Snapshot>, Option<Result<String>>)> {
        // Blank secret fields reuse the stored ones, for config-file devices too.
        let old = existing.and_then(|n| self.node(n).ok());
        let d = self.prepare_device(input, old.as_ref().map(|n| &n.cfg))?;
        let node = Node::new(d)?;
        let ssh = async {
            match &node.cli {
                Some(c) => Some(tokio::time::timeout(Duration::from_secs(60), c.login_check()).await.unwrap_or_else(|_| Err(anyhow::anyhow!("SSH login timed out")))),
                None => None,
            }
        };
        Ok(tokio::join!(node.poll(), ssh))
    }

    /// Stored settings with secrets masked, for the edit form.
    pub fn device_settings(&self, name: &str) -> Result<Value> {
        let node = self.node(name)?;
        let mut v = serde_json::to_value(&node.cfg)?;
        crate::secrets::mask(&mut v);
        Ok(v)
    }

    pub async fn poll_one(&self, name: &str) -> Result<()> {
        let node = self.node(name)?;
        let res = node.poll().await;
        if let Err(e) = &res {
            tracing::warn!("poll {name}: {e:#}");
        }
        self.store.record_poll(name, &res)
    }

    pub async fn poll_all(self: &Arc<Self>) {
        let sem = Arc::new(Semaphore::new(self.cfg.server.poll_concurrency.max(1)));
        let mut tasks = Vec::new();
        for name in self.names() {
            let me = self.clone();
            let sem = sem.clone();
            tasks.push(tokio::spawn(async move {
                let _p = sem.acquire().await;
                if let Err(e) = me.poll_one(&name).await {
                    tracing::error!("recording poll of {name}: {e:#}");
                }
            }));
        }
        for t in tasks {
            let _ = t.await;
        }
    }

    /// Run an action with audit logging. Backups are stored and retention applied.
    pub async fn execute(&self, name: &str, action: &Action, actor: &str) -> Result<ActionResult> {
        let node = self.node(name)?;
        let lock = self.lock_for(name);
        let _guard = lock.lock().await;
        let res = node.execute(action).await;
        let summary = serde_json::to_string(action).unwrap_or_default();
        match &res {
            Ok(r) => self.store.audit(name, &summary, r.ok, &r.output, actor)?,
            Err(e) => self.store.audit(name, &summary, false, &format!("{e:#}"), actor)?,
        }
        if action.is_mutating() {
            let ok = res.as_ref().map(|r| r.ok).unwrap_or(false);
            self.store.event(name, if ok { "info" } else { "warning" }, &format!("{} by {actor}: {}", action.name(), if ok { "ok" } else { "failed" }))?;
        }
        res
    }

    /// Pull and store a configuration backup. Returns the new backup id, or None when the
    /// config was unchanged and the policy skips duplicates.
    pub async fn backup(&self, name: &str, trigger: &str) -> Result<Option<i64>> {
        let policy = self.backup_policy(name);
        let r = self.execute(name, &Action::BackupConfig, trigger).await?;
        let Some(cfg) = r.config else { bail!("driver returned no configuration") };
        let skip = policy.skip_unchanged && trigger == "schedule";
        let id = self.store.add_backup(name, &cfg, trigger, skip)?;
        let pruned = self.store.prune_backups(name, policy.keep_last, policy.max_age_days)?;
        if pruned > 0 {
            tracing::info!("{name}: pruned {pruned} old backup(s)");
        }
        match id {
            Some(id) => self.store.event(name, "info", &format!("configuration backup #{id} saved ({trigger})"))?,
            None => tracing::debug!("{name}: configuration unchanged, scheduled backup skipped"),
        }
        Ok(id)
    }

    /// Is a scheduled backup due for this device?
    fn backup_due(&self, policy: &BackupPolicy, last_backup: Option<i64>, last_attempt: Option<i64>, now: i64) -> bool {
        if !policy.enabled {
            return false;
        }
        // Don't hammer a device whose backups fail: retry at most hourly.
        if last_attempt.is_some_and(|a| now - a < 3600) {
            return false;
        }
        let reference = last_backup.max(last_attempt).unwrap_or(0);
        if !policy.at.is_empty() {
            // Most recent scheduled slot (today or yesterday) at or before now.
            let today = Local::now().date_naive();
            let mut latest_slot = 0;
            for t in &policy.at {
                let Ok(tm) = NaiveTime::parse_from_str(t, "%H:%M") else { continue };
                for day in [today, today.pred_opt().unwrap_or(today)] {
                    if let Some(dt) = Local.from_local_datetime(&day.and_time(tm)).earliest() {
                        let ts = dt.timestamp();
                        if ts <= now && ts > latest_slot {
                            latest_slot = ts;
                        }
                    }
                }
            }
            return latest_slot > 0 && reference < latest_slot;
        }
        policy.interval_hours > 0 && now - reference >= policy.interval_hours as i64 * 3600
    }

    pub async fn run_due_backups(self: &Arc<Self>) {
        let now = store::now();
        for name in self.names() {
            let policy = self.backup_policy(&name);
            let last = self.store.last_backup_ts(&name).ok().flatten();
            let attempt = self.backup_attempts.lock().await.get(&name).copied();
            if !self.backup_due(&policy, last, attempt, now) {
                continue;
            }
            self.backup_attempts.lock().await.insert(name.clone(), now);
            let me = self.clone();
            tokio::spawn(async move {
                match me.backup(&name, "schedule").await {
                    Ok(_) => {}
                    Err(e) if format!("{e:#}").contains("is not supported") => {
                        // Device has no way to export its config (e.g. SNMP-only); stay quiet.
                        tracing::debug!("{name}: no backup method: {e:#}");
                    }
                    Err(e) => {
                        tracing::warn!("scheduled backup of {name} failed: {e:#}");
                        let _ = me.store.event(&name, "warning", &format!("scheduled backup failed: {e:#}"));
                    }
                }
            });
        }
    }

    /// The device whose configured address is `ip` (for syslog).
    pub fn device_for_ip(&self, ip: std::net::IpAddr) -> Option<String> {
        self.nodes.read().unwrap().iter().find(|(_, n)| crate::syslog::ip_matches(&n.cfg.host, ip)).map(|(k, _)| k.clone())
    }

    /// Background loops: polling, backup schedule, housekeeping, syslog.
    pub fn spawn_background(self: &Arc<Self>) {
        if let Some(addr) = self.cfg.server.syslog_listen.clone() {
            crate::syslog::spawn(self.clone(), addr);
        }
        let me = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(me.cfg.server.poll_interval_secs.max(30)));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                me.poll_all().await;
            }
        });
        let me = self.clone();
        tokio::spawn(async move {
            // first check shortly after start, then every minute
            tokio::time::sleep(Duration::from_secs(30)).await;
            let mut tick = tokio::time::interval(Duration::from_secs(60));
            loop {
                tick.tick().await;
                me.run_due_backups().await;
            }
        });
        let me = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(3600));
            loop {
                tick.tick().await;
                // Roll up before pruning so no raw hour is lost.
                loop {
                    match me.store.rollup() {
                        Ok(n) if n > 0 => tokio::task::yield_now().await,
                        Ok(_) => break,
                        Err(e) => {
                            tracing::warn!("rolling up samples: {e:#}");
                            break;
                        }
                    }
                }
                if let Err(e) = me.store.prune_samples(me.cfg.server.retention_days, me.cfg.server.history_days) {
                    tracing::warn!("pruning samples: {e:#}");
                }
                for name in me.names() {
                    let p = me.backup_policy(&name);
                    let _ = me.store.prune_backups(&name, p.keep_last, p.max_age_days);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine(tag: &str) -> Arc<Engine> {
        let dir = std::env::temp_dir().join(format!("netctl-test-{}-{tag}", std::process::id()));
        let cfg: Config = toml::from_str(&format!("[server]\ndata_dir = {:?}\n", dir.display().to_string())).unwrap();
        Engine::new(cfg).unwrap()
    }

    #[test]
    fn interval_schedule() {
        let e = engine("interval");
        let p = BackupPolicy { interval_hours: 24, ..Default::default() };
        let now = 1_000_000;
        assert!(e.backup_due(&p, None, None, now));
        assert!(!e.backup_due(&p, Some(now - 3600), None, now));
        assert!(e.backup_due(&p, Some(now - 25 * 3600), None, now));
        assert!(!e.backup_due(&p, Some(now - 25 * 3600), Some(now - 60), now), "recent failed attempt delays retry");
        assert!(!e.backup_due(&BackupPolicy { enabled: false, ..p }, None, None, now));
    }

    #[test]
    fn time_of_day_schedule() {
        let e = engine("tod");
        let now = Local::now().timestamp();
        let p = BackupPolicy { at: vec!["00:00".into()], ..Default::default() };
        // never backed up -> due (midnight today has passed)
        assert!(e.backup_due(&p, None, None, now));
        // backed up a minute ago -> not due
        assert!(!e.backup_due(&p, Some(now - 60), None, now));
    }
}
