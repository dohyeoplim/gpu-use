#!/usr/bin/env bash
# Project-agnostic ephemeral Runpod GPU lifecycle manager integrated with gpu-use and SFTP NAS.
set -euo pipefail

SELF_PATH="$(python3 -c 'import os,sys; print(os.path.realpath(sys.argv[1]))' "$0")"
SCRIPT_DIR="$(cd "$(dirname "$SELF_PATH")/.." && pwd)"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/_common.sh"

STATE_DIR="${HOME}/.cache/gpu-use"
mkdir -p "$STATE_DIR"
POD_SLOT="default"
STATE_FILE="${STATE_DIR}/runpod_active.env"
HOST_ALIAS="runpod"
SSH_KEY="${RUNPOD_SSH_KEY:-$HOME/.ssh/id_ed25519}"
KNOWN_HOSTS_FILE="${RUNPOD_KNOWN_HOSTS:-/tmp/runpod_known_hosts}"

set_pod_slot() {
  local slot="${1:-default}"
  if [[ -z "$slot" || "$slot" == "default" ]]; then
    POD_SLOT="default"
    STATE_FILE="${STATE_DIR}/runpod_active.env"
    HOST_ALIAS="runpod"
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
  STATE_FILE="${STATE_DIR}/runpod_${slot}.env"
  HOST_ALIAS="runpod-${slot}"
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
  gpu-runpod stock
  gpu-runpod [--name <slot>] up [--gpu "<gpu_id>"] [--dc "<dc_ids>"] [--disk 100] [--vol 30] [--min-mbps 25] [--project <name>] [--extra-pkgs "..."] [--setup-hook <script.sh>] [--yes]
  gpu-runpod [--name <slot>] sync [--project <name>]
  gpu-runpod [--name <slot>] run [--no-auto-stop] [--local-watchdog] [--max-min 180] [--nas-backup <outputs_subpath>] [--nas-root <path>] [--project <name>] <session> -- <command...>
  gpu-runpod [--name <slot>] logs <session> [lines]
  gpu-runpod [--name <slot>] pull <remote_outputs_subpath> [local_dir] [--no-nas] [--nas-root <path>] [--project <name>]
  gpu-runpod [--name <slot>] finish <remote_outputs_subpath> [--nas-root <path>] [--project <name>]
  gpu-runpod status
  gpu-runpod [--name <slot>] down [--all]
EOF
}

load_state() {
  if [[ ! -f "$STATE_FILE" ]]; then
    echo "No active Runpod state for slot '${POD_SLOT}' at ${STATE_FILE}. Run 'gpu-runpod up --yes' first." >&2
    exit 1
  fi
  # shellcheck disable=SC1090
  source "$STATE_FILE"
  SSH_OPTS=(-i "$SSH_KEY" -p "$POD_PORT" -o BatchMode=yes -o ConnectTimeout=10 -o StrictHostKeyChecking=accept-new -o "UserKnownHostsFile=${KNOWN_HOSTS_FILE}")
}

