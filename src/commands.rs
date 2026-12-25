use anyhow::{bail, Context, Result};
use owo_colors::OwoColorize;
use regex::Regex;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::analysis::{Runner, ServiceContext, Severity};
use crate::cli::{
    BackendChoice, CheckArgs, Cli, Command, DaemonArgs, DeleteArgs, DeployArgs, InfoArgs, InitArgs,
    ListArgs, LogsArgs, NameArgs, RollbackArgs, Shell, TargetArgs, UpdateArgs,
};
use crate::config::{self, HealthConfig, Paths, ServiceConfig};
use crate::deploy::{self, DeployOptions};
use crate::error::ExitError;
use crate::health::{HealthProbe, HttpHealthProbe};
use crate::logs::{format_timestamp_us, unit_names, Journal, JournalOptions, LogEntry, LogLevel};
use crate::metrics::cgroup::{self, CgroupSample};
use crate::metrics::store::{format_bytes, format_uptime, now_ms, HealthSample, MetricStore};
use crate::restarts::{RestartStore, TrackedBackend};
use crate::systemd::unit::generate_agent_unit;
use crate::systemd::{
    create_backend, wait_until_online, wait_until_stopped, SystemdBackend, UnitStatus,
};
use crate::ui::table::{color_enabled, json_rows, print_rows, ServiceRow};
use crate::ui::tui;

pub fn exit_code(error: &anyhow::Error) -> u8 {
    error
        .downcast_ref::<ExitError>()
        .map(|error| error.code)
        .unwrap_or(1)
}

