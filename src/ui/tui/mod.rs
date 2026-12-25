mod app;

pub use app::App;

use anyhow::{Context, Result};
use crossterm::cursor::Show;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use std::io::{self, Stdout};
use std::time::{Duration, Instant};

use crate::analysis::{Runner, ServiceContext};
use crate::config::{Paths, ServiceConfig};
use crate::health::{HealthProbe, HealthResult, HttpHealthProbe};
use crate::logs::{unit_names, Journal, JournalOptions};
use crate::metrics::cgroup::{self, CpuTracker};
use crate::metrics::MetricStore;
use crate::systemd::{wait_until_stopped, BoxFuture, ServiceState, SystemdBackend};

pub async fn run(
    paths: &Paths,
    backend: &dyn SystemdBackend,
    configs: Vec<ServiceConfig>,
    store: MetricStore,
) -> Result<()> {
    let _guard = TerminalGuard;
    let mut terminal = setup_terminal()?;
    let probe = HttpHealthProbe::new()?;
    run_inner(&mut terminal, paths, backend, configs, store, &probe).await
}

async fn run_inner(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    paths: &Paths,
    backend: &dyn SystemdBackend,
    configs: Vec<ServiceConfig>,
    store: MetricStore,
    probe: &HttpHealthProbe,
) -> Result<()> {
    let mut app = App::new(configs, store);
    let journal = Journal::new();
    let mut tracker = CpuTracker::default();
    let mut health_task: Option<tokio::task::JoinHandle<(usize, HealthResult)>> = None;
    let mut control: Option<BoxFuture<'_, String>> = None;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || {
        while !tx.is_closed() {
            match event::poll(Duration::from_millis(100)) {
                Ok(true) => match event::read() {
                    Ok(event) => {
                        if tx.send(event).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                },
                Ok(false) => {}
                Err(_) => break,
            }
        }
    });

    let mut interval = tokio::time::interval(Duration::from_secs(1));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    terminal.draw(|frame| app.draw(frame))?;
    let quit = exit_signal();
    tokio::pin!(quit);

    loop {
        tokio::select! {
            maybe_event = rx.recv() => {
                let Some(Event::Key(key)) = maybe_event else {
                    if maybe_event.is_none() {
                        break;
                    }
                    continue;
                };
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                    break;
                }
                match app.handle_key(key) {
                    app::UiAction::None => {}
                    app::UiAction::Quit => break,
                    action @ (app::UiAction::Restart(index) | app::UiAction::Toggle(index)) => {
                        if control.is_some() {
                            app.message("another service action is still running");
                        } else if let Some(service) = app.services.get(index) {
                            let config = service.config.clone();
                            let stop = matches!(service.status.state(), ServiceState::Online | ServiceState::Restarting);
                            control = Some(Box::pin(async move {
                                let result = control_service(backend, probe, &config, action, stop).await;
                                match result {
                                    Ok(message) => format!("{}: {message}", config.name),
                                    Err(err) => format!("{}: {err:#}", config.name),
                                }
                            }));
                        }
                    }
                }
            }
            message = async {
                match control.as_mut() {
                    Some(control) => control.await,
                    None => std::future::pending().await,
                }
            } => {
                control = None;
                app.message(message);
            }
            _ = interval.tick() => {
                if health_task.as_ref().is_some_and(|task| task.is_finished()) {
                    if let Ok((index, health)) = health_task.take().expect("finished task").await {
                        app.set_health(index, health);
                    }
                }
                refresh(&mut app, paths, backend, &journal, &mut tracker).await;
                if health_task.is_none() && app.tick.is_multiple_of(5) {
                    let port = app
                        .selected_service()
                        .and_then(|service| {
                            service
                                .config
                                .health_check_enabled()
                                .then_some(service.config.port)
                                .flatten()
                        });
                    if let (Some(service), Some(port)) = (
                        app.selected_service()
                            .filter(|service| service.status.main_pid.is_some()),
                        port,
                    ) {
                        let index = app.selected;
                        let probe = probe.clone();
                        let mut config = service.config.clone();
                        config.health.timeout_secs = config.health.timeout_secs.min(2);
                        health_task = Some(tokio::spawn(async move {
                            (index, probe.check(&config.health, port).await)
                        }));
                    }
                }
            }
            _ = &mut quit => break,
        }
        terminal.draw(|frame| app.draw(frame))?;
    }
    Ok(())
}

