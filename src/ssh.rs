//! SSH CLI engine: interactive shell sessions with prompt detection, paging handling,
//! enable mode and confirmation prompts, plus per-vendor command dialects.
//!
//! Host keys are pinned on first use (TOFU) in `<data_dir>/known_hosts.json`; a changed
//! key is refused until the entry is removed.

use crate::config::SshConfig;
use anyhow::{Context, Result, anyhow, bail};
use regex::Regex;
use russh::MethodKind;
use russh::client::{self, AuthResult, KeyboardInteractiveAuthResponse};
use russh::keys::{HashAlg, PrivateKeyWithHashAlg};
use russh::{ChannelMsg, Preferred};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

/// Command set for one CLI family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    /// Cisco IOS / IOS-XE.
    CiscoIos,
    /// TP-Link JetStream / Omada switches in standalone mode.
    TplinkJetstream,
    /// FortiOS.
    FortiOs,
    /// Aruba Instant (IAP / virtual controller).
    ArubaInstant,
    /// A POSIX shell (OPNsense with a shell user, TP-Link EAP busybox...).
    Shell,
}

impl Dialect {
    fn setup(&self) -> &'static [&'static str] {
        match self {
            Dialect::CiscoIos => &["terminal length 0", "terminal width 0"],
            Dialect::TplinkJetstream => &["terminal length 0"],
            Dialect::ArubaInstant => &["no paging"],
            Dialect::FortiOs | Dialect::Shell => &[],
        }
    }
    fn needs_enable(&self) -> bool {
        matches!(self, Dialect::CiscoIos | Dialect::TplinkJetstream)
    }
    pub fn log_command(&self) -> &'static str {
        match self {
            Dialect::CiscoIos => "show logging",
            Dialect::TplinkJetstream => "show logging buffer",
            Dialect::ArubaInstant => "show log system",
            Dialect::FortiOs => "execute log display",
            Dialect::Shell => "tail -n 300 /var/log/messages",
        }
    }
    pub fn running_config(&self) -> &'static str {
        match self {
            Dialect::CiscoIos | Dialect::TplinkJetstream | Dialect::ArubaInstant => "show running-config",
            Dialect::FortiOs => "show",
            Dialect::Shell => "cat /conf/config.xml",
        }
    }
    /// Wrap configuration lines in enter/exit/save for this dialect.
    pub fn config_block(&self, lines: &[String], save: bool) -> Vec<String> {
        let mut out = Vec::new();
        match self {
            Dialect::CiscoIos => {
                out.push("configure terminal".into());
                out.extend(lines.iter().cloned());
                out.push("end".into());
                if save {
                    out.push("write memory".into());
                }
            }
            Dialect::TplinkJetstream => {
                out.push("configure".into());
                out.extend(lines.iter().cloned());
                out.push("end".into());
                if save {
                    out.push("copy running-config startup-config".into());
                }
            }
            Dialect::ArubaInstant => {
                out.push("configure terminal".into());
                out.extend(lines.iter().cloned());
                out.push("end".into());
                out.push("commit apply".into());
            }
            // FortiOS applies and saves each `end` automatically; lines are raw CLI.
            Dialect::FortiOs | Dialect::Shell => out.extend(lines.iter().cloned()),
        }
        out
    }
    pub fn interface_admin(&self, iface: &str, up: bool) -> Result<Vec<String>> {
        Ok(match self {
            Dialect::CiscoIos | Dialect::TplinkJetstream => {
                vec![format!("interface {iface}"), if up { "no shutdown" } else { "shutdown" }.into()]
            }
            Dialect::FortiOs => vec![
                "config system interface".into(),
                format!("edit \"{iface}\""),
                format!("set status {}", if up { "up" } else { "down" }),
                "next".into(),
                "end".into(),
            ],
            _ => return Err(crate::drivers::Unsupported.into()),
        })
    }
    pub fn interface_description(&self, iface: &str, desc: &str) -> Result<Vec<String>> {
        let desc = desc.replace(['"', '\n', '\r'], "");
        Ok(match self {
            Dialect::CiscoIos | Dialect::TplinkJetstream => {
                vec![format!("interface {iface}"), format!("description {desc}")]
            }
            Dialect::FortiOs => vec![
                "config system interface".into(),
                format!("edit \"{iface}\""),
                format!("set description \"{desc}\""),
                "next".into(),
                "end".into(),
            ],
            _ => return Err(crate::drivers::Unsupported.into()),
        })
    }
    pub fn access_vlan(&self, iface: &str, vlan: u16) -> Result<Vec<String>> {
        Ok(match self {
            Dialect::CiscoIos => vec![
                format!("interface {iface}"),
                "switchport mode access".into(),
                format!("switchport access vlan {vlan}"),
            ],
            Dialect::TplinkJetstream => vec![
                format!("interface {iface}"),
                format!("switchport general allowed vlan {vlan} untagged"),
                format!("switchport pvid {vlan}"),
            ],
            _ => return Err(crate::drivers::Unsupported.into()),
        })
    }
    pub fn reboot(&self) -> &'static str {
        match self {
            Dialect::CiscoIos | Dialect::TplinkJetstream | Dialect::ArubaInstant => "reload",
            Dialect::FortiOs => "execute reboot",
            Dialect::Shell => "reboot",
        }
    }
    /// Strip volatile lines so config diffs only show real changes.
    pub fn clean_config(&self, text: &str) -> String {
        static VOLATILE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?m)^(! Last configuration change.*|! NVRAM config last updated.*|Building configuration.*|Current configuration : \d+ bytes|ntp clock-period \d+|#conf_file_ver=.*)\r?\n?").unwrap()
        });
        VOLATILE.replace_all(text, "").trim().to_string() + "\n"
    }
}

