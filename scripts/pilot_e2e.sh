#!/usr/bin/env bash
# Run a private, cache-only MLX experiment and release the model on exit.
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
port=${MLX_DEEP_PORT:-18768}
[[ "$port" =~ ^[1-9][0-9]{0,4}$ ]] && ((port <= 65535)) || exit 2
flags="--deep-url 127.0.0.1:$port --fast-url 127.0.0.1:$port --apply --offline --no-planner --no-auto-tier --workers 2 --max-repairs 2 --budget-seconds 90 --budget-tokens 2048"
single="single:--strategy single --no-auditor $flags"
adaptive="adaptive:--strategy adaptive --no-auditor $flags"
case "${2:-full}" in
  full) args=(--slice 24 --arm "$single" --arm "$adaptive") ;;
  reverse) args=(--slice 24 --arm "$adaptive" --arm "$single") ;;
  callers) args=(--tasks py_07,cpp_07,rs_07 --arm "$single" --arm "caller:--strategy single --no-auditor --caller-check $flags") ;;
  smoke) args=(--slice 6 --arm "$single" --arm "$adaptive") ;;
  observe|policies|policy-smoke)
    args=(--slice 24 --arm "$single" --arm "$adaptive")
    if [[ "$2" == policy-smoke ]]; then
      args=(--tasks py_06,cpp_06,rs_04,rs_05,rs_07 --arm "$single" --arm "$adaptive")
    fi
    if [[ "$2" != policies ]]; then
      args+=(--arm "observe:--strategy adaptive --audit-policy observe $flags")
    fi
    if [[ "$2" != observe ]]; then
      args+=(--arm "single_gate:--strategy single --audit-policy gate $flags"
             --arm "adaptive_gate:--strategy adaptive --audit-policy gate $flags"
             --arm "adaptive_repair:--strategy adaptive --audit-policy repair $flags"
             --arm "adaptive_caller:--strategy adaptive --audit-policy gate --caller-check-mode advisory $flags")
    fi ;;
  caller)
    # Executable-verification screen (the E4 decision fired; audit arms stay off).
    args=(--slice 24 --arm "$single" --arm "$adaptive"
          --arm "single_caller:--strategy single --caller-check --caller-check-mode advisory $flags"
          --arm "adaptive_caller:--strategy adaptive --caller-check --caller-check-mode advisory $flags") ;;
  caller_required)
    args=(--slice 24 --arm "$single" --arm "$adaptive"
          --arm "adaptive_caller_required:--strategy adaptive --caller-check --caller-check-mode required $flags") ;;
  tdd)
    args=(--slice 24 --arm "$single" --arm "$adaptive"
          --arm "adaptive_tdd:--strategy adaptive --tdd $flags") ;;
  *) echo "Expected full, reverse, callers, smoke, observe, policies, policy-smoke, caller, caller_required or tdd" >&2; exit 2 ;;
esac
suite=benchmarks/pilot-24
if [[ ${3:-} == --suite ]]; then
  suite=${4:?Missing suite directory}
  [[ -f "$suite/manifest.json" ]] || { echo "Missing suite manifest" >&2; exit 2; }
  args+=(--suite "$suite")
  shift 2
fi
if [[ ${3:-} == --dry-run ]]; then
  printf '%s\n' "$profile" "${args[@]}"
  exit 0
fi
if (( $# > 2 )); then echo "Unexpected argument" >&2; exit 2; fi
if nc -z 127.0.0.1 "$port" 2>/dev/null; then
  echo "Port $port already in use. Set MLX_DEEP_PORT to a free port." >&2
  exit 1
fi
(cd mlx-swarm && cargo build --release --offline)
mkdir -p .mlx-swarm/experiments
dest=$(mktemp -d ".mlx-swarm/experiments/$profile.XXXXXXXX")
echo "Experiment directory: $dest"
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
python3 -u benchmarks/pilot-24/run_pilot.py --server-metadata "$dest/models.json" \
  --out-dir "$dest/results" --timeout 100 "${args[@]}"
python3 benchmarks/pilot-24/check_results.py "$dest/results" --suite "$suite"
cat "$dest/results/SCORECARD.md"
