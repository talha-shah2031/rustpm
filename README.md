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
- **PM2-style status** — status, uptime, lifetime restart count, CPU, memory, and
  PID in one table, with JSON output for scripts.
- **Safe deploys** — atomic binary replacement, HTTP or TCP readiness checks (or
  health checks disabled for workers), a post-start stability window, and automatic
  rollback to the previous binary on failure.
- **Live dashboard** — services, metrics, log tail, and analysis findings in a single
  terminal view (`rustpm monit`).
- **journald logs** — follow, filter with `--grep`, select by severity, and parse
  common Rust/tracing log levels.
- **Operational checks** — `rustpm doctor` detects crash loops, memory growth, error
  spikes, OOM kills, fd/disk pressure, and configuration drift.
- **Self-update** — `rustpm check update` and `rustpm update <version|latest>` verify
  the published checksum and binary before an atomic replacement, keeping the
  previous binary as a backup.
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

### Updating rustpm

```sh
rustpm check update           # read-only; no root needed, supports --json
sudo rustpm update latest
sudo rustpm update 0.1.4      # or v0.1.4; an older version prints a downgrade notice
```

`check update` prints the installed version, the latest GitHub release, and whether
an update is available. `update` resolves the release for your architecture
(`rustpm-x86_64-unknown-linux-musl` or `rustpm-aarch64-unknown-linux-musl`), downloads
the binary and its published `.sha256`, verifies the checksum before changing
anything on disk, runs the downloaded binary with `--version`, atomically replaces
the current binary, and keeps the previous one as `<binary>.previous` (for example
`/usr/local/bin/rustpm.previous`). If `rustpm-agent.service` is installed, it is
restarted; managed services are never restarted. Unknown versions, checksum or
version-validation failures, network errors, and GitHub API rate limits produce a
clear error and a non-zero exit code. If the current binary is not writable, run the
command with `sudo`.

npm-managed installations are never overwritten. Invoking `rustpm update` from an
npm-installed binary prints the equivalent npm command instead:

