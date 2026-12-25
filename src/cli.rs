use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

const EXAMPLES: &str = "\
Examples:
  sudo rustpm init --name myapp --bin /opt/myapp/myapp --port 3000 --env-file /opt/myapp/.env
  rustpm list
  rustpm logs myapp --err --since 1h
  rustpm restart myapp
  rustpm deploy myapp --bin ./target/release/myapp
  rustpm monit
  rustpm check update
  sudo rustpm update latest
  rustpm save
  sudo rustpm doctor";

#[derive(Debug, Parser)]
#[command(
    name = "rustpm",
    version,
    about = "PM2-style process manager for Rust services on systemd",
    long_about = "rustpm manages systemd units named rustpm-<service>. It adds a PM2-style \
                  status table, log tailing, safe deploys with health checks, a live TUI, \
                  and operational analysis. systemd remains the actual supervisor.",
    after_help = EXAMPLES,
    display_order = 10
)]
pub struct Cli {
    /// Backend used to talk to systemd.
    #[arg(long, global = true, value_enum, default_value_t = BackendChoice::Auto)]
    pub backend: BackendChoice,

    /// Enable machine-readable output where supported.
    #[arg(long, global = true)]
    pub json: bool,

    /// Disable colored output.
    #[arg(long, global = true)]
    pub no_color: bool,

    /// Directory containing rustpm metadata (default: /etc/rustpm).
    #[arg(long, global = true, hide = true, env = "RUSTPM_CONFIG_DIR")]
    pub config_dir: Option<PathBuf>,

    /// Directory containing systemd unit files (default: /etc/systemd/system).
    #[arg(long, global = true, hide = true, env = "RUSTPM_UNIT_DIR")]
    pub unit_dir: Option<PathBuf>,

    /// Directory for persisted metrics (default: /var/lib/rustpm).
    #[arg(long, global = true, hide = true, env = "RUSTPM_STATE_DIR")]
    pub state_dir: Option<PathBuf>,

    /// systemctl executable to use with the shell backend.
    #[arg(
        long,
        global = true,
        hide = true,
        env = "RUSTPM_SYSTEMCTL",
        default_value = "systemctl"
    )]
    pub systemctl: String,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, ValueEnum)]
pub enum BackendChoice {
    #[default]
    Auto,
    Dbus,
    Shell,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Create and optionally start a managed service.
    Init(InitArgs),

    /// Show managed services in a PM2-style table.
    #[command(alias = "ls", alias = "status")]
    List(ListArgs),

    /// Start an existing service, or register and start a binary with --name.
    Start(StartArgs),

    /// Print the main PID of a service.
    Pid(NameArgs),

    /// Send a signal to the main process of a service.
    Signal(SignalArgs),

    /// Stop one service, an id, or all services.
    Stop(TargetArgs),

    /// Restart one service, an id, or all services.
    Restart(TargetArgs),

    /// Reload one service, an id, or all services.
    Reload(TargetArgs),

    /// Enable a service at boot.
    Enable(NameArgs),

    /// Disable a service at boot.
    Disable(NameArgs),

    /// Enable running services at boot and disable stopped ones.
    Save,

    /// Stop, disable, and remove a service and its metadata.
    Delete(DeleteArgs),

    /// Follow or print service logs from journald.
    Logs(LogsArgs),

    /// Open the live terminal dashboard.
    Monit,

    /// Safely deploy a new binary with health checks and rollback.
    Deploy(DeployArgs),

    /// Restore the previous binary for a service.
    Rollback(RollbackArgs),

    /// Run operational checks across managed services.
    Doctor,

    /// Show full details for a service.
    Info(InfoArgs),

    /// Print shell completions.
    Completions(CompletionsArgs),

    /// Check whether a newer GitHub release is available (read-only; no root needed).
    Check(CheckArgs),

    /// Update the rustpm binary from a GitHub release.
    ///
    /// Accepts a version such as 0.1.4 or v0.1.4, or "latest". The binary for
    /// the current architecture is downloaded, verified against the published
    /// .sha256 checksum, checked with --version, atomically replaced, and the
    /// previous binary is kept as <binary>.previous. npm-managed installs are
    /// never overwritten; the equivalent npm install command is printed
    /// instead. rustpm-agent.service is restarted when installed; managed
    /// services are never restarted. Run with sudo when the current binary is
    /// not writable by your user.
    Update(UpdateArgs),

    /// Run the background metrics agent (used by rustpm-agent.service).
    Daemon(DaemonArgs),
}

#[derive(Debug, Default, Args)]
pub struct InitArgs {
    /// Service name (lowercase letters, digits, '-' and '_'). Prompted if omitted.
    #[arg(long)]
    pub name: Option<String>,

    /// Absolute path to the service binary. Prompted if omitted.
    #[arg(long)]
    pub bin: Option<PathBuf>,

    /// TCP port exposed by the service (used for health checks).
    #[arg(long, value_parser = clap::value_parser!(u16).range(1..))]
    pub port: Option<u16>,

    /// Environment file loaded by systemd.
    #[arg(long)]
    pub env_file: Option<PathBuf>,

    /// Unix user that runs the service.
    #[arg(long)]
    pub user: Option<String>,

    /// Absolute working directory (defaults to the install directory).
    #[arg(long)]
    pub cwd: Option<PathBuf>,

    /// Argument passed literally to the service binary; repeat for each argument.
    #[arg(long = "arg", allow_hyphen_values = true)]
    pub args: Vec<String>,

    /// Directory where deploy/rollback place the binary (default: binary parent).
    #[arg(long)]
    pub install_dir: Option<PathBuf>,

