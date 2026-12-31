#!/usr/bin/env bash
# Shared loader for local gpu-use scripts. Resolves symlinks and TOML host profiles cleanly.

_resolve_script_dir() {
  local src="$1"
  if command -v python3 >/dev/null 2>&1; then
    python3 -c 'import os,sys; print(os.path.dirname(os.path.realpath(sys.argv[1])))' "$src"
  else
    cd "$(dirname "$src")" && pwd
  fi
}

_CALLER_DIR="$(_resolve_script_dir "${BASH_SOURCE[1]:-$0}")"
if [[ -f "${_CALLER_DIR}/_hosts.py" ]]; then
  GPU_USE_SCRIPTS_DIR="$_CALLER_DIR"
elif [[ -f "${_CALLER_DIR}/../_hosts.py" ]]; then
  GPU_USE_SCRIPTS_DIR="$(cd "${_CALLER_DIR}/.." && pwd)"
else
  GPU_USE_SCRIPTS_DIR="$(_resolve_script_dir "${BASH_SOURCE[0]}")"
fi
GPU_USE_ROOT="$(cd "$GPU_USE_SCRIPTS_DIR/.." && pwd)"

# Preserve explicit env overrides passed by caller.
_CALLER_GPU_HOST="${GPU_HOST:-}"
_CALLER_GPU_MAX_PER_USER="${GPU_MAX_PER_USER:-}"
_CALLER_GPU_REMOTE_ROOT="${GPU_REMOTE_ROOT:-}"
_CALLER_GPU_NAS_ROOT="${GPU_NAS_ROOT:-}"

if [[ -f "$GPU_USE_ROOT/gpu-use.env" ]]; then
  # shellcheck disable=SC1091
  source "$GPU_USE_ROOT/gpu-use.env"
fi
if [[ -f "$GPU_USE_ROOT/gpu-use.local.env" ]]; then
  # shellcheck disable=SC1091
  source "$GPU_USE_ROOT/gpu-use.local.env"
fi
if [[ -f "$PWD/.gpu-use.env" ]]; then
  # shellcheck disable=SC1091
  source "$PWD/.gpu-use.env"
fi
if [[ -n "$_CALLER_GPU_NAS_ROOT" ]]; then
  GPU_NAS_ROOT="$_CALLER_GPU_NAS_ROOT"
fi
export GPU_NAS_ROOT="${GPU_NAS_ROOT:-}"
_PROJECT_GPU_ENV_NAME="${GPU_ENV_NAME:-}"
export GPU_RUNPOD_EXTRA_PKGS="${GPU_RUNPOD_EXTRA_PKGS:-}"

# Caller env var wins; otherwise let hosts.toml / hosts.local.toml defaults resolve first.
GPU_HOST="${_CALLER_GPU_HOST:-}"
GPU_MAX_PER_USER="${_CALLER_GPU_MAX_PER_USER:-${GPU_MAX_PER_USER:-2}}"
GPU_REMOTE_ROOT="${_CALLER_GPU_REMOTE_ROOT:-${GPU_REMOTE_ROOT:-Development}}"
GPU_SSH_PORT=""
GPU_SSH_KEY=""
GPU_RSYNC_SSH="ssh"
GPU_DOCKER_CONTAINER=""
GPU_DOCKER_WORKDIR=""
GPU_CPU_THREADS="4"
GPU_CACHE_ROOT="~/cache"
GPU_ENV_TYPE="conda"
GPU_ENV_NAME=""
GPU_VRAM_GB="0"
GPU_SHARED="1"
GPU_EPHEMERAL="0"
GPU_AUTO_PUSH_ON_DONE="0"
GPU_HOST_ALIAS="$GPU_HOST"

gpu_load_host() {
  local alias="${1:-$GPU_HOST}"
  if [[ -f "$GPU_USE_SCRIPTS_DIR/_hosts.py" ]]; then
    eval "$(GPU_USE_ROOT="$GPU_USE_ROOT" python3 "$GPU_USE_SCRIPTS_DIR/_hosts.py" resolve "$alias")"
    if [[ -n "$_CALLER_GPU_MAX_PER_USER" ]]; then
      GPU_MAX_PER_USER="$_CALLER_GPU_MAX_PER_USER"
    fi
    if [[ -n "$_CALLER_GPU_REMOTE_ROOT" ]]; then
      GPU_REMOTE_ROOT="$_CALLER_GPU_REMOTE_ROOT"
    fi
    if [[ -n "$_PROJECT_GPU_ENV_NAME" ]]; then
      GPU_ENV_NAME="$_PROJECT_GPU_ENV_NAME"
    fi
  fi
}

gpu_ssh() {
  local opts=()
  if [[ "${GPU_EPHEMERAL:-0}" == "1" ]]; then
    opts+=(-o StrictHostKeyChecking=accept-new -o "UserKnownHostsFile=${RUNPOD_KNOWN_HOSTS:-/tmp/runpod_known_hosts}")
  fi
  if [[ -n "${GPU_SSH_PORT:-}" ]]; then
    opts+=(-p "$GPU_SSH_PORT")
  fi
  if [[ -n "${GPU_SSH_KEY:-}" ]]; then
    opts+=(-i "$GPU_SSH_KEY")
  fi
  if [[ "${#opts[@]}" -gt 0 ]]; then
    ssh "${opts[@]}" "$@"
  else
    ssh "$@"
  fi
}

gpu_ssh_remote() {
  local remote_cmd="$1"
  local tty_flag="${2:-0}"
  local opts=()
  if [[ "$tty_flag" -eq 1 ]]; then
    opts+=(-t)
  fi
  if [[ "${GPU_EPHEMERAL:-0}" == "1" ]]; then
    opts+=(-o StrictHostKeyChecking=accept-new -o "UserKnownHostsFile=${RUNPOD_KNOWN_HOSTS:-/tmp/runpod_known_hosts}")
  fi
  if [[ -n "${GPU_SSH_PORT:-}" ]]; then
    opts+=(-p "$GPU_SSH_PORT")
  fi
  if [[ -n "${GPU_SSH_KEY:-}" ]]; then
    opts+=(-i "$GPU_SSH_KEY")
  fi
  local final_cmd="$remote_cmd"
  if [[ -n "${GPU_DOCKER_CONTAINER:-}" ]]; then
    local dexec="docker exec -i"
    if [[ "$tty_flag" -eq 1 ]]; then
      dexec="docker exec -it"
    fi
    final_cmd="$dexec $(printf '%q' "$GPU_DOCKER_CONTAINER") bash -lc $(printf '%q' "$remote_cmd")"
  fi
  if [[ "${#opts[@]}" -gt 0 ]]; then
    ssh "${opts[@]}" "$GPU_HOST" "$final_cmd"
  else
    ssh "$GPU_HOST" "$final_cmd"
  fi
}

export GPU_USE_ROOT GPU_HOST GPU_HOST_ALIAS GPU_MAX_PER_USER GPU_REMOTE_ROOT
gpu_load_host "$GPU_HOST"
