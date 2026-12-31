#!/usr/bin/env bash
# Kubernetes GPU pod provider for gpu-cloud (uses kubectl; configure K8S_NAMESPACE / K8S_CONTEXT).
set -euo pipefail

NS="${K8S_NAMESPACE:-default}"
CTX_ARGS=()
[[ -n "${K8S_CONTEXT:-}" ]] && CTX_ARGS=(--context "$K8S_CONTEXT")

kctl() {
  if ! command -v kubectl >/dev/null 2>&1; then
    echo "kubectl not found in PATH." >&2
    exit 1
  fi
  kubectl "${CTX_ARGS[@]}" -n "$NS" "$@"
}

usage() {
  cat <<'EOF'
Usage: gpu-cloud --provider k8s [--name <slot>] <command> [args...]

Env vars:
  K8S_NAMESPACE   Kubernetes namespace (default: default)
  K8S_CONTEXT     Optional kubectl context name

Commands:
  stock           Show allocatable NVIDIA GPUs across cluster nodes
  status          List gpu-use managed GPU pods in namespace
  logs <pod> [N]  Tail logs of a pod
  down [--all]    Delete a named pod or all gpu-use pods in namespace
EOF
}

POD_SLOT="default"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --name|-N) POD_SLOT="$2"; shift 2 ;;
    *) break ;;
  esac
done

sub="${1:-}"
shift || true

case "$sub" in
  stock)
    kctl get nodes -o custom-columns='NODE:.metadata.name,GPUS:.status.allocatable.nvidia\.com/gpu,INSTANCE:.metadata.labels.node\.kubernetes\.io/instance-type'
    ;;
  status)
    kctl get pods -l managed-by=gpu-use -o wide
    ;;
  logs)
    pod="${1:?pod name required}"
    lines="${2:-40}"
    kctl logs --tail="$lines" "$pod"
    ;;
  down)
    if [[ "${1:-}" == "--all" ]]; then
      kctl delete pods -l managed-by=gpu-use
    else
      kctl delete pod "gpu-use-${POD_SLOT}"
    fi
    ;;
  up|run|sync|pull|finish)
    echo "k8s provider '${sub}' requires a cluster-specific pod/PVC manifest (set up under scripts/providers/k8s.sh)." >&2
    exit 2
    ;;
  *)
    usage
    exit 2
    ;;
esac