async fn control_service(
    backend: &dyn SystemdBackend,
    probe: &HttpHealthProbe,
    config: &ServiceConfig,
    action: app::UiAction,
    stop: bool,
) -> Result<&'static str> {
    if matches!(action, app::UiAction::Restart(_)) {
        crate::deploy::restart_and_verify(backend, probe, config, None).await?;
        return Ok("restarted");
    }
    if stop {
        backend.stop(&config.name).await?;
        wait_until_stopped(backend, &config.name, Duration::from_secs(35)).await?;
        return Ok("stopped");
    }
    crate::deploy::start_and_verify(backend, probe, config, None).await?;
    Ok("started")
}

async fn refresh(
    app: &mut App,
    paths: &Paths,
    backend: &dyn SystemdBackend,
    journal: &Journal,
    tracker: &mut CpuTracker,
) {
    if app.services.is_empty() {
        return;
    }

    for index in 0..app.services.len() {
        let name = app.services[index].config.name.clone();
        let now = Instant::now();
        match backend.status(&name).await {
            Ok(status) => {
                let sample = cgroup::read_sample(&status);
                let cpu = sample
                    .as_ref()
                    .and_then(|sample| tracker.observe(&name, sample, now));
                let restarts = crate::restarts::RestartStore::new(&paths.state_dir)
                    .observe(&name, status.n_restarts);
                app.apply_status(index, status, restarts, sample.as_ref(), cpu);
            }
            Err(err) => app.message(format!("{name}: {err:#}")),
        }
    }

    let index = app.selected;
    if let Some(service) = app.services.get(index) {
        let name = service.config.name.clone();
        let options = JournalOptions {
            lines: 200,
            since: None,
            err_only: false,
            follow: false,
        };
        match journal.fetch(&unit_names(&[name]), &options).await {
            Ok(logs) => app.set_logs(index, logs),
            Err(err) => app.message(format!("logs: {err:#}")),
        }
    }

    if app.tick.is_multiple_of(10) {
        if let Some(service) = app.services.get_mut(index) {
            let config = &service.config;
            let mut samples = app
                .store
                .load_samples(&config.name, Duration::from_secs(1800));
            samples.extend(service.samples.iter().cloned());
            let mut health_samples = app
                .store
                .load_health(&config.name, Duration::from_secs(900));
            health_samples.extend(service.health_samples.iter().cloned());
            let unit_path = paths.unit_file(&config.name);
            let logs = journal
                .fetch(
                    &[crate::systemd::unit_name(&config.name)],
                    &JournalOptions {
                        since: Some("15m".into()),
                        lines: 10_000,
                        follow: false,
                        err_only: false,
                    },
                )
                .await
                .unwrap_or_else(|_| service.logs.clone());
            let ctx = ServiceContext {
                config: config.clone(),
                status: service.status.clone(),
                cgroup: service.cgroup.clone(),
                samples,
                health_samples,
                health: service.health.clone(),
                logs,
                fd_count: service.status.main_pid.and_then(cgroup::fd_count),
                limit_no_file: service.status.limit_no_file,
                unit_contents: std::fs::read_to_string(&unit_path).ok(),
                unit_path,
                disk_used_percent: crate::commands::service_disk_usage(config),
            };
            service.findings = Runner::default()
                .run(&ctx)
                .into_iter()
                .flat_map(|(_, findings)| findings)
                .collect();
        }
    }
    app.tick += 1;
}

fn setup_terminal() -> Result<Terminal<CrosstermBackend<Stdout>>> {
    enable_raw_mode().context("failed to enable raw mode")?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen).context("failed to enter alternate screen")?;
    let backend = CrosstermBackend::new(stdout);
    let terminal = Terminal::new(backend).context("failed to create terminal")?;
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        previous_hook(info);
    }));
    Ok(terminal)
}

fn restore_terminal() {
    let _ = disable_raw_mode();
    let mut stdout = io::stdout();
    let _ = execute!(stdout, LeaveAlternateScreen, Show);
}

async fn exit_signal() {
    #[cfg(unix)]
    if let Ok(mut terminate) =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! {
            _ = terminate.recv() => {},
            _ = tokio::signal::ctrl_c() => {},
        }
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}

struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}
