use anyhow::{anyhow, bail, Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::config::ServiceConfig;
use crate::error::ExitError;
use crate::health::{wait_healthy, HealthProbe, HealthResult};
use crate::systemd::{wait_stable, wait_until_online_checked, ServiceState, SystemdBackend};

pub const STABILITY_WITH_PROBE: Duration = Duration::from_secs(3);
pub const STABILITY_WITHOUT_PROBE: Duration = Duration::from_secs(10);

#[derive(Clone, Debug)]
pub struct DeployOptions {
    pub source_bin: PathBuf,
    pub verify: bool,
    pub health_timeout: Option<u64>,
    /// Test-only override for post-restart stability windows.
    pub stability_window: Option<Duration>,
}

#[derive(Clone, Debug)]
pub struct DeployReport {
    pub old_pid: Option<u32>,
    pub new_pid: Option<u32>,
    pub elapsed: Duration,
    pub health: HealthResult,
    pub previous_bin: PathBuf,
}

pub async fn deploy(
    backend: &dyn SystemdBackend,
    probe: &dyn HealthProbe,
    config: &ServiceConfig,
    options: &DeployOptions,
) -> Result<DeployReport> {
    let started = Instant::now();
    let source = options
        .source_bin
        .canonicalize()
        .with_context(|| format!("new binary {} does not exist", options.source_bin.display()))?;
    ensure_regular_executable(&source)?;

    let current = config.bin.clone();
    let install_dir = config.install_dir();
    let _lock = lock_install(config)?;
    ensure_regular_executable(&current)?;
    let file_name = current
        .file_name()
        .context("service bin has no file name")?
        .to_os_string();
    let new_path = install_dir.join(format!("{}.new", file_name.to_string_lossy()));
    let previous = install_dir.join(format!("{}.prev", file_name.to_string_lossy()));

    if options.verify || !config.deploy.verify_args.is_empty() {
        verify_binary(&source, &config.deploy.verify_args).await?;
    }

    let before = backend.status(&config.name).await?;
    let old_pid = before.main_pid;

    install_new_binary(&source, &current, &new_path, &previous)?;

    let result = restart_and_check(
        backend,
        probe,
        config,
        options.health_timeout,
        options.stability_window,
    )
    .await;
    match result {
        Ok((health, after)) => Ok(DeployReport {
            old_pid,
            new_pid: after,
            elapsed: started.elapsed(),
            health,
            previous_bin: previous,
        }),
        Err(deploy_error) => {
            let rollback = rollback_after_failed_deploy(
                backend,
                probe,
                config,
                &previous,
                options.stability_window,
            )
            .await;
            let message = match rollback {
                Ok(()) => format!(
                    "deploy failed: {deploy_error:#}; rolled back to {}",
                    previous.display()
                ),
                Err(rollback_error) => {
                    format!("deploy failed: {deploy_error:#}; ROLLBACK FAILED: {rollback_error:#}")
                }
            };
            Err(ExitError::health(message).into())
        }
    }
}

pub async fn restart_and_check(
    backend: &dyn SystemdBackend,
    probe: &dyn HealthProbe,
    config: &ServiceConfig,
    health_timeout: Option<u64>,
    stability_window: Option<Duration>,
) -> Result<(HealthResult, Option<u32>)> {
    restart_and_check_with(
        backend,
        probe,
        config,
        health_timeout,
        stability_window,
        true,
        STABILITY_WITHOUT_PROBE,
    )
    .await
}

async fn restart_and_check_with(
    backend: &dyn SystemdBackend,
    probe: &dyn HealthProbe,
    config: &ServiceConfig,
    health_timeout: Option<u64>,
    stability_window: Option<Duration>,
    check_health: bool,
    no_probe_window: Duration,
) -> Result<(HealthResult, Option<u32>)> {
    backend.reset_failed(&config.name).await?;
    backend.restart(&config.name).await?;
    let online = wait_for_online_after_job(backend, &config.name).await?;
    let health_window = stability_window.unwrap_or(STABILITY_WITH_PROBE);
    let no_probe_window = stability_window.unwrap_or(no_probe_window);

    if !check_health || !config.health_check_enabled() {
        let stable = wait_stable(backend, &config.name, &online, 0, no_probe_window).await?;
        return Ok((
            HealthResult {
                ok: true,
                note: Some(format!(
                    "no health probe; stable for {}s",
                    no_probe_window.as_secs()
                )),
                ..HealthResult::default()
            },
            stable.main_pid,
        ));
    }
    let port = config.port.context("health check enabled without a port")?;

    let timeout = Duration::from_secs(health_timeout.unwrap_or(config.health.timeout_secs));
    let health = wait_for_health(backend, probe, config, port, timeout).await?;
    let stable = wait_stable(backend, &config.name, &online, 0, health_window).await?;
    Ok((health, stable.main_pid))
}

/// Start a service and verify that it stays up (3s window, plus a health probe
/// when one is configured).
pub async fn start_and_verify(
    backend: &dyn SystemdBackend,
    probe: &dyn HealthProbe,
    config: &ServiceConfig,
    stability_window: Option<Duration>,
) -> Result<(HealthResult, Option<u32>)> {
    start_or_restart_and_verify(backend, probe, config, false, stability_window).await
}

/// Restart a service and verify that it stays up (3s window, plus a health probe
/// when one is configured).
pub async fn restart_and_verify(
    backend: &dyn SystemdBackend,
    probe: &dyn HealthProbe,
    config: &ServiceConfig,
    stability_window: Option<Duration>,
) -> Result<(HealthResult, Option<u32>)> {
    start_or_restart_and_verify(backend, probe, config, true, stability_window).await
}

async fn start_or_restart_and_verify(
    backend: &dyn SystemdBackend,
    probe: &dyn HealthProbe,
    config: &ServiceConfig,
    restart: bool,
    stability_window: Option<Duration>,
) -> Result<(HealthResult, Option<u32>)> {
    backend.reset_failed(&config.name).await?;
    if restart {
        backend.restart(&config.name).await?;
    } else {
        backend.start(&config.name).await?;
    }
    let online = wait_for_online_after_job(backend, &config.name).await?;
    let window = stability_window.unwrap_or(STABILITY_WITH_PROBE);

    if !config.health_check_enabled() {
        let stable = wait_stable(backend, &config.name, &online, 0, window).await?;
        return Ok((
            HealthResult {
                ok: true,
                note: Some("no health probe".to_string()),
                ..HealthResult::default()
            },
            stable.main_pid,
        ));
    }

    let port = config.port.context("health check enabled without a port")?;
    let timeout = Duration::from_secs(config.health.timeout_secs);
    let health = wait_for_health(backend, probe, config, port, timeout).await?;
    let stable = wait_stable(backend, &config.name, &online, 0, window).await?;
    Ok((health, stable.main_pid))
}

/// Wait until a unit that was just started or restarted is online. The restart
/// baseline is the value right after the systemd job (0 after a fresh start);
/// an automatic restart that happened while waiting is a failure.
async fn wait_for_online_after_job(
    backend: &dyn SystemdBackend,
    name: &str,
) -> Result<crate::systemd::UnitStatus> {
    // Capture raw NRestarts immediately after the start/restart job, before
    // waiting for the unit to report online. A fresh start/restart baseline is
    // 0; taking it later would miss a crash that happened during startup.
    let baseline = backend.status(name).await?;
    if baseline.n_restarts > 0 {
        bail!(
            "unit {} restarted unexpectedly immediately after start (NRestarts {}; expected baseline 0)",
            baseline.unit,
            baseline.n_restarts
        );
    }
    wait_until_online_checked(backend, name, Duration::from_secs(45), baseline.n_restarts).await
}

async fn wait_for_health(
    backend: &dyn SystemdBackend,
    probe: &dyn HealthProbe,
    config: &ServiceConfig,
    port: u16,
    timeout: Duration,
) -> Result<HealthResult> {
    wait_healthy(probe, &config.health, port, timeout, || async {
        let status = backend.status(&config.name).await?;
        if status.n_restarts > 0 {
            bail!(
                "unit {} restarted unexpectedly (NRestarts {})",
                status.unit,
                status.n_restarts
            );
        }
        if status.state() == ServiceState::Errored {
            bail!("{} entered failed state", status.unit);
        }
        Ok(status.state() == ServiceState::Online)
    })
    .await
    .map_err(|err| anyhow!("{err:#}\n{}", health_type_hint(config)))
}

fn health_type_hint(config: &ServiceConfig) -> String {
    format!(
        "hint: if '{}' is not an HTTP service, edit /etc/rustpm/{}.toml and add under [health]:\n  type = \"none\"\n(health settings are read at command time; no unit regeneration is needed.)",
        config.name, config.name
    )
}

async fn rollback_after_failed_deploy(
    backend: &dyn SystemdBackend,
    probe: &dyn HealthProbe,
    config: &ServiceConfig,
    previous: &Path,
    stability_window: Option<Duration>,
) -> Result<()> {
    if !previous.exists() {
        bail!("previous binary {} does not exist", previous.display());
    }
    let current = &config.bin;
    let restore = current.with_file_name(format!(
        "{}.rollback",
        current
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| config.name.clone())
    ));
    atomic_copy(previous, &restore, current)?;
    restart_and_check(backend, probe, config, None, stability_window).await?;
    Ok(())
}