// ---------------------------------------------------------------------------------------
// Host key pinning

static KNOWN_HOSTS: LazyLock<Mutex<Option<PathBuf>>> = LazyLock::new(|| Mutex::new(None));

pub fn init_known_hosts(data_dir: &std::path::Path) {
    *KNOWN_HOSTS.lock().unwrap() = Some(data_dir.join("known_hosts.json"));
}

fn check_pin(host: &str, fingerprint: &str) -> Result<bool> {
    // Held throughout: devices connect in parallel, and two of them pinning at once must not
    // lose each other's entry.
    let guard = KNOWN_HOSTS.lock().unwrap();
    let Some(path) = guard.as_ref() else { return Ok(true) };
    // An unreadable file must not count as empty, or every changed key would be trusted.
    let mut map: BTreeMap<String, String> = match std::fs::read_to_string(path) {
        Ok(s) => serde_json::from_str(&s).with_context(|| format!("{} is damaged; fix or delete it", path.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    match map.get(host) {
        Some(known) if known == fingerprint => Ok(true),
        Some(known) => bail!(
            "the SSH host key of {host} changed (was {known}, now {fingerprint}). If the device was replaced or reset, remove its line from {}; otherwise someone may be impersonating it",
            path.display()
        ),
        None => {
            tracing::info!("pinning SSH host key for {host}: {fingerprint}");
            map.insert(host.to_string(), fingerprint.to_string());
            crate::crypto::write_private(path, serde_json::to_string_pretty(&map)?.as_bytes())?;
            Ok(true)
        }
    }
}

struct Handler {
    host: String,
}

impl client::Handler for Handler {
    type Error = anyhow::Error;
    async fn check_server_key(&mut self, key: &russh::keys::PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let fp = key.public_key().fingerprint(HashAlg::Sha256).to_string();
        check_pin(&self.host, &fp)
    }
}

// ---------------------------------------------------------------------------------------
// Sessions

#[derive(Clone)]
pub struct SshTarget {
    pub host: String,
    pub cfg: SshConfig,
}

fn preferred(legacy: bool) -> Preferred {
    let mut p = Preferred::default();
    if legacy {
        let mut kex = p.kex.to_vec();
        kex.extend([russh::kex::DH_G14_SHA1, russh::kex::DH_GEX_SHA1, russh::kex::DH_G1_SHA1]);
        p.kex = Cow::Owned(kex);
        let mut key = p.key.to_vec();
        key.push(russh::keys::Algorithm::Rsa { hash: None });
        p.key = Cow::Owned(key);
        let mut cipher = p.cipher.to_vec();
        cipher.extend([russh::cipher::AES_128_CBC, russh::cipher::AES_256_CBC]);
        p.cipher = Cow::Owned(cipher);
        let mut mac = p.mac.to_vec();
        mac.push(russh::mac::HMAC_SHA1);
        p.mac = Cow::Owned(mac);
    }
    p
}

impl SshTarget {
    pub fn new(host: &str, cfg: &SshConfig) -> Self {
        SshTarget { host: host.to_string(), cfg: cfg.clone() }
    }

    fn timeout(&self) -> Duration {
        Duration::from_secs(self.cfg.timeout_secs.max(3))
    }

    async fn connect(&self) -> Result<client::Handle<Handler>> {
        let config = client::Config {
            inactivity_timeout: Some(Duration::from_secs(120)),
            preferred: preferred(self.cfg.legacy_algorithms),
            ..Default::default()
        };
        let addr = (self.host.as_str(), self.cfg.port);
        let handler = Handler { host: format!("{}:{}", self.host, self.cfg.port) };
        let mut h = tokio::time::timeout(self.timeout(), client::connect(Arc::new(config), addr, handler))
            .await
            .map_err(|_| anyhow!("SSH connect to {} timed out", self.host))?
            .with_context(|| format!("SSH connect to {}", self.host))?;

        let user = self.cfg.username.clone();
        // Ask which methods the server takes, so the error can say what to fix.
        let mut offered: Vec<MethodKind> = match h.authenticate_none(&user).await? {
            AuthResult::Success => return Ok(h),
            AuthResult::Failure { remaining_methods, .. } => remaining_methods.to_vec(),
        };
        let allows = |m: MethodKind, offered: &[MethodKind]| offered.is_empty() || offered.contains(&m);
        let mut tried: Vec<&str> = Vec::new();
        if let Some(kf) = &self.cfg.key_file {
            let key = russh::keys::load_secret_key(kf, None).with_context(|| format!("loading {}", kf.display()))?;
            let hash = h.best_supported_rsa_hash().await?.flatten();
            tried.push("public key");
            match h.authenticate_publickey(&user, PrivateKeyWithHashAlg::new(Arc::new(key), hash)).await? {
                AuthResult::Success => return Ok(h),
                AuthResult::Failure { remaining_methods, .. } => offered = remaining_methods.to_vec(),
            }
        }
        let password = self.cfg.password.as_ref().map(|s| s.resolve()).transpose()?;
        if let Some(pw) = &password {
            if allows(MethodKind::Password, &offered) {
                tried.push("password");
                match h.authenticate_password(&user, pw).await? {
                    AuthResult::Success => return Ok(h),
                    AuthResult::Failure { remaining_methods, .. } => offered = remaining_methods.to_vec(),
                }
            }
            // Many network OSes only offer keyboard-interactive.
            if allows(MethodKind::KeyboardInteractive, &offered) {
                tried.push("keyboard-interactive");
                let mut resp = h.authenticate_keyboard_interactive_start(&user, None).await?;
                for _ in 0..4 {
                    match resp {
                        KeyboardInteractiveAuthResponse::Success => return Ok(h),
                        KeyboardInteractiveAuthResponse::Failure { .. } => break,
                        KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                            // Answer a username prompt (some AAA setups ask again) with the
                            // username, everything else with the password.
                            let answers = prompts
                                .iter()
                                .map(|p| if kbd_wants_user(&p.prompt) { user.clone() } else { pw.clone() })
                                .collect();
                            resp = h.authenticate_keyboard_interactive_respond(answers).await?;
                        }
                    }
                }
            }
        }
        let names = |v: &[MethodKind]| v.iter().map(|m| method_name(*m)).collect::<Vec<_>>().join(", ");
        let hint = if password.is_none() && self.cfg.key_file.is_none() {
            " (no password or key is set)".to_string()
        } else if tried.is_empty() {
            format!(" (the server only accepts: {}; set a matching credential)", names(&offered))
        } else {
            format!(
                " (tried {}; the server accepts {}). Check the username and password, and that the account may log in over SSH",
                tried.join(" and "),
                if offered.is_empty() { "nothing more".into() } else { names(&offered) }
            )
        };
        bail!("SSH authentication failed for {}@{}{hint}", self.cfg.username, self.host)
    }

    /// Run one command in an exec channel (no PTY). Good for shells and FortiOS.
    pub async fn exec(&self, command: &str) -> Result<String> {
        let h = self.connect().await?;
        let mut ch = h.channel_open_session().await?;
        ch.exec(true, command).await?;
        let mut out = Vec::new();
        let mut exit = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
        loop {
            let msg = tokio::time::timeout_at(deadline, ch.wait()).await.map_err(|_| anyhow!("command timed out"))?;
            match msg {
                Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                    out.extend_from_slice(&data);
                    if out.len() > MAX_OUTPUT {
                        bail!("the command printed more than {} MB; stopped reading", MAX_OUTPUT >> 20);
                    }
                }
                Some(ChannelMsg::ExitStatus { exit_status }) => exit = Some(exit_status),
                Some(ChannelMsg::Close) | None => break,
                _ => {}
            }
        }
        let _ = h.disconnect(russh::Disconnect::ByApplication, "", "en").await;
        let text = String::from_utf8_lossy(&out).replace("\r\n", "\n");
        match exit {
            Some(0) | None => Ok(text),
            Some(code) => bail!("command exited with status {code}: {}", text.trim()),
        }
    }

    /// Open an interactive CLI, prepare it (paging, enable) and return a session.
    /// Lines are ended with CR, the Enter key a terminal sends: some CLIs (TP-Link
    /// JetStream) ignore a bare LF, and every PTY turns CR into a newline.
    pub async fn cli(&self, dialect: Dialect) -> Result<Cli> {
        let h = self.connect().await?;
        let ch = h.channel_open_session().await?;
        ch.request_pty(false, "vt100", 511, 200, 0, 0, &[]).await?;
        ch.request_shell(false).await?;
        let mut cli = Cli { _handle: h, ch, buf: String::new(), partial: Vec::new(), timeout: self.timeout(), host_prefix: None };
        // Some switches glue a log message onto the first prompt ("sw>#2026-... Login the
        // CLI ..."), so a missing first prompt is not fatal. Login banners can also contain
        // lines that look like prompts. Let the output finish, then press Enter and use the
        // fresh prompt for the privilege check below.
        let first = cli.timeout.min(Duration::from_secs(5));
        let _ = tokio::time::timeout(first, cli.read_until_prompt()).await;
        cli.settle().await;
        cli.write("\r").await?;
        cli.read_until_prompt().await.context("waiting for prompt after login")?;
        // A user at privilege 15 lands on "#" and needs no enable.
        if dialect.needs_enable() && cli.last_prompt().ends_with('>') {
            cli.write("enable\r").await?;
            let enable_pw = self.cfg.enable_password.as_ref().map(|s| s.resolve()).transpose()?;
            let out = match cli.read_until(&[&PASSWORD_RE, &PROMPT_RE]).await {
                Ok(o) => o,
                // Some devices print nothing after a no-op enable; poke for a prompt.
                Err(_) => {
                    cli.write("\r").await?;
                    cli.read_until(&[&PASSWORD_RE, &PROMPT_RE]).await.context("no prompt after \"enable\"")?
                }
            };
            if PASSWORD_RE.is_match(last_line(&out)) {
                let Some(pw) = enable_pw else {
                    cli.write("\x03\r").await?;
                    bail!("the device asks for an enable password; set one in the device's SSH settings, or give the user privilege 15");
                };
                cli.write(&format!("{pw}\r")).await?;
                cli.read_until_prompt().await?;
            }
            if cli.last_prompt().ends_with('>') {
                bail!("could not enter enable mode (wrong enable password, or the user may not run \"enable\")");
            }
        }
        cli.learn_prompt();
        for cmd in dialect.setup() {
            let _ = cli.send(cmd).await;
        }
        Ok(cli)
    }
}

fn last_line(s: &str) -> &str {
    s.rsplit('\n').next().unwrap_or("")
}

fn kbd_wants_user(prompt: &str) -> bool {
    let p = prompt.to_lowercase();
    (p.contains("user") || p.contains("login")) && !p.contains("pass")
}

fn method_name(m: MethodKind) -> &'static str {
    match m {
        MethodKind::None => "none",
        MethodKind::Password => "password",
        MethodKind::PublicKey => "public key",
        MethodKind::HostBased => "host-based",
        MethodKind::KeyboardInteractive => "keyboard-interactive",
        _ => "other",
    }
}

