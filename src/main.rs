//! netctl: multi-vendor network controller and monitor.

mod alerts;
mod config;
mod crypto;
mod secrets;
mod drivers;
mod engine;
mod model;
mod snmp;
mod ssh;
mod store;
mod syslog;
mod web;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "netctl", version, about = "Control and monitor Cisco, FortiGate, OPNsense, TP-Link and Aruba Instant gear")]
struct Cli {
    /// Inventory / configuration file.
    #[arg(short, long, default_value = "netctl.toml", global = true)]
    config: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the web dashboard, poller and backup scheduler.
    Serve,
    /// Validate the config and poll every device once, printing a summary.
    Check {
        /// Only this device.
        device: Option<String>,
    },
    /// Take a configuration backup now (all devices if none given).
    Backup { device: Option<String> },
    /// List stored backups.
    Backups { device: Option<String> },
    /// Write a stored backup to stdout.
    ShowBackup { id: i64 },
    /// Encrypt a secret read from stdin, for pasting into netctl.toml as { enc = "..." }.
    Encrypt,
    /// Run an action, given as JSON, e.g. '{"type":"set_interface_admin","interface":"Gi1/0/5","up":false}'.
    Exec { device: String, action: String },
}

/// Point out settings that leave the dashboard open to others on the network.
fn warn_exposed(listen: &str, token: Option<&str>) {
    let local = listen.starts_with("127.") || listen.starts_with("localhost") || listen.starts_with("[::1]");
    match token {
        None if !local => tracing::warn!("no API token is set and {listen} is reachable from the network: anyone there can control your devices"),
        Some(t) if t.len() < 16 => tracing::warn!("the API token is short and could be guessed; use a long random one, e.g. from: openssl rand -hex 24"),
        _ => {}
    }
    if !local {
        tracing::info!("traffic to {listen} is not encrypted; put a TLS reverse proxy in front if you don't trust the network");
    }
}

/// Ctrl+C, or SIGTERM from systemd and Docker.
async fn shutdown_signal() {
    let ctrl_c = async { let _ = tokio::signal::ctrl_c().await; };
    #[cfg(unix)]
    {
        if let Ok(mut term) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            tokio::select! { _ = ctrl_c => {}, _ = term.recv() => {} }
            return;
        }
    }
    ctrl_c.await;
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "netctl=info".into()))
        .init();
    let cli = Cli::parse();
    let cfg = config::Config::load(&cli.config)?;
    if let Cmd::Encrypt = cli.cmd {
        crypto::init(&cfg.server.data_dir)?;
        let mut s = String::new();
        std::io::stdin().read_line(&mut s)?;
        let s = s.trim_end_matches(['\r', '\n']);
        if s.is_empty() {
            bail!("nothing on stdin");
        }
        println!("{{ enc = \"{}\" }}", crypto::encrypt(s)?);
        return Ok(());
    }
    let engine = engine::Engine::new(cfg)?;

    match cli.cmd {
        Cmd::Serve => {
            let token = std::env::var(&engine.cfg.server.api_token_env).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
            if token.is_none() && !engine.cfg.server.allow_no_auth {
                bail!(
                    "set the {} environment variable to an API token (or allow_no_auth = true for a lab)",
                    engine.cfg.server.api_token_env
                );
            }
            warn_exposed(&engine.cfg.server.listen, token.as_deref());
            engine.spawn_background();
            let app = web::router(web::AppState { engine: engine.clone(), token, limiter: Default::default() });
            let listener = tokio::net::TcpListener::bind(&engine.cfg.server.listen)
                .await
                .with_context(|| format!("binding {}", engine.cfg.server.listen))?;
            tracing::info!(
                "netctl {} listening on http://{} ({} devices)",
                env!("CARGO_PKG_VERSION"),
                engine.cfg.server.listen,
                engine.names().len()
            );
            axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).with_graceful_shutdown(shutdown_signal()).await?;
        }
        Cmd::Check { device } => {
            let names: Vec<String> = match device {
                Some(d) => vec![engine.node(&d)?.cfg.name.clone()],
                None => engine.names(),
            };
            for n in names {
                let node = engine.node(&n)?;
                print!("{n:<24} {:<14} ", format!("{:?}", node.cfg.kind));
                match node.poll().await {
                    Ok(s) => {
                        println!(
                            "OK  via {:<24} host={} ver={} ports={} up={} neighbors={} managed={} clients={} rules={}",
                            s.sources.join("+"),
                            s.facts.hostname.as_deref().unwrap_or("?"),
                            s.facts.os_version.as_deref().unwrap_or("?"),
                            s.interfaces.len(),
                            s.interfaces.iter().filter(|i| i.oper_up == Some(true)).count(),
                            s.neighbors.len(),
                            s.managed.len(),
                            s.clients.len(),
                            s.firewall_rules.len()
                        );
                        for w in s.warnings {
                            println!("{:40}warning: {w}", "");
                        }
                    }
                    Err(e) => println!("FAIL {e:#}"),
                }
            }
        }
        Cmd::Backup { device } => {
            let names: Vec<String> = match device {
                Some(d) => vec![d],
                None => engine.names(),
            };
            for n in names {
                match engine.backup(&n, "cli").await {
                    Ok(Some(id)) => println!("{n}: saved backup #{id}"),
                    Ok(None) => println!("{n}: unchanged"),
                    Err(e) => println!("{n}: FAILED {e:#}"),
                }
            }
        }
        Cmd::Backups { device } => {
            for b in engine.store.list_backups(device.as_deref())? {
                let when = chrono::DateTime::from_timestamp(b.ts, 0).map(|d| d.with_timezone(&chrono::Local).to_rfc3339()).unwrap_or_default();
                println!("#{:<6} {:<24} {when}  {:>8} bytes  {:<8} {}", b.id, b.device, b.size, b.trigger, if b.changed { "changed" } else { "" });
            }
        }
        Cmd::ShowBackup { id } => match engine.store.get_backup(id)? {
            Some((_, c)) => print!("{c}"),
            None => bail!("no backup #{id}"),
        },
        Cmd::Encrypt => unreachable!(),
        Cmd::Exec { device, action } => {
            let a: model::Action = serde_json::from_str(&action).context("parsing action JSON")?;
            let r = engine.execute(&device, &a, "cli").await?;
            println!("{}", r.output);
            if let Some(c) = r.config {
                print!("{c}");
            }
            if !r.ok {
                std::process::exit(1);
            }
        }
    }
    Ok(())
}
