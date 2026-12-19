#!/usr/bin/env bash
# Tomorrow's WiFi model pull script for 16GB M1 Pro Deep Coding Tier.
# Uses HF_XET_HIGH_PERFORMANCE=1 for maximum throughput.
# NEVER invoked automatically — run manually when on WiFi.
#
# Usage:
#   ./scripts/download_wifi_models.sh 9b       # ~5.6 GB  (Qwen3.5-9B-MLX-4bit)
#   ./scripts/download_wifi_models.sh 12b      # ~6.7 GB  (gemma-4-12b-it-4bit)
#   ./scripts/download_wifi_models.sh core     # ~12.3 GB (both 9b + 12b — recommended!)
#   ./scripts/download_wifi_models.sh lfm24b   # ~13.5 GB (LiquidAI/LFM2.5-24B-A2B-MLX-4bit)

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VENV_PY="$ROOT_DIR/mlx-2b-bench/.venv/bin/python"

if [[ $# -lt 1 ]]; then
  echo "Usage: $0 <9b | 12b | core | lfm24b>"
  echo "Run this on WiFi to pull Deep Coding Tier weights into ~/.cache/huggingface/hub."
  exit 1
fi

unset HF_HUB_ENABLE_HF_TRANSFER || true
export HF_XET_HIGH_PERFORMANCE=1
export HF_HUB_OFFLINE=0

MODELS=()
case "$1" in
  9b)     MODELS=("mlx-community/Qwen3.5-9B-MLX-4bit") ;;
  12b)    MODELS=("mlx-community/gemma-4-12b-it-4bit") ;;
  core)   MODELS=("mlx-community/Qwen3.5-9B-MLX-4bit" "mlx-community/gemma-4-12b-it-4bit") ;;
  lfm24b) MODELS=("LiquidAI/LFM2.5-24B-A2B-MLX-4bit") ;;
  *)
    echo "Unknown target: $1 (use: 9b | 12b | core | lfm24b)" >&2
    exit 1
    ;;
esac

echo "Free disk space on /:"
df -h / | tail -n 1
echo ""

for repo in "${MODELS[@]}"; do
  echo "=== Downloading $repo (HF_XET_HIGH_PERFORMANCE=1) ==="
  "$VENV_PY" -c "from huggingface_hub import snapshot_download; path = snapshot_download('$repo'); print('Cached at:', path)"
done

echo ""
echo "Done! You can now run offline with: make serve-wifi-9b  or  make serve-wifi-12b"