/// Most output kept from one command.
const MAX_OUTPUT: usize = 64 << 20;
/// Longest a single command may keep printing.
const MAX_COMMAND_TIME: Duration = Duration::from_secs(600);
/// How long to wait for more output after something that only looks like a prompt.
const PROMPT_GRACE: Duration = Duration::from_millis(1500);

static PROMPT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^[\w.\-@()/:~\[\] ]{1,80}(?:\([\w\-/.]+\))?\s?[>#$%]\s*$").unwrap());
static PASSWORD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)password:\s*$").unwrap());
static MORE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(--\s*more\s*--|<--- more --->|press any key to continue.*|^\s*more:.*)\s*$").unwrap()
});
/// Confirmation prompts answered automatically, with the answer to send.
static CONFIRMS: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    vec![
        (Regex::new(r"(?i)\[confirm\]\s*$").unwrap(), "\r"),
        (Regex::new(r"(?i)save\?\s*\[yes/no\]:\s*$").unwrap(), "no\r"),
        (Regex::new(r"(?i)\(y/n\)\??\s*$").unwrap(), "y\r"),
        (Regex::new(r"(?i)\[y/n\]:?\s*$").unwrap(), "y\r"),
        (Regex::new(r"(?i)destination filename \[.*\]\?\s*$").unwrap(), "\r"),
        (Regex::new(r"(?i)continue\?\s*\[yes/no\]:?\s*$").unwrap(), "yes\r"),
    ]
});
static ANSI_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;?]*[A-Za-z]|\x1b[=>]|\x08").unwrap());

