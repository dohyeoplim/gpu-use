#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 4 ]]; then
  echo "Usage: $0 <ssh_host> <ssh_port> <project_dir> <project_name> [min_mbps] [extra_pkgs] [setup_hook]" >&2
  exit 2
fi

HOST="$1"
PORT="$2"
PROJECT_DIR="$3"
PROJECT_NAME="$4"
MIN_MBPS="${5:-25}"
EXTRA_PKGS="${6:-}"
SETUP_HOOK="${7:-}"

GPU_USE_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SSH_KEY="${RUNPOD_SSH_KEY:-$HOME/.ssh/id_ed25519}"
KNOWN_HOSTS_FILE="${RUNPOD_KNOWN_HOSTS:-/tmp/runpod_known_hosts}"
SSH_OPTS=(-i "$SSH_KEY" -p "$PORT" -o BatchMode=yes -o ConnectTimeout=10 -o StrictHostKeyChecking=accept-new -o "UserKnownHostsFile=${KNOWN_HOSTS_FILE}")
REMOTE_PROJ="/root/Development/${PROJECT_NAME}"

ssh-keygen -R "[${HOST}]:${PORT}" -f "$KNOWN_HOSTS_FILE" >/dev/null 2>&1 || true

echo "[1/4] Checking GPU and HuggingFace CDN download speed (floor=${MIN_MBPS} MB/s)..."
SPEED_OUT="$(ssh "${SSH_OPTS[@]}" "root@${HOST}" "bash -lc '
  export PATH=\"/opt/conda/bin:/venv/main/bin:\$HOME/.local/bin:/usr/local/bin:/usr/bin:/bin:\$PATH\"
  nvidia-smi --query-gpu=name,memory.total --format=csv,noheader
  python3 -c \"import torch; print(torch.__version__, torch.cuda.is_available())\" 2>/dev/null || true
  stats=\$(curl -4 -fsSL --max-time 15 -r 0-41943039 -w \"%{size_download} %{speed_download}\" -o /dev/null https://huggingface.co/datasets/MLL-Lab/MindCube/resolve/main/data.zip || echo \"0 0\")
  python3 -c \"
import sys
parts = sys.argv[1].split()
sz = float(parts[0]) if len(parts) > 0 else 0.0
sp = float(parts[1]) if len(parts) > 1 else 0.0
mbps = sp / 1048576.0
print(f\\\"HF_SPEED_MBPS={mbps:.1f} (bytes={int(sz)})\\\")
if sz < 1048576:
    raise SystemExit(1)
if mbps < float(sys.argv[2]):
    raise SystemExit(42)
\" \"\$stats\" \"${MIN_MBPS}\"
'")" || {
  rc=$?
  echo "$SPEED_OUT"
  if [[ $rc -eq 42 ]]; then
    echo "SLOW_HOST: below ${MIN_MBPS} MB/s — terminate this pod and pick a US/CA datacenter." >&2
  fi
  exit $rc
}
echo "$SPEED_OUT"

echo "[2/4] Syncing project '${PROJECT_NAME}' to local NVMe ${REMOTE_PROJ}..."
SYNC_ITEMS=()
for cand in pyproject.toml uv.lock requirements.txt src tests configs; do
  if [[ -e "${PROJECT_DIR}/${cand}" ]]; then
    SYNC_ITEMS+=("$cand")
  fi
done
ssh "${SSH_OPTS[@]}" "root@${HOST}" "mkdir -p $(printf '%q' "$REMOTE_PROJ")/data /root/bin /root/logs /workspace/outputs /tmp/hf_cache/hub /tmp/uv && ln -sfn /workspace/outputs $(printf '%q' "$REMOTE_PROJ")/outputs"
if [[ "${#SYNC_ITEMS[@]}" -gt 0 ]]; then
  COPYFILE_DISABLE=1 tar --no-xattrs --no-mac-metadata --exclude='__pycache__' --exclude='*.pyc' --exclude='.git' \
    -czf - -C "$PROJECT_DIR" "${SYNC_ITEMS[@]}" \
    | ssh "${SSH_OPTS[@]}" "root@${HOST}" "tar --warning=no-unknown-keyword -xzf - -C $(printf '%q' "$REMOTE_PROJ")"
fi

GPU_USE_BIN="${GPU_USE_ROOT}/remote/bin"
if [[ -d "$GPU_USE_BIN" ]]; then
  COPYFILE_DISABLE=1 tar --no-xattrs --no-mac-metadata --exclude='__pycache__' --exclude='*.pyc' -czf - -C "$GPU_USE_BIN" . \
    | ssh "${SSH_OPTS[@]}" "root@${HOST}" 'tar --warning=no-unknown-keyword -xzf - -C /root/bin && chmod +x /root/bin/gpu-*'
fi

HF_TOKEN_FILE="${HF_TOKEN_PATH:-$HOME/.cache/huggingface/token}"
if [[ -s "$HF_TOKEN_FILE" ]]; then
  ssh "${SSH_OPTS[@]}" "root@${HOST}" 'mkdir -p /root/.cache/huggingface && umask 077 && cat > /root/.cache/huggingface/token && chmod 600 /root/.cache/huggingface/token' < "$HF_TOKEN_FILE"
fi

RCLONE_CONF_FILE="${RCLONE_CONF_PATH:-$HOME/.config/rclone/rclone.conf}"
if [[ -s "$RCLONE_CONF_FILE" ]]; then
  NAS_RCLONE_ONLY="$(python3 - "$RCLONE_CONF_FILE" <<'PY'
import configparser, io, sys
cp = configparser.ConfigParser()
cp.read(sys.argv[1], encoding="utf-8")
if "nas" not in cp:
    raise SystemExit(0)
out = configparser.ConfigParser()
out["nas"] = {k: v for k, v in cp["nas"].items() if k.lower() != "known_hosts_file"}
buf = io.StringIO()
out.write(buf)
sys.stdout.write(buf.getvalue())
PY
)"
  if [[ -n "$NAS_RCLONE_ONLY" ]]; then
    printf '%s' "$NAS_RCLONE_ONLY" | ssh "${SSH_OPTS[@]}" "root@${HOST}" 'mkdir -p /root/.config/rclone && umask 077 && cat > /root/.config/rclone/rclone.conf && chmod 600 /root/.config/rclone/rclone.conf'
  else
    echo "Warning: [nas] section not found in ${RCLONE_CONF_FILE}; on-pod NAS backup will be unavailable." >&2
  fi
