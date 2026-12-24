//! Windows service: `netctl service install | uninstall | start | stop | status`.
//!
//! The service starts with Windows, restarts itself if it fails, and runs as its own low-privilege
//! virtual account (`NT SERVICE\netctl`). Only that account, administrators and SYSTEM can open the
//! folder with the settings, encryption key and backups. Its log is `netctl.log` in that folder.

use clap::Subcommand;

#[derive(Subcommand, Clone, Copy)]
pub enum ServiceCmd {
    /// Install the service, start it, and have it start with Windows.
    Install {
        /// First install only: let other computers on the network open the dashboard.
        #[arg(long)]
        lan: bool,
    },
    /// Stop and remove the service. Settings and data are kept.
    Uninstall,
    Start,
    Stop,
    Status,
    /// Used by Windows itself to run the service.
    #[command(hide = true)]
    Run,
}

#[cfg(not(windows))]
pub fn command(_cmd: ServiceCmd, _config: std::path::PathBuf) -> anyhow::Result<()> {
    anyhow::bail!("this command is for Windows; on Linux use: systemctl start | stop | status netctl")
}

#[cfg(windows)]
pub use imp::command;

#[cfg(windows)]
mod imp {
    use super::ServiceCmd;
    use crate::{config::Config, engine::Engine, setup};
    use anyhow::{Context, Result, anyhow, bail};
    use std::ffi::{OsStr, OsString};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};
    use windows_service::service::{
        Service, ServiceAccess, ServiceAction, ServiceActionType, ServiceControl, ServiceControlAccept, ServiceErrorControl,
        ServiceExitCode, ServiceFailureActions, ServiceFailureResetPeriod, ServiceInfo, ServiceStartType, ServiceState,
        ServiceStatus, ServiceType,
    };
    use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
    use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
    use windows_service::{define_windows_service, service_dispatcher};

    const NAME: &str = "netctl";
    const ACCOUNT: &str = r"NT SERVICE\netctl";
    const MAX_LOG: u64 = 5 * 1024 * 1024;

    static CONFIG: OnceLock<PathBuf> = OnceLock::new();

    define_windows_service!(ffi_service_main, service_main);

    pub fn command(cmd: ServiceCmd, config: PathBuf) -> Result<()> {
        match cmd {
            ServiceCmd::Install { lan } => install(&config, lan),
            ServiceCmd::Uninstall => uninstall(),
            ServiceCmd::Start => {
                let s = open(ServiceAccess::QUERY_STATUS | ServiceAccess::START)?;
                if s.query_status()?.current_state != ServiceState::Running {
                    start(&s)?;
                }
                println!("netctl is running.");
                Ok(())
            }
            ServiceCmd::Stop => {
                stop(&open(ServiceAccess::QUERY_STATUS | ServiceAccess::STOP)?)?;
                println!("netctl is stopped.");
                Ok(())
            }
            ServiceCmd::Status => {
                println!("{:?}", open(ServiceAccess::QUERY_STATUS)?.query_status()?.current_state);
                Ok(())
            }
            ServiceCmd::Run => {
                let _ = CONFIG.set(config);
                service_dispatcher::start(NAME, ffi_service_main).context("only Windows can use this command; to run netctl in a console use: netctl serve")
            }
        }
    }

    // ---------- running as a service ----------

    fn service_main(_args: Vec<OsString>) {
        if let Err(e) = run() {
            tracing::error!("service failed: {e:#}");
        }
    }

    fn run() -> Result<()> {
        let (stop_tx, mut stop_rx) = tokio::sync::watch::channel(false);
        let handle = service_control_handler::register(NAME, move |event| match event {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                let _ = stop_tx.send(true);
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        })?;
        let set = |state, accept, code| {
            handle.set_service_status(ServiceStatus {
                service_type: ServiceType::OWN_PROCESS,
                current_state: state,
                controls_accepted: accept,
                exit_code: ServiceExitCode::Win32(code),
                checkpoint: 0,
                wait_hint: Duration::from_secs(if state == ServiceState::StartPending { 30 } else { 0 }),
                process_id: None,
            })
        };
        set(ServiceState::StartPending, ServiceControlAccept::empty(), 0)?;
        let result = (|| {
            let config = CONFIG.get().context("no config path")?;
            let dir = config.parent().context("config path has no folder")?;
            // Relative paths in netctl.toml are relative to its folder, not to System32.
            std::env::set_current_dir(dir)?;
            log_to_file(&dir.join("netctl.log"))?;
            let cfg = Config::load(config)?;
            let token = setup::access_token(&cfg.server)?;
            tokio::runtime::Runtime::new()?.block_on(async {
                let engine = Engine::new(cfg)?;
                set(ServiceState::Running, ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN, 0)?;
                crate::run_server(engine, token, async move {
                    let _ = stop_rx.wait_for(|stop| *stop).await;
                })
                .await
            })
        })();
        if let Err(e) = &result {
            tracing::error!("stopped with an error: {e:#}");
        }
        // A non-zero exit code makes Windows apply the restart-on-failure actions.
        set(ServiceState::Stopped, ServiceControlAccept::empty(), result.is_err() as u32)?;
        Ok(())
    }

    fn log_to_file(path: &Path) -> Result<()> {
        if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_LOG) {
            let _ = std::fs::rename(path, path.with_extension("old.log"));
        }
        let file = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
        let _ = tracing_subscriber::fmt().with_env_filter(crate::log_filter()).with_ansi(false).with_writer(Mutex::new(file)).try_init();
        Ok(())
    }

    // ---------- management ----------

    fn install(config: &Path, lan: bool) -> Result<()> {
        let config = std::path::absolute(config)?;
        let dir = config.parent().context("config path has no folder")?;
        let exe = std::env::current_exe()?;
        std::fs::create_dir_all(dir)?;
        setup::write_config(&config, &dir.join("data"), lan)?;
        let cfg = Config::load(&config)?;

        let manager = manager(ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)?;
        let service = manager
            .create_service(
                &ServiceInfo {
                    name: NAME.into(),
                    display_name: NAME.into(),
                    service_type: ServiceType::OWN_PROCESS,
                    start_type: ServiceStartType::AutoStart,
                    error_control: ServiceErrorControl::Normal,
                    executable_path: exe.clone(),
                    launch_arguments: vec!["-c".into(), config.clone().into(), "service".into(), "run".into()],
                    dependencies: vec![],
                    account_name: Some(ACCOUNT.into()),
                    account_password: None,
                },
                ServiceAccess::CHANGE_CONFIG | ServiceAccess::START | ServiceAccess::QUERY_STATUS,
            )
            .map_err(explain)?;
        service.set_description("Network controller and monitor (web dashboard, polling, configuration backups).")?;
        let restart = |secs| ServiceAction { action_type: ServiceActionType::Restart, delay: Duration::from_secs(secs) };
        service.update_failure_actions(ServiceFailureActions {
            reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(24 * 3600)),
            reboot_msg: None,
            command: None,
            actions: Some(vec![restart(10), restart(30), restart(60)]),
        })?;
        service.set_failure_actions_on_non_crash_failures(true)?;

        restrict_folder(dir)?;
        let local_only = cfg.server.listen.parse::<std::net::SocketAddr>().is_ok_and(|a| a.ip().is_loopback());
        if !local_only || cfg.server.syslog_listen.is_some() {
            add_firewall_rule(&exe);
        }

        start(&service).with_context(|| format!("details are in {}", dir.join("netctl.log").display()))?;
        let url = setup::dashboard_url(&cfg.server.listen);
        if let Some(app) = exe.parent() {
            // Target of the Start menu shortcut.
            std::fs::write(app.join("netctl dashboard.url"), format!("[InternetShortcut]\r\nURL={url}\r\n"))?;
        }
        println!("netctl is installed and running, and starts with Windows.");
        println!("  Dashboard: {url}");
        println!("  Password:  in {}", setup::token_path(&cfg.server).display());
        println!("  Settings:  {}", config.display());
        Ok(())
    }

    fn uninstall() -> Result<()> {
        let service = open(ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE)?;
        stop(&service)?;
        service.delete().map_err(explain)?;
        remove_firewall_rule();
        println!("Removed the netctl service. Settings and data were kept.");
        Ok(())
    }

    fn manager(access: ServiceManagerAccess) -> Result<ServiceManager> {
        ServiceManager::local_computer(None::<&str>, access).map_err(explain)
    }

    fn open(access: ServiceAccess) -> Result<Service> {
        manager(ServiceManagerAccess::CONNECT)?.open_service(NAME, access).map_err(explain)
    }

    fn start(service: &Service) -> Result<()> {
        service.start(&[] as &[&OsStr]).map_err(explain)?;
        wait_for(service, ServiceState::Running)
    }

    fn stop(service: &Service) -> Result<()> {
        if service.query_status()?.current_state == ServiceState::Stopped {
            return Ok(());
        }
        service.stop().map_err(explain)?;
        wait_for(service, ServiceState::Stopped)
    }

    fn wait_for(service: &Service, want: ServiceState) -> Result<()> {
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            let state = service.query_status()?.current_state;
            if state == want {
                return Ok(());
            }
            if Instant::now() > until || (want == ServiceState::Running && state == ServiceState::Stopped) {
                bail!("the netctl service is {state:?}, expected {want:?}");
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn explain(e: windows_service::Error) -> anyhow::Error {
        let code = match &e {
            windows_service::Error::Winapi(io) => io.raw_os_error(),
            _ => None,
        };
        match code {
            Some(5) => anyhow!("access denied: open Command Prompt with \"Run as administrator\" and try again"),
            Some(1060) => anyhow!("the netctl service is not installed"),
            Some(1073) => anyhow!("the netctl service is already installed"),
            _ => anyhow::Error::new(e),
        }
    }

    /// Administrators, SYSTEM and the service account only.
    fn restrict_folder(dir: &Path) -> Result<()> {
        let out = Command::new("icacls")
            .arg(dir)
            .args(["/inheritance:r", "/grant:r", "*S-1-5-32-544:(OI)(CI)F", "*S-1-5-18:(OI)(CI)F"])
            .arg(format!("{ACCOUNT}:(OI)(CI)M"))
            .arg("/Q")
            .output()
            .context("running icacls")?;
        if !out.status.success() {
            bail!("could not protect {}: {}", dir.display(), String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(())
    }

    /// Services don't trigger the "allow this app" prompt. Private and domain networks only.
    fn add_firewall_rule(exe: &Path) {
        remove_firewall_rule();
        let ok = Command::new("netsh")
            .args(["advfirewall", "firewall", "add", "rule", "name=netctl", "dir=in", "action=allow", "profile=private,domain"])
            .arg(format!("program={}", exe.display()))
            .stdout(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            println!("Warning: could not add a Windows Firewall rule; allow netctl.exe by hand.");
        }
    }

    fn remove_firewall_rule() {
        let _ = Command::new("netsh")
            .args(["advfirewall", "firewall", "delete", "rule", "name=netctl"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}
