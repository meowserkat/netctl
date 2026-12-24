//! Inventory and server configuration (TOML). Secrets are never written in the file:
//! each credential field names an environment variable (`*_env`) or a file (`*_file`).

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default, rename = "device")]
    pub devices: Vec<DeviceConfig>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub listen: String,
    pub data_dir: PathBuf,
    pub poll_interval_secs: u64,
    /// Concurrent device polls.
    pub poll_concurrency: usize,
    /// Days of raw per-poll samples to keep.
    pub retention_days: u32,
    /// Days of hourly rollups to keep (long-range graphs and availability).
    pub history_days: u32,
    /// Env var holding the bearer token required by the HTTP API. If the variable is unset,
    /// the token in `<data_dir>/access-token` is used (created on first start).
    pub api_token_env: String,
    pub allow_no_auth: bool,
    /// UDP address for the syslog receiver, e.g. "0.0.0.0:514". Off when unset.
    pub syslog_listen: Option<String>,
    #[serde(default)]
    pub backup: BackupPolicy,
}

/// Scheduled configuration backups and retention. Can be overridden per device
/// with a `[device.backup]` table.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct BackupPolicy {
    pub enabled: bool,
    /// Run every N hours...
    pub interval_hours: u64,
    /// ...or at fixed local times of day, e.g. ["02:00", "14:00"] (wins over interval_hours).
    pub at: Vec<String>,
    /// Keep at most this many backups per device (0 = unlimited).
    pub keep_last: u32,
    /// Delete backups older than this many days (0 = never).
    pub max_age_days: u32,
    /// Skip storing a scheduled backup that is identical to the previous one.
    pub skip_unchanged: bool,
}