pub async fn rollback(
    backend: &dyn SystemdBackend,
    probe: &dyn HealthProbe,
    config: &ServiceConfig,
    check_health: bool,
) -> Result<DeployReport> {
    rollback_with_options(backend, probe, config, check_health, None).await
}

pub async fn rollback_with_options(
    backend: &dyn SystemdBackend,
    probe: &dyn HealthProbe,
    config: &ServiceConfig,
    check_health: bool,
    stability_window: Option<Duration>,
) -> Result<DeployReport> {
    let started = Instant::now();
    let _lock = lock_install(config)?;
    let current = &config.bin;
    let install_dir = config.install_dir();
    let file_name = current
        .file_name()
        .context("service bin has no file name")?
        .to_os_string();
    let previous = install_dir.join(format!("{}.prev", file_name.to_string_lossy()));
    if !previous.exists() {
        bail!(
            "no previous binary for {} at {}",
            config.name,
            previous.display()
        );
    }

    let before = backend.status(&config.name).await?;
    let restore = install_dir.join(format!("{}.rollback", file_name.to_string_lossy()));
    ensure_regular_executable(&previous)?;
    atomic_copy(&previous, &restore, current)?;

    let (health, new_pid) = if check_health && config.health_check_enabled() {
        restart_and_check(backend, probe, config, None, stability_window)
            .await
            .map_err(|err| {
                ExitError::health(format!(
                    "previous binary restored, but restart or health check failed: {err:#}"
                ))
            })?
    } else {
        restart_and_check_with(
            backend,
            probe,
            config,
            None,
            stability_window,
            false,
            STABILITY_WITHOUT_PROBE,
        )
        .await?
    };
    Ok(DeployReport {
        old_pid: before.main_pid,
        new_pid,
        elapsed: started.elapsed(),
        health,
        previous_bin: previous,
    })
}

