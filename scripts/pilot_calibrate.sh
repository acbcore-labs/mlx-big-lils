#!/usr/bin/env bash
# Stage 2 auditor calibration (E3 + E2) against a private, cache-only MLX server.
# The model is released on exit. Source experiment and frozen suite are read-only.
#
#   scripts/pilot_calibrate.sh [profile] [mode] [--dry-run] [extra calibrate_auditor.py args...]
#     profile   solo-9b (default) | solo-12b | solo-2b
#     mode      both (default, E3 first) | e3 | e2
#     --dry-run validate dataset, hidden-oracle truth and plumbing; no server, no HTTP
#
#   CALIBRATION_EXPERIMENT  source results dir (default: the documented solo-9b.zAJP06Vc run)
#   MLX_DEEP_PORT           loopback port for the model server (default 18768)
set -euo pipefail
cd "$(dirname "$0")/.."
export HF_HUB_OFFLINE=1
unset JEV_API_KEY
profile=${1:-solo-9b}
case "$profile" in
  solo-9b) model=mlx-community/Qwen3.5-9B-MLX-4bit ;;
  solo-12b) model=mlx-community/gemma-4-12b-it-4bit ;;
  solo-2b) model=mlx-community/Qwen3.5-2B-MLX-4bit ;;
  *) echo "Expected solo-2b, solo-9b or solo-12b" >&2; exit 2 ;;
esac
mode=${2:-both}
case "$mode" in
  both|e3|e2|e4) ;;
  *) echo "Expected both, e3, e2 or e4" >&2; exit 2 ;;
esac
shift $(( $# < 2 ? $# : 2 ))
dry_run=0
passthrough=()
for arg in "$@"; do
  if [[ "$arg" == --dry-run ]]; then
    dry_run=1
  else
    passthrough+=("$arg")
  fi
done
experiment=${CALIBRATION_EXPERIMENT:-.mlx-swarm/experiments/solo-9b.zAJP06Vc/results}
if [[ ! -f "$experiment/pilot_runs.jsonl" ]]; then
  echo "No pilot_runs.jsonl in $experiment (set CALIBRATION_EXPERIMENT)" >&2
  exit 2
fi
port=${MLX_DEEP_PORT:-18768}
[[ "$port" =~ ^[1-9][0-9]{0,4}$ ]] && ((port <= 65535)) || exit 2
mkdir -p .mlx-swarm/experiments/stage2
dest=$(mktemp -d ".mlx-swarm/experiments/stage2/calibrate-$profile-$mode.XXXXXXXX")
echo "Calibration directory: $dest"
args=(--experiment-dir "$experiment" --out-dir "$dest/calibration" --mode "$mode"
      --endpoint "http://127.0.0.1:$port/v1/chat/completions")
if ((${#passthrough[@]})); then
  args+=("${passthrough[@]}")
fi
if ((dry_run)) || [[ "$mode" == e4 ]]; then
  # Dry run validates plumbing offline; E4 executes frozen probe sets with no model at all.
  if ((dry_run)); then args+=(--dry-run); fi
  python3 -u benchmarks/pilot-24/calibrate_auditor.py "${args[@]}"
  cat "$dest/calibration/CALIBRATION_SCORECARD.md"
  exit 0
fi
if nc -z 127.0.0.1 "$port" 2>/dev/null; then
  echo "Port $port already in use. Set MLX_DEEP_PORT to a free port." >&2
  exit 1
fi
mlx-2b-bench/.venv/bin/mlx_lm.server --host 127.0.0.1 --port "$port" \
  --model "$model" --prompt-cache-size 2 > "$dest/server.log" 2>&1 &
pid=$!
stop_model() {
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
}
trap stop_model EXIT
trap 'exit 130' INT TERM
for ((i=0; i<90; i++)); do
  if ! kill -0 "$pid" 2>/dev/null; then tail "$dest/server.log" >&2; exit 1; fi
  if nc -z 127.0.0.1 "$port" 2>/dev/null; then break; fi
  sleep 1
done
if ((i==90)); then echo "MLX startup timed out" >&2; exit 1; fi
printf '{"profile":"%s","deep_model":"%s","prompt_cache_size":2,"port":%s}\n' \
  "$profile" "$model" "$port" > "$dest/models.json"
status=0
python3 -u benchmarks/pilot-24/calibrate_auditor.py "${args[@]}" || status=$?
[[ -f "$dest/calibration/CALIBRATION_SCORECARD.md" ]] && cat "$dest/calibration/CALIBRATION_SCORECARD.md"
exit "$status"