pub struct Cli {
    _handle: client::Handle<Handler>,
    ch: russh::Channel<client::Msg>,
    buf: String,
    /// The start of a character or escape code whose end is still to come.
    partial: Vec<u8>,
    timeout: Duration,
    /// Start of this device's prompt, learned at login, to tell it from output that looks
    /// like a prompt.
    host_prefix: Option<String>,
}

impl Cli {
    async fn write(&mut self, s: &str) -> Result<()> {
        self.ch.data_bytes(s.as_bytes().to_vec()).await.map_err(|e| anyhow!("ssh write: {e:?}"))
    }

    /// Read and discard output until the session has been quiet for half a second.
    async fn settle(&mut self) {
        self.partial.clear();
        while let Ok(Some(msg)) = tokio::time::timeout(Duration::from_millis(500), self.ch.wait()).await {
            if matches!(msg, ChannelMsg::Close | ChannelMsg::Eof) {
                break;
            }
        }
    }

    /// The prompt the device is sitting at (last line of the last read).
    pub fn prompt(&self) -> String {
        self.last_prompt()
    }

    fn last_prompt(&self) -> String {
        self.buf.lines().last().unwrap_or("").trim_end().to_string()
    }

    /// Remember how this device's prompt starts. Only a few characters: IOS shortens long
    /// hostnames in configuration mode, and the rest of the prompt changes with the mode.
    fn learn_prompt(&mut self) {
        let p: String = self.last_prompt().chars().take_while(|c| !matches!(c, '>' | '#' | '$' | '%' | '(' | ' ')).take(8).collect();
        self.host_prefix = (!p.is_empty()).then_some(p);
    }

