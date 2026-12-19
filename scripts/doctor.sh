#!/usr/bin/env bash
# Zero-download preflight check for mlx-big-lils on Apple Silicon
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VENV_PY="$ROOT_DIR/mlx-2b-bench/.venv/bin/python"
export PATH="/opt/homebrew/bin:/usr/local/bin:$PATH"

echo "=== mlx-big-lils Preflight Doctor ==="
echo "Host: $(uname -m) / macOS $(sw_vers -productVersion 2>/dev/null || echo unknown)"
MEM_GB=$(( $(sysctl -n hw.memsize 2>/dev/null || echo 0) / 1073741824 ))
echo "Unified RAM: ${MEM_GB} GB"
WIRED_MB=$(sysctl -n iogpu.wired_limit_mb 2>/dev/null || echo "default")
echo "iogpu.wired_limit_mb: ${WIRED_MB}"

echo ""
echo "--- Toolchains ---"
for tool in rustc cargo clang++ clangd clang-tidy rust-analyzer sqlite3 git jq curl; do
  if command -v "$tool" >/dev/null 2>&1; then
    printf "  [OK]   %-14s -> %s\n" "$tool" "$(command -v "$tool")"
  else
    printf "  [MISS] %-14s\n" "$tool"
  fi
done

echo ""
echo "--- MLX Python Environment ---"
if [[ -x "$VENV_PY" ]]; then
  "$VENV_PY" -c "import mlx.core as mx, mlx_lm; info = mx.device_info(); print('  [OK]   MLX device:', mx.default_device(), '|', info.get('architecture', info))" 2>&1 || true
else
  echo "  [MISS] $VENV_PY not found"
fi

echo ""
echo "--- Cached Hugging Face Models (0 MB check) ---"
HF_HUB="$HOME/.cache/huggingface/hub"
if [[ -d "$HF_HUB" ]]; then
  ls -1 "$HF_HUB" | grep '^models--' | sed 's/^models--/  - /; s/--/\//' || echo "  (none)"
else
  echo "  (no cache directory at $HF_HUB)"
fi

echo ""
echo "--- Local Servers & Jev 1.16 ---"
if [[ -x "$ROOT_DIR/mlx-swarm/target/release/mlx-swarm" ]]; then
  "$ROOT_DIR/mlx-swarm/target/release/mlx-swarm" doctor
else
  echo "  [INFO] Build mlx-swarm first with: make build"
fi
