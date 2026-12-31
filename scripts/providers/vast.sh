#!/usr/bin/env bash
# Vast.ai ephemeral GPU provider for gpu-cloud (verified US/CA hosts, HF speed gate, NAS backup, multi-slot).
set -euo pipefail

SELF_PATH="$(python3 -c 'import os,sys; print(os.path.realpath(sys.argv[1]))' "$0")"
SCRIPT_DIR="$(cd "$(dirname "$SELF_PATH")/.." && pwd)"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/_common.sh"

STATE_DIR="${HOME}/.cache/gpu-use"
mkdir -p "$STATE_DIR"
POD_SLOT="default"
STATE_FILE="${STATE_DIR}/vast_active.env"
HOST_ALIAS="vast"
SSH_KEY="${RUNPOD_SSH_KEY:-$HOME/.ssh/id_ed25519}"
KNOWN_HOSTS_FILE="${RUNPOD_KNOWN_HOSTS:-/tmp/runpod_known_hosts}"

require_vastai() {
  if ! command -v vastai >/dev/null 2>&1; then
    echo "vastai CLI not found. Install with: uv tool install vastai" >&2
    exit 1
  fi
}

set_pod_slot() {
  local slot="${1:-default}"
  if [[ -z "$slot" || "$slot" == "default" ]]; then
    POD_SLOT="default"
    STATE_FILE="${STATE_DIR}/vast_active.env"
    HOST_ALIAS="vast"
    return 0
  fi
  if [[ "$slot" == "active" ]]; then
    echo "Slot name 'active' is reserved (use default or another name)." >&2
    exit 2
  fi
  if [[ ! "$slot" =~ ^[a-zA-Z0-9_-]+$ ]]; then
    echo "Invalid --name slot '${slot}' (allowed: a-zA-Z0-9_-)." >&2
    exit 2
  fi
  POD_SLOT="$slot"
  STATE_FILE="${STATE_DIR}/vast_${slot}.env"
  HOST_ALIAS="vast-${slot}"
}

resolve_nas_prefix() {
  local proj="$1"
  GPU_USE_ROOT="$GPU_USE_ROOT" python3 - "$proj" <<'PY'
import json, os, subprocess, sys
proj = sys.argv[1]
try:
    out = subprocess.check_output(
        ["python3", os.path.join(os.environ["GPU_USE_ROOT"], "scripts", "_hosts.py"), "nas"],
        text=True,
    )
    nas = json.loads(out)
    rem = nas.get("rclone_remote") or "nas"
    root = (nas.get("remote_root") or "research").strip("/")
    print(f"{rem}:{root}/{proj}")
except Exception:
    print("")
PY
}

usage() {
  cat <<'EOF'
Usage:
  gpu-cloud --provider vast stock [--gpu "<substring>"] [--min-vram 48] [--region US,CA]
  gpu-cloud --provider vast [--name <slot>] up [--offer <id> | --gpu "<substring>" --min-vram 48] [--disk 100] [--image <docker_img>] [--min-mbps 25] [--extra-pkgs "..."] [--setup-hook <script.sh>] [--yes]
  gpu-cloud --provider vast [--name <slot>] sync [--project <name>]
  gpu-cloud --provider vast [--name <slot>] run [--no-auto-stop] [--max-min 180] [--nas-backup <subpath>] [--nas-root <path>] [--project <name>] <session> -- <command...>
  gpu-cloud --provider vast [--name <slot>] logs <session> [lines]
  gpu-cloud --provider vast [--name <slot>] pull <remote_outputs_subpath> [local_dir] [--no-nas]
  gpu-cloud --provider vast [--name <slot>] finish <remote_outputs_subpath>
  gpu-cloud --provider vast status
  gpu-cloud --provider vast billing
  gpu-cloud --provider vast [--name <slot>] down [--all]
EOF
}

load_state() {
  if [[ ! -f "$STATE_FILE" ]]; then
    echo "No active Vast.ai state for slot '${POD_SLOT}' at ${STATE_FILE}. Run 'gpu-cloud --provider vast up --yes' first." >&2
    exit 1
  fi
  # shellcheck disable=SC1090
  source "$STATE_FILE"
  SSH_OPTS=(-i "$SSH_KEY" -p "$POD_PORT" -o BatchMode=yes -o ConnectTimeout=10 -o StrictHostKeyChecking=accept-new -o "UserKnownHostsFile=${KNOWN_HOSTS_FILE}")
}