pub async fn run(cli: Cli) -> Result<()> {
    let paths = Paths::from_cli(&cli);
    let color = color_enabled(cli.no_color);
    let json = cli.json;
    let backend_choice = cli.backend;
    let systemctl = cli.systemctl.clone();
    let command = cli.command;

    match command {
        Command::Init(args) => cmd_init(&paths, args, backend_choice, color).await,
        Command::List(args) => {
            cmd_list(&paths, args, backend_choice, &systemctl, color, json).await
        }
        Command::Start(args) => {
            if let Some(name) = args.name {
                let bin = std::path::absolute(&args.target)?;
                deploy::ensure_regular_executable(&bin)
                    .map_err(|error| ExitError::usage(format!("{error:#}")))?;
                return cmd_init(
                    &paths,
                    InitArgs {
                        name: Some(name),
                        bin: Some(bin),
                        port: args.port,
                        health_type: args.health_type,
                        health_path: args.health_path,
                        user: args.user,
                        env_file: args.env_file,
                        cwd: args.cwd,
                        args: args.args,
                        start: true,
                        ..InitArgs::default()
                    },
                    backend_choice,
                    color,
                )
                .await;
            }
            ensure_privileges(&paths, env_no_sudo(), "start")?;
            cmd_lifecycle(
                &paths,
                TargetArgs {
                    target: args.target,
                },
                Lifecycle::Start,
                backend_choice,
                &systemctl,
                color,
            )
            .await
        }
        Command::Pid(args) => {
            let service = config::resolve_one(&paths, &args.name)?;
            let backend = create_managed_backend(&paths, backend_choice, &systemctl).await?;
            let pid = backend
                .status(&service.name)
                .await?
                .main_pid
                .with_context(|| format!("{} has no running main process", service.name))?;
            println!("{pid}");
            Ok(())
        }
        Command::Signal(args) => {
            ensure_privileges(&paths, env_no_sudo(), "signal")?;
            let _lock = lock_registry(&paths)?;
            let service = config::resolve_one(&paths, &args.name)?;
            let unit = crate::systemd::unit_name(&service.name);
            let output = tokio::process::Command::new(&systemctl)
                .args(["kill", "--kill-who=main"])
                .arg(format!("--signal={}", args.signal))
                .arg(&unit)
                .output()
                .await
                .with_context(|| format!("failed to execute {systemctl}"))?;
            if !output.status.success() {
                bail!(
                    "systemctl kill {unit}: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                );
            }
            println!("sent {} to {}", args.signal, service.name);
            Ok(())
        }
        Command::Stop(args) => {
            ensure_privileges(&paths, env_no_sudo(), "stop")?;
            cmd_lifecycle(
                &paths,
                args,
                Lifecycle::Stop,
                backend_choice,
                &systemctl,
                color,
            )
            .await
        }
        Command::Restart(args) => {
            ensure_privileges(&paths, env_no_sudo(), "restart")?;
            cmd_lifecycle(
                &paths,
                args,
                Lifecycle::Restart,
                backend_choice,
                &systemctl,
                color,
            )
            .await
        }
        Command::Reload(args) => {
            ensure_privileges(&paths, env_no_sudo(), "reload")?;
            cmd_lifecycle(
                &paths,
                args,
                Lifecycle::Reload,
                backend_choice,
                &systemctl,
                color,
            )
            .await
        }
        Command::Enable(args) => {
            ensure_privileges(&paths, env_no_sudo(), "enable")?;
            cmd_enable(&paths, args, true, backend_choice, &systemctl, color).await
        }
        Command::Disable(args) => {
            ensure_privileges(&paths, env_no_sudo(), "disable")?;
            cmd_enable(&paths, args, false, backend_choice, &systemctl, color).await
        }
        Command::Save => {
            ensure_privileges(&paths, env_no_sudo(), "save")?;
            cmd_save(&paths, backend_choice, &systemctl, color).await
        }
        Command::Delete(args) => {
            ensure_privileges(&paths, env_no_sudo(), "delete")?;
            cmd_delete(&paths, args, backend_choice, &systemctl, color).await
        }
        Command::Logs(args) => cmd_logs(&paths, args, color, json).await,
        Command::Monit => {
            if !io::stdout().is_terminal() {
                bail!(
                    "`rustpm monit` needs an interactive terminal; use `rustpm list` for scripts"
                );
            }
            let backend = create_managed_backend(&paths, backend_choice, &systemctl).await?;
            let configs = config::load_all(&paths)?;
            let store = MetricStore::new(&paths.state_dir);
            tui::run(&paths, backend.as_ref(), configs, store).await
        }
        Command::Deploy(args) => {
            ensure_privileges(&paths, env_no_sudo(), "deploy")?;
            cmd_deploy(&paths, args, backend_choice, &systemctl, color).await
        }
        Command::Rollback(args) => {
            ensure_privileges(&paths, env_no_sudo(), "rollback")?;
            cmd_rollback(&paths, args, backend_choice, &systemctl, color).await
        }
        Command::Doctor => cmd_doctor(&paths, backend_choice, &systemctl, color, json).await,
        Command::Info(args) => {
            cmd_info(&paths, args, backend_choice, &systemctl, color, json).await
        }
        Command::Completions(args) => {
            print_completions(args.shell);
            Ok(())
        }
        Command::Check(args) => cmd_check(args, json).await,
        Command::Update(args) => cmd_update(&paths, args, &systemctl, color, json).await,
        Command::Daemon(args) => {
            if args.install {
                ensure_privileges(&paths, env_no_sudo(), "daemon --install")?;
                cmd_daemon_install(&paths, args, backend_choice, &systemctl, color).await
            } else {
                cmd_daemon(&paths, args, backend_choice, &systemctl).await
            }
        }
    }
}

fn env_no_sudo() -> bool {
    std::env::var_os("RUSTPM_NO_SUDO").is_some()
}

fn ensure_privileges(paths: &Paths, no_sudo: bool, action: &str) -> Result<()> {
    if !uses_system_paths(paths) {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        if is_root() {
            return Ok(());
        }
        if no_sudo || env_no_sudo() || std::env::var_os("RUSTPM_SUDO_REEXEC").is_some() {
            bail!(
                "`rustpm {action}` needs root (or systemd/polkit permission). Run it with `sudo rustpm {action} ...`."
            );
        }
        let exe = std::env::current_exe().context("failed to find the rustpm executable")?;
        let status = std::process::Command::new("sudo")
            .arg(exe)
            .args(std::env::args_os().skip(1))
            .env("RUSTPM_SUDO_REEXEC", "1")
            .status()
            .with_context(|| {
                format!("failed to run sudo; re-run `sudo rustpm {action} ...` manually")
            })?;
        std::process::exit(status.code().unwrap_or(1));
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (no_sudo, action);
        Ok(())
    }
}

fn uses_system_paths(paths: &Paths) -> bool {
    paths.config_dir == Path::new("/etc/rustpm")
        && paths.unit_dir == Path::new("/etc/systemd/system")
}

async fn create_managed_backend(
    paths: &Paths,
    backend_choice: BackendChoice,
    systemctl: &str,
) -> Result<Box<dyn SystemdBackend>> {
    let backend = create_backend(backend_choice, systemctl).await?;
    Ok(Box::new(TrackedBackend::new(
        backend,
        RestartStore::new(&paths.state_dir),
    )))
}

#[cfg(target_os = "linux")]
fn is_root() -> bool {
    fs::read_to_string("/proc/self/status").is_ok_and(|status| {
        status.lines().find_map(|line| {
            line.strip_prefix("Uid:")
                .and_then(|uids| uids.split_whitespace().nth(1))
        }) == Some("0")
    })
}

async fn cmd_init(
    paths: &Paths,
    args: InitArgs,
    backend_choice: BackendChoice,
    color: bool,
) -> Result<()> {
    ensure_privileges(paths, args.no_sudo, "init")?;
    let global = config::load_global(paths)?;
    let interactive = args.name.is_none() && args.bin.is_none();

    let name = match args.name {
        Some(name) => name,
        None => prompt_required("Service name")?,
    };
    config::validate_service_name(&name).map_err(|err| ExitError::usage(err.to_string()))?;
    let bin = match args.bin {
        Some(bin) => bin,
        None => PathBuf::from(prompt_required("Absolute binary path")?),
    };
    if !bin.is_absolute() {
        return Err(
            ExitError::usage(format!("binary path must be absolute: {}", bin.display())).into(),
        );
    }
    let install_dir = args
        .install_dir
        .or_else(|| bin.parent().map(Path::to_path_buf))
        .context("could not derive install_dir from --bin")?;
    let default_user = global
        .default_user
        .clone()
        .or_else(|| {
            std::env::var("SUDO_USER")
                .ok()
                .or_else(|| std::env::var("USER").ok())
        })
        .unwrap_or_else(|| "root".to_string());
    let user = match args.user {
        Some(user) => user,
        None if interactive => {
            prompt(&format!("Run as user [{default_user}]"))?.unwrap_or(default_user)
        }
        None => default_user,
    };
    let port = match args.port {
        Some(port) => Some(port),
        None if interactive => match prompt("Port (optional, blank = no HTTP health check)")? {
            Some(port) => {
                let port: u16 = port
                    .parse()
                    .map_err(|_| ExitError::usage("port must be between 1 and 65535"))?;
                if port == 0 {
                    return Err(ExitError::usage("port must be between 1 and 65535").into());
                }
                Some(port)
            }
            None => None,
        },
        None => None,
    };
    let env_file = match args.env_file {
        Some(file) => Some(file),
        None if interactive => prompt("Environment file (optional)")?.map(PathBuf::from),
        None => None,
    };
    let health_path = args
        .health_path
        .unwrap_or_else(|| global.health_path.clone());

    let service = ServiceConfig {
        name: name.clone(),
        bin,
        cwd: args.cwd,
        args: args.args,
        install_dir,
        env_file,
        user: Some(user),
        port,
        health: HealthConfig {
            kind: args.health_type,
            path: health_path,
            timeout_secs: global.health_timeout_secs,
            ..HealthConfig::default()
        },
        limits: config::LimitsConfig {
            memory_max: args.memory_max,
            cpu_quota: args.cpu_quota,
        },
        deploy: config::DeployConfig::default(),
    };
    service
        .validate()
        .map_err(|err| ExitError::usage(err.to_string()))?;

    let _lock = lock_registry(paths)?;
    let unit_path = paths.unit_file(&name);
    let config_path = paths.service_config(&name);
    if !args.force && (unit_path.exists() || config_path.exists()) {
        bail!(
            "{} already exists; pass --force to overwrite it",
            if config_path.exists() {
                config_path.display().to_string()
            } else {
                unit_path.display().to_string()
            }
        );
    }

    let backend = create_managed_backend(paths, backend_choice, &paths.systemctl).await?;
    let hardening = global.hardening && !args.no_hardening;
    let unit = crate::systemd::unit::generate_unit(&service, &global, hardening);
    let original_unit = read_existing(&unit_path)?;
    write_unit_file(&unit_path, &unit)?;
    let registered = async {
        backend.daemon_reload().await?;
        backend.enable(&name).await?;
        config::save_service(paths, &service)?;
        Ok::<_, anyhow::Error>(())
    }
    .await;
    if let Err(error) = registered {
        if original_unit.is_none() {
            let _ = backend.disable(&name).await;
        }
        let restore = match original_unit {
            Some(original) => write_unit_file(&unit_path, &original),
            None => fs::remove_file(&unit_path).map_err(Into::into),
        };
        restore.with_context(|| {
            format!("registration failed ({error:#}) and restoring the unit failed")
        })?;
        backend.daemon_reload().await.with_context(|| {
            format!("registration failed ({error:#}) and reloading the restored unit failed")
        })?;
        return Err(error);
    }

    if color {
        println!("{} {}", "created".green().bold(), config_path.display());
        println!("{} {}", "created".green().bold(), unit_path.display());
        println!("{} rustpm-{name}.service", "enabled".green().bold());
    } else {
        println!("created {}", config_path.display());
        println!("created {}", unit_path.display());
        println!("enabled rustpm-{name}.service");
    }

    if args.start {
        let probe = HttpHealthProbe::new()?;
        let (health, pid) =
            deploy::start_and_verify(backend.as_ref(), &probe, &service, None).await?;
        if !health.ok {
            bail!("{}", health.describe());
        }
        println!(
            "started {} (pid {})",
            name,
            pid.map(|pid| pid.to_string())
                .unwrap_or_else(|| "-".to_string())
        );
    } else {
        println!("next: sudo rustpm start {name}   (or: rustpm list)");
    }
    Ok(())
}

fn prompt_required(label: &str) -> Result<String> {
    prompt(label)?.ok_or_else(|| ExitError::usage(format!("{label} is required")).into())
}

fn prompt(label: &str) -> Result<Option<String>> {
    if !io::stdin().is_terminal() {
        return Err(
            ExitError::usage(format!("{label} is required in non-interactive mode")).into(),
        );
    }
    print!("{label}: ");
    io::stdout().flush()?;
    let mut value = String::new();
    io::stdin().read_line(&mut value)?;
    let value = value.trim();
    Ok((!value.is_empty()).then(|| value.to_owned()))
}

fn write_unit_file(path: &Path, contents: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o644);
    }
    let mut file = options.open(&tmp)?;
    file.write_all(contents.as_bytes())?;
    file.sync_all()?;
    drop(file);
    #[cfg(windows)]
    if path.exists() {
        fs::remove_file(path)?;
    }
    fs::rename(&tmp, path).with_context(|| format!("failed to install {}", path.display()))?;
    Ok(())
}