```sh
npm install -g rustpm@0.1.5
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

`--port` is optional and has no default. When it is omitted, the service has no port
and no health probe is ever sent. Existing metadata files are never silently
rewritten or migrated: a file without `port` stays portless, and existing ports are
left unchanged. For a non-HTTP service, use `--health-type tcp` with `--port` for a
TCP connect check, or `--health-type none` (with or without a port) to disable
probing. If a health check fails on what is actually a worker, the error suggests
setting `type = "none"` in the service's exact `/etc/rustpm/<name>.toml` file.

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
| `restarts` | Lifetime restart total maintained by rustpm: systemd automatic restarts plus CLI/TUI/deploy/rollback restarts. |
| `cpu` | CPU usage sampled over a 500 ms window (skip it with `--no-cpu`). |
| `mem` | Resident memory used by the service process. |
| `pid` | Main PID reported by systemd. |

Use `rustpm list --wide` to show four more columns:

| Column | Meaning |
| --- | --- |
| `port` | Configured health-check port, if any. |
| `boot` | systemd unit file state, such as `enabled`, `disabled`, or `masked`. |
| `user` | Configured service account (defaults to `root` when unset). |
| `health` | Cached result from the optional metrics agent: `healthy`, `unhealthy`, `stale`, or `-` when unavailable. Results older than 30 seconds or from before the current run are stale. Listing never sends health-check requests. |

Use `rustpm list --json` for scripts or `rustpm list --wide --json` for the extra fields.

The `restarts` total is persisted per service under
`$state_dir/restarts/<name>.json` (default `/var/lib/rustpm/restarts/`), outside the
prunable metrics store. It is shown in `list`, `info`, JSON output, and the dashboard.
rustpm reads the raw systemd `NRestarts` counter before any start, restart, stop,
reset-failed, deploy, or rollback, absorbs any increase into the lifetime total, and
resets its internal "seen" baseline after RustPM-performed starts/restarts or
`reset-failed`. It also stores the kernel boot ID and resets only the baseline when
the machine reboots, so a reboot does not count old restarts again or reduce the
total. systemd's own counter starts over at boot, and automatic restarts are only
absorbed when rustpm next reads the service status (for example `list`,
`info`, or `monit`); a restart that happens and is reset or deleted externally before
any rustpm read can be missed. Deleting a service removes its counter file.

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

The new binary is copied into place atomically and the service is restarted. HTTP
(S) or TCP connect readiness is polled until `health.timeout_secs`; after a
successful probe the service must stay online for a 3-second stability window with
the same PID and no new automatic restarts. Services without a probe (no `port`, or
`health.type = "none"`) skip probing and must stay stable for 10 seconds instead.
If the new binary crashes — even once immediately after starting — rustpm reports a
failure and restores the previous binary automatically. Add `--verify` to run the
binary's `--version` before installing it, and `--health-timeout` to override the
configured timeout. The service enters systemd's `failed`/`errored` state if it
exhausts the configured start-limit burst.

### 6. Roll back when needed

```sh
sudo rustpm rollback myapp
```

Restores the previous binary and restarts the service, then runs the same readiness
and stability checks as deploy (skip them with `--no-health`).

### 7. Check the fleet

```sh
sudo rustpm doctor
```

Runs the operational checks across every managed service: crash loops, memory growth,
error spikes, OOM kills, fd/disk pressure, and configuration drift.

### 8. Save the fleet boot state

```sh
sudo rustpm save
```

Synchronizes boot enablement with what is running right now and prints only actual
changes:

| Current state | What `save` does |
| --- | --- |
| Online | Enables at boot if it is not already persistently enabled. |
| Stopped | Disables at boot if it was enabled. |
| Errored / Restarting | Keeps it enabled (enabling it if needed) and prints a warning. |
| Stopping / Unknown | Leaves the boot state untouched and prints a warning. |

`save` continues through the remaining services when one fails, then exits non-zero
if any service reported an error.

### Everyday operations

```sh
rustpm info myapp                       # full detail; env values are masked by default
rustpm info myapp --show-env            # reveal environment values
rustpm restart myapp                    # or: rustpm restart all
sudo rustpm stop myapp                  # id and `all` work everywhere
sudo rustpm reload myapp                # graceful SIGHUP reload
sudo rustpm disable myapp               # keep it out of the boot sequence
sudo rustpm save                        # re-sync boot state with running state
sudo rustpm delete myapp                # stop, disable, and remove it
rustpm check update                     # read-only update check
sudo rustpm update latest               # self-update (or a specific version)
rustpm completions bash > /etc/bash_completion.d/rustpm
```

`list`, `logs`, `info`, `monit`, and `check update` run without sudo. Reading journald
usually requires membership in the `systemd-journal` group and a fresh login.

`info` masks every environment variable value as `********` by default in both text
and `--json` output (from the unit and from the live process). Variable names stay
visible; pass `--show-env` to display the real values.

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
| `save` | | Enable running services at boot, disable stopped ones, and warn about failed/stopping/unknown ones. |
| `delete` | | Stop, disable, and remove a service and its metadata. |
| `logs` | | Print or follow journald logs. |
| `monit` | | Open the live terminal dashboard. |
| `deploy` | | Deploy a new binary with health checks and rollback. |
| `rollback` | | Restore the previous binary for a service. |
| `doctor` | | Run operational checks across managed services. |
| `info` | | Show detailed service information (environment values masked unless `--show-env`). |
| `check update` | | Show installed version, latest GitHub release, and update availability without changing anything. |
| `update <version\|latest>` | | Download, checksum-verify, `--version`-check, and atomically install a release binary; keeps `.previous`; npm installs print `npm install -g rustpm@<version>`. |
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
`RUSTPM_STATE_DIR`, `RUSTPM_SYSTEMCTL`, `RUSTPM_UPDATE_API_BASE`, and
`RUSTPM_UPDATE_REPO`. `GITHUB_TOKEN` is used for GitHub API release lookups when set
(optional; helps avoid anonymous API rate limits). The two update overrides are
primarily for tests with a fake release server.

### Command options

| Option | Command | Purpose |
| --- | --- | --- |
| `--name`, `--bin`, `--port`, `--user`, `--env-file` | `init` | Service settings; prompted when omitted. `--port` is optional and has no default. |
| `--health-type http\|tcp\|none` | `init`, `start --name` | Choose the health check: HTTP (default with a port), TCP connect, or disabled. HTTP/TCP require a port. |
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
| `--show-env` | `info` | Reveal environment variable values instead of masking all values. |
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
port = 3000                     # optional; no default

[health]
type = "http"                   # "http" (default with a port), "tcp", or "none"
path = "/health"                # HTTP only
expected_status = 200           # HTTP only
timeout_secs = 30
interval_ms = 500

[limits]
memory_max = "512M"
cpu_quota = "100%"

[deploy]
verify_args = ["--version"]     # optional; trusted binaries only
```

`port` is optional. When omitted, the service has no port, no probe is ever sent,
and the effective health type is `none`. `http` and `tcp` require an explicit port;
`tcp` checks a TCP connection instead of an HTTP request, and `none` disables
probing (services without a probe still use a 10-second stability window on
start/deploy/rollback). Existing metadata files are not rewritten or migrated: a
missing `port` stays missing and existing ports are unchanged.

Global defaults live in `/etc/rustpm/config.toml`:

```toml
default_user = "ec2-user"
hardening = true
health_path = "/health"
health_timeout_secs = 30
start_limit_interval_secs = 60  # systemd StartLimitIntervalSec; must be > 0
start_limit_burst = 5           # systemd StartLimitBurst; must be > 0
```

`start_limit_interval_secs` and `start_limit_burst` are written to new or
regenerated units as `StartLimitIntervalSec=` and `StartLimitBurst=` in `[Unit]`.
A service that exceeds the burst within the interval enters systemd's `failed`
state and is shown as `errored` by `rustpm`.

Notes:

- Service names match `^[a-z0-9][a-z0-9_-]{0,31}$`. `all`, `config`, and `agent` are
  reserved.
- Metadata files are mode `0644`. Put secrets in the environment file with mode
  `0600`.
- For atomic deploys, the install directory must be the directory containing the
  live binary.
- Unit-affecting changes require regenerating the unit. Health and deploy settings
  are read at command time.
- `rustpm info` masks all environment values as `********` by default; pass
  `--show-env` to reveal them.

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