stop_local_watcher() {
  local pid_file="/tmp/vast_watcher_${1}.pid"
  if [[ -f "$pid_file" ]]; then
    local old_pid
    old_pid="$(cat "$pid_file" 2>/dev/null || true)"
    if [[ -n "$old_pid" ]] && kill -0 "$old_pid" 2>/dev/null; then
      kill "$old_pid" 2>/dev/null || true
    fi
    rm -f "$pid_file"
  fi
}

cmd_stock() {
  require_vastai
  local gpu_filter=""
  local min_vram=48
  local regions="US,CA"
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --gpu) gpu_filter="$2"; shift 2 ;;
      --min-vram) min_vram="$2"; shift 2 ;;
      --region) regions="$2"; shift 2 ;;
      *) echo "Unknown flag: $1" >&2; exit 2 ;;
    esac
  done
  local user_json offers_json
  user_json="$(vastai show user --raw 2>/dev/null || echo '{}')"
  offers_json="$(vastai search offers "verified=True rentable=True rented=False num_gpus=1 direct_port_count>=1 gpu_ram>=${min_vram} reliability>=0.98 inet_down>=500 cuda_vers>=12.8" --order 'dph_total' --limit 80 --raw)"
  python3 - "$user_json" "$offers_json" "$gpu_filter" "$regions" <<'PY'
import json, sys
user = json.loads(sys.argv[1]) if sys.argv[1].strip().startswith("{") else {}
offers = json.loads(sys.argv[2]) if sys.argv[2].strip().startswith("[") else []
gpu_f = sys.argv[3].lower().strip()
reg_set = {r.strip().upper() for r in sys.argv[4].split(",") if r.strip()}

bal = float(user.get("balance", 0.0) or 0.0)
print(f"Vast.ai Balance: ${bal:.2f}  (verified=True, rel>=0.98, down>=500Mbps, CUDA>=12.8, regions={','.join(sorted(reg_set))})")
print(f"{'OFFER_ID':>10s}  {'GPU':26s} {'VRAM':>5s} {'$/hr':>7s} {'DOWN':>7s} {'REL':>6s} {'CUDA':>5s}  REGION")
print("-" * 92)
shown = 0
for o in offers:
    geo = str(o.get("geolocation") or "")
    cc = geo.rsplit(",", 1)[-1].strip().upper() if "," in geo else geo.upper()
    if reg_set and cc not in reg_set:
        continue
    gname = str(o.get("gpu_name") or "")
    if gpu_f and gpu_f not in gname.lower():
        continue
    vram = round(float(o.get("gpu_ram", 0) or 0) / 1024)
    dph = float(o.get("dph_total", 0) or 0)
    down = round(float(o.get("inet_down", 0) or 0))
    rel = float(o.get("reliability2", o.get("reliability", 0)) or 0)
    cuda = str(o.get("cuda_max_good") or "")
    print(f"{str(o.get('id')):>10s}  {gname[:26]:26s} {vram:>4d}G ${dph:>6.2f} {down:>5d}M {rel:>6.3f} {cuda:>5s}  {geo}")
    shown += 1
    if shown >= 15:
        break
if shown == 0:
    print("No matching verified offers found.")
PY
}