    async fn read_until_prompt(&mut self) -> Result<String> {
        self.read_until(&[&PROMPT_RE]).await
    }

    /// Read until the tail of the buffer matches one of `pats`, answering pagers and
    /// confirmations on the way. Returns everything read since the call started.
    async fn read_until(&mut self, pats: &[&Regex]) -> Result<String> {
        self.buf.clear();
        let mut idle = self.timeout;
        let deadline = tokio::time::Instant::now() + MAX_COMMAND_TIME;
        // The buffer ends in something shaped like a prompt, but not this device's. A line of
        // output cut in half can look like that ("... secret 9 $"), so see if more follows.
        let mut maybe = false;
        loop {
            if tokio::time::Instant::now() > deadline || self.buf.len() > MAX_OUTPUT {
                bail!("the command kept printing for too long; stopped reading");
            }
            match tokio::time::timeout(if maybe { PROMPT_GRACE } else { idle }, self.ch.wait()).await {
                Err(_) if maybe => return Ok(self.buf.clone()),
                Err(_) => bail!("timed out waiting for prompt; last output: {:?}", crate::secrets::redact(tail(&self.buf, 200))),
                Ok(None) | Ok(Some(ChannelMsg::Close)) | Ok(Some(ChannelMsg::Eof)) => {
                    // Returning what arrived so far would pass off half a config as a backup.
                    bail!("the device closed the connection; last output: {:?}", crate::secrets::redact(tail(&self.buf, 200)));
                }
                Ok(Some(ChannelMsg::Data { data })) | Ok(Some(ChannelMsg::ExtendedData { data, .. })) => {
                    self.buf.push_str(&decode(&mut self.partial, &data));
                    // Long outputs (configs) can pause; keep the timer generous once data flows.
                    idle = self.timeout.max(Duration::from_secs(30));
                }
                Ok(Some(_)) => continue,
            }
            let t = tail(&self.buf, 300).to_string();
            if let Some(m) = MORE_RE.find(&t) {
                self.buf.truncate(self.buf.len() - (t.len() - m.start()));
                maybe = false;
                self.write(" ").await?;
                continue;
            }
            if let Some((_, ans)) = CONFIRMS.iter().find(|(re, _)| re.is_match(&t)) {
                self.write(ans).await?;
                maybe = false;
                continue;
            }
            // Only the line the cursor is on can be a prompt; earlier lines are output.
            let line = last_line(&t);
            maybe = false;
            if pats.iter().any(|re| re.is_match(line)) {
                if self.host_prefix.as_ref().is_none_or(|p| line.starts_with(p.as_str())) || PASSWORD_RE.is_match(line) {
                    return Ok(self.buf.clone());
                }
                maybe = true;
            }
        }
    }