fn read_existing(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("cannot read {}", path.display())),
    }
}

fn lock_registry(paths: &Paths) -> Result<fs::File> {
    fs::create_dir_all(&paths.config_dir)?;
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(paths.config_dir.join(".registry.lock"))?;
    lock.try_lock()
        .context("could not lock the rustpm service registry")?;
    Ok(lock)
}

async fn cmd_list(
    paths: &Paths,
    args: ListArgs,
    backend_choice: BackendChoice,
    systemctl: &str,
    color: bool,
    json: bool,
) -> Result<()> {
    let configs = config::load_all(paths)?;
    if configs.is_empty() {
        if json {
            println!("[]");
        } else {
            print_rows(&[], color, args.wide);
        }
        return Ok(());
    }
    let backend = create_managed_backend(paths, backend_choice, systemctl).await?;

    let mut statuses = Vec::with_capacity(configs.len());
    for config in &configs {
        statuses.push(
            backend
                .status(&config.name)
                .await
                .with_context(|| format!("failed to read status for {}", config.name))?,
        );
    }
    let first: Vec<Option<CgroupSample>> = statuses.iter().map(cgroup::read_sample).collect();
    let elapsed = if args.no_cpu || first.iter().all(Option::is_none) {
        None
    } else {
        let started = Instant::now();
        tokio::time::sleep(Duration::from_millis(500)).await;
        Some(started.elapsed())
    };
    let store = MetricStore::new(&paths.state_dir);
    let restart_store = RestartStore::new(&paths.state_dir);
    let mut rows = Vec::with_capacity(configs.len());
    for ((config, status), first) in configs.into_iter().zip(statuses).zip(first) {
        let second = elapsed.and_then(|_| cgroup::read_sample(&status));
        let cpu_percent = match (first.as_ref(), second.as_ref(), elapsed) {
            (Some(a), Some(b), Some(elapsed)) => Some(cgroup::cpu_percent(
                b.cpu_usage_usec.saturating_sub(a.cpu_usage_usec),
                elapsed,
            )),
            _ => None,
        };
        let health = if args.wide && config.health_check_enabled() {
            cached_health(&store, &config.name, &status)
        } else {
            None
        };
        let restarts = restart_store.observe(&config.name, status.n_restarts);
        rows.push(ServiceRow {
            name: config.name,
            status,
            cpu_percent,
            memory_bytes: second.or(first).map_or(0, |sample| sample.memory_bytes),
            restarts,
            health,
            port: config.port,
            user: config.user,
            bin: config.bin,
        });
    }

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json_rows(&rows, args.wide))?
        );
    } else {
        print_rows(&rows, color, args.wide);
    }
    Ok(())
}

fn cached_health(store: &MetricStore, name: &str, status: &UnitStatus) -> Option<&'static str> {
    if status.state() != crate::systemd::ServiceState::Online {
        return None;
    }
    let now = now_ms();
    let sample = store
        .load_health(name, Duration::from_secs(86_400))
        .into_iter()
        .filter(|sample| sample.ts_ms <= now)
        .max_by_key(|sample| sample.ts_ms)?;
    let age_ms = now - sample.ts_ms;
    Some(
        if age_ms > 30_000 || age_ms >= status.uptime_secs().saturating_mul(1000) {
            "stale"
        } else if sample.ok {
            "healthy"
        } else {
            "unhealthy"
        },
    )
}

#[derive(Clone, Copy)]
enum Lifecycle {
    Start,
    Stop,
    Restart,
    Reload,
}

async fn cmd_lifecycle(
    paths: &Paths,
    args: TargetArgs,
    action: Lifecycle,
    backend_choice: BackendChoice,
    systemctl: &str,
    color: bool,
) -> Result<()> {
    let configs = config::resolve_selector(paths, &args.target)?;
    let backend = create_managed_backend(paths, backend_choice, systemctl).await?;
    let probe = HttpHealthProbe::new()?;
    let mut failures = Vec::new();

    for config in configs {
        let result = match action {
            Lifecycle::Start => deploy::start_and_verify(backend.as_ref(), &probe, &config, None)
                .await
                .map(|(_, pid)| {
                    format!(
                        "started (pid {})",
                        pid.map(|pid| pid.to_string())
                            .unwrap_or_else(|| "-".to_string())
                    )
                }),
            Lifecycle::Stop => match backend.stop(&config.name).await {
                Ok(()) => {
                    wait_until_stopped(backend.as_ref(), &config.name, Duration::from_secs(35))
                        .await
                        .map(|_| "stopped".to_string())
                }
                Err(err) => Err(err),
            },
            Lifecycle::Restart => {
                deploy::restart_and_verify(backend.as_ref(), &probe, &config, None)
                    .await
                    .map(|(_, pid)| {
                        format!(
                            "online (pid {})",
                            pid.map(|pid| pid.to_string())
                                .unwrap_or_else(|| "-".to_string())
                        )
                    })
            }
            Lifecycle::Reload => backend
                .reload(&config.name)
                .await
                .map(|_| "reload signal sent".to_string()),
        };
        match result {
            Ok(message) => {
                if color {
                    println!("{} {}: {message}", "ok".green().bold(), config.name);
                } else {
                    println!("ok {}: {message}", config.name);
                }
            }
            Err(err) => {
                if color {
                    println!("{} {}: {err:#}", "error".red().bold(), config.name);
                } else {
                    println!("error {}: {err:#}", config.name);
                }
                failures.push(config.name);
            }
        }
    }

    if failures.is_empty() {
        Ok(())
    } else {
        bail!("operation failed for: {}", failures.join(", "))
    }
}

