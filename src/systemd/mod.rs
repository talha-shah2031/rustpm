pub mod dbus;
pub mod shell;
pub mod unit;

use anyhow::{bail, Result};
use serde::Serialize;
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use crate::cli::BackendChoice;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub fn unit_name(name: &str) -> String {
    format!("rustpm-{name}.service")
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct UnitStatus {
    pub name: String,
    pub unit: String,
    pub load_state: String,
    pub active_state: String,
    pub sub_state: String,
    pub unit_file_state: Option<String>,
    pub main_pid: Option<u32>,
    pub n_restarts: u32,
    pub active_enter_monotonic_us: Option<u64>,
    pub control_group: Option<String>,
    pub exec_main_status: Option<i32>,
    pub exec_main_code: Option<i32>,
    pub result: Option<String>,
    pub limit_no_file: Option<u64>,
}

impl UnitStatus {
    pub fn state(&self) -> ServiceState {
        map_state(&self.active_state, &self.sub_state)
    }

    pub fn uptime_secs(&self) -> u64 {
        let Some(entered) = self.active_enter_monotonic_us else {
            return 0;
        };
        if entered == 0 || self.state() != ServiceState::Online {
            return 0;
        }
        let Some(system_uptime_us) = system_uptime_us() else {
            return 0;
        };
        system_uptime_us.saturating_sub(entered) / 1_000_000
    }
}

#[cfg(target_os = "linux")]
fn system_uptime_us() -> Option<u64> {
    let contents = std::fs::read_to_string("/proc/uptime").ok()?;
    let seconds: f64 = contents.split_whitespace().next()?.parse().ok()?;
    Some((seconds * 1_000_000.0).round() as u64)
}

#[cfg(not(target_os = "linux"))]
fn system_uptime_us() -> Option<u64> {
    None
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ServiceState {
    Online,
    Restarting,
    Errored,
    Stopped,
    Stopping,
    Unknown,
}

impl ServiceState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Restarting => "restarting",
            Self::Errored => "errored",
            Self::Stopped => "stopped",
            Self::Stopping => "stopping",
            Self::Unknown => "unknown",
        }
    }
}

pub fn map_state(active_state: &str, sub_state: &str) -> ServiceState {
    match (active_state, sub_state) {
        ("active", "running") => ServiceState::Online,
        ("active", "auto-restart") => ServiceState::Restarting,
        ("activating", _) => ServiceState::Restarting,
        ("reloading", _) => ServiceState::Online,
        ("failed", _) => ServiceState::Errored,
        ("inactive", _) => ServiceState::Stopped,
        ("deactivating", _) => ServiceState::Stopping,
        _ => ServiceState::Unknown,
    }
}

pub trait SystemdBackend: Send + Sync {
    fn status<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<UnitStatus>>;
    fn start<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>>;
    fn stop<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>>;
    fn restart<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>>;
    fn reset_failed<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>>;
    fn reload<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>>;
    fn enable<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>>;
    fn disable<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>>;
    fn daemon_reload<'a>(&'a self) -> BoxFuture<'a, Result<()>>;
    fn environment<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Vec<(String, String)>>>;
}

pub async fn create_backend(
    choice: BackendChoice,
    systemctl: &str,
) -> Result<Box<dyn SystemdBackend>> {
    match choice {
        BackendChoice::Shell => Ok(Box::new(shell::ShellBackend::new(systemctl))),
        BackendChoice::Dbus => {
            #[cfg(target_os = "linux")]
            {
                Ok(Box::new(dbus::DbusBackend::new().await?))
            }
            #[cfg(not(target_os = "linux"))]
            {
                bail!("the D-Bus backend is only available on Linux")
            }
        }
        BackendChoice::Auto => {
            #[cfg(target_os = "linux")]
            {
                if let Ok(Ok(backend)) =
                    tokio::time::timeout(Duration::from_secs(2), dbus::DbusBackend::new()).await
                {
                    return Ok(Box::new(backend));
                }
            }
            Ok(Box::new(shell::ShellBackend::new(systemctl)))
        }
    }
}

/// Wait until a unit is online, or report the terminal state.
pub async fn wait_until_online(
    backend: &dyn SystemdBackend,
    name: &str,
    timeout: Duration,
) -> Result<UnitStatus> {
    wait_until_online_checked(backend, name, timeout, 0).await
}