cmd_up() {
  require_vastai
  local offer_id=""
  local gpu_filter=""
  local min_vram=48
  local regions="US,CA"
  local disk_gb=120
  local image="pytorch/pytorch:2.8.0-cuda12.8-cudnn9-devel"
  local min_mbps=25
  local proj_name="$(basename "$PWD")"
  local extra_pkgs="${GPU_RUNPOD_EXTRA_PKGS:-}"
  local setup_hook=""
  local confirm=0

  while [[ $# -gt 0 ]]; do
    case "$1" in
      --offer) offer_id="$2"; shift 2 ;;
      --gpu) gpu_filter="$2"; shift 2 ;;
      --min-vram) min_vram="$2"; shift 2 ;;
      --region) regions="$2"; shift 2 ;;
      --disk) disk_gb="$2"; shift 2 ;;
      --image) image="$2"; shift 2 ;;
      --min-mbps) min_mbps="$2"; shift 2 ;;
      --project) proj_name="$2"; shift 2 ;;
      --extra-pkgs) extra_pkgs="$2"; shift 2 ;;
      --setup-hook) setup_hook="$2"; shift 2 ;;
      --name|-N) set_pod_slot "$2"; shift 2 ;;
      --yes) confirm=1; shift ;;
      *) echo "Unknown flag: $1" >&2; exit 2 ;;
    esac
  done

  local picked_json
  if [[ -z "$offer_id" ]]; then
    local offers_json
    offers_json="$(vastai search offers "verified=True rentable=True rented=False num_gpus=1 direct_port_count>=1 gpu_ram>=${min_vram} reliability>=0.98 inet_down>=500 cuda_vers>=12.8" --order 'dph_total' --limit 80 --raw)"
    picked_json="$(python3 - "$offers_json" "$gpu_filter" "$regions" <<'PY'
import json, sys
offers = json.loads(sys.argv[1]) if sys.argv[1].strip().startswith("[") else []
gpu_f = sys.argv[2].lower().strip()
reg_set = {r.strip().upper() for r in sys.argv[3].split(",") if r.strip()}
for o in offers:
    geo = str(o.get("geolocation") or "")
    cc = geo.rsplit(",", 1)[-1].strip().upper() if "," in geo else geo.upper()
    if reg_set and cc not in reg_set:
        continue
    gname = str(o.get("gpu_name") or "")
    if gpu_f and gpu_f not in gname.lower():
        continue
    print(json.dumps(o))
    raise SystemExit(0)
raise SystemExit(1)
PY
)" || { echo "No matching verified Vast.ai offers found (min_vram=${min_vram}GB, gpu='${gpu_filter}', regions=${regions})." >&2; exit 1; }
    offer_id="$(python3 -c 'import json,sys; print(json.loads(sys.argv[1])["id"])' "$picked_json")"
  else
    picked_json="$(vastai search offers "id=${offer_id}" --raw | python3 -c 'import json,sys; arr=json.load(sys.stdin); print(json.dumps(arr[0]) if arr else "{}")')"
  fi

  local gpu_name dph geo
  gpu_name="$(python3 -c 'import json,sys; print(json.loads(sys.argv[1]).get("gpu_name","GPU"))' "$picked_json")"
  dph="$(python3 -c 'import json,sys; v=float(json.loads(sys.argv[1]).get("dph_total",0)); print("%.2f" % v)' "$picked_json")"
  geo="$(python3 -c 'import json,sys; print(json.loads(sys.argv[1]).get("geolocation","unknown"))' "$picked_json")"

  local label="$proj_name"
  [[ "$POD_SLOT" != "default" ]] && label="${proj_name}-${POD_SLOT}"

  if [[ "$confirm" -ne 1 ]]; then
    echo "Dry-run (pass --yes to provision on Vast.ai):"
    echo "  Slot     : ${POD_SLOT} (host alias: ${HOST_ALIAS})"
    echo "  Offer    : ${offer_id} | ${gpu_name} (\$${dph}/hr, ${geo})"
    echo "  Image    : ${image} | Disk ${disk_gb}GB | Speed gate >= ${min_mbps} MB/s"
    echo "  Command  : vastai create instance ${offer_id} --image ${image} --disk ${disk_gb} --ssh --direct --cancel-unavail --label ${label}"
    exit 0
  fi

  if [[ -f "$STATE_FILE" ]]; then
    local existing_id
    existing_id="$(grep -E '^POD_ID=' "$STATE_FILE" | head -n 1 | cut -d= -f2 || true)"
    if [[ -n "$existing_id" ]] && vastai show instance "$existing_id" --raw >/dev/null 2>&1; then
      echo "Refusing to create a new Vast.ai instance in slot '${POD_SLOT}': ${existing_id} still exists. Use another --name <slot> or run 'gpu-cloud --provider vast --name ${POD_SLOT} down' first." >&2
      exit 1
    fi
    rm -f "$STATE_FILE"
  fi

  echo "Creating Vast.ai instance from offer ${offer_id} (${gpu_name}, \$${dph}/hr, ${geo})..."
  local create_out
  create_out="$(vastai create instance "$offer_id" --image "$image" --disk "$disk_gb" --ssh --direct --cancel-unavail --label "$label" --raw)"
  local inst_id
  inst_id="$(python3 - "$create_out" <<'PY'