async fn cmd_enable(
    paths: &Paths,
    args: NameArgs,
    enable: bool,
    backend_choice: BackendChoice,
    systemctl: &str,
    color: bool,
) -> Result<()> {
    let config = config::resolve_one(paths, &args.name)?;
    let backend = create_managed_backend(paths, backend_choice, systemctl).await?;
    if enable {
        backend.enable(&config.name).await?;
    } else {
        backend.disable(&config.name).await?;
    }
    let verb = if enable { "enabled" } else { "disabled" };
    if color {
        println!("{} {} at boot", verb.green().bold(), config.name);
    } else {
        println!("{verb} {} at boot", config.name);
    }
    Ok(())
}

async fn cmd_save(
    paths: &Paths,
    backend_choice: BackendChoice,
    systemctl: &str,
    color: bool,
) -> Result<()> {
    let configs = config::load_all(paths)?;
    if configs.is_empty() {
        return Ok(());
    }
    let backend = create_managed_backend(paths, backend_choice, systemctl).await?;
    let names: Vec<String> = configs.into_iter().map(|config| config.name).collect();
    let report = crate::save::save_all(backend.as_ref(), &names).await?;
    for change in &report.changes {
        if color {
            println!("{}", change.green().bold());
        } else {
            println!("{change}");
        }
    }
    for warning in &report.warnings {
        eprintln!("warning: {warning}");
    }
    for error in &report.errors {
        eprintln!("error: {error}");
    }
    if !report.errors.is_empty() {
        return Err(ExitError::new(
            1,
            format!(
                "save failed for {} service(s); other services were still processed",
                report.errors.len()
            ),
        )
        .into());
    }
    Ok(())
}

async fn cmd_delete(
    paths: &Paths,
    args: DeleteArgs,
    backend_choice: BackendChoice,
    systemctl: &str,
    color: bool,
) -> Result<()> {
    let config = config::resolve_one(paths, &args.name)?;
    if !args.yes {
        print!(
            "Delete {} and remove {}? [y/N] ",
            config.name,
            paths.unit_file(&config.name).display()
        );
        io::stdout().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        let answer = answer.trim().to_ascii_lowercase();
        if answer != "y" && answer != "yes" {
            bail!("aborted");
        }
    }

    let _lock = lock_registry(paths)?;
    config::load_service(paths, &config.name)?;
    let backend = create_managed_backend(paths, backend_choice, systemctl).await?;
    let unit = paths.unit_file(&config.name);
    if unit.exists() || backend.status(&config.name).await?.load_state != "not-found" {
        backend.stop(&config.name).await?;
        wait_until_stopped(backend.as_ref(), &config.name, Duration::from_secs(35)).await?;
        backend.disable(&config.name).await?;
    }
    if unit.exists() {
        fs::remove_file(&unit).with_context(|| format!("failed to remove {}", unit.display()))?;
    }
    backend.daemon_reload().await?;
    let metadata = paths.service_config(&config.name);
    if metadata.exists() {
        fs::remove_file(&metadata)
            .with_context(|| format!("failed to remove {}", metadata.display()))?;
    }
    RestartStore::new(&paths.state_dir).clear(&config.name);

    if color {
        println!(
            "{} {} (unit, metadata, and boot link removed)",
            "deleted".red().bold(),
            config.name
        );
    } else {
        println!(
            "deleted {} (unit, metadata, and boot link removed)",
            config.name
        );
    }
    Ok(())
}

async fn cmd_logs(paths: &Paths, args: LogsArgs, color: bool, json: bool) -> Result<()> {
    let configs = config::resolve_selector(paths, &args.name)?;
    let names: Vec<String> = configs.into_iter().map(|config| config.name).collect();
    let units = unit_names(&names);
    let all = args.name == "all";
    let regex = match args.grep.as_deref() {
        Some(pattern) => Some(
            Regex::new(pattern)
                .map_err(|err| ExitError::usage(format!("invalid --grep regex: {err}")))?,
        ),
        None => None,
    };
    let options = JournalOptions {
        lines: args.lines,
        since: args.since.clone(),
        err_only: args.err,
        follow: !args.no_follow,
    };
    let journal = Journal::new();

    let mut print_entry = |entry: LogEntry| {
        if args.err && entry.priority > 3 {
            return;
        }
        if let Some(regex) = &regex {
            if !regex.is_match(&entry.message) {
                return;
            }
        }
        if json {
            if let Ok(line) = serde_json::to_string(&entry) {
                println!("{line}");
            }
        } else {
            println!("{}", format_log_entry(&entry, all, color));
        }
    };

    if options.follow {
        journal.follow(&units, &options, &mut print_entry).await
    } else {
        let entries = journal.fetch(&units, &options).await?;
        for entry in entries {
            print_entry(entry);
        }
        Ok(())
    }
}

fn format_log_entry(entry: &LogEntry, show_service: bool, color: bool) -> String {
    let timestamp = format_timestamp_us(entry.timestamp_us);
    let level = entry.level.label();
    let message = crate::logs::parse::strip_ansi(&entry.message);
    if !color {
        if show_service {
            let service = entry.source_service().unwrap_or("-");
            return format!("{timestamp} {service:<10} {level:<5} {message}");
        }
        return format!("{timestamp} {level:<5} {message}");
    }
    let timestamp = timestamp.bright_black().to_string();
    // Pad before wrapping in ANSI: a colored string's escape codes count towards the
    // format width, so `{level:<5}` after styling would never align.
    let level = format!("{level:<5}");
    let level = match entry.level {
        LogLevel::Error => level.red().bold().to_string(),
        LogLevel::Warn => level.yellow().bold().to_string(),
        LogLevel::Info => level.green().to_string(),
        LogLevel::Debug => level.blue().to_string(),
        LogLevel::Trace => level.bright_black().to_string(),
    };
    if show_service {
        let service = entry.source_service().unwrap_or("-");
        format!(
            "{timestamp} {} {level} {message}",
            format!("{service:<10}").cyan()
        )
    } else {
        format!("{timestamp} {level} {message}")
    }
}