stop_pod_watchdog() {
  local pid_file="/tmp/runpod_watchdog_${1}.pid"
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
  local bal_json gpu_json
  bal_json="$(runpodctl user)"
  gpu_json="$(runpodctl gpu list --include-unavailable)"
  python3 - "$bal_json" "$gpu_json" <<'PY'
import json, sys

user = json.loads(sys.argv[1])
gpus = json.loads(sys.argv[2])
targets = [
    "NVIDIA RTX PRO 6000 Blackwell Server Edition",
    "NVIDIA A100-SXM4-80GB",
    "NVIDIA A100 80GB PCIe",
    "NVIDIA H100 80GB HBM3",
    "NVIDIA L40S",
    "NVIDIA GeForce RTX 4090",
]
by_id = {g.get("gpuId"): g for g in gpus}
print(f"Balance: ${user.get('clientBalance', 0):.2f}  Active $/hr: ${user.get('currentSpendPerHr', 0):.2f}")
print(f"{'GPU':46s} {'VRAM':>6s} {'$/hr':>7s}  US/CA DCs (High/Med/Low)")
print("-" * 100)
for tid in targets:
    g = by_id.get(tid)
    if not g:
        continue
    price = g.get("securePricePerHr")
    p_str = f"${price:.2f}" if isinstance(price, (int, float)) else "n/a"
    vram = f"{g.get('memoryInGb', 0)}GB"
    dcs = []
    for dc in g.get("dataCenterAvailability") or []:
        dc_id = str(dc.get("dataCenterId", ""))
        st = str(dc.get("stockStatus", ""))
        if (dc_id.startswith("US-") or dc_id.startswith("CA-")) and st in ("High", "Medium", "Low"):
            dcs.append(f"{dc_id}({st[0]})")
    print(f"{tid:46s} {vram:>6s} {p_str:>7s}  {', '.join(dcs[:8]) if dcs else 'none'}")
PY
}

cmd_up() {
  local gpu_id="NVIDIA RTX PRO 6000 Blackwell Server Edition"
  local dc_ids=""
  local disk_gb=100
  local vol_gb=30
  local min_mbps=25
  local template_id="runpod-torch-v280"
  local proj_name="$(basename "$PWD")"
  local extra_pkgs="${GPU_RUNPOD_EXTRA_PKGS:-}"
  local setup_hook=""
  local confirm=0

  while [[ $# -gt 0 ]]; do
    case "$1" in
      --gpu) gpu_id="$2"; shift 2 ;;
      --dc) dc_ids="$2"; shift 2 ;;
      --disk) disk_gb="$2"; shift 2 ;;
      --vol) vol_gb="$2"; shift 2 ;;
      --min-mbps) min_mbps="$2"; shift 2 ;;
      --template) template_id="$2"; shift 2 ;;
      --project) proj_name="$2"; shift 2 ;;
      --extra-pkgs) extra_pkgs="$2"; shift 2 ;;
      --setup-hook) setup_hook="$2"; shift 2 ;;
      --name|-N) set_pod_slot "$2"; shift 2 ;;
      --yes) confirm=1; shift ;;
      *) echo "Unknown flag: $1" >&2; exit 2 ;;
    esac
  done

  local pod_display_name="$proj_name"
  if [[ "$POD_SLOT" != "default" ]]; then
    pod_display_name="${proj_name}-${POD_SLOT}"
  fi

  local price_info
  price_info="$(runpodctl gpu list --include-unavailable | python3 -c "
import json, sys
gpus = json.load(sys.stdin)
for g in gpus:
    if g.get('gpuId') == sys.argv[1]:
        p = g.get('securePricePerHr')
        print(f'{p:.2f}' if isinstance(p, (int, float)) else 'unknown')
        raise SystemExit(0)
