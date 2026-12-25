#!/usr/bin/env bash
set -euo pipefail

cli=$(realpath "$1")
scratch=$(mktemp -d "${RUNNER_TEMP:?}/rustpm-cli.XXXXXX")
name="ci-smoke"
crash_name="ci-crash"
unit="rustpm-$name.service"
user=$(id -un)
port=43210
args=(--config-dir "$scratch/registry" --state-dir "$scratch/state" --no-color)
app="$scratch/demo app"
workdir="$scratch/working dir"
# Keep the registry directory owned by the runner so it can unlink the lock
# file created by a privileged command during cleanup.
mkdir "$workdir" "$scratch/registry"

cleanup() {
  local result=$?
  if (( result != 0 )); then
    sudo systemctl status "$unit" --no-pager || true
    sudo journalctl -u "$unit" -n 50 --no-pager || true
  fi
  sudo "$cli" "${args[@]}" --backend shell delete "$name" --yes >/dev/null 2>&1 || true
  sudo "$cli" "${args[@]}" --backend shell delete "$crash_name" --yes >/dev/null 2>&1 || true
  rm -rf -- "$scratch"
  return "$result"
}
trap cleanup EXIT

wait_for() {
  for ((attempt = 0; attempt < 100; attempt++)); do
    if "$@"; then
      return 0
    fi
    sleep 0.1
  done
  echo "Timed out: $*" >&2
  return 1
}

cat > "$app" <<'SH'
#!/usr/bin/env bash
set -eu
trap 'printf "USR1\n" > signal' USR1
trap 'printf "HUP\n" > reload' HUP
printf '%s\n' "$PWD" "$@" > ready
echo 'INFO rustpm systemd smoke test'
while true; do sleep 0.1; done
SH
chmod +x "$app"

# Existing init-and-start workflow, including numeric IDs.
sudo "$cli" "${args[@]}" --backend dbus init --name "$name" --bin "$app" \
  --user "$user" --cwd "$workdir"
"$cli" "${args[@]}" --backend dbus list --no-cpu --json |
  jq -e --arg name "$name" 'length == 1 and .[0].name == $name and .[0].status == "stopped"'
sudo "$cli" "${args[@]}" --backend dbus start 0
pid=$("$cli" "${args[@]}" --backend dbus pid "$name")
test "$pid" -gt 0
test "$pid" = "$("$cli" "${args[@]}" --backend shell pid 0)"
sudo "$cli" "${args[@]}" --backend shell delete "$name" --yes

# One-command registration, a relative executable, and literal launch arguments.
rm -f -- "$workdir/ready"
(
  cd "$scratch"
  sudo "$cli" "${args[@]}" --backend dbus start "./demo app" --name "$name" \
    --user "$user" --port "$port" --cwd "$workdir" \
    --arg=--config '--arg=config with spaces.toml' '--arg=$HOME/%i' --arg= '--arg=;'
)
printf '%s\n' "$workdir" --config 'config with spaces.toml' '$HOME/%i' '' ';' > "$scratch/expected"
wait_for cmp -s "$workdir/ready" "$scratch/expected"

pid=$("$cli" "${args[@]}" --backend dbus pid "$name")
"$cli" "${args[@]}" --backend dbus list --no-cpu --json |
  jq -e --argjson pid "$pid" '.[0] | .status == "online" and .pid == $pid and (has("boot") | not) and (has("user") | not)'
for backend in dbus shell; do
  "$cli" "${args[@]}" --backend "$backend" list --wide --no-cpu --json |
    jq -e --arg user "$user" --argjson port "$port" \
      '.[0] | .port == $port and .user == $user and .boot == "enabled" and .health == null'
done
"$cli" "${args[@]}" --backend shell list --wide --no-cpu > "$scratch/list.txt"
for column in port boot user health; do
  grep -q "$column" "$scratch/list.txt"
done

# Seed the agent's on-disk cache to check list rendering without a live HTTP probe.
has_uptime() {
  "$cli" "${args[@]}" --backend shell list --no-cpu --json |
    jq -e '.[0].uptime_secs >= 2' >/dev/null
}
wait_for has_uptime
mkdir -p "$scratch/state/metrics"
health_file="$scratch/state/metrics/$name.health.jsonl"
printf '{"ts_ms":%s,"latency_ms":1,"ok":true,"status":200}\n' \
  "$(date -u +%s%3N)" > "$health_file"
healthy() {
  "$cli" "${args[@]}" --backend shell list --wide --no-cpu --json |
    jq -e '.[0].health == "healthy"' >/dev/null
}
wait_for healthy

sudo "$cli" "${args[@]}" signal "$name" SIGUSR1
wait_for grep -qx USR1 "$workdir/signal"
sudo "$cli" "${args[@]}" --backend dbus reload "$name"
wait_for grep -qx HUP "$workdir/reload"
sudo "$cli" "${args[@]}" --backend dbus restart "$name"
test "$pid" != "$("$cli" "${args[@]}" --backend shell pid "$name")"
sudo journalctl --sync
sudo "$cli" "${args[@]}" logs "$name" --no-follow > "$scratch/logs.txt"
grep -q 'rustpm systemd smoke test' "$scratch/logs.txt"

# A binary that crashes 1 second after start must not be reported as started.
crash_app="$scratch/crash-after-1s"
printf '#!/bin/sh\nsleep 1\nexit 1\n' > "$crash_app"
chmod +x "$crash_app"
sudo "$cli" "${args[@]}" --backend dbus init --name "$crash_name" \
  --bin "$crash_app" --cwd "$workdir" --user "$user" --health-type none
if sudo "$cli" "${args[@]}" --backend dbus start "$crash_name" > "$scratch/crash.out" 2>&1; then
  echo 'start should fail for a binary that crashes after 1 second' >&2
  exit 1
fi
grep -q "$crash_name" "$scratch/crash.out"
grep -Eq 'stability window|restarted unexpectedly' "$scratch/crash.out"
sudo "$cli" "${args[@]}" --backend shell delete "$crash_name" --yes

test -z "$(sudo "$cli" "${args[@]}" --backend shell save)"
sudo "$cli" "${args[@]}" --backend shell disable "$name"
save_output=$(sudo "$cli" "${args[@]}" --backend dbus save)
test "$save_output" = "enabled $name at boot (running)"

sudo "$cli" "${args[@]}" --backend shell stop "$name"
if "$cli" "${args[@]}" --backend shell pid "$name"; then
  echo 'pid should fail for stopped services' >&2
  exit 1
fi
save_output=$(sudo "$cli" "${args[@]}" --backend shell save)
test "$save_output" = "disabled $name at boot (stopped)"
"$cli" "${args[@]}" --backend dbus list --wide --no-cpu --json |
  jq -e '.[0] | .status == "stopped" and .boot == "disabled" and .health == null'
test -z "$(sudo "$cli" "${args[@]}" --backend dbus save)"
sudo "$cli" "${args[@]}" --backend shell delete "$name" --yes
"$cli" "${args[@]}" --backend shell list --json | jq -e 'length == 0'