import json, sys
d = json.loads(sys.argv[1])
cid = d.get("new_contract") or d.get("id")
if not cid:
    print("ERROR creating Vast.ai instance:", d, file=sys.stderr)
    raise SystemExit(1)
print(cid)
PY
)"
  echo "Instance ${inst_id} created; waiting for running state and SSH (timeout 5m)..."

  local pod_ip="" pod_port=""
  local deadline=$(( $(date +%s) + 300 ))
  while [[ "$(date +%s)" -lt "$deadline" ]]; do
    local info
    info="$(vastai show instance "$inst_id" --raw 2>/dev/null || echo '{}')"
    local parsed
    parsed="$(python3 - "$info" <<'PY'
import json, sys
d = json.loads(sys.argv[1]) if sys.argv[1].strip().startswith("{") else {}
st = str(d.get("actual_status") or d.get("cur_state") or "")
ip = str(d.get("public_ipaddr") or d.get("ssh_host") or "")
ports = d.get("ports") or {}
p22 = ports.get("22/tcp")
port = ""
if isinstance(p22, list) and p22 and isinstance(p22[0], dict):
    port = str(p22[0].get("HostPort") or "")
if not port:
    port = str(d.get("ssh_port") or "")
print(f"{st}|{ip}|{port}")
PY
)"
    IFS="|" read -r st ip port <<< "$parsed"
    if [[ "$st" == "running" && -n "$ip" && -n "$port" ]]; then
      if ssh -i "$SSH_KEY" -p "$port" -o BatchMode=yes -o ConnectTimeout=5 -o StrictHostKeyChecking=accept-new -o "UserKnownHostsFile=${KNOWN_HOSTS_FILE}" "root@${ip}" "echo ok" >/dev/null 2>&1; then
        pod_ip="$ip"
        pod_port="$port"
        break
      fi
    fi
    sleep 6
  done

  if [[ -z "$pod_ip" || -z "$pod_port" ]]; then
    echo "ERROR: Vast.ai instance ${inst_id} did not become SSH-ready in 5m; destroying to avoid billing." >&2
    vastai destroy instance "$inst_id" -y >/dev/null 2>&1 || true
    exit 1
  fi

  python3 - "$inst_id" "$pod_ip" "$pod_port" "$geo" "$gpu_name" "$proj_name" > "$STATE_FILE" <<'PY'
import shlex, sys
pid, ip, port, dc, gpu, proj = sys.argv[1:7]
print(f"POD_ID={shlex.quote(pid)}")
print(f"POD_IP={shlex.quote(ip)}")
print(f"POD_PORT={shlex.quote(port)}")
print(f"POD_DC={shlex.quote(dc)}")
print(f"POD_GPU={shlex.quote(gpu)}")
print(f"POD_PROJECT={shlex.quote(proj)}")
PY

  echo "Instance ready: slot=${POD_SLOT} alias=${HOST_ALIAS} id=${inst_id} geo=${geo} ssh=root@${pod_ip}:${pod_port}"
  if command -v gpu-host >/dev/null 2>&1; then
    gpu-host set "$HOST_ALIAS" --ssh-host "$pod_ip" --ssh-port "$pod_port" --ssh-user root --ephemeral --enable >/dev/null || true
  fi

  set +e
  "${SCRIPT_DIR}/_runpod_bootstrap.sh" "$pod_ip" "$pod_port" "$PWD" "$proj_name" "$min_mbps" "$extra_pkgs" "$setup_hook"
  local rc=$?
  set -e
  if [[ "$rc" -eq 42 ]]; then
    echo "Auto-destroying slow Vast.ai instance ${inst_id} (${geo})..." >&2
    vastai destroy instance "$inst_id" -y >/dev/null 2>&1 || true
    if command -v gpu-host >/dev/null 2>&1; then
      gpu-host set "$HOST_ALIAS" --disable >/dev/null || true
    fi
    rm -f "$STATE_FILE"
    exit 42
  elif [[ "$rc" -ne 0 ]]; then
    echo "Bootstrap failed (rc=${rc}); instance ${inst_id} is still running. Delete with: gpu-cloud --provider vast --name ${POD_SLOT} down" >&2
    exit "$rc"
  fi
}