fn install_new_binary(
    source: &Path,
    current: &Path,
    new_path: &Path,
    previous: &Path,
) -> Result<()> {
    stage_copy(source, new_path)?;
    let result = (|| {
        if current.exists() {
            atomic_copy(current, &previous.with_extension("prev.new"), previous)?;
        }
        replace_file(new_path, current)
    })();
    if result.is_err() {
        let _ = fs::remove_file(new_path);
    }
    result
}

fn lock_install(config: &ServiceConfig) -> Result<fs::File> {
    let dir = config.install_dir();
    if config
        .bin
        .parent()
        .context("binary has no parent")?
        .canonicalize()?
        != dir.canonicalize()?
    {
        bail!("deploy requires install_dir to be the binary's directory for atomic replacement");
    }
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(".rustpm-deploy.lock"))?;
    lock.try_lock()
        .context("could not lock install directory for deploy or rollback")?;
    Ok(lock)
}

fn atomic_copy(source: &Path, stage: &Path, destination: &Path) -> Result<()> {
    stage_copy(source, stage)?;
    let result = replace_file(stage, destination);
    if result.is_err() {
        let _ = fs::remove_file(stage);
    }
    result
}

fn stage_copy(source: &Path, stage: &Path) -> Result<()> {
    let mut input = fs::File::open(source)?;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(stage)
        .with_context(|| format!("cannot stage {}", stage.display()))?;
    let result = (|| {
        std::io::copy(&mut input, &mut output)?;
        let permissions = input.metadata()?.permissions();
        #[cfg(unix)]
        let permissions = {
            use std::os::unix::fs::PermissionsExt;
            fs::Permissions::from_mode(permissions.mode() & 0o777)
        };
        output.set_permissions(permissions)?;
        output.sync_all()
    })();
    if result.is_err() {
        drop(output);
        let _ = fs::remove_file(stage);
    }
    result.with_context(|| format!("cannot copy {} to {}", source.display(), stage.display()))
}