print('unknown')
" "$gpu_id")"

  local create_args=(
    pod create
    --name "$pod_display_name"
    --template-id "$template_id"
    --gpu-id "$gpu_id"
    --min-cuda-version 12.8
    --container-disk-in-gb "$disk_gb"
    --volume-in-gb "$vol_gb"
    --ports "22/tcp"
    --wait
    --wait-timeout 2m30s
  )
  if [[ -n "$dc_ids" ]]; then
    create_args+=(--data-center-ids "$dc_ids")
  else
    create_args+=(--country-code US)
  fi

  if [[ "$confirm" -ne 1 ]]; then
    echo "Dry-run (pass --yes to provision):"
    echo "  Slot     : ${POD_SLOT} (host alias: ${HOST_ALIAS})"
    echo "  Project  : ${proj_name} (${PWD})"
    echo "  GPU      : ${gpu_id} (\$${price_info}/hr Secure)"
    echo "  Template : ${template_id} | CUDA >= 12.8 | Disk ${disk_gb}GB + Vol ${vol_gb}GB"
    echo "  Region   : ${dc_ids:-country=US} | Speed gate >= ${min_mbps} MB/s"
    echo "  Command  : runpodctl ${create_args[*]}"
    exit 0
  fi

  if [[ -f "$STATE_FILE" ]]; then
    local existing_id
    existing_id="$(grep -E '^POD_ID=' "$STATE_FILE" | head -n 1 | cut -d= -f2 || true)"
    if [[ -n "$existing_id" ]] && runpodctl pod get "$existing_id" >/dev/null 2>&1; then
      echo "Refusing to create a new pod in slot '${POD_SLOT}': active pod ${existing_id} still exists. Use another --name <slot> or run 'gpu-runpod --name ${POD_SLOT} down' first." >&2
      exit 1
    fi
    rm -f "$STATE_FILE"
  fi

  echo "Creating Runpod pod (${gpu_id}, \$${price_info}/hr) and waiting for SSH..."
  local pod_json create_rc=0 create_err
  create_err="$(mktemp /tmp/rp_create_err.XXXXXX)"
  set +e
  pod_json="$(runpodctl "${create_args[@]}" 2>"$create_err")"
  create_rc=$?
  set -e
  if [[ "$create_rc" -ne 0 ]]; then
    cat "$create_err" >&2
    local stuck_id
    stuck_id="$(grep -oE 'pod [a-z0-9]{10,20}' "$create_err" | head -n 1 | awk '{print $2}' || true)"
    rm -f "$create_err"
    if [[ -n "$stuck_id" ]]; then
      echo "SSH wait timed out or failed; auto-deleting stuck pod ${stuck_id}..." >&2
      runpodctl pod delete "$stuck_id" >/dev/null 2>&1 || true
    fi
    exit "$create_rc"
  fi
  rm -f "$create_err"
  local parsed
  parsed="$(python3 - "$pod_json" "$gpu_id" "$proj_name" <<'PY'
import json, shlex, sys
p = json.loads(sys.argv[1])
gpu_name, proj = sys.argv[2], sys.argv[3]
pid = str(p.get("id", ""))
ssh_obj = p.get("ssh") or {}
pm = p.get("portMappings") or {}
ip = str(ssh_obj.get("ip") or p.get("publicIp", ""))
port = str(ssh_obj.get("port") or pm.get("22") or pm.get("22/tcp") or "")
dc = str((p.get("machine") or {}).get("dataCenterId", "") or "US")
if not pid:
    print("ERROR missing pod id", file=sys.stderr)
    raise SystemExit(1)
print(f"POD_ID={shlex.quote(pid)}")
print(f"POD_IP={shlex.quote(ip)}")
print(f"POD_PORT={shlex.quote(port)}")
print(f"POD_DC={shlex.quote(dc)}")
print(f"POD_GPU={shlex.quote(gpu_name)}")
print(f"POD_PROJECT={shlex.quote(proj)}")
PY
)"
  eval "$parsed"
  printf '%s\n' "$parsed" > "$STATE_FILE"
  if [[ -z "$POD_IP" || -z "$POD_PORT" ]]; then
    echo "ERROR missing ssh info for pod ${POD_ID}; saved to ${STATE_FILE}. Delete with: gpu-runpod down" >&2
    exit 1
  fi
  echo "Pod ready: slot=${POD_SLOT} alias=${HOST_ALIAS} id=${POD_ID} dc=${POD_DC} ssh=root@${POD_IP}:${POD_PORT}"
  if command -v gpu-host >/dev/null 2>&1; then
    gpu-host set "$HOST_ALIAS" --ssh-host "$POD_IP" --ssh-port "$POD_PORT" --ssh-user root --ephemeral --enable >/dev/null || true
  fi

  set +e
  "${SCRIPT_DIR}/_runpod_bootstrap.sh" "$POD_IP" "$POD_PORT" "$PWD" "$proj_name" "$min_mbps" "$extra_pkgs" "$setup_hook"
  local rc=$?
  set -e
  if [[ "$rc" -eq 42 ]]; then
    echo "Auto-deleting slow pod ${POD_ID} (dc=${POD_DC})..." >&2
    runpodctl pod delete "$POD_ID" >/dev/null || true
    if command -v gpu-host >/dev/null 2>&1; then
      gpu-host set "$HOST_ALIAS" --disable >/dev/null || true
    fi
    rm -f "$STATE_FILE"
    exit 42
  elif [[ "$rc" -ne 0 ]]; then
    echo "Bootstrap failed (rc=${rc}); pod ${POD_ID} is still running. Delete with: gpu-runpod --name ${POD_SLOT} down" >&2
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
  echo "Synced '${proj_name}' to ${POD_ID} (${POD_IP}:${POD_PORT})"
}

