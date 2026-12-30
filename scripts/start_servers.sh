#!/usr/bin/env bash
# Smart 1-Tier / 2-Tier MLX server launcher for 16GB M1 Pro.
# Enforces HF_HUB_OFFLINE=1 by default so it NEVER burns hotspot data,
# bounds prompt cache RAM (--prompt-cache-size 4), and writes `.mlx-swarm/servers.json`.
#
# Usage:
#   ./scripts/start_servers.sh                  # Default: cached today (gemma-4-e2b :8080 + Qwen3.5-2B :8081, ~3.7 GB)
#   ./scripts/start_servers.sh single-2b        # Ultra-light: Qwen3.5-2B only on :8080 (~1.2 GB)
#   ./scripts/start_servers.sh wifi-9b          # Daily driver (after WiFi pull): Qwen3.5-9B :8080 + Qwen3.5-2B :8081 (~7.0 GB)
#   ./scripts/start_servers.sh wifi-12b         # Max IQ (after WiFi pull): Gemma 4 12B :8080 + Qwen3.5-2B :8081 (~8.3 GB)
#   ./scripts/start_servers.sh wifi-lfm24b      # Solo tight-fit: LFM2.5-24B-A2B on :8080 (~13.8 GB; close other apps)

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MLX_SERVER=("$ROOT_DIR/mlx-2b-bench/.venv/bin/python" -B "$ROOT_DIR/scripts/swarm_server.py")

if [[ ! -x "${MLX_SERVER[0]}" ]]; then
  echo "error: local MLX environment not found" >&2
  exit 1
fi

PROFILE="${1:-today}"
DEEP_PORT="${MLX_DEEP_PORT:-8080}"
FAST_PORT="${MLX_FAST_PORT:-8081}"
FAST_MODEL="${MLX_FAST_MODEL:-mlx-community/Qwen3.5-2B-MLX-4bit}"
PROMPT_CACHE_SIZE="${MLX_PROMPT_CACHE_SIZE:-4}"
SINGLE_TIER=0

case "$PROFILE" in
  today)
    DEEP_MODEL="${MLX_DEEP_MODEL:-mlx-community/gemma-4-e2b-it-4bit}"
    ;;
  single-2b)
    DEEP_MODEL="${MLX_DEEP_MODEL:-mlx-community/Qwen3.5-2B-MLX-4bit}"
    SINGLE_TIER=1
    ;;
  solo-9b)
    DEEP_MODEL="${MLX_DEEP_MODEL:-mlx-community/Qwen3.5-9B-MLX-4bit}"
    SINGLE_TIER=1
    ;;
  solo-12b)
    DEEP_MODEL="${MLX_DEEP_MODEL:-mlx-community/gemma-4-12b-it-4bit}"
    SINGLE_TIER=1
    ;;
  wifi-9b)
    DEEP_MODEL="${MLX_DEEP_MODEL:-mlx-community/Qwen3.5-9B-MLX-4bit}"
    ;;
  wifi-12b)
    DEEP_MODEL="${MLX_DEEP_MODEL:-mlx-community/gemma-4-12b-it-4bit}"
    ;;
  wifi-lfm24b)
    DEEP_MODEL="${MLX_DEEP_MODEL:-LiquidAI/LFM2.5-24B-A2B-MLX-4bit}"
    SINGLE_TIER=1
    echo "[warn] LFM2.5-24B-A2B needs ~13.8 GB unified RAM. Close browsers/Docker and consider:"
    echo "       sudo sysctl iogpu.wired_limit_mb=13312"
    ;;
  *)
    echo "Unknown profile: $PROFILE (use: today | single-2b | solo-9b | solo-12b | wifi-9b | wifi-12b | wifi-lfm24b)" >&2
    exit 1
    ;;
esac

export HF_HUB_OFFLINE="${HF_HUB_OFFLINE:-1}"
unset HF_HUB_ENABLE_HF_TRANSFER || true

# Check whether mlx_lm.server supports --prompt-cache-size
CACHE_ARGS=()
if "${MLX_SERVER[@]}" --help 2>&1 | grep -q -- "--prompt-cache-size"; then
  CACHE_ARGS=(--prompt-cache-size "$PROMPT_CACHE_SIZE")
fi

PIDS=()
cleanup() {
  echo ""
  echo "Shutting down MLX servers..."
  for pid in "${PIDS[@]}"; do
    kill "$pid" 2>/dev/null || true
  done
  rm -f "$ROOT_DIR/.mlx-swarm/servers.json"
}
trap cleanup EXIT INT TERM

echo "Starting Deep Tier ($DEEP_MODEL) on 127.0.0.1:${DEEP_PORT} [HF_HUB_OFFLINE=$HF_HUB_OFFLINE]..."
"${MLX_SERVER[@]}" --model "$DEEP_MODEL" --host 127.0.0.1 --port "$DEEP_PORT" "${CACHE_ARGS[@]}" &
PIDS+=($!)

if [[ "$SINGLE_TIER" -eq 0 ]]; then
  echo "Starting Fast Tier ($FAST_MODEL) on 127.0.0.1:${FAST_PORT} [HF_HUB_OFFLINE=$HF_HUB_OFFLINE]..."
  "${MLX_SERVER[@]}" --model "$FAST_MODEL" --host 127.0.0.1 --port "$FAST_PORT" "${CACHE_ARGS[@]}" &
  PIDS+=($!)
fi

wait_for_port() {
  local port="$1"
  local label="$2"
  for _ in $(seq 1 60); do
    if nc -z 127.0.0.1 "$port" >/dev/null 2>&1; then
      echo "  [READY] $label listening on 127.0.0.1:${port}"
      return 0
    fi
    sleep 1
  done
  echo "  [WARN]  $label did not open :${port} within 60s"
}

wait_for_port "$DEEP_PORT" "Deep Tier ($DEEP_MODEL)"
if [[ "$SINGLE_TIER" -eq 0 ]]; then
  wait_for_port "$FAST_PORT" "Fast Tier ($FAST_MODEL)"
fi

if [[ "$SINGLE_TIER" -eq 1 ]]; then
  FAST_MODEL="none"
  FAST_PORT="$DEEP_PORT"
fi
mkdir -p "$ROOT_DIR/.mlx-swarm"
cat > "$ROOT_DIR/.mlx-swarm/servers.json" <<EOF
{
  "profile": "$PROFILE",
  "prompt_cache_size": $PROMPT_CACHE_SIZE,
  "deep_host": "127.0.0.1",
  "deep_port": $DEEP_PORT,
  "deep_model": "$DEEP_MODEL",
  "fast_host": "127.0.0.1",
  "fast_port": $FAST_PORT,
  "fast_model": "$FAST_MODEL",
  "single_tier": $( [[ "$SINGLE_TIER" -eq 1 ]] && echo "true" || echo "false" )
}
EOF

echo ""
echo "Servers live (metadata written to .mlx-swarm/servers.json). Press Ctrl-C to stop."
wait
