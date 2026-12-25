# Changelog

All notable changes to rustpm are documented here.

## Unreleased

### Added

- Optional TCP and disabled health checks for non-HTTP services, with `--health-type`
  (`http`, `tcp`, `none`). `http` and `tcp` require an explicit port; `none` skips
  probing but still requires a stability window.
- Configurable systemd start limits via global `start_limit_interval_secs` (default
  60) and `start_limit_burst` (default 5), written to managed units.
- Persistent lifetime restart totals per service under
  `$state_dir/restarts/<name>.json`, shown in `list`, `info`, JSON output, and the
  dashboard. Counts CLI/TUI/deploy/rollback restarts and systemd automatic restarts,
  and resets its baseline across reboots using the kernel boot ID without reducing
  the total. Counters are removed when a service is deleted.
- `rustpm save` to enable running services at boot, disable stopped ones, warn about
  failed/stopping/unknown states, print only actual changes, and exit non-zero if
  any service failed.
- `rustpm check update` (read-only, no root, supports `--json`) and
  `rustpm update <version|latest>` for self-updating from GitHub releases. Updates
  verify the published `.sha256`, validate the downloaded binary with `--version`,
  atomically replace the binary while keeping the previous one as
  `<binary>.previous`, print `npm install -g rustpm@<version>` for npm-managed
  installs, and restart `rustpm-agent.service` if installed without touching managed
  services.
- Shell completions for `save`, `check update`, and `update`.

### Changed

- Service `port` is now optional with no default; existing TOML metadata is never
  silently rewritten or migrated, and existing ports are unchanged. Services without
  a port never probe another service.
- `rustpm info` masks every environment variable value as `********` by default in
  text and `--json` output; use `--show-env` to reveal values. Variable names remain
  visible.
- Deploy and rollback now enforce a 3-second stability window after a successful
  health probe, and a 10-second stability window when no probe is configured.

### Fixed

- Start, restart, deploy, and rollback reject services that crash immediately after
  starting, including binaries that crash once and then stay up, by capturing the
  raw `NRestarts` baseline immediately after the start/restart job and checking it
  while waiting for the service to come online. Health failures now point to the
  service's exact config path and suggest `health.type = "none"` for non-HTTP
  services.
- A missing `port` no longer causes a health probe against another service.
- Crash-looping services now enter systemd's `failed` state (shown as `errored`)
  according to the configured start-limit interval and burst.