cmd_sync() {
  local proj_name=""
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --name|-N) set_pod_slot "$2"; shift 2 ;;
      --project) proj_name="$2"; shift 2 ;;
      *) shift ;;
    esac
  done
  load_state
  proj_name="${proj_name:-${POD_PROJECT:-$(basename "$PWD")}}"
  local sync_items=()
  for cand in pyproject.toml uv.lock requirements.txt src tests configs; do
    [[ -e "${PWD}/${cand}" ]] && sync_items+=("$cand")
  done
  if [[ "${#sync_items[@]}" -gt 0 ]]; then
    COPYFILE_DISABLE=1 tar --no-xattrs --no-mac-metadata --exclude='__pycache__' --exclude='*.pyc' --exclude='.git' \
      -czf - -C "$PWD" "${sync_items[@]}" \
      | ssh "${SSH_OPTS[@]}" "root@${POD_IP}" \
        "mkdir -p /root/Development/$(printf '%q' "$proj_name") && tar --warning=no-unknown-keyword -xzf - -C /root/Development/$(printf '%q' "$proj_name")"
  fi
  echo "Synced '${proj_name}' to Vast.ai ${POD_ID} (${POD_IP}:${POD_PORT})"
}

cmd_run() {
  require_vastai
  local auto_stop=1
  local max_min=180
  local nas_backup=""
  local proj_name=""
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --name|-N) set_pod_slot "$2"; shift 2 ;;
      --no-auto-stop) auto_stop=0; shift ;;
      --local-watchdog|--no-watchdog) shift ;;
      --max-min) max_min="$2"; shift 2 ;;
      --nas-backup) nas_backup="$2"; shift 2 ;;
      --nas-root) export GPU_NAS_ROOT="${2#/}"; GPU_NAS_ROOT="${GPU_NAS_ROOT%/}"; shift 2 ;;
      --project) proj_name="$2"; shift 2 ;;
      *) break ;;
    esac
  done
  load_state
  proj_name="${proj_name:-${POD_PROJECT:-$(basename "$PWD")}}"
  if [[ $# -lt 3 ]]; then
    echo "Usage: gpu-cloud --provider vast [--name <slot>] run [--no-auto-stop] [--max-min 180] [--nas-backup <subpath>] <session> -- <command...>" >&2
    exit 2
  fi
  local session="$1"
  shift
  [[ "${1:-}" == "--" ]] && shift

  cmd_sync --project "$proj_name"

  local nas_proj nas_base nas_log_base
  nas_proj="$(resolve_nas_prefix "$proj_name")"
  nas_base="${nas_proj:+${nas_proj}/outputs}"
  nas_log_base="${nas_proj:+${nas_proj}/logs/vast}"

  local launch_args=(--project "$proj_name" --max-min "$max_min")
  [[ -n "$nas_backup" ]] && launch_args+=(--nas-backup "$nas_backup")
  [[ -n "$nas_base" ]] && launch_args+=(--nas-base "$nas_base")
  [[ -n "$nas_log_base" ]] && launch_args+=(--nas-log-base "$nas_log_base")

  "${SCRIPT_DIR}/_runpod_launch.sh" "${launch_args[@]}" "$POD_IP" "$POD_PORT" "$session" "$@"

  if [[ "$auto_stop" -eq 1 ]]; then
    stop_local_watcher "$POD_ID"
    local del_flag=0
    [[ -n "$nas_backup" && -n "$nas_base" ]] && del_flag=1
    local w_pid
    # Keep Vast API key strictly on local Mac (never uploaded to P2P hosts) using a session-detached watcher.
    w_pid="$(python3 -c '
import subprocess, sys
p = subprocess.Popen(
    sys.argv[1:],
    stdin=subprocess.DEVNULL,
    stdout=subprocess.DEVNULL,
    stderr=subprocess.DEVNULL,
    start_new_session=True,
    close_fds=True,
)
print(p.pid)
' bash -c '
export PATH="$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
POD_ID="$1"; POD_IP="$2"; POD_PORT="$3"; SESSION="$4"; MAX_MIN="$5"; DEL_FLAG="$6"; STATE_FILE="$7"; HOST_ALIAS="$8"
SSH_KEY="${RUNPOD_SSH_KEY:-$HOME/.ssh/id_ed25519}"
KH="${RUNPOD_KNOWN_HOSTS:-/tmp/runpod_known_hosts}"
DEADLINE=$(( $(date +%s) + MAX_MIN * 60 ))
while true; do
  if [[ "$(date +%s)" -ge "$DEADLINE" ]]; then
    vastai stop instance "$POD_ID" >/dev/null 2>&1 || true
    exit 0
  fi
  probe="$(ssh -i "$SSH_KEY" -p "$POD_PORT" -o BatchMode=yes -o ConnectTimeout=8 -o StrictHostKeyChecking=accept-new -o "UserKnownHostsFile=$KH" "root@${POD_IP}" "
    if [[ -f /workspace/outputs/${SESSION}.done ]]; then
      grep -E \"^BACKUP_OK=\" /workspace/outputs/${SESSION}.done | head -n 1
    elif tmux has-session -t ${SESSION} 2>/dev/null; then
      echo RUNNING
    else
      echo NO_SESSION
    fi
  " 2>/dev/null || echo SSH_ERR)"
  if [[ "$probe" == "BACKUP_OK=1" && "$DEL_FLAG" -eq 1 ]]; then
    vastai destroy instance "$POD_ID" -y >/dev/null 2>&1 || true
    gpu-host set "$HOST_ALIAS" --disable >/dev/null 2>&1 || true
    rm -f "$STATE_FILE" "/tmp/vast_watcher_${POD_ID}.pid"
    exit 0
  elif [[ "$probe" == BACKUP_OK=* || "$probe" == "NO_SESSION" ]]; then
    vastai stop instance "$POD_ID" >/dev/null 2>&1 || true
    exit 0
  fi
  sleep 45
done
' _ "$POD_ID" "$POD_IP" "$POD_PORT" "$session" "$max_min" "$del_flag" "$STATE_FILE" "$HOST_ALIAS")"
    printf '%s\n' "$w_pid" > "/tmp/vast_watcher_${POD_ID}.pid"
    echo "Vast.ai detached watcher started (slot=${POD_SLOT}, pid=${w_pid}, max=${max_min}m, destroy_on_nas_verify=${del_flag})"
  fi
}

cmd_logs() {
  local session="" lines="40"
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --name|-N) set_pod_slot "$2"; shift 2 ;;
      *) if [[ -z "$session" ]]; then session="$1"; else lines="$1"; fi; shift ;;
    esac
  done
  [[ -n "$session" ]] || { echo "Usage: gpu-cloud --provider vast [--name <slot>] logs <session> [lines]" >&2; exit 2; }
  load_state
  ssh "${SSH_OPTS[@]}" "root@${POD_IP}" \
    "nvidia-smi --query-gpu=utilization.gpu,memory.used,memory.total --format=csv,noheader; echo '---'; tail -n $(printf '%q' "$lines") /workspace/outputs/$(printf '%q' "$session").log 2>/dev/null || echo 'no log yet'"
}

