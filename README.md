# rustpm

**A PM2-style process manager for Rust services on Linux, powered by systemd.**

[![CI](https://github.com/talha-shah2031/rustpm/actions/workflows/release.yml/badge.svg)](https://github.com/talha-shah2031/rustpm/actions/workflows/release.yml)
[![Release](https://img.shields.io/github/v/release/talha-shah2031/rustpm)](https://github.com/talha-shah2031/rustpm/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](https://github.com/talha-shah2031/rustpm)
![Rust 1.95+](https://img.shields.io/badge/rust-1.95%2B-orange)

`rustpm` gives long-running Rust servers a compact, PM2-like workflow without a
custom supervisor. It generates hardened systemd units, shows status and resource
usage, tails journald logs, deploys new binaries with health checks and automatic
rollback, and renders everything in a live terminal dashboard.

systemd remains the actual supervisor. There is no Node.js runtime, no background
daemon to manage, and no second process tree to keep in sync.

![rustpm terminal dashboard](docs/monit.svg)

## Highlights

- **systemd-native** — creates `rustpm-<name>.service` units with hardening,
  resource limits, restart policy, and journald logging.
- **PM2-style status** — status, uptime, restart count, CPU, memory, and PID in one
  table, with JSON output for scripts.
- **Safe deploys** — atomic binary replacement, HTTP readiness checks, and automatic
  rollback to the previous binary on failure.
- **Live dashboard** — services, metrics, log tail, and analysis findings in a single
  terminal view (`rustpm monit`).
- **journald logs** — follow, filter with `--grep`, select by severity, and parse
  common Rust/tracing log levels.
- **Operational checks** — `rustpm doctor` detects crash loops, memory growth, error
  spikes, OOM kills, fd/disk pressure, and configuration drift.
- **Single static binary** — musl builds for `x86_64` and `aarch64`, Rustls only.

## Requirements

- Linux with systemd and journald
- `x86_64` or `aarch64`
- `sudo` for service management
- Rust 1.95 or newer (only when building from source)

Targets Ubuntu 24.04 and Amazon Linux 2023 on x86_64 and aarch64.

## Installation

### One-line installer

```sh
export RUSTPM_REPO=talha-shah2031/rustpm
curl -fsSL "https://github.com/$RUSTPM_REPO/releases/latest/download/install.sh" | sh
```

The installer picks the musl binary for your architecture, verifies it against the
release checksum, and installs `/usr/local/bin/rustpm`.

### Pin a version

```sh
export RUSTPM_REPO=talha-shah2031/rustpm
export RUSTPM_VERSION=v0.1.0
curl -fsSL "https://github.com/$RUSTPM_REPO/releases/latest/download/install.sh" | sh
```

### Build from source

```sh
git clone https://github.com/talha-shah2031/rustpm.git
cd rustpm
cargo build --locked --release
sudo install -m 755 target/release/rustpm /usr/local/bin/rustpm
```

## Quickstart

Assume the app is installed at `/opt/myapp/myapp`, listens on port 3000, and
returns HTTP 200 from `/health`.

```sh
# Register the service and start it
sudo rustpm init --name myapp --bin /opt/myapp/myapp --port 3000 \
  --env-file /opt/myapp/.env --user ec2-user --start

# Inspect it
rustpm list
rustpm logs myapp --since 1h --grep 'database|timeout'
rustpm monit

# Deploy a new build (health checked, with rollback)
sudo rustpm deploy myapp --bin ./target/release/myapp

# Restore the previous binary if needed
sudo rustpm rollback myapp
```

`init` enables boot startup even without `--start`. Omit `--env-file` if the app does
not need one, or run `sudo rustpm init` to enter the settings interactively.

`list`, `logs`, `info`, and `monit` can run without sudo. Reading journald usually
requires membership in the `systemd-journal` group and a fresh login.

## Commands

| Command | Aliases | Purpose |
| --- | --- | --- |
| `init` | | Create a service unit and metadata; optionally start it. |
| `list` | `ls`, `status` | Show services in a PM2-style status table. |
| `start` | | Start a service, an ID, or `all`. |
| `stop` | | Stop a service, an ID, or `all`. |
| `restart` | | Restart a service, an ID, or `all`. |
| `reload` | | Send SIGHUP to a service for a graceful reload. |
| `enable` | | Enable a service at boot. |
| `disable` | | Disable a service at boot. |
| `delete` | | Stop, disable, and remove a service and its metadata. |
| `logs` | | Print or follow journald logs. |
| `monit` | | Open the live terminal dashboard. |
| `deploy` | | Deploy a new binary with health checks and rollback. |
| `rollback` | | Restore the previous binary for a service. |
| `doctor` | | Run operational checks across managed services. |
| `info` | | Show detailed service information. |
| `completions` | | Print shell completions for bash, zsh, or fish. |
| `daemon` | | Run or install the background metrics agent. |

Most commands accept either a service name or the numeric ID shown by
`rustpm list`. `start`, `stop`, `restart`, `reload`, and `logs` also accept `all`.

`rustpm completions bash|zsh|fish` prints a completion script, for example
`source <(rustpm completions bash)`.

## Options

### Global options

| Option | Purpose |
| --- | --- |
| `--backend` | Select the systemd backend: `auto`, `dbus`, or `shell` (default: `auto`). |
| `--json` | Machine-readable output where supported. |
| `--no-color` | Disable colored output. |

Advanced environment overrides: `RUSTPM_CONFIG_DIR`, `RUSTPM_UNIT_DIR`,
`RUSTPM_STATE_DIR`, and `RUSTPM_SYSTEMCTL`.

### Command options

| Option | Command | Purpose |
| --- | --- | --- |
| `--name`, `--bin`, `--port`, `--user`, `--env-file` | `init` | Service settings; prompted when omitted. |
| `--health-path` | `init` | HTTP readiness path. |
| `--memory-max`, `--cpu-quota` | `init` | systemd resource limits, e.g. `512M`, `100%`. |
| `--no-hardening` | `init` | Omit systemd hardening directives. |
| `--install-dir` | `init` | Directory for deploy/rollback binaries. |
| `--force` | `init` | Overwrite existing metadata and unit files. |
| `--start` | `init` | Start the service after installing it. |
| `--no-sudo` | `init` | Do not re-exec through sudo when not root. |
| `--no-cpu` | `list` | Skip the 500 ms CPU sampling window. |
| `--lines N` | `logs` | Number of historical lines (default: 100). |
| `--since VALUE` | `logs` | journalctl-style time filter, e.g. `1h`, `today`. |
| `--err` | `logs` | Show only error and more severe messages. |
| `--grep REGEX` | `logs` | Filter messages with a regular expression. |
| `--no-follow` | `logs` | Print the selected lines and exit. |
| `--verify` | `deploy` | Run the new binary's `--version` before installing. |
| `--health-timeout SECS` | `deploy` | Override the configured readiness timeout. |
| `--no-health` | `rollback` | Skip the post-rollback health check. |
| `--yes`, `-y` | `delete` | Skip the confirmation prompt. |
| `--install` | `daemon` | Install, enable, and start `rustpm-agent.service`. |
| `--interval SECS` | `daemon` | Metrics sampling interval. |

> `deploy --verify` executes the candidate binary with the CLI's privileges. Use it
> only with builds you trust.

## Configuration

`init` writes metadata to `/etc/rustpm/<name>.toml`:

```toml
name = "myapp"                  # ^[a-z0-9][a-z0-9_-]{0,31}$
bin = "/opt/myapp/myapp"
install_dir = "/opt/myapp"      # binary's directory, for atomic deploys
env_file = "/opt/myapp/.env"    # keep secrets here (chmod 600)
user = "ec2-user"
port = 3000

[health]
path = "/health"
expected_status = 200
timeout_secs = 30
interval_ms = 500

[limits]
memory_max = "512M"
cpu_quota = "100%"

[deploy]
verify_args = ["--version"]     # optional; trusted binaries only
```

Global defaults live in `/etc/rustpm/config.toml`:

```toml
default_user = "ec2-user"
hardening = true
health_path = "/health"
health_timeout_secs = 30
```

Notes:

- Service names match `^[a-z0-9][a-z0-9_-]{0,31}$`. `all`, `config`, and `agent` are
  reserved.
- Metadata files are mode `0644`. Put secrets in the environment file with mode
  `0600`.
- For atomic deploys, the install directory must be the directory containing the
  live binary.
- Unit-affecting changes require regenerating the unit. Health and deploy settings
  are read at command time.

## Terminal dashboard

`rustpm monit` opens the live dashboard:

| Key | Action |
| --- | --- |
| `↑` / `↓` | Select a service. |
| `r` | Restart the selected service. |
| `s` | Start or stop the selected service. |
| `l` | Toggle fullscreen logs. |
| `/` | Filter logs with a regex. |
| `?` | Show help. |
| `q` | Quit. |

Dashboard actions use your own systemd permissions. Run `sudo rustpm daemon --install`
to retain metrics history across dashboard sessions and give `doctor` enough data for
trends and latency percentiles.

## Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Success. |
| `1` | Operational error. |
| `2` | Usage or validation error. |
| `3` | Deploy readiness or rollback health failure. |

## Development

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo run --locked --example render_monit   # regenerate docs/monit.svg
```

Static musl builds:

```sh
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
cargo build --locked --release --target x86_64-unknown-linux-musl
cargo build --locked --release --target aarch64-unknown-linux-musl
```

On a non-Linux host, use a musl cross toolchain such as `cargo-zigbuild`.

## Documentation

- [Implementation decisions and tradeoffs](docs/DECISIONS.md)

## License

MIT