impl Default for BackupPolicy {
    fn default() -> Self {
        BackupPolicy { enabled: true, interval_hours: 24, at: vec![], keep_last: 30, max_age_days: 90, skip_unchanged: true }
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig {
            listen: "127.0.0.1:8080".into(),
            data_dir: "./data".into(),
            poll_interval_secs: 300,
            poll_concurrency: 16,
            retention_days: 30,
            history_days: 730,
            api_token_env: "NETCTL_TOKEN".into(),
            allow_no_auth: false,
            syslog_listen: None,
            backup: BackupPolicy::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    /// Cisco IOS / IOS-XE / NX-OS-ish CLI over SSH, optional RESTCONF on IOS-XE.
    CiscoIos,
    /// FortiGate (FortiOS REST API + SSH CLI).
    Fortigate,
    /// OPNsense (REST API key/secret + optional SSH shell).
    Opnsense,
    /// TP-Link Omada controller (OC200/OC300/software/cloud) managing EAPs and switches.
    Omada,
    /// Standalone TP-Link JetStream / Omada switch managed by CLI (SSH) + SNMP.
    TplinkSwitch,
    /// Standalone TP-Link EAP access point (SNMP + SSH).
    TplinkAp,
    /// Aruba Instant virtual controller (REST API on :4343 + SSH CLI).
    ArubaInstant,
    /// Proxmox VE host or cluster (REST API token on :8006, optional SSH and SNMP).
    Proxmox,
    /// Anything else that speaks SNMP (monitoring only, plus ifAdminStatus via SNMP SET).
    Snmp,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DeviceConfig {
    pub name: String,
    pub kind: DeviceKind,
    /// Management address (IP or DNS name).
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Verify TLS certificates for API access. Most appliances ship self-signed certs.
    #[serde(default = "default_true")]
    pub verify_tls: bool,
    /// HTTPS port override for REST drivers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_port: Option<u16>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<SshConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snmp: Option<SnmpConfig>,

    // REST credentials (which ones apply depends on the kind)
    /// FortiGate REST API admin token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_token: Option<Secret>,
    /// OPNsense API key and secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<Secret>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_secret: Option<Secret>,
    /// Aruba Instant / generic username+password for the REST API.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_password: Option<Secret>,
    /// Use RESTCONF on Cisco IOS-XE (needs `restconf` enabled on the box).
    #[serde(default)]
    pub restconf: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omada: Option<OmadaConfig>,
    /// Per-device override of [server.backup].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<BackupPolicy>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SshConfig {
    pub username: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<Secret>,
    /// Private key file (OpenSSH format). Used before password if both are set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_file: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_password: Option<Secret>,
    #[serde(default = "default_ssh_port")]
    pub port: u16,
    #[serde(default = "default_ssh_timeout")]
    pub timeout_secs: u64,
    /// Also offer SHA-1 key exchange, ssh-rsa host keys and CBC ciphers. Needed by
    /// older Cisco IOS, TP-Link JetStream and some Aruba firmware.
    #[serde(default)]
    pub legacy_algorithms: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SnmpConfig {
    #[serde(default = "default_snmp_version")]
    pub version: String,
    /// v2c read community.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub community: Option<Secret>,
    /// v2c write community (enables port shut/no-shut over SNMP SET).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_community: Option<Secret>,
    /// v3 user-based security.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v3_user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v3_auth_password: Option<Secret>,
    /// md5 | sha1 | sha224 | sha256 | sha384 | sha512
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v3_auth_protocol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v3_priv_password: Option<Secret>,
    /// des | aes128 | aes192 | aes256
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v3_priv_protocol: Option<String>,
    #[serde(default = "default_snmp_port")]
    pub port: u16,
    #[serde(default = "default_snmp_timeout")]
    pub timeout_secs: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct OmadaConfig {
    /// Interface access address from the Open API page, e.g. https://10.0.0.5:8043
    pub base_url: String,
    pub omadac_id: String,
    pub client_id: String,
    pub client_secret: Secret,
    /// Restrict to these site names (default: all sites).
    #[serde(default)]
    pub sites: Vec<String>,
}

/// Where to read a secret from: `{ env = "VAR" }`, `{ file = "/path" }`, `{ enc = "v1:..." }`
/// (encrypted), or – for lab use only – `{ value = "..." }`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Secret {
    Env { env: String },
    File { file: PathBuf },
    /// Encrypted with the install's master key (written by the dashboard or `netctl encrypt`).
    Encrypted { enc: String },
    Value { value: String },
}

impl Secret {
    pub fn resolve(&self) -> Result<String> {
        match self {
            Secret::Env { env } => std::env::var(env).with_context(|| format!("environment variable {env} is not set")),
            Secret::File { file } => Ok(std::fs::read_to_string(file)
                .with_context(|| format!("reading secret file {}", file.display()))?
                .trim_end()
                .to_string()),
            Secret::Encrypted { enc } => crate::crypto::decrypt(enc),
            Secret::Value { value } => Ok(value.clone()),
        }
    }
}

fn default_true() -> bool {
    true
}
fn default_ssh_port() -> u16 {
    22
}
fn default_ssh_timeout() -> u64 {
    20
}
fn default_snmp_version() -> String {
    "2c".into()
}
fn default_snmp_port() -> u16 {
    161
}
fn default_snmp_timeout() -> u64 {
    3
}

impl Config {
    pub fn load(path: &Path) -> Result<Config> {
        if !path.exists() {
            tracing::warn!("{} not found; starting with default settings and no file-defined devices", path.display());
            return Ok(Config::default());
        }
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let cfg: Config = toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    fn validate(&self) -> Result<()> {
        let mut seen = std::collections::HashSet::new();
        for t in &self.server.backup.at {
            chrono::NaiveTime::parse_from_str(t, "%H:%M").with_context(|| format!("server.backup.at: bad time {t:?} (use HH:MM)"))?;
        }
        for d in &self.devices {
            validate_device(d)?;
            if !seen.insert(d.name.as_str()) {
                bail!("duplicate device name {:?}", d.name);
            }
        }
        Ok(())
    }
}

/// Check one device entry (used for the config file and for devices added in the app).
pub fn validate_device(d: &DeviceConfig) -> Result<()> {
    if d.name.trim().is_empty() || d.host.trim().is_empty() {
        bail!("a device needs a name and a host");
    }
    if d.name.contains('/') || d.name.trim() != d.name {
        bail!("device name {:?} must not contain '/' or start/end with spaces", d.name);
    }
    if let Some(b) = &d.backup {
        for t in &b.at {
            chrono::NaiveTime::parse_from_str(t, "%H:%M").with_context(|| format!("{}: backup.at: bad time {t:?}", d.name))?;
        }
    }
    match d.kind {
        DeviceKind::Fortigate if d.api_token.is_none() && d.ssh.is_none() && d.snmp.is_none() => {
            bail!("{}: fortigate needs an API token, SSH or SNMP", d.name)
        }
        DeviceKind::Opnsense if (d.api_key.is_none() || d.api_secret.is_none()) && d.snmp.is_none() => {
            bail!("{}: opnsense needs an API key and secret, or SNMP", d.name)
        }
        DeviceKind::Proxmox if d.api_token.is_none() && d.ssh.is_none() && d.snmp.is_none() => {
            bail!("{}: proxmox needs an API token, SSH or SNMP", d.name)
        }
        DeviceKind::Omada if d.omada.is_none() => bail!("{}: omada needs the Omada Open API settings", d.name),
        DeviceKind::Snmp if d.snmp.is_none() => bail!("{}: an SNMP device needs SNMP settings", d.name),
        DeviceKind::CiscoIos | DeviceKind::TplinkSwitch | DeviceKind::TplinkAp if d.ssh.is_none() && d.snmp.is_none() => {
            bail!("{}: needs SSH and/or SNMP", d.name)
        }
        DeviceKind::ArubaInstant if d.api_password.is_none() && d.ssh.is_none() && d.snmp.is_none() => {
            bail!("{}: aruba_instant needs API username/password, SSH or SNMP", d.name)
        }
        _ => {}
    }
    Ok(())
}