async fn cmd_deploy(
    paths: &Paths,
    args: DeployArgs,
    backend_choice: BackendChoice,
    systemctl: &str,
    color: bool,
) -> Result<()> {
    let config = config::resolve_one(paths, &args.name)?;
    let backend = create_managed_backend(paths, backend_choice, systemctl).await?;
    let probe = HttpHealthProbe::new()?;
    let before = backend.status(&config.name).await?;
    if color {
        println!(
            "{} {} from {}",
            "deploying".cyan().bold(),
            config.name,
            args.bin.display()
        );
    } else {
        println!("deploying {} from {}", config.name, args.bin.display());
    }
    if let Some(pid) = before.main_pid {
        println!("  current pid: {pid}");
    }

    let options = DeployOptions {
        source_bin: args.bin,
        verify: args.verify,
        health_timeout: args.health_timeout,
        stability_window: None,
    };
    let report = deploy::deploy(backend.as_ref(), &probe, &config, &options).await?;

    if color {
        println!("{} deployed {}", "ok".green().bold(), config.name);
    } else {
        println!("ok deployed {}", config.name);
    }
    println!(
        "  pid: {} -> {}",
        report
            .old_pid
            .map(|pid| pid.to_string())
            .unwrap_or_else(|| "-".to_string()),
        report
            .new_pid
            .map(|pid| pid.to_string())
            .unwrap_or_else(|| "-".to_string())
    );
    println!("  health: {}", report.health.describe());
    println!("  took: {:.2}s", report.elapsed.as_secs_f64());
    println!("  previous: {}", report.previous_bin.display());
    Ok(())
}

async fn cmd_rollback(
    paths: &Paths,
    args: RollbackArgs,
    backend_choice: BackendChoice,
    systemctl: &str,
    color: bool,
) -> Result<()> {
    let config = config::resolve_one(paths, &args.name)?;
    let backend = create_managed_backend(paths, backend_choice, systemctl).await?;
    let probe = HttpHealthProbe::new()?;
    let report = deploy::rollback(backend.as_ref(), &probe, &config, !args.no_health).await?;
    if color {
        println!("{} rolled back {}", "ok".green().bold(), config.name);
    } else {
        println!("ok rolled back {}", config.name);
    }
    println!(
        "  pid: {} -> {}",
        report
            .old_pid
            .map(|pid| pid.to_string())
            .unwrap_or_else(|| "-".to_string()),
        report
            .new_pid
            .map(|pid| pid.to_string())
            .unwrap_or_else(|| "-".to_string())
    );
    if !args.no_health {
        println!("  health: {}", report.health.describe());
    }
    Ok(())
}

async fn cmd_doctor(
    paths: &Paths,
    backend_choice: BackendChoice,
    systemctl: &str,
    color: bool,
    global_json: bool,
) -> Result<()> {
    let configs = config::load_all(paths)?;
    if configs.is_empty() {
        if global_json {
            println!("[]");
        } else {
            println!("No managed services. Create one with `sudo rustpm init ...`.");
        }
        return Ok(());
    }
    let backend = create_managed_backend(paths, backend_choice, systemctl).await?;
    let journal = Journal::new();
    let probe = HttpHealthProbe::new()?;
    let store = MetricStore::new(&paths.state_dir);
    let runner = Runner::default();

    let mut reports = Vec::new();
    for config in &configs {
        let status = backend.status(&config.name).await?;
        let cgroup = cgroup::read_sample(&status);
        let samples = store.load_samples(&config.name, Duration::from_secs(1800));
        let health_samples = store.load_health(&config.name, Duration::from_secs(900));
        let options = JournalOptions {
            lines: 10_000,
            since: Some("15 min ago".to_string()),
            err_only: false,
            follow: false,
        };
        let mut findings = Vec::new();
        let logs = match journal
            .fetch(&unit_names(std::slice::from_ref(&config.name)), &options)
            .await
        {
            Ok(logs) => logs,
            Err(err) => {
                findings.push(crate::analysis::Finding::new(
                    Severity::Warn,
                    format!("journal checks unavailable: {err:#}"),
                    "run doctor with sudo or verify membership in systemd-journal",
                ));
                Vec::new()
            }
        };
        let health_config = HealthConfig {
            timeout_secs: config.health.timeout_secs.min(5),
            ..config.health.clone()
        };
        let health = match (config.port, status.main_pid) {
            (Some(port), Some(_)) if config.health_check_enabled() => {
                Some(probe.check(&health_config, port).await)
            }
            _ => None,
        };
        let unit_path = paths.unit_file(&config.name);
        let unit_contents = fs::read_to_string(&unit_path).ok();
        let fd_count = status.main_pid.and_then(cgroup::fd_count);
        let limit_no_file = status.limit_no_file;
        let disk_used_percent = service_disk_usage(config);
        let ctx = ServiceContext {
            config: config.clone(),
            status,
            cgroup,
            samples,
            health_samples,
            health,
            logs,
            fd_count,
            limit_no_file,
            unit_path,
            unit_contents,
            disk_used_percent,
        };
        findings.extend(
            runner
                .run(&ctx)
                .into_iter()
                .flat_map(|(_, findings)| findings),
        );
        reports.push(crate::analysis::ServiceReport {
            service: config.name.clone(),
            findings,
        });
    }

    if global_json {
        println!("{}", serde_json::to_string_pretty(&reports)?);
        return Ok(());
    }

    let mut counts = [0usize; 3];
    for report in &reports {
        if color {
            println!("{}", report.service.cyan().bold());
        } else {
            println!("{}", report.service);
        }
        if report.findings.is_empty() {
            if color {
                println!("  {} no findings", "ok".green());
            } else {
                println!("  ok no findings");
            }
            continue;
        }
        for finding in &report.findings {
            counts[match finding.severity {
                Severity::Info => 0,
                Severity::Warn => 1,
                Severity::Critical => 2,
            }] += 1;
            let label = format!("[{}]", finding.severity.label().to_uppercase());
            let label = if color {
                match finding.severity {
                    Severity::Info => label.blue().to_string(),
                    Severity::Warn => label.yellow().bold().to_string(),
                    Severity::Critical => label.red().bold().to_string(),
                }
            } else {
                label
            };
            println!("  {label} {}", finding.message);
            println!("          fix: {}", finding.fix);
        }
    }
    println!(
        "summary: {} critical, {} warnings, {} info",
        counts[2], counts[1], counts[0]
    );
    Ok(())
}