cmd_run() {
  local auto_stop=1
  local use_watchdog=0
  local max_min=180
  local nas_backup=""
  local proj_name=""
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --name|-N) set_pod_slot "$2"; shift 2 ;;
      --no-auto-stop) auto_stop=0; shift ;;
      --local-watchdog) use_watchdog=1; shift ;;
      --no-watchdog) use_watchdog=0; shift ;;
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
    echo "Usage: gpu-runpod [--name <slot>] run [--no-auto-stop] [--local-watchdog] [--max-min 180] [--nas-backup <subpath>] <session> -- <command...>" >&2
    exit 2
  fi
  local session="$1"
  shift
  [[ "${1:-}" == "--" ]] && shift

  cmd_sync --project "$proj_name"

  local nas_proj nas_base nas_log_base
  nas_proj="$(resolve_nas_prefix "$proj_name")"
  nas_base="${nas_proj:+${nas_proj}/outputs}"
  nas_log_base="${nas_proj:+${nas_proj}/logs/runpod}"

  local launch_args=(--project "$proj_name" --max-min "$max_min")
  [[ "$auto_stop" -eq 1 ]] && launch_args+=(--auto-stop)
  [[ -n "$nas_backup" ]] && launch_args+=(--nas-backup "$nas_backup")
  [[ -n "$nas_base" ]] && launch_args+=(--nas-base "$nas_base")
  [[ -n "$nas_log_base" ]] && launch_args+=(--nas-log-base "$nas_log_base")

  "${SCRIPT_DIR}/_runpod_launch.sh" "${launch_args[@]}" "$POD_IP" "$POD_PORT" "$session" "$@"

  if [[ "$auto_stop" -eq 1 ]]; then
    echo "Pod-autonomous cleanup armed (slot=${POD_SLOT}, max=${max_min}m, self_delete_on_nas_verify=$([[ -n "$nas_backup" && -n "$nas_base" ]] && echo 1 || echo 0))"
  fi

  if [[ "$use_watchdog" -eq 1 ]]; then
    stop_pod_watchdog "$POD_ID"
    local del_flag=0
    [[ -n "$nas_backup" && -n "$nas_base" ]] && del_flag=1
    local wd_pid
    wd_pid="$(python3 -c '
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
' "${SCRIPT_DIR}/_runpod_watchdog.sh" \
      "$POD_ID" "$POD_IP" "$POD_PORT" "$session" "$max_min" "$del_flag" \
      "${PWD}/outputs/logs/runpod" "$nas_log_base" "$STATE_FILE" "$HOST_ALIAS")"
    printf '%s\n' "$wd_pid" > "/tmp/runpod_watchdog_${POD_ID}.pid"
    echo "Local watchdog started (slot=${POD_SLOT}, pid=${wd_pid}, max=${max_min}m, auto_delete_on_nas_verify=${del_flag}, log=/tmp/runpod_watchdog_${POD_ID}_${session}.log)"
  fi
}

