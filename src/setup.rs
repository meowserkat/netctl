//! First-run setup: a starter netctl.toml, the dashboard password, and where to find both.
//!
//! The dashboard password (the HTTP API token) comes from the `NETCTL_TOKEN` environment variable
//! or, when that is unset, from `<data_dir>/access-token`, which is created on first start.

use crate::config::{Config, ServerConfig};
use anyhow::{Context, Result, bail};
use std::io::IsTerminal;
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};

const TOKEN_FILE: &str = "access-token";
pub const MIN_PASSWORD: usize = 10;

/// The config file to use when `-c` isn't given: `netctl.toml` in the current folder, or else the
/// installed one if there is one.
pub fn default_config() -> PathBuf {
    let local = PathBuf::from("netctl.toml");
    let installed = installed_config();
    if !local.exists() && installed.exists() { installed } else { local }
}

/// Where the installers put the config file.
pub fn installed_config() -> PathBuf {
    if cfg!(windows) {
        let base = std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into());
        PathBuf::from(base).join("netctl").join("netctl.toml")
    } else {
        "/etc/netctl/netctl.toml".into()
    }
}

/// Create the config file if it doesn't exist. Existing settings are never changed.
pub fn write_config(path: &Path, data_dir: &Path, lan: bool) -> Result<()> {
    if path.exists() {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let ip = if lan { Ipv4Addr::UNSPECIFIED } else { Ipv4Addr::LOCALHOST };
    let listen = SocketAddr::from((ip, free_port(ip)));
    let data_dir = toml::Value::String(data_dir.display().to_string());
    let text = format!(
        "# netctl settings. Restart netctl after changing this file.\n\
         # All options: https://github.com/meowserkat/claude-projects/blob/main/netctl/netctl.example.toml\n\n\
         [server]\n\
         # 127.0.0.1 = this computer only, 0.0.0.0 = also other computers on the network\n\
         listen = \"{listen}\"\n\
         data_dir = {data_dir}\n"
    );
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

/// 8080, or the next port nobody is using.
fn free_port(ip: Ipv4Addr) -> u16 {
    (8080..8100).find(|p| TcpListener::bind((ip, *p)).is_ok()).unwrap_or(8080)
}

/// Address to open in a browser on this computer.
pub fn dashboard_url(listen: &str) -> String {
    match listen.parse::<SocketAddr>() {
        Ok(a) if a.ip().is_unspecified() => format!("http://127.0.0.1:{}/", a.port()),
        _ => format!("http://{listen}/"),
    }
}

pub fn token_path(server: &ServerConfig) -> PathBuf {
    server.data_dir.join(TOKEN_FILE)
}

/// The password the dashboard and HTTP API ask for, or `None` with `allow_no_auth`.
pub fn access_token(server: &ServerConfig) -> Result<Option<String>> {
    if let Some(t) = std::env::var(&server.api_token_env).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()) {
        return Ok(Some(t));
    }
    if server.allow_no_auth {
        return Ok(None);
    }
    let path = token_path(server);
    let (token, created) = stored_token(server)?;
    if created && std::io::stdout().is_terminal() {
        println!("\n  Dashboard: {}\n  Password:  {token}\n", dashboard_url(&server.listen));
    }
    tracing::info!("the dashboard password is in {}", path.display());
    Ok(Some(token))
}

/// Read the password file, creating it with a random password if it doesn't exist.
fn stored_token(server: &ServerConfig) -> Result<(String, bool)> {
    let path = token_path(server);
    match std::fs::read_to_string(&path) {
        Ok(s) => {
            // The Windows installer writes UTF-8 with a byte order mark.
            let t = s.trim_start_matches('\u{feff}').trim();
            if t.is_empty() {
                bail!("{} is empty; delete it to get a new password", path.display());
            }
            Ok((t.to_string(), false))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let t = random_password();
            crate::crypto::create_private_dir(&server.data_dir)?;
            crate::crypto::write_private(&path, t.as_bytes())?;
            Ok((t, true))
        }
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// 20 characters without look-alikes (about 98 bits).
fn random_password() -> String {
    const CHARS: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let mut out = String::new();
    while out.len() < 20 {
        let mut b = [0u8; 1];
        rand::fill(&mut b);
        // Reject the top of the range so that every character is equally likely.
        if (b[0] as usize) < 256 / CHARS.len() * CHARS.len() {
            out.push(CHARS[b[0] as usize % CHARS.len()] as char);
        }
    }
    out
}

/// `netctl setup`: used by the Linux installer.
pub fn run(config: &Path, data_dir: &Path, lan: bool) -> Result<()> {
    write_config(config, data_dir, lan)?;
    let cfg = Config::load(config)?;
    stored_token(&cfg.server)?;
    println!("config={}", config.display());
    println!("url={}", dashboard_url(&cfg.server.listen));
    println!("password_file={}", token_path(&cfg.server).display());
    Ok(())
}

/// `netctl set-password`: read a new dashboard password from stdin.
pub fn set_password(cfg: &Config) -> Result<()> {
    if std::io::stdin().is_terminal() {
        println!("New dashboard password (at least {MIN_PASSWORD} characters, or just press Enter for a random one):");
    }
    let mut s = String::new();
    std::io::stdin().read_line(&mut s)?;
    let mut pw = s.trim().to_string();
    if pw.is_empty() {
        pw = random_password();
        println!("New password: {pw}");
    }
    check_password(&pw)?;
    crate::crypto::create_private_dir(&cfg.server.data_dir)?;
    crate::crypto::write_private(&token_path(&cfg.server), pw.as_bytes())?;
    println!("Saved. Restart netctl to use it.");
    Ok(())
}

/// The password travels in an HTTP header, so it has to be plain ASCII.
fn check_password(pw: &str) -> Result<()> {
    if pw.len() < MIN_PASSWORD {
        bail!("the password must have at least {MIN_PASSWORD} characters");
    }
    if !pw.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        bail!("the password can only contain English letters, digits, spaces and symbols");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_run_creates_loadable_config_and_keeps_password() {
        let dir = std::env::temp_dir().join(format!("netctl setup {}", std::process::id()));
        let file = dir.join("netctl.toml");
        write_config(&file, &dir.join("data"), true).unwrap();
        let cfg = Config::load(&file).unwrap();
        assert!(cfg.server.listen.starts_with("0.0.0.0:"));
        assert_eq!(cfg.server.data_dir, dir.join("data"));

        let (a, created) = stored_token(&cfg.server).unwrap();
        assert!(created && a.len() == 20);
        assert_eq!(stored_token(&cfg.server).unwrap(), (a, false));

        // An existing config is left alone.
        write_config(&file, Path::new("elsewhere"), false).unwrap();
        assert!(Config::load(&file).unwrap().server.listen.starts_with("0.0.0.0:"));

        std::fs::write(token_path(&cfg.server), "\u{feff}from-installer\r\n").unwrap();
        assert_eq!(stored_token(&cfg.server).unwrap().0, "from-installer");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn urls_and_passwords() {
        assert_eq!(dashboard_url("0.0.0.0:8080"), "http://127.0.0.1:8080/");
        assert_eq!(dashboard_url("192.168.1.5:81"), "http://192.168.1.5:81/");
        assert!(check_password("short").is_err());
        assert!(check_password("pässword-long").is_err());
        assert!(check_password("a good passphrase!").is_ok());
    }
}