cmd_pull() {
  local remote_sub="" local_dir="" to_nas=1 proj_name=""
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --name|-N) set_pod_slot "$2"; shift 2 ;;
      --no-nas) to_nas=0; shift ;;
      --nas-root) export GPU_NAS_ROOT="${2#/}"; GPU_NAS_ROOT="${GPU_NAS_ROOT%/}"; shift 2 ;;
      --project) proj_name="$2"; shift 2 ;;
      *) if [[ -z "$remote_sub" ]]; then remote_sub="$1"; else local_dir="$1"; fi; shift ;;
    esac
  done
  [[ -n "$remote_sub" ]] || { echo "Usage: gpu-cloud --provider vast [--name <slot>] pull <remote_outputs_subpath> [local_dir]" >&2; exit 2; }
  load_state
  proj_name="${proj_name:-${POD_PROJECT:-$(basename "$PWD")}}"
  remote_sub="${remote_sub#/}"; remote_sub="${remote_sub%/}"
  if [[ -z "$local_dir" ]]; then
    local parent_rel
    parent_rel="$(dirname "$remote_sub")"
    local_dir="${PWD}/outputs"
    [[ "$parent_rel" != "." ]] && local_dir="${PWD}/outputs/${parent_rel}"
  fi
  mkdir -p "$local_dir"
  rsync -avz --exclude='vit_cache_*.pt' \
    -e "ssh -i ${SSH_KEY} -p ${POD_PORT} -o BatchMode=yes -o StrictHostKeyChecking=accept-new -o UserKnownHostsFile=${KNOWN_HOSTS_FILE}" \
    "root@${POD_IP}:/workspace/outputs/${remote_sub}" "$local_dir/"
  local synced_local="${local_dir}/$(basename "$remote_sub")"
  if [[ "$to_nas" -eq 1 ]]; then
    local nas_proj
    nas_proj="$(resolve_nas_prefix "$proj_name")"
    if [[ -n "$nas_proj" ]] && command -v rclone >/dev/null 2>&1; then
      echo "Archiving ${synced_local} -> ${nas_proj}/outputs/${remote_sub}..."
      rclone copy --exclude 'vit_cache_*.pt' "$synced_local" "${nas_proj}/outputs/${remote_sub}"
    fi
  fi
}

