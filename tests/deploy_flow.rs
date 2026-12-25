use anyhow::Result;
use rustpm::config::{DeployConfig, HealthConfig, HealthKind, LimitsConfig, ServiceConfig};
use rustpm::deploy::{self, DeployOptions};
use rustpm::error::ExitError;
use rustpm::health::{BoxFuture, HealthProbe, HealthResult};
use rustpm::systemd::{BoxFuture as SystemdFuture, SystemdBackend, UnitStatus};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone)]
struct MockBackend {
    state: Arc<Mutex<MockState>>,
}

struct MockState {
    pid: u32,
    restarts: u32,
    raw_restarts: u32,
    crash_on_next_start: bool,
    active: bool,
}

impl MockBackend {
    fn new(pid: u32) -> Self {
        Self {
            state: Arc::new(Mutex::new(MockState {
                pid,
                restarts: 0,
                raw_restarts: 0,
                crash_on_next_start: false,
                active: true,
            })),
        }
    }

    fn restarts(&self) -> u32 {
        self.state.lock().unwrap().restarts
    }

    fn crash_once_on_next_start(&self) {
        self.state.lock().unwrap().crash_on_next_start = true;
    }

    fn trigger_auto_restart(state: &mut MockState) {
        if state.crash_on_next_start {
            state.crash_on_next_start = false;
            state.raw_restarts = 1;
        } else {
            state.raw_restarts = 0;
        }
    }
}

impl SystemdBackend for MockBackend {
    fn status<'a>(&'a self, name: &'a str) -> SystemdFuture<'a, Result<UnitStatus>> {
        Box::pin(async move {
            let state = self.state.lock().unwrap();
            Ok(UnitStatus {
                name: name.to_string(),
                unit: format!("rustpm-{name}.service"),
                load_state: "loaded".to_string(),
                active_state: if state.active { "active" } else { "inactive" }.to_string(),
                sub_state: if state.active { "running" } else { "dead" }.to_string(),
                main_pid: state.active.then_some(state.pid),
                n_restarts: state.raw_restarts,
                ..UnitStatus::default()
            })
        })
    }

    fn start<'a>(&'a self, _name: &'a str) -> SystemdFuture<'a, Result<()>> {
        Box::pin(async move {
            let mut state = self.state.lock().unwrap();
            Self::trigger_auto_restart(&mut state);
            state.active = true;
            Ok(())
        })
    }

    fn stop<'a>(&'a self, _name: &'a str) -> SystemdFuture<'a, Result<()>> {
        Box::pin(async move {
            self.state.lock().unwrap().active = false;
            Ok(())
        })
    }

    fn restart<'a>(&'a self, _name: &'a str) -> SystemdFuture<'a, Result<()>> {
        Box::pin(async move {
            let mut state = self.state.lock().unwrap();
            state.restarts += 1;
            state.pid += 1;
            Self::trigger_auto_restart(&mut state);
            state.active = true;
            Ok(())
        })
    }

    fn reload<'a>(&'a self, _name: &'a str) -> SystemdFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn reset_failed<'a>(&'a self, _name: &'a str) -> SystemdFuture<'a, Result<()>> {
        Box::pin(async move {
            let mut state = self.state.lock().unwrap();
            state.raw_restarts = 0;
            Ok(())
        })
    }

    fn enable<'a>(&'a self, _name: &'a str) -> SystemdFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn disable<'a>(&'a self, _name: &'a str) -> SystemdFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn daemon_reload<'a>(&'a self) -> SystemdFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn environment<'a>(
        &'a self,
        _name: &'a str,
    ) -> SystemdFuture<'a, Result<Vec<(String, String)>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

#[derive(Clone)]
struct Probe {
    fail_until_rollback: Option<MockBackend>,
}

impl Probe {
    fn healthy() -> Self {
        Self {
            fail_until_rollback: None,
        }
    }

    fn unhealthy(backend: &MockBackend) -> Self {
        Self {
            fail_until_rollback: Some(backend.clone()),
        }
    }
}

impl HealthProbe for Probe {
    fn check<'a>(&'a self, _config: &'a HealthConfig, _port: u16) -> BoxFuture<'a, HealthResult> {
        Box::pin(async move {
            if self
                .fail_until_rollback
                .as_ref()
                .is_some_and(|backend| backend.restarts() < 2)
            {
                HealthResult {
                    ok: false,
                    status: Some(503),
                    latency_ms: 3,
                    error: None,
                    note: None,
                }
            } else {
                HealthResult {
                    ok: true,
                    status: Some(200),
                    latency_ms: 4,
                    error: None,
                    note: None,
                }
            }
        })
    }
}