async fn cmd_info(
    paths: &Paths,
    args: InfoArgs,
    backend_choice: BackendChoice,
    systemctl: &str,
    color: bool,
    json: bool,
) -> Result<()> {
    let config = config::resolve_one(paths, &args.name)?;
    let backend = create_managed_backend(paths, backend_choice, systemctl).await?;
    let status = backend.status(&config.name).await?;
    let total_restarts =
        RestartStore::new(&paths.state_dir).observe(&config.name, status.n_restarts);
    let cgroup = cgroup::read_sample(&status);
    let store = MetricStore::new(&paths.state_dir);
    let samples = store.load_samples(&config.name, Duration::from_secs(3600));
    let (environment, live_environment) =
        effective_environment(backend.as_ref(), &config, &status).await?;
    let environment = if args.show_env {
        environment
    } else {
        mask_environment(environment)
    };
    let unit_path = paths.unit_file(&config.name);
    let probe = HttpHealthProbe::new()?;
    let health_config = HealthConfig {
        timeout_secs: config.health.timeout_secs.min(3),
        ..config.health.clone()
    };
    let health = match config.port {
        Some(port) if config.health_check_enabled() => {
            Some(probe.check(&health_config, port).await)
        }
        _ => None,
    };

    if json {
        let value = serde_json::json!({
            "name": config.name,
            "status": status.state().label(),
            "pid": status.main_pid,
            "uptime_secs": status.uptime_secs(),
            "restarts": total_restarts,
            "unit": unit_path,
            "bin": config.bin,
            "install_dir": config.install_dir(),
            "port": config.port,
            "health": {
                "url": config.health_url(),
                "kind": config.health_kind().label(),
                "enabled": health.is_some(),
                "ok": health.as_ref().map(|health| health.ok),
                "status": health.as_ref().and_then(|health| health.status),
                "latency_ms": health.as_ref().map(|health| health.latency_ms),
                "error": health.as_ref().and_then(|health| health.error.clone()),
            },
            "limits": config.limits,
            "environment": environment,
            "environment_source": if live_environment { "process" } else { "unit directives" },
        });
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(());
    }

    let title = if color {
        config.name.cyan().bold().to_string()
    } else {
        config.name.clone()
    };
    println!("{title}");
    let line = |key: &str, value: String| {
        println!("  {key:>13}: {value}");
    };
    line("status", status.state().label().to_string());
    line(
        "pid",
        status
            .main_pid
            .map(|pid| pid.to_string())
            .unwrap_or_else(|| "-".to_string()),
    );
    line("uptime", format_uptime(status.uptime_secs()));
    line("restarts", total_restarts.to_string());
    line("unit", unit_path.display().to_string());
    line("binary", config.bin.display().to_string());
    line("install dir", config.install_dir().display().to_string());
    line(
        "port",
        config
            .port
            .map(|port| port.to_string())
            .unwrap_or_else(|| "-".to_string()),
    );
    line(
        "health url",
        config.health_url().unwrap_or_else(|| "-".to_string()),
    );
    line("health type", config.health_kind().label().to_string());
    line(
        "health",
        match &health {
            Some(health) if health.ok => {
                if health.status.is_none() {
                    health.describe()
                } else {
                    format!("ok ({} ms)", health.latency_ms)
                }
            }
            Some(health) => health.describe(),
            None => "disabled".to_string(),
        },
    );
    line("last exit", format_last_exit(&status));
    if let Some(limits) = config.limits.memory_max.as_ref() {
        line("memory max", limits.clone());
    }
    if let Some(cpu) = config.limits.cpu_quota.as_ref() {
        line("cpu quota", cpu.clone());
    }
    if let Some(sample) = cgroup {
        line(
            "memory",
            format!(
                "{} ({})",
                format_bytes(sample.memory_bytes),
                sample
                    .memory_max
                    .map(format_bytes)
                    .unwrap_or_else(|| "unlimited".to_string())
            ),
        );
        line("oom kills", sample.oom_kills.to_string());
    }
    if let Some(sample) = samples.last() {
        line("recent cpu", format!("{:.1}%", sample.cpu_percent));
    }
    println!(
        "  environment ({}):",
        if live_environment {
            "process"
        } else {
            "unit directives; live environment unavailable"
        }
    );
    if environment.is_empty() {
        println!("    (none)");
    } else {
        for (key, value) in environment {
            println!("    {}={}", key.escape_debug(), value.escape_debug());
        }
    }
    Ok(())
}

fn format_last_exit(status: &UnitStatus) -> String {
    let code = status.exec_main_status.unwrap_or(0);
    let result = status.result.as_deref().unwrap_or("-");
    format!("{code} ({result})")
}

fn mask_environment(entries: BTreeMap<String, String>) -> BTreeMap<String, String> {
    entries
        .into_keys()
        .map(|key| (key, "********".to_string()))
        .collect()
}

async fn effective_environment(
    backend: &dyn SystemdBackend,
    config: &ServiceConfig,
    status: &UnitStatus,
) -> Result<(BTreeMap<String, String>, bool)> {
    if let Some(pid) = status.main_pid {
        if let Ok(contents) = fs::read(format!("/proc/{pid}/environ")) {
            let confirmed = backend.status(&config.name).await?;
            if confirmed.main_pid == Some(pid)
                && confirmed.active_enter_monotonic_us == status.active_enter_monotonic_us
            {
                let text = String::from_utf8_lossy(&contents);
                let entries = text
                    .split('\0')
                    .filter_map(|entry| entry.split_once('='))
                    .map(|(key, value)| (key.to_owned(), value.to_owned()))
                    .collect();
                return Ok((entries, true));
            }
        }
    }
    let entries = backend
        .environment(&config.name)
        .await?
        .into_iter()
        .collect();
    Ok((entries, false))
}

pub(crate) fn service_disk_usage(config: &ServiceConfig) -> Option<f64> {
    let disks = sysinfo::Disks::new_with_refreshed_list();
    [
        config.install_dir().as_path(),
        Path::new("/var/log/journal"),
        Path::new("/run/log/journal"),
    ]
    .into_iter()
    .filter(|path| path.exists())
    .filter_map(|path| disk_usage_percent(path, &disks))
    .reduce(f64::max)
}

fn disk_usage_percent(path: &Path, disks: &sysinfo::Disks) -> Option<f64> {
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let mut best: Option<(usize, f64)> = None;
    for disk in disks.list() {
        let mount = disk.mount_point();
        if canonical.starts_with(mount) {
            let length = mount.as_os_str().len();
            if best
                .map(|(best_length, _)| length > best_length)
                .unwrap_or(true)
            {
                let total = disk.total_space();
                if total > 0 {
                    let used =
                        total.saturating_sub(disk.available_space()) as f64 / total as f64 * 100.0;
                    best = Some((length, used));
                }
            }
        }
    }
    best.map(|(_, used)| used)
}

