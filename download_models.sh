#!/usr/bin/env bash
set -euo pipefail

unset HF_HUB_ENABLE_HF_TRANSFER || true
export HF_XET_HIGH_PERFORMANCE=1

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [[ -x "$ROOT_DIR/mlx-2b-bench/.venv/bin/python" ]]; then
  PYTHON_BIN="$ROOT_DIR/mlx-2b-bench/.venv/bin/python"
elif command -v python3 >/dev/null 2>&1; then
  PYTHON_BIN="python3"
elif command -v python >/dev/null 2>&1; then
  PYTHON_BIN="python"
else
  echo "Error: No Python interpreter found (expected $ROOT_DIR/mlx-2b-bench/.venv/bin/python or python3)." >&2
  exit 1
fi

TIER="${1:-help}"

download_repo() {
  local repo="$1"
  local desc="$2"
  echo ""
  echo ">>> Downloading: $repo ($desc)"
  "$PYTHON_BIN" -c "import sys; from huggingface_hub import snapshot_download; snapshot_download(sys.argv[1])" "$repo"
}

case "$TIER" in
  fast)
    # Already cached if you ran bench.py — ~4.5 GB total
    download_repo "mlx-community/Qwen3.5-2B-MLX-4bit"       "1.2 GB | Fast router, log compressor, multimodal"
    download_repo "mlx-community/gemma-4-e2b-it-4bit"       "3.0 GB | Edge PLE multimodal (text/vision/audio)"
    download_repo "mlx-community/bitnet-b1.58-2B-4T-4bit"   "0.75 GB | Ultra-lightweight 1.58-bit baseline"
    ;;
  coding)
    # Primary 16GB M1 Pro coding heavyweights — ~12.3 GB total
    download_repo "mlx-community/Qwen3.5-9B-MLX-4bit"       "5.6 GB | Fast long-context coder & tool caller"
    download_repo "mlx-community/gemma-4-12b-it-4bit"       "6.7 GB | Best all-around 16GB dense coder/planner"
    ;;
  moe)
    # Tight-fit 16GB MoE reasoning (close heavy apps first) — ~13.5 GB
    download_repo "LiquidAI/LFM2.5-24B-A2B-MLX-4bit"        "13.5 GB | 24B MoE / 2.45B active on-device agent"
    ;;
  sopher)
    # Small HookedModel / Sopher candidates — ~3.6 GB total
    download_repo "mlx-community/Qwen2.5-1.5B-Instruct-4bit"  "0.9 GB | Lightweight Qwen2.5 1.5B baseline"
    download_repo "mlx-community/Qwen3-1.7B-4bit"           "1.0 GB | Qwen3 1.7B with thinking mode (standard GQA)"
    download_repo "mlx-community/SmolLM3-3B-4bit"           "1.8 GB | 3B dense transformer, strong tool calling, 128K ctx"
    ;;
  all)
    "$0" fast
    "$0" coding
    "$0" moe
    "$0" sopher
    ;;
  *)
    echo "Usage: ./download_models.sh [fast|coding|moe|sopher|all]"
    echo "  fast   (~4.5 GB)  : Qwen3.5-2B, Gemma 4 E2B, BitNet 2B"
    echo "  coding (~12.3 GB) : Qwen3.5-9B, Gemma 4 12B (best for mlx-swarm)"
    echo "  moe    (~13.5 GB) : LFM2.5-24B-A2B (wait for Wi-Fi)"
    echo "  sopher (~3.6 GB)  : Qwen2.5-1.5B, Qwen3-1.7B, SmolLM3-3B"
    echo "  all    (~33.9 GB) : Everything above"
    exit 1
    ;;
esac

echo ""
echo "Done! All requested models are cached for HF_HUB_OFFLINE=1 use."