/// Wait until a unit is online without accepting an automatic restart.
pub async fn wait_until_online_checked(
    backend: &dyn SystemdBackend,
    name: &str,
    timeout: Duration,
    baseline_restarts: u32,
) -> Result<UnitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        let status = backend.status(name).await?;
        if status.n_restarts > baseline_restarts {
            bail!(
                "unit {} restarted unexpectedly while starting (NRestarts increased from {} to {})",
                status.unit,
                baseline_restarts,
                status.n_restarts
            );
        }
        match status.state() {
            ServiceState::Online => return Ok(status),
            ServiceState::Errored => {
                bail!(
                    "unit {} entered failed state{}",
                    status.unit,
                    status
                        .exec_main_status
                        .map(|code| format!(" (exit status {code})"))
                        .unwrap_or_default()
                );
            }
            _ => {}
        }
        if Instant::now() >= deadline {
            bail!(
                "timed out after {}s waiting for {} to become active (state: {}/{})",
                timeout.as_secs(),
                status.unit,
                status.active_state,
                status.sub_state
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Require a service to stay online with the same PID and no new restarts.
///
/// `baseline_restarts` must be the raw NRestarts value right after the systemd
/// start/restart job (0 after a fresh start), not a value sampled after the
/// unit came online.
pub async fn wait_stable(
    backend: &dyn SystemdBackend,
    name: &str,
    baseline: &UnitStatus,
    baseline_restarts: u32,
    window: Duration,
) -> Result<UnitStatus> {
    let deadline = Instant::now() + window;
    loop {
        let status = backend.status(name).await?;
        if status.n_restarts > baseline_restarts {
            bail!(
                "unit {} restarted during the {}s stability window (NRestarts increased from {} to {})",
                status.unit,
                window.as_secs(),
                baseline_restarts,
                status.n_restarts
            );
        }
        if status.state() != ServiceState::Online {
            bail!(
                "unit {} left the online state during the {}s stability window (now {}/{})",
                status.unit,
                window.as_secs(),
                status.active_state,
                status.sub_state
            );
        }
        if status.main_pid != baseline.main_pid {
            bail!(
                "unit {} changed PID during the {}s stability window ({} -> {})",
                status.unit,
                window.as_secs(),
                baseline
                    .main_pid
                    .map(|pid| pid.to_string())
                    .unwrap_or_else(|| "-".to_string()),
                status
                    .main_pid
                    .map(|pid| pid.to_string())
                    .unwrap_or_else(|| "-".to_string())
            );
        }
        if status.active_enter_monotonic_us != baseline.active_enter_monotonic_us
            && baseline.active_enter_monotonic_us.is_some()
        {
            bail!(
                "unit {} restarted during the {}s stability window",
                status.unit,
                window.as_secs()
            );
        }
        if Instant::now() >= deadline {
            return Ok(status);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

pub async fn wait_until_stopped(
    backend: &dyn SystemdBackend,
    name: &str,
    timeout: Duration,
) -> Result<UnitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        let status = backend.status(name).await?;
        if matches!(
            status.state(),
            ServiceState::Stopped | ServiceState::Errored
        ) {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            bail!(
                "timed out after {}s waiting for {} to stop (state: {}/{})",
                timeout.as_secs(),
                status.unit,
                status.active_state,
                status.sub_state
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_systemd_states_to_pm2_states() {
        assert_eq!(map_state("active", "running"), ServiceState::Online);
        assert_eq!(map_state("activating", "start"), ServiceState::Restarting);
        assert_eq!(
            map_state("active", "auto-restart"),
            ServiceState::Restarting
        );
        assert_eq!(map_state("failed", "failed"), ServiceState::Errored);
        assert_eq!(map_state("inactive", "dead"), ServiceState::Stopped);
        assert_eq!(map_state("deactivating", "stop"), ServiceState::Stopping);
        assert_eq!(map_state("weird", "state"), ServiceState::Unknown);
    }

    #[test]
    fn unit_names_are_prefixed() {
        assert_eq!(unit_name("myapp"), "rustpm-myapp.service");
    }
}