pub async fn verify_binary(binary: &Path, configured_args: &[String]) -> Result<()> {
    let args = if configured_args.is_empty() {
        vec!["--version".to_string()]
    } else {
        configured_args.to_vec()
    };
    let future = tokio::process::Command::new(binary)
        .args(&args)
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(10), future)
        .await
        .with_context(|| format!("{} {} timed out", binary.display(), args.join(" ")))??;
    if !output.status.success() {
        bail!(
            "{} {} failed with {}\n{}",
            binary.display(),
            args.join(" "),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

pub(crate) fn ensure_regular_executable(path: &Path) -> Result<()> {
    let metadata = fs::metadata(path).with_context(|| format!("cannot stat {}", path.display()))?;
    if !metadata.is_file() {
        bail!("{} is not a regular file", path.display());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            bail!("{} is not executable", path.display());
        }
    }
    Ok(())
}

fn replace_file(source: &Path, destination: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        if destination.exists() {
            fs::remove_file(destination)?;
        }
    }
    fs::rename(source, destination).with_context(|| {
        format!(
            "failed to rename {} to {}",
            source.display(),
            destination.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("rustpm-{tag}-{}-{unique}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn stages_and_keeps_previous_binary() {
        let root = temp_dir("deploy");
        let source = root.join("source");
        let current = root.join("app");
        let new_path = root.join("app.new");
        let previous = root.join("app.prev");
        fs::write(&source, b"new").unwrap();
        fs::write(&current, b"old").unwrap();

        install_new_binary(&source, &current, &new_path, &previous).unwrap();

        assert_eq!(fs::read(&current).unwrap(), b"new");
        assert_eq!(fs::read(&previous).unwrap(), b"old");
        assert!(!new_path.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn first_install_has_no_previous_to_break_atomicity() {
        let root = temp_dir("first");
        let source = root.join("source");
        let current = root.join("app");
        let new_path = root.join("app.new");
        let previous = root.join("app.prev");
        fs::write(&source, b"v1").unwrap();

        install_new_binary(&source, &current, &new_path, &previous).unwrap();

        assert_eq!(fs::read(&current).unwrap(), b"v1");
        assert!(!previous.exists());
        fs::remove_dir_all(&root).unwrap();
    }
}
