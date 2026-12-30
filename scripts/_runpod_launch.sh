#!/usr/bin/env bash
set -euo pipefail

AUTO_STOP=0
NAS_BACKUP=""
NAS_BASE=""
NAS_LOG_BASE=""
PROJECT_NAME=""
STOP_GRACE_SEC="${RUNPOD_STOP_GRACE_SEC:-120}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --auto-stop) AUTO_STOP=1; shift ;;
    --nas-backup) NAS_BACKUP="${2#/}"; NAS_BACKUP="${NAS_BACKUP%/}"; shift 2 ;;
    --nas-base) NAS_BASE="${2%/}"; shift 2 ;;
    --nas-log-base) NAS_LOG_BASE="${2%/}"; shift 2 ;;
    --project) PROJECT_NAME="$2"; shift 2 ;;
    *) break ;;
  esac
done

if [[ $# -lt 4 ]]; then
  echo "Usage: $0 [--auto-stop] [--nas-backup <subpath>] [--nas-base <uri>] [--nas-log-base <uri>] [--project <name>] <ssh_host> <ssh_port> <tmux_session> <command...>" >&2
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

LOG_PATH=$(printf '%q' "$LOG_PATH")
DONE_FILE=$(printf '%q' "$DONE_FILE")
NAS_BACKUP=$(printf '%q' "$NAS_BACKUP")
NAS_BASE=$(printf '%q' "$NAS_BASE")
NAS_LOG_BASE=$(printf '%q' "$NAS_LOG_BASE")
AUTO_STOP=$(printf '%q' "$AUTO_STOP")
STOP_GRACE_SEC=$(printf '%q' "$STOP_GRACE_SEC")

mkdir -p /root/logs /workspace/outputs
rm -f "\$DONE_FILE"
ln -sfn "\$LOG_PATH" "/workspace/outputs/$(printf '%s' "$SESSION").log"

{
  echo "============================================================"
  echo "[gpu-run] Started : \$(date -Iseconds)"
  echo "[gpu-run] Host    : runpod"
  echo "[gpu-run] Session : $(printf '%s' "$SESSION")"
  echo "[gpu-run] Workdir : ${REMOTE_PROJ}"
  echo "[gpu-run] GPUs    : 0"
  echo "[gpu-run] Command : ${QUOTED_CMD}"
  echo "============================================================"
} > "\$LOG_PATH"

set +e
{ ${QUOTED_CMD}; } 2>&1 | tee -a "\$LOG_PATH"
rc=\${PIPESTATUS[0]}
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

if [[ "\$AUTO_STOP" -eq 1 ]]; then
  if [[ -z "\$NAS_BACKUP" || "\$BACKUP_OK" -eq 1 ]]; then
    sleep "\$STOP_GRACE_SEC"
    echo "[auto-stop] fallback stopping pod \${RUNPOD_POD_ID:-}" | tee -a "\$LOG_PATH"
    if command -v runpodctl >/dev/null 2>&1 && [[ -n "\${RUNPOD_POD_ID:-}" ]]; then
      runpodctl pod stop "\$RUNPOD_POD_ID" || runpodctl stop pod "\$RUNPOD_POD_ID" || true
    fi
  fi
fi
EOF
)"

printf '%s\n' "$JOB_BODY" | ssh "${SSH_OPTS[@]}" "root@${HOST}" "cat > $(printf '%q' "$JOB_SCRIPT") && chmod +x $(printf '%q' "$JOB_SCRIPT") && tmux kill-session -t $(printf '%q' "$SESSION") 2>/dev/null || true; tmux new-session -d -s $(printf '%q' "$SESSION") $(printf '%q' "bash ${JOB_SCRIPT}") && tmux ls"