fi

echo "[3/4] Installing base tools and Python dependencies via uv on local NVMe..."
TARGET_TZ="${GPU_TIMEZONE:-}"
if [[ -z "$TARGET_TZ" && -L /etc/localtime ]]; then
  TARGET_TZ="$(readlink /etc/localtime | sed 's|.*/zoneinfo/||')"
fi
TARGET_TZ="${TARGET_TZ:-Asia/Seoul}"
EXTRA_PKGS_B64="$(printf '%s' "$EXTRA_PKGS" | base64 | tr -d '\n')"
ssh "${SSH_OPTS[@]}" "root@${HOST}" "bash -lc '
  set -euo pipefail
  export PATH=\"/opt/conda/bin:/venv/main/bin:\$HOME/.local/bin:/usr/local/bin:/usr/bin:/bin:\$PATH\"
  missing=0
  for cmd in tmux unzip rsync rclone; do
    command -v \"\$cmd\" >/dev/null 2>&1 || missing=1
  done
  if [[ ! -f /usr/share/zoneinfo/${TARGET_TZ} ]]; then
    missing=1
  fi
  if [[ \"\$missing\" -eq 1 ]]; then
    apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq tmux unzip rsync rclone tzdata >/dev/null
  fi
  if [[ -f /usr/share/zoneinfo/${TARGET_TZ} ]]; then
    ln -snf /usr/share/zoneinfo/${TARGET_TZ} /etc/localtime
    printf \"%s\\n\" \"${TARGET_TZ}\" > /etc/timezone
  fi
  command -v uv >/dev/null || curl -4 -LsSf https://astral.sh/uv/install.sh | sh >/dev/null
  cd $(printf '%q' "$REMOTE_PROJ")
  python3 -c \"
lines = []
for pkg in (\\\"torch\\\", \\\"torchvision\\\", \\\"torchaudio\\\"):
    try:
        m = __import__(pkg)
        lines.append(f\\\"{pkg}=={m.__version__}\\\")
    except Exception:
        pass
open(\\\"/tmp/constraints.txt\\\", \\\"w\\\").write(\\\"\\\\n\\\".join(lines) + \\\"\\\\n\\\")
\"
  PY_BIN=\"\$(command -v python3)\"
  UV_CACHE_DIR=/tmp/uv uv pip install -q --python \"\$PY_BIN\" --break-system-packages -c /tmp/constraints.txt hf_transfer
  if [[ -n \"${EXTRA_PKGS_B64}\" ]]; then
    printf \"%s\" \"${EXTRA_PKGS_B64}\" | base64 -d | tr \" \" \"\\n\" | grep -v \"^\$\" > /tmp/extra_pkgs.txt || true
    if [[ -s /tmp/extra_pkgs.txt ]]; then
      UV_CACHE_DIR=/tmp/uv uv pip install -q --python \"\$PY_BIN\" --break-system-packages -c /tmp/constraints.txt -r /tmp/extra_pkgs.txt
    fi
  fi
  if [[ -f pyproject.toml ]]; then
    # Install non-torch project dependencies declared in pyproject.toml.
    python3 - <<\"PY\"
import tomllib
from pathlib import Path
data = tomllib.loads(Path(\"pyproject.toml\").read_text(encoding=\"utf-8\"))
deps = [d for d in data.get(\"project\", {}).get(\"dependencies\", []) if not d.lower().startswith((\"torch\", \"torchvision\", \"torchaudio\"))]
Path(\"/tmp/proj_deps.txt\").write_text(\"\\n\".join(deps) + (\"\\n\" if deps else \"\"), encoding=\"utf-8\")
PY
    if [[ -s /tmp/proj_deps.txt ]]; then
      UV_CACHE_DIR=/tmp/uv uv pip install -q --python \"\$PY_BIN\" --break-system-packages -c /tmp/constraints.txt -r /tmp/proj_deps.txt
    fi
  elif [[ -f requirements.txt ]]; then
    grep -viE \"^(torch|torchvision|torchaudio)([=<>!~ ]|\$)\" requirements.txt > /tmp/proj_deps.txt || true
    if [[ -s /tmp/proj_deps.txt ]]; then
      UV_CACHE_DIR=/tmp/uv uv pip install -q --python \"\$PY_BIN\" --break-system-packages -c /tmp/constraints.txt -r /tmp/proj_deps.txt
    fi
  fi
  cat > $(printf '%q' "$REMOTE_PROJ")/.runpod_env <<\"EOF\"
export PATH=/opt/conda/bin:/venv/main/bin:\$HOME/.local/bin:/usr/local/bin:/usr/bin:/bin:\$PATH
export TZ=${TARGET_TZ}
export PYTHONPATH=${REMOTE_PROJ}/src:${REMOTE_PROJ}
export HF_HOME=/tmp/hf_cache
export HF_HUB_CACHE=/tmp/hf_cache/hub
export HF_HUB_DISABLE_XET=1
export HF_HUB_ENABLE_HF_TRANSFER=1
export TOKENIZERS_PARALLELISM=false
export OMP_NUM_THREADS=8
export MKL_NUM_THREADS=8
if [[ -s /root/.cache/huggingface/token ]]; then
  export HF_TOKEN=\"\$(cat /root/.cache/huggingface/token)\"
fi
EOF
'"

echo "[4/4] Running optional setup hook..."
if [[ -n "$SETUP_HOOK" && -f "$SETUP_HOOK" ]]; then
  ssh "${SSH_OPTS[@]}" "root@${HOST}" "cd $(printf '%q' "$REMOTE_PROJ") && source .runpod_env && bash -s" < "$SETUP_HOOK"
else
  echo "No setup hook specified (pass --setup-hook <script.sh> to fetch datasets)."
fi
echo "RUNPOD_BOOTSTRAP_OK"
