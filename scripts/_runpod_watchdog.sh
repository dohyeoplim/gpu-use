#!/usr/bin/env bash
set -euo pipefail
export PATH="$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"

if [[ $# -lt 8 ]]; then
  echo "Usage: $0 <pod_id> <ssh_host> <ssh_port> <session> <max_minutes> <delete_on_verified> <local_log_dir> <nas_log_uri> [state_file]" >&2
  exit 2
fi

POD_ID="$1"
POD_IP="$2"
POD_PORT="$3"
SESSION="$4"
MAX_MIN="$5"
DELETE_ON_VERIFIED="$6"
LOCAL_LOG_DIR="$7"
NAS_LOG_URI="$8"
STATE_FILE="${9:-$HOME/.cache/gpu-use/runpod_active.env}"
HOST_ALIAS="${10:-runpod}"

SSH_KEY="${RUNPOD_SSH_KEY:-$HOME/.ssh/id_ed25519}"
KNOWN_HOSTS_FILE="${RUNPOD_KNOWN_HOSTS:-/tmp/runpod_known_hosts}"
SSH_OPTS=(-i "$SSH_KEY" -p "$POD_PORT" -o BatchMode=yes -o ConnectTimeout=8 -o StrictHostKeyChecking=accept-new -o "UserKnownHostsFile=${KNOWN_HOSTS_FILE}")
LOG_FILE="/tmp/runpod_watchdog_${POD_ID}_${SESSION}.log"
PID_FILE="/tmp/runpod_watchdog_${POD_ID}.pid"

log() {
  printf '[%s] %s\n' "$(date '+%Y-%m-%d %H:%M:%S')" "$*" >> "$LOG_FILE"
}

cleanup_local_state() {
  if [[ -f "$STATE_FILE" ]] && grep -q "^POD_ID=${POD_ID}$" "$STATE_FILE" 2>/dev/null; then
    if command -v gpu-host >/dev/null 2>&1; then
      gpu-host set "$HOST_ALIAS" --disable >/dev/null 2>&1 || true
    fi
    rm -f "$STATE_FILE"
  fi
  if [[ -f "$PID_FILE" ]] && [[ "$(cat "$PID_FILE" 2>/dev/null || true)" == "$$" ]]; then
    rm -f "$PID_FILE"
  fi
}

preserve_logs() {
  mkdir -p "$LOCAL_LOG_DIR"
  scp -i "$SSH_KEY" -P "$POD_PORT" -o BatchMode=yes -o ConnectTimeout=8 -o StrictHostKeyChecking=accept-new \
    -o "UserKnownHostsFile=${KNOWN_HOSTS_FILE}" \
    "root@${POD_IP}:/root/logs/${SESSION}_*.log" "$LOCAL_LOG_DIR/" >> "$LOG_FILE" 2>&1 || true
  if [[ -n "$NAS_LOG_URI" ]] && command -v rclone >/dev/null 2>&1; then
    rclone copy --include "${SESSION}_*.log" "$LOCAL_LOG_DIR" "$NAS_LOG_URI" >> "$LOG_FILE" 2>&1 || true
  fi
}

query_pod_state() {
  local out err_file
  err_file="$(mktemp /tmp/rp_wd_err.XXXXXX)"
  if out="$(runpodctl pod get "$POD_ID" 2>"$err_file")"; then
    rm -f "$err_file"
    python3 - "$out" <<'PY'
import json, sys
try:
    d = json.loads(sys.argv[1])
    st = str(d.get("desiredStatus", "")).upper()
    print(st if st else "UNKNOWN")
except Exception:
    print("TRANSIENT_ERR")
PY
    return 0
  fi
  local err_txt
  err_txt="$(cat "$err_file" 2>/dev/null || true)"
  rm -f "$err_file"
  if grep -qiE '"code"\s*:\s*"not_found"|not found|404' <<< "$err_txt"; then
    echo "NOT_FOUND"
  else
    echo "TRANSIENT_ERR"
  fi
}

terminate_pod_with_retry() {
  local action="$1"
  local attempt
  for attempt in 1 2 3 4 5; do
    if runpodctl pod "$action" "$POD_ID" >> "$LOG_FILE" 2>&1; then
      log "runpodctl pod ${action} ${POD_ID} succeeded (attempt ${attempt})."
      return 0
    fi
    local st
    st="$(query_pod_state)"
    if [[ "$st" == "NOT_FOUND" ]] || [[ "$action" == "stop" && "$st" == "EXITED" ]]; then
      log "Pod ${POD_ID} already in target state (${st})."
      return 0
    fi
    log "runpodctl pod ${action} failed (attempt ${attempt}, state=${st}); retrying in 15s."
    sleep 15
  done
  log "ERROR: failed to ${action} pod ${POD_ID} after 5 attempts."
  return 1
}

START_TS="$(date +%s)"
DEADLINE_TS=$((START_TS + MAX_MIN * 60))
NOT_FOUND_STREAK=0
DEAD_TMUX_STREAK=0
log "Watchdog started pid=$$ pod=${POD_ID} session=${SESSION} max_min=${MAX_MIN} delete_on_verified=${DELETE_ON_VERIFIED}"

while true; do
  POD_ST="$(query_pod_state)"
  if [[ "$POD_ST" == "NOT_FOUND" ]]; then
    NOT_FOUND_STREAK=$((NOT_FOUND_STREAK + 1))
    if [[ "$NOT_FOUND_STREAK" -ge 3 ]]; then
      log "Pod ${POD_ID} confirmed deleted (${NOT_FOUND_STREAK}x NOT_FOUND); exiting watchdog."
      cleanup_local_state
      exit 0
    fi
    sleep 20
    continue
  else
    NOT_FOUND_STREAK=0
  fi

  if [[ "$POD_ST" == "EXITED" ]]; then
    log "Pod ${POD_ID} is EXITED; cleaning local state and exiting watchdog."
    cleanup_local_state
    exit 0
  fi

  NOW_TS="$(date +%s)"
  if [[ "$NOW_TS" -ge "$DEADLINE_TS" ]]; then
    log "Hard deadline (${MAX_MIN}m) reached; archiving logs and stopping pod ${POD_ID}."
    preserve_logs
    if terminate_pod_with_retry stop; then
      cleanup_local_state
      exit 0
    fi
    sleep 60
    continue
  fi

  REMOTE_PROBE="$(ssh "${SSH_OPTS[@]}" "root@${POD_IP}" "
    if [[ -f /workspace/outputs/$(printf '%q' "$SESSION").done ]]; then
      grep -E '^BACKUP_OK=' /workspace/outputs/$(printf '%q' "$SESSION").done | head -n 1
    elif tmux has-session -t $(printf '%q' "$SESSION") 2>/dev/null; then
      echo RUNNING
    else
      echo TMUX_GONE
    fi
  " 2>/dev/null || echo SSH_ERR)"

  if [[ "$REMOTE_PROBE" == "BACKUP_OK=1" ]]; then
    preserve_logs
    if [[ "$DELETE_ON_VERIFIED" -eq 1 ]]; then
      log "Verified NAS backup; deleting pod ${POD_ID}."
      if terminate_pod_with_retry delete; then
        cleanup_local_state
        exit 0
      fi
    else
      log "Verified NAS backup; stopping pod ${POD_ID}."
      if terminate_pod_with_retry stop; then
        cleanup_local_state
        exit 0
      fi
    fi
  elif [[ "$REMOTE_PROBE" == "BACKUP_OK=0" ]]; then
    log "Job finished without verified NAS backup; archiving logs and stopping pod ${POD_ID}."
    preserve_logs
    if terminate_pod_with_retry stop; then
      cleanup_local_state
      exit 0
    fi
  elif [[ "$REMOTE_PROBE" == "TMUX_GONE" ]]; then
    DEAD_TMUX_STREAK=$((DEAD_TMUX_STREAK + 1))
    if [[ "$DEAD_TMUX_STREAK" -ge 2 ]]; then
      log "tmux session '${SESSION}' vanished without sentinel (OOM/crash); archiving logs and stopping pod ${POD_ID}."
      preserve_logs
      if terminate_pod_with_retry stop; then
        cleanup_local_state
        exit 0
      fi
    fi
  else
    DEAD_TMUX_STREAK=0
  fi

  sleep 60
done