fn temp_root(tag: &str) -> PathBuf {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "rustpm-integration-{tag}-{}-{unique}",
        std::process::id()
    ));
    fs::create_dir_all(&path).unwrap();
    path
}

fn config(root: &Path) -> ServiceConfig {
    let install = root.join("opt/myapp");
    fs::create_dir_all(&install).unwrap();
    ServiceConfig {
        name: "myapp".to_string(),
        bin: install.join("myapp"),
        cwd: None,
        args: Vec::new(),
        install_dir: install,
        env_file: None,
        user: None,
        port: Some(3999),
        health: HealthConfig {
            timeout_secs: 1,
            interval_ms: 10,
            ..HealthConfig::default()
        },
        limits: LimitsConfig::default(),
        deploy: DeployConfig::default(),
    }
}

fn write_executable(path: &Path, contents: &[u8]) {
    fs::write(path, contents).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[tokio::test]
async fn deploy_replaces_binary_and_reports_pid_change() {
    let root = temp_root("success");
    let config = config(&root);
    write_executable(&config.bin, b"old");
    let source = root.join("new-build");
    write_executable(&source, b"new");
    let backend = MockBackend::new(100);

    let report = deploy::deploy(
        &backend,
        &Probe::healthy(),
        &config,
        &DeployOptions {
            source_bin: source,
            verify: false,
            health_timeout: Some(1),
            stability_window: Some(std::time::Duration::from_millis(20)),
        },
    )
    .await
    .unwrap();

    assert_eq!(fs::read(&config.bin).unwrap(), b"new");
    assert_eq!(
        fs::read(config.install_dir().join("myapp.prev")).unwrap(),
        b"old"
    );
    assert_eq!(report.old_pid, Some(100));
    assert_eq!(report.new_pid, Some(101));
    assert_eq!(backend.restarts(), 1);
    assert!(report.health.ok);
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn failed_health_check_restores_previous_binary_and_exits_3() {
    let root = temp_root("rollback");
    let config = config(&root);
    write_executable(&config.bin, b"old");
    let source = root.join("bad-build");
    write_executable(&source, b"new");
    let backend = MockBackend::new(200);

    let error = deploy::deploy(
        &backend,
        &Probe::unhealthy(&backend),
        &config,
        &DeployOptions {
            source_bin: source,
            verify: false,
            health_timeout: Some(1),
            stability_window: Some(std::time::Duration::from_millis(20)),
        },
    )
    .await
    .unwrap_err();

    assert_eq!(
        error.downcast_ref::<ExitError>().map(|error| error.code),
        Some(3)
    );
    assert_eq!(fs::read(&config.bin).unwrap(), b"old");
    assert_eq!(backend.restarts(), 2);
    assert!(error.to_string().contains("rolled back to"));
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn rollback_restores_previous_binary() {
    let root = temp_root("manual");
    let config = config(&root);
    write_executable(&config.bin, b"new");
    write_executable(&config.install_dir().join("myapp.prev"), b"old");
    let backend = MockBackend::new(300);

    let report = deploy::rollback_with_options(
        &backend,
        &Probe::healthy(),
        &config,
        true,
        Some(Duration::from_millis(20)),
    )
    .await
    .unwrap();

    assert_eq!(fs::read(&config.bin).unwrap(), b"old");
    assert_eq!(report.old_pid, Some(300));
    assert_eq!(report.new_pid, Some(301));
    assert!(report.health.ok);
    fs::remove_dir_all(&root).unwrap();
}

#[derive(Clone)]
struct CountingProbe {
    calls: Arc<AtomicUsize>,
}

impl HealthProbe for CountingProbe {
    fn check<'a>(&'a self, _config: &'a HealthConfig, _port: u16) -> BoxFuture<'a, HealthResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            HealthResult {
                ok: true,
                status: Some(200),
                latency_ms: 1,
                error: None,
                note: None,
            }
        })
    }
}

