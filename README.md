# rustpm

<p align="center">
  <img src="docs/rustpm-logo.svg" alt="rustpm logo: terminal prompt and process gear" width="128">
</p>

**A PM2-style process manager for Rust services on Linux, powered by systemd.**

[![CI](https://github.com/talha-shah2031/rustpm/actions/workflows/release.yml/badge.svg)](https://github.com/talha-shah2031/rustpm/actions/workflows/release.yml)
[![Release](https://img.shields.io/github/v/release/talha-shah2031/rustpm)](https://github.com/talha-shah2031/rustpm/releases)
[![npm](https://img.shields.io/npm/v/rustpm)](https://www.npmjs.com/package/rustpm)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](https://github.com/talha-shah2031/rustpm)
![Rust 1.95+](https://img.shields.io/badge/rust-1.95%2B-orange)
[![Listed on Rustyard](https://rustyard.store/badge.svg)](https://rustyard.store/apps/rustpm/)

![rustpm live terminal dashboard](docs/screenshots/dashboard.png)

`rustpm` gives long-running Rust servers a compact, PM2-like workflow without a
custom supervisor. It generates hardened systemd units, shows status and resource
usage, tails journald logs, deploys new binaries with health checks and automatic
rollback, and renders everything in a live terminal dashboard.

systemd remains the actual supervisor. There is no Node.js runtime, no background
daemon to manage, and no second process tree to keep in sync.

## Contents

- [Highlights](#highlights)
- [Requirements](#requirements)
- [Installation](#installation)
- [How to use](#how-to-use)
- [Commands](#commands)
- [Options](#options)
- [Configuration](#configuration)
- [Terminal dashboard](#terminal-dashboard)
- [Exit codes](#exit-codes)
- [Development](#development)
- [Documentation](#documentation)
- [Contributing](#contributing)
- [License](#license)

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
- Node.js and npm (only when installing from npm)

Targets Ubuntu 24.04 and Amazon Linux 2023 on x86_64 and aarch64.

## Installation

### One-line installer

```sh
export RUSTPM_REPO=talha-shah2031/rustpm
curl -fsSL "https://github.com/$RUSTPM_REPO/releases/latest/download/install.sh" | sh
```

The installer picks the musl binary for your architecture, verifies it against the
release checksum, and installs `/usr/local/bin/rustpm`.

### npm

```sh
npm install -g rustpm
```

Installing [`rustpm`](https://www.npmjs.com/package/rustpm) pulls in the static musl
binary for your platform: [`rustpm-linux-x64`](https://www.npmjs.com/package/rustpm-linux-x64)
for `x86_64` or [`rustpm-linux-arm64`](https://www.npmjs.com/package/rustpm-linux-arm64)
for `aarch64`. Node.js is only needed to install: the `rustpm` command is a small
POSIX shell launcher that execs the platform binary directly, so it keeps working
under `sudo` even when Node is not on root's `PATH`.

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

## How to use

The walkthrough below assumes a service binary at `/opt/myapp/myapp` that listens on
port `3000` and answers `HTTP 200` on `/health`. Run `rustpm --help` or
`rustpm <command> --help` for the full flag list of any command.

### 1. Register and start a service

```sh
sudo rustpm init --name myapp --bin /opt/myapp/myapp --port 3000 \
  --env-file /opt/myapp/.env --user ec2-user --start
```

`init` writes the service metadata to `/etc/rustpm/myapp.toml`, generates a hardened
`rustpm-myapp.service` unit, enables it at boot, and — with `--start` — starts it
right away. Omit `--env-file` when the app does not need one, or run `sudo rustpm
init` with no flags to fill in the settings interactively.

To register and start a binary in one command, use `start` with `--name`.
The binary path can be relative to your current directory:

```sh
sudo rustpm start ./myapp --name myapp --port 3000 \
  --cwd /opt/myapp --arg=--config --arg=/opt/myapp/config.toml
```

Both `init` and `start --name` accept `--cwd` and a repeatable `--arg`.
Pass each argument separately, using `--arg=VALUE` for values that start with `-`.
Without `--cwd`, the service runs from its install directory.
Use `rustpm start myapp` for a service that is already registered.

### 2. Check status

```sh
rustpm list
```

![rustpm list output showing four online services](docs/screenshots/list.png)

*`rustpm list` — the PM2-style status table, with a row per managed service*

| Column | Meaning |
| --- | --- |
| `id` | Numeric index. Every command that accepts a name also accepts this id (`rustpm restart 2`). |
| `name` | Service name passed to `init --name`. |
| `status` | `online`, `restarting`, `errored`, `stopped`, `stopping`, or `unknown`. |
| `uptime` | How long the current process has been running. |
| `restarts` | Times systemd restarted the unit since it was last started. |
| `cpu` | CPU usage sampled over a 500 ms window (skip it with `--no-cpu`). |
| `mem` | Resident memory used by the service process. |
| `pid` | Main PID reported by systemd. |

Use `rustpm list --wide` to show four more columns:

| Column | Meaning |
| --- | --- |
| `port` | Configured HTTP health-check port. |
| `boot` | systemd unit file state, such as `enabled`, `disabled`, or `masked`. |
| `user` | Configured service account (defaults to `root` when unset). |
| `health` | Cached result from the optional metrics agent: `healthy`, `unhealthy`, `stale`, or `-` when unavailable. Results older than 30 seconds or from before the current run are stale. Listing never sends health-check requests. |

Use `rustpm list --json` for scripts or `rustpm list --wide --json` for the extra fields.

### 3. Read logs

```sh
# Follow logs, keeping one hour of history, matching two patterns
rustpm logs myapp --since 1h --grep 'database|timeout'

# Print errors only, then exit
rustpm logs myapp --err --no-follow -n 500
```

Logs come from journald. `--since` accepts journalctl-style values (`1h`, `today`,
`2026-01-01 00:00`), `--err` restricts the output to error and more severe levels,
and `all` works anywhere a service name is accepted.

### 4. Watch everything in one screen

```sh
rustpm monit
```

Opens the live dashboard shown at the top of this README: services, CPU and memory
history, service details, and the log tail. See
[Terminal dashboard](#terminal-dashboard) for the key bindings.

### 5. Deploy a new build

```sh
sudo rustpm deploy myapp --bin ./target/release/myapp
```

The new binary is copied into place atomically, the service is restarted, and
`/health` is polled until it is ready. If the health check fails, rustpm restores the
previous binary automatically. Add `--verify` to run the binary's `--version` before
installing it, and `--health-timeout` to override the configured timeout.

### 6. Roll back when needed

```sh
sudo rustpm rollback myapp
```

Restores the previous binary and restarts the service, then runs the health check
again (skip it with `--no-health`).

### 7. Check the fleet

```sh
sudo rustpm doctor
```

Runs the operational checks across every managed service: crash loops, memory growth,
error spikes, OOM kills, fd/disk pressure, and configuration drift.

### Everyday operations

```sh
rustpm info myapp                       # full detail for one service
rustpm restart myapp                    # or: rustpm restart all
sudo rustpm stop myapp                  # id and `all` work everywhere
sudo rustpm reload myapp                # graceful SIGHUP reload
sudo rustpm disable myapp               # keep it out of the boot sequence
sudo rustpm delete myapp                # stop, disable, and remove it
rustpm completions bash > /etc/bash_completion.d/rustpm
```

`list`, `logs`, `info`, and `monit` run without sudo. Reading journald usually
requires membership in the `systemd-journal` group and a fresh login.

## Commands

| Command | Aliases | Purpose |
| --- | --- | --- |
| `init` | | Create a service unit and metadata; optionally start it. |
| `list` | `ls`, `status` | Show services in a PM2-style status table. |
| `start` | | Start a service, an ID, or `all`. |
| `start <binary> --name <name>` | | Register a binary, enable it at boot, and start it. |
| `pid` | | Print the main PID for a service name or ID. Fails if there is no main process. |
| `signal` | | Send a Linux signal to the main process via `systemctl`, e.g. `sudo rustpm signal myapp SIGUSR1`. |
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
| `--cwd`, `--arg` | `init`, `start --name` | Set the working directory and pass literal arguments to the binary. |
| `--no-sudo` | `init` | Do not re-exec through sudo when not root. |
| `--no-cpu` | `list` | Skip the 500 ms CPU sampling window. |
| `--wide` | `list` | Include configured port and user, systemd boot state, and cached health. |
| `--lines N`, `-n N` | `logs` | Number of historical lines (default: 100). |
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

`rustpm monit` opens the live dashboard shown at the top of this README:

| Panel | Contents |
| --- | --- |
| **Services** | Every managed service with its status dot, CPU %, and memory. |
| **CPU % (5m)** | Five-minute CPU history for the selected service. |
| **Memory (5m)** | Five-minute memory history, with the peak shown in the panel title. |
| **Details** | PID, status, uptime, restarts, port, binary path, last boot, health check result, and analysis findings. |
| **Logs** | Tail of the selected service's journald log. |

| Key | Action |
| --- | --- |
| `↑` / `↓` (or `k` / `j`) | Select a service. |
| `r` | Restart the selected service. |
| `s` | Start or stop the selected service. |
| `l` | Toggle fullscreen logs. |
| `/` | Filter logs with a regex (`Enter` applies, `Esc` cancels). |
| `Esc` | Clear the active log filter. |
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

## Contributing

Contributions are welcome — bug reports, documentation fixes, and pull requests
alike. [CONTRIBUTING.md](CONTRIBUTING.md) covers the development setup, the project
layout, coding standards, commit conventions, and the pull request checklist.

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

Found a bug or have an idea?
[Open an issue](https://github.com/talha-shah2031/rustpm/issues) first for anything
larger than a typo.

## License

MIT
