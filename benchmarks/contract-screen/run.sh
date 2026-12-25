#!/usr/bin/env bash
# One local, single-model draw. No scheduling and no automatic retries.
set -euo pipefail
cd "$(dirname "$0")/../.."
screen=benchmarks/contract-screen/screen.py
base=.mlx-swarm/experiments/contract-v1
[[ $# == 1 && ( $1 == --dry-run || $1 == --wall-power ) ]] || exit 2
python3 -B "$screen" preflight
if [[ $1 == --dry-run ]]; then
    echo "16 single 9B draws, up to 16 conditional reviews, 90 seconds / 2048 completion tokens each including checks"
    exit 0
fi
pmset -g batt | grep -q 'AC Power' || exit 2
if nc -z 127.0.0.1 18768; then echo "Port 18768 busy" >&2; exit 1; fi
export HF_HUB_OFFLINE=1
unset JEV_API_KEY
model=mlx-community/Qwen3.5-9B-MLX-4bit
mlx-2b-bench/.venv/bin/mlx_lm.server --host 127.0.0.1 --port 18768 --model "$model" \
    --prompt-cache-size 2 > "$base/server.log" 2>&1 &
pid=$!
stop_model() {
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
}
trap stop_model EXIT
trap 'exit 130' INT TERM
for ((i=0; i<90; i++)); do
    kill -0 "$pid" || exit 1
    if nc -z 127.0.0.1 18768; then break; fi
    sleep 1
done
((i < 90)) || exit 1
python3 -B "$screen" collect --wall-power
stop_model
trap - EXIT
python3 -B "$screen" score > "$base/score.json"
cat "$base/score.json"
