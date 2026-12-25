#!/usr/bin/env bash
# Opt-in reboot persistence test for `rustpm save`.
#
# DESTRUCTIVE: this creates real rustpm services under /etc/rustpm,
# /etc/systemd/system, and /var/lib/rustpm, then reboots the machine.
# Run it only inside a disposable Linux VM with systemd and jq installed.
#
#   sudo RUSTPM_REBOOT_TEST=1 RUSTPM_CLI=/path/to/rustpm \
#     bash tests/save-reboot-vm.sh prepare
#   # reboot the VM (prepare does it automatically with RUSTPM_REBOOT_NOW=1)
#   sudo RUSTPM_REBOOT_TEST=1 RUSTPM_CLI=/path/to/rustpm \
#     bash tests/save-reboot-vm.sh verify
#
# `prepare` creates one running and one stopped service, runs `rustpm save`,
# and leaves the VM ready for a reboot. `verify` runs after the reboot and
# checks that the running service came back online while the stopped one
# stayed stopped (and disabled).
set -euo pipefail

workdir=/var/lib/rustpm-save-reboot-test
running=save-reboot-running
stopped=save-reboot-stopped

if [[ "${RUSTPM_REBOOT_TEST:-}" != "1" ]]; then
  echo "refusing to touch the host: set RUSTPM_REBOOT_TEST=1 on a disposable VM" >&2
  exit 2
fi
if [[ "$(id -u)" -ne 0 ]]; then
  echo "run as root with sudo" >&2
  exit 2
fi
if ! command -v systemctl >/dev/null 2>&1 || [[ ! -d /run/systemd/system ]]; then
  echo "this test requires a Linux host booted with systemd" >&2
  exit 2
fi
if ! command -v jq >/dev/null 2>&1; then
  echo "jq is required" >&2
  exit 2
fi

cli=${RUSTPM_CLI:-$workdir/rustpm}
export RUSTPM_NO_SUDO=1

prepare() {
  if [[ -e "$workdir/marker" ]]; then
    echo "found an existing $workdir/marker; run verify (or clean up) first" >&2
    exit 1
  fi
  mkdir -p "$workdir"
  cp "$(realpath "$cli")" "$workdir/rustpm"
  chmod +x "$workdir/rustpm"
  cli=$workdir/rustpm
  cat > "$workdir/app.sh" <<'SH'
#!/bin/sh
while true; do sleep 1; done
SH
  chmod +x "$workdir/app.sh"

  "$cli" init --name "$running" --bin "$workdir/app.sh" \
    --health-type none --user root --no-sudo >/dev/null
  "$cli" init --name "$stopped" --bin "$workdir/app.sh" \
    --health-type none --user root --no-sudo >/dev/null
  "$cli" start "$running" --no-color
  "$cli" save --no-color

  "$cli" list --no-cpu --json | jq -e --arg running "$running" --arg stopped "$stopped" '
    (map(select(.name == $running))[0] | .status == "online" and .boot == "enabled") and
    (map(select(.name == $stopped))[0] | .status == "stopped" and .boot == "disabled")
  ' >/dev/null

  date -u +%s > "$workdir/marker"
  echo "prepared: $running (enabled) and $stopped (disabled)"
  if [[ "${RUSTPM_REBOOT_NOW:-}" == "1" ]]; then
    echo "rebooting now; after boot run: verify"
    sync
    systemctl reboot
  else
    echo "now reboot the VM, then run: $0 verify"
  fi
}

verify() {
  if [[ ! -e "$workdir/marker" ]]; then
    echo "no marker at $workdir/marker; run prepare and reboot first" >&2
    exit 1
  fi
  cli=$workdir/rustpm

  ok=0
  for _ in $(seq 1 30); do
    if "$cli" list --no-cpu --json | jq -e --arg running "$running" --arg stopped "$stopped" '
      (map(select(.name == $running))[0] | .status == "online" and .boot == "enabled") and
      (map(select(.name == $stopped))[0] | .status == "stopped" and .boot == "disabled")
    ' >/dev/null 2>&1; then
      ok=1
      break
    fi
    sleep 1
  done
  if [[ "$ok" -ne 1 ]]; then
    echo "reboot verification failed; current list:" >&2
    "$cli" list --no-cpu --json >&2 || true
    exit 1
  fi
  echo "reboot verification passed"
  cleanup
}

cleanup() {
  "$cli" delete "$running" --yes >/dev/null 2>&1 || true
  "$cli" delete "$stopped" --yes >/dev/null 2>&1 || true
  rm -rf -- "$workdir"
}

case "${1:-}" in
  prepare) prepare ;;
  verify) verify ;;
  cleanup) cleanup ;;
  *)
    echo "usage: $0 prepare|verify|cleanup" >&2
    exit 2
    ;;
esac