    /// Send one command and return its output without the echoed command and prompt.
    /// Errors from the device are returned as text, not as a failure.
    pub async fn send_raw(&mut self, cmd: &str) -> Result<String> {
        self.write(&format!("{cmd}\r")).await?;
        let raw = self.read_until_prompt().await?;
        let mut lines: Vec<&str> = raw.lines().collect();
        // Some devices start with a blank line before echoing the command.
        while lines.first().is_some_and(|l| l.trim().is_empty()) {
            lines.remove(0);
        }
        if lines.first().is_some_and(|l| l.trim_end().ends_with(cmd.trim())) {
            lines.remove(0);
        }
        if lines.last().is_some_and(|l| PROMPT_RE.is_match(l)) {
            lines.pop();
        }
        Ok(lines.join("\n"))
    }

    /// Like `send_raw`, but a device error ("% Invalid input") is a failure.
    pub async fn send(&mut self, cmd: &str) -> Result<String> {
        let out = self.send_raw(cmd).await?;
        if looks_like_error(&out) {
            bail!("device rejected {cmd:?}: {}", out.trim());
        }
        Ok(out)
    }


    /// Send many commands, stopping at the first error. Returns a transcript.
    pub async fn send_all(&mut self, cmds: &[String]) -> Result<String> {
        let mut transcript = String::new();
        for c in cmds {
            let out = self.send(c).await.with_context(|| format!("transcript so far:\n{transcript}"))?;
            transcript.push_str(&format!("> {c}\n{out}\n"));
        }
        Ok(transcript)
    }