cmd_logs() {
  local session=""
  local lines="40"
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --name|-N) set_pod_slot "$2"; shift 2 ;;
      *)
        if [[ -z "$session" ]]; then session="$1"; else lines="$1"; fi
        shift ;;
    esac
  done
  [[ -n "$session" ]] || { echo "Usage: gpu-runpod [--name <slot>] logs <session> [lines]" >&2; exit 2; }
  load_state
  ssh "${SSH_OPTS[@]}" "root@${POD_IP}" \
    "nvidia-smi --query-gpu=utilization.gpu,memory.used,memory.total --format=csv,noheader; echo '---'; tail -n $(printf '%q' "$lines") /workspace/outputs/$(printf '%q' "$session").log 2>/dev/null || echo 'no log yet'"
}

cmd_pull() {
  local remote_sub=""
  local local_dir=""
  local to_nas=1
  local proj_name=""
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --name|-N) set_pod_slot "$2"; shift 2 ;;
      --no-nas) to_nas=0; shift ;;
      --nas-root) export GPU_NAS_ROOT="${2#/}"; GPU_NAS_ROOT="${GPU_NAS_ROOT%/}"; shift 2 ;;
      --project) proj_name="$2"; shift 2 ;;
      *)
        if [[ -z "$remote_sub" ]]; then remote_sub="$1"; else local_dir="$1"; fi
        shift ;;
    esac
  done
  [[ -n "$remote_sub" ]] || { echo "Usage: gpu-runpod [--name <slot>] pull <remote_outputs_subpath> [local_dir]" >&2; exit 2; }
  load_state
  proj_name="${proj_name:-${POD_PROJECT:-$(basename "$PWD")}}"
  remote_sub="${remote_sub#/}"
  remote_sub="${remote_sub%/}"
  if [[ -z "$local_dir" ]]; then
    local parent_rel
    parent_rel="$(dirname "$remote_sub")"
    if [[ "$parent_rel" == "." ]]; then
      local_dir="${PWD}/outputs"
    else
      local_dir="${PWD}/outputs/${parent_rel}"
    fi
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
  runpodctl user | python3 -c "import json,sys; u=json.load(sys.stdin); print(f'Balance: \${u.get(\"clientBalance\",0):.2f}  Spend/hr: \${u.get(\"currentSpendPerHr\",0):.2f}')"
  local pods_json
  pods_json="$(runpodctl pod list --all)"
  local stale_file
  stale_file="$(mktemp /tmp/rp_stale.XXXXXX)"
  python3 - "$pods_json" "$STATE_DIR" "$stale_file" <<'PY'
import glob, json, os, subprocess, sys
raw = json.loads(sys.argv[1])
if not isinstance(raw, list):
    print("WARN: unexpected pod list response", file=sys.stderr)
    raise SystemExit(0)
pods = raw
state_dir = sys.argv[2]
stale_file = sys.argv[3]
live_ids = {p.get("id", "") for p in pods if isinstance(p, dict)}
slot_by_id = {}
stale = []
for path in sorted(glob.glob(os.path.join(state_dir, "runpod_*.env"))):
    base = os.path.basename(path)
    slot = "default" if base == "runpod_active.env" else base[len("runpod_"):-len(".env")]
    pid = ""
    with open(path, encoding="utf-8") as fh:
        for line in fh:
            if line.startswith("POD_ID="):
                pid = line.split("=", 1)[1].strip().strip("'\"")
    if pid and pid not in live_ids:
        # Confirm 404 via pod get before pruning so transient API glitches never drop live state.
        chk = subprocess.run(["runpodctl", "pod", "get", pid], capture_output=True, text=True)
        err_l = (chk.stderr + chk.stdout).lower()
        if chk.returncode != 0 and ("not_found" in err_l or "not found" in err_l or "404" in err_l):
            os.remove(path)
            stale.append("runpod" if slot == "default" else f"runpod-{slot}")
    elif pid:
        slot_by_id[pid] = slot
if not pods:
    print("Active pods: 0")
