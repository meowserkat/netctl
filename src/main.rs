//! netctl: multi-vendor network controller and monitor.

mod alerts;
mod config;
mod crypto;
mod secrets;
mod service;
mod setup;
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
    /// Inventory / configuration file [default: netctl.toml here, or else the installed one].
    #[arg(short, long, global = true)]
    config: Option<PathBuf>,
    /// Runs `serve` when left out.
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the web dashboard, poller and backup scheduler.
    Serve,
    /// Create the settings file and dashboard password if they don't exist yet.
    Setup {
        /// Folder for the database, encryption key and password.
        #[arg(long, default_value = "data")]
        data_dir: PathBuf,
        /// Let other computers on the network open the dashboard.
        #[arg(long)]
        lan: bool,
    },
    /// Change the dashboard password (asks for the new one).
    SetPassword,
    /// Install or control the Windows service.
    Service {
        #[command(subcommand)]
        cmd: service::ServiceCmd,
    },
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

fn log_filter() -> tracing_subscriber::EnvFilter {
    tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "netctl=info".into())
}

/// Run the dashboard, poller and scheduler until `shutdown` completes.
async fn run_server(engine: std::sync::Arc<engine::Engine>, token: Option<String>, shutdown: impl Future<Output = ()>) -> Result<()> {
    let listen = engine.cfg.server.listen.clone();
    let listener = tokio::net::TcpListener::bind(&listen).await.with_context(|| format!("binding {listen}"))?;
    warn_exposed(&listen, token.as_deref());
    engine.spawn_background();
    tracing::info!("netctl {} listening on http://{listen} ({} devices)", env!("CARGO_PKG_VERSION"), engine.names().len());
    let app = web::router(web::AppState { engine, token, limiter: Default::default() });
    let (tx, mut rx) = tokio::sync::watch::channel(false);
    let server = axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).with_graceful_shutdown(async move {
        let _ = rx.wait_for(|stop| *stop).await;
    });
    tokio::select! {
        r = server.into_future() => r?,
        // Browsers keep connections open, so don't wait for them for long.
        _ = async {
            shutdown.await;
            let _ = tx.send(true);
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        } => {}
    }
    Ok(())
}

/// Point out settings that leave the dashboard open to others on the network.
fn warn_exposed(listen: &str, token: Option<&str>) {
    let local = listen.starts_with("127.") || listen.starts_with("localhost") || listen.starts_with("[::1]");
    match token {
        None if !local => tracing::warn!("no API token is set and {listen} is reachable from the network: anyone there can control your devices"),
        Some(t) if t.len() < setup::MIN_PASSWORD => tracing::warn!("the dashboard password is short and could be guessed; use a longer one"),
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
    let cli = Cli::parse();
    let config_path = cli.config.unwrap_or_else(setup::default_config);
    let cmd = cli.cmd.unwrap_or(Cmd::Serve);
    // The service logs to a file, so it sets up logging itself.
    if let Cmd::Service { cmd } = cmd {
        return service::command(cmd, config_path);
    }
    tracing_subscriber::fmt().with_env_filter(log_filter()).init();
    if let Cmd::Setup { data_dir, lan } = &cmd {
        return setup::run(&config_path, data_dir, *lan);
    }
    let cfg = config::Config::load(&config_path)?;
    if let Cmd::SetPassword = cmd {
        return setup::set_password(&cfg);
    }
    if let Cmd::Encrypt = cmd {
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

    match cmd {
        Cmd::Serve => {
            let token = setup::access_token(&engine.cfg.server)?;
            run_server(engine, token, shutdown_signal()).await?;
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
        Cmd::Encrypt | Cmd::Setup { .. } | Cmd::SetPassword | Cmd::Service { .. } => unreachable!(),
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
