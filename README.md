# rustpm

PM2-style tools for Rust servers on Linux. systemd supervises the processes, manages boot startup, and sends output to journald. `rustpm` manages units registered under `/etc/rustpm` with the `rustpm-` prefix.

## Install

On Ubuntu or Amazon Linux 2023 (x86_64 or aarch64), set `RUSTPM_REPO` to the GitHub repository publishing the release:

```sh
export RUSTPM_REPO=YOUR_ORG/rustpm
curl -fsSL "https://github.com/$RUSTPM_REPO/releases/latest/download/install.sh" | sh
```

The installer verifies the architecture-specific download against its release checksum and installs it to `/usr/local/bin`. Set `RUSTPM_VERSION=v0.1.0` to pin a release. To build and install from source on Linux with Rust 1.95 or later: `cargo build --locked --release && sudo install -m 755 target/release/rustpm /usr/local/bin/rustpm`.

## Quickstart

Install an executable at `/opt/myapp/myapp`. Have it listen on port 3000 (configured by the app) and return HTTP 200 from `/health`.

```sh
sudo rustpm init --name myapp --bin /opt/myapp/myapp --port 3000 \
  --env-file /opt/myapp/.env --user ec2-user --start
rustpm list
rustpm logs myapp --since 1h --grep 'database|timeout'
rustpm monit
sudo rustpm deploy myapp --bin ./target/release/myapp
sudo rustpm rollback myapp
sudo rustpm doctor
```

Use a service account that exists on the host; `ec2-user` is an Amazon Linux example. Omit `--env-file` if the app doesn't need one. Without `--start`, `init` enables boot startup and leaves the service stopped. Use `rustpm init` to enter the settings interactively. `list`, `logs`, `info`, and `monit` can run without sudo; journal access normally requires membership in `systemd-journal` and a fresh login.

![rustpm monit rendered with sample service data](docs/monit.svg)

Use ↑/↓ to select, `r` to restart, `s` to start/stop, `l` for fullscreen logs, `/` for a regex filter, `?` for help, and `q` to quit. Dashboard actions use your systemd permissions. Use `sudo rustpm daemon --install` to retain metrics across dashboard sessions.

## Commands and configuration

- `list` (`ls`, `status`) shows status, uptime, restarts, CPU, memory, and PID. Use `--json` for scripts or `--no-cpu` to skip the 500 ms CPU measurement. IDs reflect the current alphabetical list.
- `start`, `stop`, `restart`, `reload`, and `logs` accept a name, ID, or `all`. `reload` sends SIGHUP; use it with applications that handle SIGHUP. `enable`, `disable`, and `delete` accept one service. `delete` asks for confirmation unless you pass `--yes`.
- `logs` follows the last 100 lines by default. Use `--lines`, `--since`, `--no-follow`, or `--json` (one entry per line). `--err` filters journald priorities 0–3; textual Rust log levels are used for display and analysis.
- `deploy` stages a replacement next to the installed binary and restarts it. If readiness fails, it restores `.prev` and restarts again. There can be a brief interruption on a single instance. `--verify` runs `--version` before installing unless `deploy.verify_args` is configured. Use it only with builds you trust: the verifier runs with the CLI's privileges.
- `info` shows service details and masks environment keys containing `KEY`, `SECRET`, `TOKEN`, or `PASSWORD`. The running process environment is shown when readable; otherwise, only `Environment=` unit directives are shown.
- `completions bash|zsh|fish` prints a script for the selected shell; for example `source <(rustpm completions bash)`.

Per-service metadata (`/etc/rustpm/myapp.toml`):

```toml
name = "myapp"
bin = "/opt/myapp/myapp"
install_dir = "/opt/myapp"
env_file = "/opt/myapp/.env"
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
```

Optional global defaults in `/etc/rustpm/config.toml`: `default_user`, `hardening`, `health_path`, and `health_timeout_secs`. Unit-affecting changes require regenerating the unit. Health and deploy metadata is loaded at command time. Use a trusted install directory and keep the live executable and install directory on the same path. `config`, `agent`, and `all` are reserved.

Exit codes: `0` success, `1` operational error, `2` usage, `3` deployment readiness or rollback health failure. See [the implementation decisions](docs/DECISIONS.md) for tradeoffs and release setup.