    /// Health check type: http, tcp, or none.
    #[arg(long, value_enum)]
    pub health_type: Option<crate::config::HealthKind>,

    /// HTTP health path.
    #[arg(long)]
    pub health_path: Option<String>,

    /// Do not add systemd hardening directives.
    #[arg(long)]
    pub no_hardening: bool,

    /// Overwrite existing metadata and unit files.
    #[arg(long)]
    pub force: bool,

    /// Start the service after installing it.
    #[arg(long)]
    pub start: bool,

    /// Optional systemd MemoryMax value, e.g. 512M.
    #[arg(long)]
    pub memory_max: Option<String>,

    /// Optional systemd CPUQuota value, e.g. 100%.
    #[arg(long)]
    pub cpu_quota: Option<String>,

    /// Do not automatically re-exec through sudo when not root.
    #[arg(long)]
    pub no_sudo: bool,
}

#[derive(Debug, Args)]
pub struct ListArgs {
    /// Skip the 500 ms CPU sampling window (fast startup).
    #[arg(long)]
    pub no_cpu: bool,

    /// Include configured port and user, systemd boot state, and cached health.
    #[arg(long)]
    pub wide: bool,
}

#[derive(Debug, Args)]
pub struct StartArgs {
    /// Service name, numeric ID, "all", or a binary path when using --name.
    pub target: String,

    /// Register the binary under this service name before starting it.
    #[arg(long)]
    pub name: Option<String>,

    /// Port exposed by the service (used for health checks).
    #[arg(long, requires = "name", value_parser = clap::value_parser!(u16).range(1..))]
    pub port: Option<u16>,

    /// Health check type for the new service: http, tcp, or none.
    #[arg(long, requires = "name", value_enum)]
    pub health_type: Option<crate::config::HealthKind>,

    /// HTTP readiness path for the new service.
    #[arg(long, requires = "name")]
    pub health_path: Option<String>,

    /// Unix user that runs the new service.
    #[arg(long, requires = "name")]
    pub user: Option<String>,

    /// Absolute path to a systemd environment file for the new service.
    #[arg(long, requires = "name")]
    pub env_file: Option<PathBuf>,

    /// Absolute working directory of the new service.
    #[arg(long, requires = "name")]
    pub cwd: Option<PathBuf>,

    /// Argument passed literally to the service binary; repeat for each argument.
    #[arg(long = "arg", requires = "name", allow_hyphen_values = true)]
    pub args: Vec<String>,
}

#[derive(Debug, Args)]
pub struct SignalArgs {
    /// Service name or numeric ID.
    pub name: String,

    /// Linux signal name (for example SIGUSR1) or number.
    pub signal: String,
}

#[derive(Debug, Args)]
pub struct TargetArgs {
    /// Service name, numeric id from `rustpm list`, or "all".
    pub target: String,
}

#[derive(Debug, Args)]
pub struct NameArgs {
    /// Service name or numeric id from `rustpm list`.
    pub name: String,
}

#[derive(Debug, Args)]
pub struct DeleteArgs {
    /// Service name or numeric id from `rustpm list`.
    pub name: String,

    /// Skip the confirmation prompt.
    #[arg(long, short = 'y')]
    pub yes: bool,
}

#[derive(Debug, Args)]
pub struct LogsArgs {
    /// Service name, numeric id, or "all".
    pub name: String,

    /// Number of historical lines to fetch (default: 100).
    #[arg(long, short = 'n', default_value_t = 100)]
    pub lines: usize,

    /// journalctl --since value, e.g. "1h", "today", or "2026-01-01 00:00".
    #[arg(long)]
    pub since: Option<String>,

    /// Show only error and more severe messages.
    #[arg(long)]
    pub err: bool,

    /// Filter messages with a regular expression.
    #[arg(long)]
    pub grep: Option<String>,

    /// Print the selected lines and exit instead of following.
    #[arg(long)]
    pub no_follow: bool,
}

#[derive(Debug, Args)]
pub struct DeployArgs {
    /// Service name to deploy.
    pub name: String,

    /// Path to the newly built binary.
    #[arg(long)]
    pub bin: PathBuf,

    /// Run `<bin> --version` before installing.
    #[arg(long)]
    pub verify: bool,

    /// Override the configured health-check timeout in seconds.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    pub health_timeout: Option<u64>,
}

#[derive(Debug, Args)]
pub struct RollbackArgs {
    /// Service name to roll back.
    pub name: String,

    /// Skip the post-rollback health check.
    #[arg(long)]
    pub no_health: bool,
}

#[derive(Debug, Args)]
pub struct InfoArgs {
    /// Service name or numeric id.
    pub name: String,

    /// Show environment variable values instead of masking them.
    #[arg(long)]
    pub show_env: bool,
}

#[derive(Debug, Args)]
pub struct CompletionsArgs {
    /// Shell to generate completions for.
    #[arg(value_enum)]
    pub shell: Shell,
}

#[derive(Debug, Args)]
pub struct CheckArgs {
    #[command(subcommand)]
    pub command: CheckCommand,
}

#[derive(Clone, Copy, Debug, Subcommand)]
pub enum CheckCommand {
    /// Show installed version, latest GitHub release, and update availability.
    Update,
}

#[derive(Debug, Args)]
pub struct UpdateArgs {
    /// Release version (for example 0.1.4 or v0.1.4) or "latest".
    pub version: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum Shell {
    Bash,
    Zsh,
    Fish,
}

#[derive(Debug, Args)]
pub struct DaemonArgs {
    /// Sampling interval in seconds.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    pub interval: Option<u64>,

    /// Install, enable, and start rustpm-agent.service.
    #[arg(long)]
    pub install: bool,
}