cmd_finish() {
  cmd_pull "$@"
  cmd_down
}

cmd_status() {
  require_vastai
  local user_json inst_json
  user_json="$(vastai show user --raw 2>/dev/null || echo '{}')"
  inst_json="$(vastai show instances --raw 2>/dev/null || echo '[]')"
  local stale_file
  stale_file="$(mktemp /tmp/vast_stale.XXXXXX)"
  python3 - "$user_json" "$inst_json" "$STATE_DIR" "$stale_file" <<'PY'
import glob, json, os, sys
user = json.loads(sys.argv[1]) if sys.argv[1].strip().startswith("{") else {}
insts = json.loads(sys.argv[2]) if sys.argv[2].strip().startswith("[") else []
state_dir, stale_file = sys.argv[3], sys.argv[4]
bal = float(user.get("balance", 0.0) or 0.0)
spend = sum(float(i.get("dph_total", 0) or 0) for i in insts if str(i.get("actual_status","")) == "running")
print(f"Balance: ${bal:.2f}  Spend/hr: ${spend:.2f}")
live_ids = {str(i.get("id", "")) for i in insts if isinstance(i, dict)}
slot_by_id = {}
stale = []
for path in sorted(glob.glob(os.path.join(state_dir, "vast_*.env"))):
    base = os.path.basename(path)
    slot = "default" if base == "vast_active.env" else base[len("vast_"):-len(".env")]
    pid = ""
    with open(path, encoding="utf-8") as fh:
        for line in fh:
            if line.startswith("POD_ID="):
                pid = line.split("=", 1)[1].strip().strip("'\"")
    if pid and pid not in live_ids:
        os.remove(path)
        stale.append("vast" if slot == "default" else f"vast-{slot}")
    elif pid:
        slot_by_id[pid] = slot
if not insts:
    print("Active Vast.ai instances: 0")
else:
    for i in insts:
        pid = str(i.get("id", ""))
        slot = slot_by_id.get(pid, "-")
        print(f"Instance {pid} | slot={slot} | {i.get('label') or '-'} | {i.get('actual_status')} | ${float(i.get('dph_total',0) or 0):.2f}/hr | {i.get('gpu_name')} | {i.get('geolocation')}")
with open(stale_file, "w", encoding="utf-8") as fh:
    for a in stale:
        fh.write(a + "\n")
PY
  if [[ -s "$stale_file" ]] && command -v gpu-host >/dev/null 2>&1; then
    while IFS= read -r alias_name; do
      [[ -n "$alias_name" ]] && gpu-host set "$alias_name" --disable >/dev/null 2>&1 || true
    done < "$stale_file"
  fi
  rm -f "$stale_file"
}