    /// Fire a command that drops the session (reload / reboot).
    pub async fn send_and_drop(&mut self, cmd: &str) -> Result<String> {
        self.write(&format!("{cmd}\r")).await?;
        let out = tokio::time::timeout(Duration::from_secs(15), self.read_until_prompt())
            .await
            .unwrap_or_else(|_| Ok(String::new()))
            .unwrap_or_default();
        Ok(format!("sent {cmd:?}; device output: {}", out.trim()))
    }
}

/// Plain text of the next piece of output. A piece can end in the middle of a character or
/// escape code; that part waits in `partial` for the next one.
fn decode(partial: &mut Vec<u8>, data: &[u8]) -> String {
    static CUT_ESCAPE: LazyLock<regex::bytes::Regex> = LazyLock::new(|| regex::bytes::Regex::new(r"\x1b(?:\[[0-9;?]*)?$").unwrap());
    partial.extend_from_slice(data);
    let end = match CUT_ESCAPE.find(partial) {
        Some(m) => m.start(),
        None => {
            let bad = partial.utf8_chunks().last().map_or(&[][..], |c| c.invalid());
            let cut = std::str::from_utf8(bad).is_err_and(|e| e.error_len().is_none());
            partial.len() - if cut { bad.len() } else { 0 }
        }
    };
    let rest = partial.split_off(end);
    let text = String::from_utf8_lossy(&std::mem::replace(partial, rest)).into_owned();
    ANSI_RE.replace_all(&text, "").replace('\r', "")
}

fn tail(s: &str, n: usize) -> &str {
    let mut start = s.len().saturating_sub(n);
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

pub fn looks_like_error(out: &str) -> bool {
    static ERR: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?mi)^\s*(% ?invalid input|% ?incomplete command|% ?ambiguous command|% ?unknown command|% ?bad |% ?error|(% ?)?(command )?authorization failed|command rejected:|error: |command parse error|command fail|unknown action|invalid command|.*: command not found|.*no such file or directory)").unwrap()
    });
    ERR.is_match(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prompts() {
        for p in ["Switch#", "Switch>", "core-sw1(config)#", "FGT60F # ", "root@opnsense:~ # ", "T2600G-28TS>", "IAP-305#", "user@host:~$ "] {
            assert!(PROMPT_RE.is_match(p), "{p}");
        }
        assert!(!PROMPT_RE.is_match("Building configuration..."));
    }
    #[test]
    fn output_split_anywhere() {
        let raw = "caf\u{e9} \u{20ac}5 \x1b[1;32mok\x1b[0m\r\nsw1#".as_bytes();
        for i in 0..=raw.len() {
            let mut p = Vec::new();
            let text = decode(&mut p, &raw[..i]) + &decode(&mut p, &raw[i..]);
            assert_eq!(text, "caf\u{e9} \u{20ac}5 ok\nsw1#", "split at {i}");
        }
        assert_eq!(decode(&mut Vec::new(), b"caf\xe9 sw1#"), "caf\u{fffd} sw1#", "not UTF-8: shown, not held back");
    }
    #[test]
    fn pager() {
        assert!(MORE_RE.is_match(" --More-- "));
        assert!(MORE_RE.is_match("Press any key to continue (Q to quit)"));
    }
    #[test]
    fn errors() {
        assert!(looks_like_error("        ^\n% Invalid input detected at '^' marker."));
        for l in ["Command rejected: Gi1/0/5 not a switching port.", "Command authorization failed.", "% Authorization failed.", "% Bad VLAN list", "%Error opening tftp"] {
            assert!(looks_like_error(l), "{l}");
        }
        assert!(!looks_like_error("interface Gi1/0/1\n description uplink"));
    }
    #[test]
    fn clean() {
        let c = Dialect::CiscoIos.clean_config("Building configuration...\n\nCurrent configuration : 1234 bytes\n! Last configuration change at 10:00\nhostname sw1\n");
        assert_eq!(c, "hostname sw1\n");
    }
}