#[tokio::test]
async fn no_port_deploy_and_rollback_never_probe_and_use_stability_check() {
    let root = temp_root("no-port");
    let mut config = config(&root);
    config.port = None;
    write_executable(&config.bin, b"old");
    let source = root.join("new-build");
    write_executable(&source, b"new");
    let backend = MockBackend::new(400);
    let calls = Arc::new(AtomicUsize::new(0));
    let probe = CountingProbe {
        calls: calls.clone(),
    };
    let options = DeployOptions {
        source_bin: source,
        verify: false,
        health_timeout: Some(1),
        stability_window: Some(Duration::from_millis(20)),
    };

    let report = deploy::deploy(&backend, &probe, &config, &options)
        .await
        .unwrap();
    assert!(report.health.ok);
    assert!(report.health.describe().contains("stable for"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    write_executable(&config.install_dir().join("myapp.prev"), b"old");
    let report = deploy::rollback_with_options(
        &backend,
        &probe,
        &config,
        true,
        Some(Duration::from_millis(20)),
    )
    .await
    .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(report.health.describe().contains("stable for"));
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn health_type_none_uses_stability_without_probing_even_with_a_port() {
    let root = temp_root("none-type");
    let mut config = config(&root);
    config.health.kind = Some(HealthKind::None);
    write_executable(&config.bin, b"old");
    let source = root.join("new-build");
    write_executable(&source, b"new");
    let backend = MockBackend::new(500);
    let calls = Arc::new(AtomicUsize::new(0));
    let probe = CountingProbe {
        calls: calls.clone(),
    };
    let options = DeployOptions {
        source_bin: source,
        verify: false,
        health_timeout: Some(1),
        stability_window: Some(Duration::from_millis(20)),
    };

    let report = deploy::deploy(&backend, &probe, &config, &options)
        .await
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(report.health.describe().contains("stable for"));

    write_executable(&config.install_dir().join("myapp.prev"), b"old");
    deploy::rollback_with_options(
        &backend,
        &probe,
        &config,
        true,
        Some(Duration::from_millis(20)),
    )
    .await
    .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn a_single_immediate_auto_restart_fails_deploy_and_rolls_back() {
    let root = temp_root("crash-once");
    let mut config = config(&root);
    config.port = None;
    write_executable(&config.bin, b"old");
    let source = root.join("new-build");
    write_executable(&source, b"new");
    let backend = MockBackend::new(600);
    backend.crash_once_on_next_start();

    let error = deploy::deploy(
        &backend,
        &Probe::healthy(),
        &config,
        &DeployOptions {
            source_bin: source,
            verify: false,
            health_timeout: Some(1),
            stability_window: Some(Duration::from_millis(20)),
        },
    )
    .await
    .unwrap_err();

    assert!(error.to_string().contains("rolled back to"), "{error:#}");
    assert_eq!(fs::read(&config.bin).unwrap(), b"old");
    assert_eq!(backend.restarts(), 2);
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn start_and_restart_verify_fail_on_an_immediate_auto_restart() {
    let root = temp_root("crash-once-start");
    let mut config = config(&root);
    config.port = None;
    let backend = MockBackend::new(700);
    backend.crash_once_on_next_start();

    let error = deploy::start_and_verify(
        &backend,
        &Probe::healthy(),
        &config,
        Some(Duration::from_millis(20)),
    )
    .await
    .unwrap_err();
    assert!(
        error.to_string().contains("restarted unexpectedly"),
        "{error:#}"
    );

    let backend = MockBackend::new(800);
    backend.crash_once_on_next_start();
    let error = deploy::restart_and_verify(
        &backend,
        &Probe::healthy(),
        &config,
        Some(Duration::from_millis(20)),
    )
    .await
    .unwrap_err();
    assert!(
        error.to_string().contains("restarted unexpectedly"),
        "{error:#}"
    );
    fs::remove_dir_all(&root).unwrap();
}

struct FlakyProbe {
    calls: Arc<AtomicUsize>,
    failures: usize,
}

impl HealthProbe for FlakyProbe {
    fn check<'a>(&'a self, _config: &'a HealthConfig, _port: u16) -> BoxFuture<'a, HealthResult> {
        Box::pin(async move {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            if call < self.failures {
                HealthResult {
                    ok: false,
                    status: Some(503),
                    latency_ms: 1,
                    error: None,
                    note: None,
                }
            } else {
                HealthResult {
                    ok: true,
                    status: Some(200),
                    latency_ms: 1,
                    error: None,
                    note: None,
                }
            }
        })
    }
}

#[tokio::test]
async fn verify_started_retries_probe_until_health_timeout_then_stabilizes() {
    let root = temp_root("verify-probe-retry");
    let config = config(&root);
    let backend = MockBackend::new(900);
    let probe = FlakyProbe {
        calls: Arc::new(AtomicUsize::new(0)),
        failures: 2,
    };
    let (health, pid) =
        deploy::restart_and_verify(&backend, &probe, &config, Some(Duration::from_millis(20)))
            .await
            .unwrap();
    assert!(health.ok);
    assert_eq!(health.status, Some(200));
    assert_eq!(pid, Some(901));
    assert_eq!(probe.calls.load(Ordering::SeqCst), 3);
    fs::remove_dir_all(&root).unwrap();
}
