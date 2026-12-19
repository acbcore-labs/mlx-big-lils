#!/usr/bin/env bash
set -euo pipefail

unset HF_HUB_ENABLE_HF_TRANSFER || true
export HF_XET_HIGH_PERFORMANCE=1

TIER="${1:-help}"

download_repo() {
  local repo="$1"
  local desc="$2"
  echo ""
  echo ">>> Downloading: $repo ($desc)"
  python -c "from huggingface_hub import snapshot_download; snapshot_download('$repo')"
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
  all)
    "$0" fast
    "$0" coding
    "$0" moe
    ;;
  *)
    echo "Usage: ./download_models.sh [fast|coding|moe|all]"
    echo "  fast   (~4.5 GB)  : Qwen3.5-2B, Gemma 4 E2B, BitNet 2B"
    echo "  coding (~12.3 GB) : Qwen3.5-9B, Gemma 4 12B (best for mlx-swarm)"
    echo "  moe    (~13.5 GB) : LFM2.5-24B-A2B (wait for Wi-Fi)"
    echo "  all    (~30.3 GB) : Everything above"
    exit 1
    ;;
esac

echo ""
echo "Done! All requested models are cached for HF_HUB_OFFLINE=1 use."
