#!/usr/bin/env bash
# Usage: MLX_LORA_DATA=./data ./scripts/train_lora.sh [train|test]
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LORA="$ROOT_DIR/mlx-2b-bench/.venv/bin/mlx_lm.lora"
export HF_HUB_OFFLINE="${HF_HUB_OFFLINE:-1}"

fail() {
  echo "error: $*" >&2
  exit 1
}

MODE="${1-train}"
DATA="${MLX_LORA_DATA:-}"
ADAPTER="${MLX_LORA_ADAPTER_PATH:-./adapters/custom-v1}"
[[ $# -le 1 && ( "$MODE" == train || "$MODE" == test ) ]] || fail "usage: $0 [train|test]"
[[ -n "$DATA" ]] || fail "MLX_LORA_DATA is required"
[[ -d "$DATA" ]] || fail "MLX_LORA_DATA directory not found: $DATA"

ARGS=(
  --model "${MLX_LORA_MODEL:-mlx-community/Qwen3.5-9B-MLX-4bit}"
  --data "$DATA"
  --adapter-path "$ADAPTER"
  --batch-size "${MLX_LORA_BATCH_SIZE:-1}"
  --max-seq-length "${MLX_LORA_MAX_SEQ_LEN:-2048}"
)

if [[ "$MODE" == train ]]; then
  for split in train valid; do
    [[ -f "$DATA/$split.jsonl" ]] || fail "missing training file: $DATA/$split.jsonl"
  done
  ARGS+=(
    --train --grad-checkpoint
    --iters "${MLX_LORA_ITERS:-300}"
    --num-layers "${MLX_LORA_NUM_LAYERS:-8}"
    --learning-rate "${MLX_LORA_LR:-1e-4}"
    --steps-per-eval "${MLX_LORA_STEPS_PER_EVAL:-50}"
  )
else
  [[ -f "$DATA/test.jsonl" ]] || fail "missing test file: $DATA/test.jsonl"
  [[ -d "$ADAPTER" ]] || fail "MLX_LORA_ADAPTER_PATH directory not found: $ADAPTER"
  ARGS+=(--test)
fi

[[ -x "$LORA" ]] || fail "mlx_lm.lora not found at $LORA"
exec "$LORA" "${ARGS[@]}"