async fn cmd_daemon(
    paths: &Paths,
    args: DaemonArgs,
    backend_choice: BackendChoice,
    systemctl: &str,
) -> Result<()> {
    let backend = create_managed_backend(paths, backend_choice, systemctl).await?;
    let probe = HttpHealthProbe::new()?;
    let store = MetricStore::new(&paths.state_dir);
    let mut tracker = cgroup::CpuTracker::default();
    let interval = Duration::from_secs(
        args.interval
            .unwrap_or(config::load_global(paths)?.sample_interval_secs),
    );
    let mut last_prune = None;
    println!(
        "rustpm agent started: sampling every {}s into {}",
        interval.as_secs(),
        store.metrics_dir().display()
    );

    let mut ticks = tokio::time::interval(interval);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut probes = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            _ = ticks.tick() => {},
            _ = tokio::signal::ctrl_c() => break,
        }
        if last_prune != Some(now_ms() / 86_400_000) {
            store.prune().context("failed to prune old metrics")?;
            last_prune = Some(now_ms() / 86_400_000);
        }
        let configs = config::load_all(paths)?;
        let now = Instant::now();
        for config in configs {
            let status = match backend.status(&config.name).await {
                Ok(status) => status,
                Err(err) => {
                    eprintln!("rustpm agent: {}: {err:#}", config.name);
                    continue;
                }
            };
            let sample = cgroup::read_sample(&status);
            if let Some(sample) = &sample {
                let cpu = tracker.observe(&config.name, sample, now);
                store
                    .append_sample(
                        &config.name,
                        &crate::metrics::Sample {
                            ts_ms: now_ms(),
                            cpu_percent: cpu.unwrap_or(0.0),
                            memory_bytes: sample.memory_bytes,
                        },
                    )
                    .context("failed to persist metrics")?;
            }
            if status.main_pid.is_none() || !config.health_check_enabled() {
                continue;
            }
            let Some(port) = config.port else { continue };
            let probe = probe.clone();
            probes.spawn(async move {
                let health_config = HealthConfig {
                    timeout_secs: config.health.timeout_secs.min(interval.as_secs()),
                    ..config.health
                };
                let started = now_ms();
                (
                    config.name,
                    started,
                    probe.check(&health_config, port).await,
                )
            });
        }
        while let Some(result) = probes.join_next().await {
            let (name, started, health) = result?;
            store
                .append_health(
                    &name,
                    &HealthSample {
                        ts_ms: started,
                        latency_ms: health.latency_ms,
                        ok: health.ok,
                        status: health.status,
                    },
                )
                .context("failed to persist health metrics")?;
        }
    }
    Ok(())
}

async fn cmd_daemon_install(
    paths: &Paths,
    args: DaemonArgs,
    backend_choice: BackendChoice,
    systemctl: &str,
    color: bool,
) -> Result<()> {
    let exe = std::env::current_exe().context("failed to find the rustpm executable")?;
    let interval = args
        .interval
        .unwrap_or(config::load_global(paths)?.sample_interval_secs);
    let unit = generate_agent_unit(&exe, &paths.state_dir, interval);
    let unit_path = paths.unit_file("agent");
    write_unit_file(&unit_path, &unit)?;
    let backend = create_managed_backend(paths, backend_choice, systemctl).await?;
    backend.daemon_reload().await?;
    backend.enable("agent").await?;
    let status = backend.status("agent").await?;
    if status.state() == crate::systemd::ServiceState::Online {
        backend.restart("agent").await?;
    } else {
        backend.start("agent").await?;
    }
    wait_until_online(backend.as_ref(), "agent", Duration::from_secs(20)).await?;
    if color {
        println!(
            "{} rustpm-agent.service ({})",
            "installed".green().bold(),
            unit_path.display()
        );
    } else {
        println!("installed rustpm-agent.service ({})", unit_path.display());
    }
    Ok(())
}

async fn cmd_check(args: CheckArgs, json: bool) -> Result<()> {
    match args.command {
        crate::cli::CheckCommand::Update => {
            let installed = crate::update::Version::parse(env!("CARGO_PKG_VERSION"))?;
            let endpoints = crate::update::UpdateEndpoints::github();
            let check = crate::update::check_update(&installed, &endpoints).await?;
            if json {
                let value = serde_json::json!({
                    "installed": check.installed.to_string(),
                    "latest": check.latest_tag,
                    "latest_version": check.latest.to_string(),
                    "update_available": check.update_available,
                });
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                println!("installed: {}", check.installed);
                println!("latest:    {}", check.latest_tag);
                if check.update_available {
                    println!(
                        "status:    update available (run: sudo rustpm update {})",
                        check.latest
                    );
                } else {
                    println!("status:    up to date");
                }
            }
            Ok(())
        }
    }
}

async fn cmd_update(
    paths: &Paths,
    args: UpdateArgs,
    systemctl: &str,
    color: bool,
    json: bool,
) -> Result<()> {
    let installed = crate::update::Version::parse(env!("CARGO_PKG_VERSION"))?;
    let current_exe =
        std::env::current_exe().context("failed to locate the current rustpm executable")?;
    let endpoints = crate::update::UpdateEndpoints::github();
    let outcome = crate::update::update(crate::update::UpdateRequest {
        target: &args.version,
        installed: &installed,
        current_exe: &current_exe,
        arch: std::env::consts::ARCH,
        endpoints: &endpoints,
    })
    .await?;

    let replaced = matches!(
        outcome.status,
        crate::update::UpdateStatus::Updated | crate::update::UpdateStatus::Downgraded
    );
    let agent_restarted = if replaced {
        restart_agent_if_installed(paths, systemctl).await
    } else {
        false
    };

    if json {
        let status = match outcome.status {
            crate::update::UpdateStatus::AlreadyUpToDate => "already_up_to_date",
            crate::update::UpdateStatus::Updated => "updated",
            crate::update::UpdateStatus::Downgraded => "downgraded",
            crate::update::UpdateStatus::NpmManaged => "npm_managed",
        };
        let value = serde_json::json!({
            "status": status,
            "installed": outcome.installed.to_string(),
            "target": outcome.target.to_string(),
            "message": outcome.message,
            "backup": outcome.backup.as_ref().map(|path| path.display().to_string()),
            "npm_command": outcome.npm_command,
            "agent_restarted": agent_restarted,
        });
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(());
    }

    if let Some(command) = &outcome.npm_command {
        println!("{command}");
    } else if color && replaced {
        println!("{}", outcome.message.green().bold());
    } else {
        println!("{}", outcome.message);
    }
    if agent_restarted {
        println!("restarted rustpm-agent.service");
    }
    Ok(())
}

async fn restart_agent_if_installed(paths: &Paths, systemctl: &str) -> bool {
    if !paths.unit_file("agent").exists() {
        return false;
    }
    match tokio::process::Command::new(systemctl)
        .args(["restart", "rustpm-agent.service"])
        .status()
        .await
    {
        Ok(status) if status.success() => true,
        Ok(status) => {
            eprintln!(
                "warning: rustpm was updated, but restarting rustpm-agent.service failed ({status})"
            );
            false
        }
        Err(err) => {
            eprintln!(
                "warning: rustpm was updated, but could not run {systemctl} to restart rustpm-agent.service: {err}"
            );
            false
        }
    }
}

fn print_completions(shell: Shell) {
    match shell {
        Shell::Bash => print!("{}", BASH_COMPLETIONS),
        Shell::Zsh => print!("{}", ZSH_COMPLETIONS),
        Shell::Fish => print!("{}", FISH_COMPLETIONS),
    }
}