else:
    for p in pods:
        pid = p.get("id", "")
        slot = slot_by_id.get(pid, "-")
        dc = (p.get("machine") or {}).get("dataCenterId", "")
        st = str(p.get("desiredStatus", ""))
        note = "  [STOPPED: vol still billing; run down or delete]" if st != "RUNNING" else ""
        print(f"Pod {pid} | slot={slot} | {p.get('name')} | {st} | ${p.get('costPerHr', 0):.2f}/hr | dc={dc}{note}")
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

_delete_single_slot() {
  load_state
  stop_pod_watchdog "$POD_ID"
  local del_ok=0
  if runpodctl pod delete "$POD_ID"; then
    del_ok=1
  else
    local chk_out
    chk_out="$(runpodctl pod get "$POD_ID" 2>&1 || true)"
    if grep -qiE 'not_found|not found|404' <<< "$chk_out"; then
      del_ok=1
    else
      echo "ERROR: failed to delete pod ${POD_ID} (kept ${STATE_FILE} for retry)." >&2
      return 1
    fi
  fi
  if [[ "$del_ok" -eq 1 ]]; then
    if [[ -n "${POD_IP:-}" && -n "${POD_PORT:-}" ]]; then
      ssh-keygen -R "[${POD_IP}]:${POD_PORT}" -f "$KNOWN_HOSTS_FILE" >/dev/null 2>&1 || true
    fi
    if command -v gpu-host >/dev/null 2>&1; then
      gpu-host set "$HOST_ALIAS" --disable >/dev/null || true
    fi
    rm -f "$STATE_FILE"
    echo "Deleted pod ${POD_ID} (slot=${POD_SLOT}, alias=${HOST_ALIAS})"
  fi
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
    local found=0
    local f
    for f in "${STATE_DIR}"/runpod_*.env; do
      [[ -f "$f" ]] || continue
      found=1
      local base slot
      base="$(basename "$f")"
      if [[ "$base" == "runpod_active.env" ]]; then
        slot="default"
      else
        slot="${base#runpod_}"
        slot="${slot%.env}"
      fi
      set_pod_slot "$slot"
      _delete_single_slot
    done
    [[ "$found" -eq 1 ]] || echo "No tracked Runpod slots found."
    return 0
  fi
  _delete_single_slot
}

cmd_billing() {
  local user_json pods_json
  user_json="$(runpodctl user 2>/dev/null || echo '{}')"
  pods_json="$(runpodctl pod list 2>/dev/null || echo '[]')"
  python3 - "$user_json" "$pods_json" "$STATE_DIR" <<'PY'
import glob, json, os, sys
try:
    user = json.loads(sys.argv[1])
    pods = json.loads(sys.argv[2])
except Exception:
    print("{}")
    raise SystemExit(0)
state_dir = sys.argv[3]
alias_by_id = {}
for path in sorted(glob.glob(os.path.join(state_dir, "runpod_*.env"))):
    base = os.path.basename(path)
    slot = "default" if base == "runpod_active.env" else base[len("runpod_"):-len(".env")]
    alias = "runpod" if slot == "default" else f"runpod-{slot}"
    with open(path, encoding="utf-8") as fh:
        for line in fh:
            if line.startswith("POD_ID="):
                pid = line.split("=", 1)[1].strip().strip("'\"")
                if pid:
                    alias_by_id[pid] = alias
pod_costs = {}
if isinstance(pods, list):
    for p in pods:
        if not isinstance(p, dict):
            continue
        pid = str(p.get("id", ""))
        alias = alias_by_id.get(pid)
        cost = p.get("costPerHr")
        if alias and isinstance(cost, (int, float)):
            pod_costs[alias] = float(cost)
out = {
    "provider": "runpod",
    "balance": float(user.get("clientBalance", 0.0) or 0.0),
    "spend_per_hr": float(user.get("currentSpendPerHr", 0.0) or 0.0),
    "pods": pod_costs,
}
print(json.dumps(out))
PY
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
