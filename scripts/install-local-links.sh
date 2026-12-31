#!/usr/bin/env bash
# Symlink gpu-* scripts into ~/.local/bin so they work from any project folder on Mac.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
TARGET_DIR="${1:-$HOME/.local/bin}"
mkdir -p "$TARGET_DIR"

for tool in gpu-host gpu-nas gpu-setup gpu-status gpu-shell gpu-sync gpu-run gpu-logs gpu-tunnel gpu-cloud gpu-runpod; do
  chmod +x "$SCRIPT_DIR/$tool"
  ln -sf "$SCRIPT_DIR/$tool" "$TARGET_DIR/$tool"
  echo "Linked $TARGET_DIR/$tool -> $SCRIPT_DIR/$tool"
done
chmod +x "$SCRIPT_DIR/_hosts.py" "$SCRIPT_DIR/_runpod_bootstrap.sh" "$SCRIPT_DIR/_runpod_launch.sh" "$SCRIPT_DIR/_runpod_watchdog.sh" "$SCRIPT_DIR"/providers/*.sh
if [[ -x "$SCRIPT_DIR/../tui/target/release/gpu-tui" ]]; then
  ln -sf "$SCRIPT_DIR/../tui/target/release/gpu-tui" "$TARGET_DIR/gpu-tui"
  echo "Linked $TARGET_DIR/gpu-tui -> $SCRIPT_DIR/../tui/target/release/gpu-tui"
fi

case ":$PATH:" in
  *":$TARGET_DIR:"*) ;;
  *)
    echo ""
    echo "Note: $TARGET_DIR is not in your PATH yet. Add this to ~/.zshrc:"
    echo "  export PATH=\"$TARGET_DIR:\$PATH\""
    ;;
esac
