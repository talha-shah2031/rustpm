#!/usr/bin/env bash
set -euo pipefail

cli=$(realpath "$1")
scratch=$(mktemp -d "${RUNNER_TEMP:?}/rustpm-cli.XXXXXX")
name="ci-smoke"
crash_name="ci-crash"
restart_crash_name="ci-restart-crash"
loop_name="ci-crash-loop"
worker_name="ci-worker"
save_stopped="ci-save-stopped"
unit="rustpm-$name.service"
user=$(id -un)
args=(--config-dir "$scratch/registry" --state-dir "$scratch/state" --no-color)
app="$scratch/demo app"
workdir="$scratch/working dir"
# Keep the registry directory owned by the runner so it can unlink the lock
# file created by a privileged command during cleanup.
mkdir -p "$workdir" "$scratch/registry"

cleanup() {
  local result=$?
  if (( result != 0 )); then
    sudo systemctl status "$unit" --no-pager || true
    sudo journalctl -u "$unit" -n 50 --no-pager || true
  fi
  for service in "$name" "$crash_name" "$restart_crash_name" "$loop_name" "$worker_name" "$save_stopped"; do
    sudo "$cli" "${args[@]}" --backend shell delete "$service" --yes >/dev/null 2>&1 || true
  done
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
# The service has no port, so no health probe is ever sent for it.
rm -f -- "$workdir/ready"
(
  cd "$scratch"
  sudo "$cli" "${args[@]}" --backend dbus start "./demo app" --name "$name" \
    --user "$user" --cwd "$workdir" \
    --arg=--config '--arg=config with spaces.toml' '--arg=$HOME/%i' '--arg=' '--arg=;'
)
printf '%s\n' "$workdir" --config 'config with spaces.toml' '$HOME/%i' '' ';' > "$scratch/expected"
wait_for cmp -s "$workdir/ready" "$scratch/expected"

pid=$("$cli" "${args[@]}" --backend dbus pid "$name")
"$cli" "${args[@]}" --backend dbus list --no-cpu --json |
  jq -e --argjson pid "$pid" '.[0] | .status == "online" and .pid == $pid and (has("boot") | not) and (has("user") | not)'
for backend in dbus shell; do
  "$cli" "${args[@]}" --backend "$backend" list --wide --no-cpu --json |
    jq -e --arg user "$user" \
      '.[0] | .port == null and .user == $user and .boot == "enabled" and .health == null'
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

# A manual restart must increase the persisted restart total by exactly one.
restarts_before=$("$cli" "${args[@]}" --backend dbus list --no-cpu --json | jq -er '.[0].restarts')
sudo "$cli" "${args[@]}" --backend dbus restart "$name"
test "$pid" != "$("$cli" "${args[@]}" --backend dbus pid "$name")"
restarts_after=$("$cli" "${args[@]}" --backend dbus list --no-cpu --json | jq -er '.[0].restarts')
test "$restarts_after" -eq $((restarts_before + 1))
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

# Restarting an online service into a binary that crashes right after start
# must also fail (the crash happens after the restart job baseline).
restart_crash_app="$scratch/restart-crash"
cat > "$restart_crash_app" <<SH
#!/bin/sh
if [ -e "$scratch/crash-on-restart" ]; then
  exit 1
fi
while true; do sleep 0.1; done
SH
chmod +x "$restart_crash_app"
sudo "$cli" "${args[@]}" --backend dbus init --name "$restart_crash_name" \
  --bin "$restart_crash_app" --cwd "$workdir" --user "$user" --health-type none
sudo "$cli" "${args[@]}" --backend dbus start "$restart_crash_name"
touch "$scratch/crash-on-restart"
if sudo "$cli" "${args[@]}" --backend dbus restart "$restart_crash_name" \
  > "$scratch/restart-crash.out" 2>&1; then
  echo 'restart should fail for a binary that crashes right after start' >&2
  exit 1
fi
grep -q "$restart_crash_name" "$scratch/restart-crash.out"
sudo "$cli" "${args[@]}" --backend shell delete "$restart_crash_name" --yes

# Deploying a crash-looping binary must hit the start limit, roll back, and
# leave the previous binary online.
loop_app="$scratch/loop-app"
loop_bad="$scratch/loop-bad"
loop_good_marker="$scratch/loop-good-ran"
cat > "$loop_app" <<SH
#!/bin/sh
printf 'LOOP_GOOD\n' >> "$loop_good_marker"
while true; do sleep 0.1; done
SH
cat > "$loop_bad" <<'SH'
#!/bin/sh
exit 1
SH
chmod +x "$loop_app" "$loop_bad"
# Use burst=1 for this unit so the crash-looping binary reaches the start limit.
cat > "$scratch/registry/config.toml" <<'TOML'
start_limit_interval_secs = 60
start_limit_burst = 1
TOML
sudo "$cli" "${args[@]}" --backend dbus init --name "$loop_name" \
  --bin "$loop_app" --cwd "$workdir" --user "$user" --health-type none
grep -q '^StartLimitBurst=1$' /etc/systemd/system/rustpm-$loop_name.service
sudo "$cli" "${args[@]}" --backend dbus start "$loop_name"
wait_for test -s "$loop_good_marker"
rm -f "$loop_good_marker"
if sudo "$cli" "${args[@]}" --backend dbus deploy "$loop_name" --bin "$loop_bad" \
  > "$scratch/loop-deploy.out" 2>&1; then
  echo 'deploy should fail for a crash-looping binary' >&2
  exit 1
fi
grep -q 'deploy failed' "$scratch/loop-deploy.out"
grep -q 'rolled back' "$scratch/loop-deploy.out"
grep -q 'LOOP_GOOD' "$loop_app"
if grep -q 'LOOP_BAD' "$loop_app"; then
  echo 'previous binary was not restored after the failed crash-looping deploy' >&2
  exit 1
fi
"$cli" "${args[@]}" --backend dbus list --no-cpu --json |
  jq -e --arg name "$loop_name" 'map(select(.name == $name))[0] | .status == "online"'
sudo "$cli" "${args[@]}" --backend shell delete "$loop_name" --yes

# A portless worker must deploy without any HTTP probe.
worker_app="$scratch/worker-app"
worker_new="$scratch/worker-new"
cat > "$worker_app" <<'SH'
#!/bin/sh
while true; do sleep 0.1; done
SH
cat > "$worker_new" <<'SH'
#!/bin/sh
# WORKER_V2
while true; do sleep 0.1; done
SH
chmod +x "$worker_app" "$worker_new"
sudo "$cli" "${args[@]}" --backend dbus init --name "$worker_name" \
  --bin "$worker_app" --cwd "$workdir" --user "$user"
"$cli" "${args[@]}" --backend dbus info "$worker_name" --json |
  jq -e '.port == null and .health.kind == "none" and .health.enabled == false'
sudo "$cli" "${args[@]}" --backend dbus start "$worker_name"
sudo "$cli" "${args[@]}" --backend dbus deploy "$worker_name" --bin "$worker_new" \
  > "$scratch/worker-deploy.out" 2>&1
grep -q 'no health probe' "$scratch/worker-deploy.out"
grep -Eq 'stable for 10s' "$scratch/worker-deploy.out"
grep -q 'WORKER_V2' "$worker_app"
"$cli" "${args[@]}" --backend dbus list --wide --no-cpu --json |
  jq -e --arg name "$worker_name" 'map(select(.name == $name))[0] | .status == "online" and .port == null'
sudo "$cli" "${args[@]}" --backend shell delete "$worker_name" --yes

test -z "$(sudo "$cli" "${args[@]}" --backend shell save)"
sudo "$cli" "${args[@]}" --backend shell disable "$name"
sudo "$cli" "${args[@]}" --backend dbus init --name "$save_stopped" \
  --bin "$app" --cwd "$workdir" --user "$user" --health-type none >/dev/null
sudo "$cli" "${args[@]}" --backend dbus enable "$save_stopped"
"$cli" "${args[@]}" --backend dbus list --wide --no-cpu --json |
  jq -e --arg name "$save_stopped" 'map(select(.name == $name))[0] | .status == "stopped" and .boot == "enabled"'
save_output=$(sudo "$cli" "${args[@]}" --backend dbus save)
printf '%s\n' "$save_output" | grep -qx "enabled $name at boot (running)"
printf '%s\n' "$save_output" | grep -qx "disabled $save_stopped at boot (stopped)"
"$cli" "${args[@]}" --backend dbus list --wide --no-cpu --json |
  jq -e --arg running "$name" --arg stopped "$save_stopped" '
    (map(select(.name == $running))[0] | .status == "online" and .boot == "enabled") and
    (map(select(.name == $stopped))[0] | .status == "stopped" and .boot == "disabled")
  '
test -z "$(sudo "$cli" "${args[@]}" --backend dbus save)"
sudo "$cli" "${args[@]}" --backend shell delete "$save_stopped" --yes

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