cmd_billing() {
  if ! command -v vastai >/dev/null 2>&1; then
    echo "{}"
    return 0
  fi
  local user_json inst_json
  user_json="$(vastai show user --raw 2>/dev/null || echo '{}')"
  inst_json="$(vastai show instances --raw 2>/dev/null || echo '[]')"
  python3 - "$user_json" "$inst_json" "$STATE_DIR" <<'PY'
import glob, json, os, sys
try:
    user = json.loads(sys.argv[1])
    insts = json.loads(sys.argv[2])
except Exception:
    print("{}")
    raise SystemExit(0)
state_dir = sys.argv[3]
alias_by_id = {}
for path in sorted(glob.glob(os.path.join(state_dir, "vast_*.env"))):
    base = os.path.basename(path)
    slot = "default" if base == "vast_active.env" else base[len("vast_"):-len(".env")]
    alias = "vast" if slot == "default" else f"vast-{slot}"
    with open(path, encoding="utf-8") as fh:
        for line in fh:
            if line.startswith("POD_ID="):
                pid = line.split("=", 1)[1].strip().strip("'\"")
                if pid:
                    alias_by_id[pid] = alias
pod_costs = {}
spend = 0.0
if isinstance(insts, list):
    for i in insts:
        if not isinstance(i, dict):
            continue
        pid = str(i.get("id", ""))
        cost = float(i.get("dph_total", 0) or 0)
        if str(i.get("actual_status", "")) == "running":
            spend += cost
        alias = alias_by_id.get(pid)
        if alias:
            pod_costs[alias] = cost
out = {
    "provider": "vast",
    "balance": float(user.get("balance", 0.0) or 0.0),
    "spend_per_hr": spend,
    "pods": pod_costs,
}
print(json.dumps(out))
PY
}

_delete_single_slot() {
  require_vastai
  load_state
  stop_local_watcher "$POD_ID"
  vastai destroy instance "$POD_ID" -y || true
  if [[ -n "${POD_IP:-}" && -n "${POD_PORT:-}" ]]; then
    ssh-keygen -R "[${POD_IP}]:${POD_PORT}" -f "$KNOWN_HOSTS_FILE" >/dev/null 2>&1 || true
  fi
  if command -v gpu-host >/dev/null 2>&1; then
    gpu-host set "$HOST_ALIAS" --disable >/dev/null || true
  fi
  rm -f "$STATE_FILE"
  echo "Destroyed Vast.ai instance ${POD_ID} (slot=${POD_SLOT}, alias=${HOST_ALIAS})"
}

cmd_down() {
  local all_slots=0
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --name|-N) set_pod_slot "$2"; shift 2 ;;
      --all) all_slots=1; shift ;;
      *) echo "Unknown flag: $1" >&2; exit 2 ;;
    esac
  done
  if [[ "$all_slots" -eq 1 ]]; then
    local found=0 f
    for f in "${STATE_DIR}"/vast_*.env; do
      [[ -f "$f" ]] || continue
      found=1
      local base slot
      base="$(basename "$f")"
      slot="$([[ "$base" == "vast_active.env" ]] && echo default || echo "${base#vast_}" | sed 's/\.env$//')"
      set_pod_slot "$slot"
      _delete_single_slot
    done
    [[ "$found" -eq 1 ]] || echo "No tracked Vast.ai slots found."
    return 0
  fi
  _delete_single_slot
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --name|-N) set_pod_slot "$2"; shift 2 ;;
    *) break ;;
  esac
done

sub="${1:-}"
shift || true
case "$sub" in
  stock) cmd_stock "$@" ;;
  up) cmd_up "$@" ;;
  sync) cmd_sync "$@" ;;
  run) cmd_run "$@" ;;
  logs) cmd_logs "$@" ;;
  pull) cmd_pull "$@" ;;
  finish) cmd_finish "$@" ;;
  status) cmd_status "$@" ;;
  billing) cmd_billing "$@" ;;
  down) cmd_down "$@" ;;
  *) usage; exit 2 ;;
esac