const BASH_COMPLETIONS: &str = r#"# bash completion for rustpm
_rustpm() {
    local cur prev commands
    COMPREPLY=()
    cur="${COMP_WORDS[COMP_CWORD]}"
    prev="${COMP_WORDS[COMP_CWORD-1]}"
    commands="init list ls status start pid signal stop restart reload enable disable save delete logs monit deploy rollback doctor info check update completions daemon"
    if [ "$COMP_CWORD" -eq 1 ]; then
        COMPREPLY=( $(compgen -W "$commands" -- "$cur") )
        return 0
    fi
    case "$prev" in
        logs|start|stop|restart|reload)
            COMPREPLY=( $(compgen -W "all" -- "$cur") )
            ;;
        completions)
            COMPREPLY=( $(compgen -W "bash zsh fish" -- "$cur") )
            ;;
        check)
            COMPREPLY=( $(compgen -W "update" -- "$cur") )
            ;;
        update)
            COMPREPLY=( $(compgen -W "latest" -- "$cur") )
            ;;
    esac
    return 0
}
complete -F _rustpm rustpm
"#;

const ZSH_COMPLETIONS: &str = r#"#compdef rustpm
_rustpm() {
  local -a commands
  commands=(
    'init:Create and optionally start a managed service'
    'list:Show managed services (aliases: ls, status)'
    'start:Start a service'
    'pid:Print the main PID'
    'signal:Send a signal to the main process'
    'stop:Stop a service'
    'restart:Restart a service'
    'reload:Reload a service'
    'enable:Enable a service at boot'
    'disable:Disable a service at boot'
    'save:Enable running services at boot and disable stopped ones'
    'delete:Remove a service'
    'logs:Follow or print journal logs'
    'monit:Open the live dashboard'
    'deploy:Deploy a new binary with health checks'
    'rollback:Restore the previous binary'
    'doctor:Run operational checks'
    'info:Show service details'
    'check:Check for updates'
    'update:Update the rustpm binary'
    'completions:Generate shell completions'
    'daemon:Run the metrics agent'
  )
  _arguments -C \
    '1:command:->command' \
    '*::arg:->args'
  case "$state" in
    command) _describe 'command' commands ;;
    args)
      case "$words[1]" in
        completions) _values 'shell' bash zsh fish ;;
        logs|start|stop|restart|reload) _values 'service' all ;;
        check) _values 'check' update ;;
        update) _values 'version' latest ;;
      esac
      ;;
  esac
}
_rustpm "$@"
"#;

const FISH_COMPLETIONS: &str = r#"# fish completion for rustpm
complete -c rustpm -f
complete -c rustpm -n '__fish_use_subcommand' -a init -d 'Create a managed service'
complete -c rustpm -n '__fish_use_subcommand' -a list -d 'List services'
complete -c rustpm -n '__fish_use_subcommand' -a ls -d 'List services'
complete -c rustpm -n '__fish_use_subcommand' -a status -d 'List services'
complete -c rustpm -n '__fish_use_subcommand' -a start -d 'Start a service'
complete -c rustpm -n '__fish_use_subcommand' -a pid -d 'Print the main PID'
complete -c rustpm -n '__fish_use_subcommand' -a signal -d 'Send a signal to the main process'
complete -c rustpm -n '__fish_use_subcommand' -a stop -d 'Stop a service'
complete -c rustpm -n '__fish_use_subcommand' -a restart -d 'Restart a service'
complete -c rustpm -n '__fish_use_subcommand' -a reload -d 'Reload a service'
complete -c rustpm -n '__fish_use_subcommand' -a enable -d 'Enable at boot'
complete -c rustpm -n '__fish_use_subcommand' -a disable -d 'Disable at boot'
complete -c rustpm -n '__fish_use_subcommand' -a save -d 'Match boot enablement to running state'
complete -c rustpm -n '__fish_use_subcommand' -a delete -d 'Delete a service'
complete -c rustpm -n '__fish_use_subcommand' -a logs -d 'Show logs'
complete -c rustpm -n '__fish_use_subcommand' -a monit -d 'Open dashboard'
complete -c rustpm -n '__fish_use_subcommand' -a deploy -d 'Deploy a binary'
complete -c rustpm -n '__fish_use_subcommand' -a rollback -d 'Roll back a binary'
complete -c rustpm -n '__fish_use_subcommand' -a doctor -d 'Run checks'
complete -c rustpm -n '__fish_use_subcommand' -a info -d 'Show details'
complete -c rustpm -n '__fish_use_subcommand' -a completions -d 'Shell completions'
complete -c rustpm -n '__fish_use_subcommand' -a daemon -d 'Run metrics agent'
complete -c rustpm -n '__fish_seen_subcommand_from completions' -a 'bash zsh fish'
complete -c rustpm -n '__fish_use_subcommand' -a check -d 'Check for updates'
complete -c rustpm -n '__fish_seen_subcommand_from check' -a update -d 'Check latest release'
complete -c rustpm -n '__fish_use_subcommand' -a update -d 'Update the rustpm binary'
complete -c rustpm -n '__fish_seen_subcommand_from update' -a latest -d 'Latest release'
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn default_masking_hides_every_environment_value_including_database_url() {
        let env = BTreeMap::from([
            (
                "DATABASE_URL".to_string(),
                "postgres://user:secret@db/prod".to_string(),
            ),
            ("APP_ENV".to_string(), "production".to_string()),
        ]);
        let masked = mask_environment(env.clone());
        assert_eq!(masked["DATABASE_URL"], "********");
        assert_eq!(masked["APP_ENV"], "********");
        assert!(masked.contains_key("DATABASE_URL"));
        assert!(masked.contains_key("APP_ENV"));
        let json = serde_json::to_string(&masked).unwrap();
        assert!(json.contains("DATABASE_URL"));
        assert!(!json.contains("secret"));
        assert!(!json.contains("production"));
        assert_eq!(env["DATABASE_URL"], "postgres://user:secret@db/prod");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn restart_agent_runs_only_when_agent_unit_is_installed() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::env::temp_dir().join(format!(
            "rustpm-agent-restart-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let paths = Paths::for_root(&root);
        fs::create_dir_all(&paths.unit_dir).unwrap();
        let log = root.join("systemctl.log");
        let script = root.join("systemctl");
        fs::write(
            &script,
            format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n", log.display()),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let systemctl = script.to_str().unwrap();

        // Without the agent unit installed, no systemctl command is run.
        assert!(!restart_agent_if_installed(&paths, systemctl).await);
        assert!(!log.exists());

        // With the agent unit installed, only rustpm-agent.service is restarted.
        fs::write(paths.unit_file("agent"), "").unwrap();
        assert!(restart_agent_if_installed(&paths, systemctl).await);
        assert_eq!(
            fs::read_to_string(&log).unwrap(),
            "restart rustpm-agent.service\n"
        );
        fs::remove_dir_all(&root).unwrap();
    }
}
