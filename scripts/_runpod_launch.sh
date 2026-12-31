#!/usr/bin/env bash
set -euo pipefail

AUTO_STOP=0
MAX_MIN=180
NAS_BACKUP=""
NAS_BASE=""
NAS_LOG_BASE=""
PROJECT_NAME=""
STOP_GRACE_SEC="${RUNPOD_STOP_GRACE_SEC:-20}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --auto-stop) AUTO_STOP=1; shift ;;
    --max-min) MAX_MIN="$2"; shift 2 ;;
    --nas-backup) NAS_BACKUP="${2#/}"; NAS_BACKUP="${NAS_BACKUP%/}"; shift 2 ;;
    --nas-base) NAS_BASE="${2%/}"; shift 2 ;;
    --nas-log-base) NAS_LOG_BASE="${2%/}"; shift 2 ;;
    --project) PROJECT_NAME="$2"; shift 2 ;;
    *) break ;;
  esac
done

if [[ $# -lt 4 ]]; then
  echo "Usage: $0 [--auto-stop] [--max-min 180] [--nas-backup <subpath>] [--nas-base <uri>] [--nas-log-base <uri>] [--project <name>] <ssh_host> <ssh_port> <tmux_session> <command...>" >&2
  exit 2
fi

HOST="$1"
PORT="$2"
SESSION="$3"
shift 3

PROJECT_NAME="${PROJECT_NAME:-$(basename "$PWD")}"
REMOTE_PROJ="/root/Development/${PROJECT_NAME}"

QUOTED_CMD=""
for arg in "$@"; do
  QUOTED_CMD+="$(printf '%q ' "$arg")"
done

SSH_KEY="${RUNPOD_SSH_KEY:-$HOME/.ssh/id_ed25519}"
KNOWN_HOSTS_FILE="${RUNPOD_KNOWN_HOSTS:-/tmp/runpod_known_hosts}"
SSH_OPTS=(-i "$SSH_KEY" -p "$PORT" -o BatchMode=yes -o ConnectTimeout=10 -o StrictHostKeyChecking=accept-new -o "UserKnownHostsFile=${KNOWN_HOSTS_FILE}")

TS="$(date +%Y%m%d-%H%M%S)"
LOG_PATH="/root/logs/${SESSION}_${TS}.log"
DONE_FILE="/workspace/outputs/${SESSION}.done"
JOB_SCRIPT="/tmp/runpod_job_${SESSION}.sh"

JOB_BODY="$(cat <<EOF
#!/usr/bin/env bash
set -o pipefail
cd $(printf '%q' "$REMOTE_PROJ")
source .runpod_env

# Load pod-scoped RUNPOD_POD_ID and RUNPOD_API_KEY from PID 1 environment (not inherited by non-login SSH shells).
if [[ -r /proc/1/environ ]]; then
  _rp_id="\$(tr '\0' '\n' < /proc/1/environ | awk -F= '\$1=="RUNPOD_POD_ID"{print \$2; exit}')"
  _rp_key="\$(tr '\0' '\n' < /proc/1/environ | awk -F= '\$1=="RUNPOD_API_KEY"{print \$2; exit}')"
  [[ -n "\$_rp_id" ]] && export RUNPOD_POD_ID="\$_rp_id"
  [[ -n "\$_rp_key" ]] && export RUNPOD_API_KEY="\$_rp_key"
fi

LOG_PATH=$(printf '%q' "$LOG_PATH")
DONE_FILE=$(printf '%q' "$DONE_FILE")
NAS_BACKUP=$(printf '%q' "$NAS_BACKUP")
NAS_BASE=$(printf '%q' "$NAS_BASE")
NAS_LOG_BASE=$(printf '%q' "$NAS_LOG_BASE")
AUTO_STOP=$(printf '%q' "$AUTO_STOP")
MAX_MIN=$(printf '%q' "$MAX_MIN")
STOP_GRACE_SEC=$(printf '%q' "$STOP_GRACE_SEC")

mkdir -p /root/logs /workspace/outputs
rm -f "\$DONE_FILE"
ln -sfn "\$LOG_PATH" "/workspace/outputs/$(printf '%s' "$SESSION").log"

{
  echo "============================================================"
  echo "[gpu-run] Started : \$(date -Iseconds)"
  echo "[gpu-run] Host    : runpod (\${RUNPOD_POD_ID:-unknown})"
  echo "[gpu-run] Session : $(printf '%s' "$SESSION")"
  echo "[gpu-run] Workdir : ${REMOTE_PROJ}"
  echo "[gpu-run] MaxMin  : \${MAX_MIN}m | AutoStop: \${AUTO_STOP}"
  echo "[gpu-run] Command : ${QUOTED_CMD}"
  echo "============================================================"
} > "\$LOG_PATH"

set +e
if [[ "\$MAX_MIN" -gt 0 ]] && command -v timeout >/dev/null 2>&1; then
  timeout --signal=TERM --kill-after=60 "\${MAX_MIN}m" bash -lc $(printf '%q' "$QUOTED_CMD") 2>&1 | tee -a "\$LOG_PATH"
  rc=\${PIPESTATUS[0]}
else
  { ${QUOTED_CMD}; } 2>&1 | tee -a "\$LOG_PATH"
  rc=\${PIPESTATUS[0]}
fi
set -e

{
  echo "============================================================"
  echo "[gpu-run] Finished: \$(date -Iseconds) | Exit code: \${rc}"
  echo "============================================================"
} | tee -a "\$LOG_PATH"

BACKUP_OK=0
if [[ -n "\$NAS_BACKUP" && -n "\$NAS_BASE" && "\$rc" -eq 0 ]]; then
  echo "[auto-backup] uploading /workspace/outputs/\${NAS_BACKUP} -> \${NAS_BASE}/\${NAS_BACKUP}" | tee -a "\$LOG_PATH"
  if command -v rclone >/dev/null 2>&1 \
     && rclone copy --exclude 'vit_cache_*.pt' "/workspace/outputs/\${NAS_BACKUP}" "\${NAS_BASE}/\${NAS_BACKUP}" >> "\$LOG_PATH" 2>&1 \
     && rclone check --size-only --exclude 'vit_cache_*.pt' "/workspace/outputs/\${NAS_BACKUP}" "\${NAS_BASE}/\${NAS_BACKUP}" >> "\$LOG_PATH" 2>&1; then
    echo "[auto-backup] VERIFIED on NAS" | tee -a "\$LOG_PATH"
    BACKUP_OK=1
  else
    echo "[auto-backup] FAILED — keeping pod volume for recovery" | tee -a "\$LOG_PATH"
    BACKUP_OK=0
  fi
fi

if [[ -n "\$NAS_LOG_BASE" ]] && command -v rclone >/dev/null 2>&1; then
  rclone copy "\$LOG_PATH" "\$NAS_LOG_BASE" >/dev/null 2>&1 || true
fi

printf 'BACKUP_OK=%s\nEXIT_CODE=%s\n' "\$BACKUP_OK" "\$rc" > "\$DONE_FILE"

if [[ "\$AUTO_STOP" -eq 1 ]] && command -v runpodctl >/dev/null 2>&1 && [[ -n "\${RUNPOD_POD_ID:-}" ]]; then
  if [[ -n "\${RUNPOD_API_KEY:-}" ]]; then
    runpodctl config --apiKey "\$RUNPOD_API_KEY" >/dev/null 2>&1 || true
  fi
  if [[ "\$rc" -eq 0 && -n "\$NAS_BACKUP" && "\$BACKUP_OK" -eq 1 ]]; then
    echo "[auto-cleanup] NAS verified; self-deleting pod \${RUNPOD_POD_ID} in \${STOP_GRACE_SEC}s..." | tee -a "\$LOG_PATH"
    sleep "\$STOP_GRACE_SEC"
    runpodctl remove pod "\$RUNPOD_POD_ID" >> "\$LOG_PATH" 2>&1 \
      || runpodctl stop pod "\$RUNPOD_POD_ID" >> "\$LOG_PATH" 2>&1 || true
  else
    echo "[auto-stop] self-stopping pod \${RUNPOD_POD_ID} (rc=\${rc}, backup_ok=\${BACKUP_OK}) to halt GPU billing..." | tee -a "\$LOG_PATH"
    sleep 5
    runpodctl stop pod "\$RUNPOD_POD_ID" >> "\$LOG_PATH" 2>&1 || true
  fi
fi
EOF
)"

printf '%s\n' "$JOB_BODY" | ssh "${SSH_OPTS[@]}" "root@${HOST}" \
  "cat > $(printf '%q' "$JOB_SCRIPT") && chmod +x $(printf '%q' "$JOB_SCRIPT") && tmux kill-session -t $(printf '%q' "$SESSION") 2>/dev/null || true; tmux new-session -d -s $(printf '%q' "$SESSION") bash $(printf '%q' "$JOB_SCRIPT") && tmux ls"
