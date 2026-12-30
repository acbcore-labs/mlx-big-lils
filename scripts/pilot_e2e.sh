#!/usr/bin/env bash
# Run a private, cache-only MLX experiment and release the model on exit.
set -euo pipefail
cd "$(dirname "$0")/.."
export HF_HUB_OFFLINE=1
unset JEV_API_KEY
profile=${1:-solo-9b}
mode=${2:-full}
case "$profile" in
  solo-9b) model=mlx-community/Qwen3.5-9B-MLX-4bit ;;
  solo-12b) model=mlx-community/gemma-4-12b-it-4bit ;;
  solo-2b) model=mlx-community/Qwen3.5-2B-MLX-4bit ;;
  *) echo "Expected solo-2b, solo-9b or solo-12b" >&2; exit 2 ;;
esac
port=${MLX_DEEP_PORT:-18768}
[[ "$port" =~ ^[1-9][0-9]{0,4}$ ]] && ((port <= 65535)) || exit 2
flags="--deep-url 127.0.0.1:$port --fast-url 127.0.0.1:$port --apply --offline"
# Withhold file paths only when both strategies can ask the planner for targets.
field_suite=""
case "$mode" in
  field|field-replay) field_suite=$mode ;;
  *) flags+=" --no-planner" ;;
esac
flags+=" --no-auto-tier --workers 2 --max-repairs 2 --budget-seconds 90 --budget-tokens 2048"
single="single:--strategy single --no-auditor $flags"
adaptive="adaptive:--strategy adaptive --no-auditor $flags"
timeout=100
check_args=(--suite benchmarks/pilot-24)
window=""
case "$mode" in
  v06-*)
    window=16384
    capability=standard
    if [[ $profile == solo-2b ]]; then window=8192; capability=compact; fi
    common="--strategy single --deep-url 127.0.0.1:$port --fast-url 127.0.0.1:$port --apply --offline --no-auto-tier --workers 1 --max-repairs 2 --thinking off"
    settings="--context-policy bounded --deep-profile $capability --deep-context-tokens $window"
    if [[ $2 == v06-blind* ]]; then
      common="$common --audit-policy repair --budget-seconds 300 --budget-tokens 6000"
      timeout=310
    else
      common="$common --no-planner --no-auditor --budget-seconds 90 --budget-tokens 2048"
    fi
    base="single:$common"
    candidate="combined:$common $settings --recovery-policy bounded --handoff-policy verified"
    case "$2" in
      v06-components) args=(--slice 6 --arm "$base" --arm "context:$common --context-policy bounded --deep-profile legacy" --arm "recovery:$common --recovery-policy bounded" --arm "$candidate") ;;
      v06-forward) args=(--slice 24 --arm "$base" --arm "$candidate") ;;
      v06-reverse) args=(--slice 24 --arm "$candidate" --arm "$base") ;;
      v06-screen) args=(--slice 6 --arm "$base" --arm "$candidate") ;;
      v06-blind|v06-blind-reverse)
        suite=${V06_SUITE:-}
        lock=${V06_LOCK:-}
        if [[ ${3:-} != --dry-run ]]; then
          [[ -n $suite && -f $lock ]] || { echo "Set V06_SUITE and V06_LOCK" >&2; exit 2; }
          python3 -B benchmarks/pilot-24/qualify.py --preflight "$suite" "$lock"
        fi
        check_args=(--suite "$suite")
        args=(--suite "$suite" --blind-lock "$lock")
        if [[ $2 == v06-blind ]]; then args+=(--arm "$base" --arm "$candidate")
        else args+=(--arm "$candidate" --arm "$base"); fi ;;
      *) echo "Unknown v0.6 experiment" >&2; exit 2 ;;
    esac ;;

  field|field-replay)
    args=(--discover --arm "$single" --arm "$adaptive") ;;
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
  *) echo "Expected field, field-replay, full, reverse, callers, smoke, observe, policies or policy-smoke" >&2; exit 2 ;;
esac
if [[ ${3:-} == --dry-run ]]; then
  printf '%s\n' "$profile" "${args[@]}"
  exit 0
fi
if [[ $mode == v06-* || -n $field_suite ]]; then
  [[ ${3:-} == --wall-power ]] && pmset -g batt | grep -q 'AC Power' || { echo "Manual wall power required" >&2; exit 2; }
  shift
fi
if (( $# > 2 )); then echo "Unexpected argument" >&2; exit 2; fi
if [[ $mode == field && ! -f benchmarks/field-12/local/suite/manifest.json ]]; then
  echo "Run make field-prepare first" >&2
  exit 2
fi
if nc -z 127.0.0.1 "$port" 2>/dev/null; then
  echo "Port $port already in use. Set MLX_DEEP_PORT to a free port." >&2
  exit 1
fi
(cd mlx-swarm && cargo build --release --offline)
mkdir -p .mlx-swarm/experiments
dest=$(mktemp -d ".mlx-swarm/experiments/$profile.XXXXXXXX")
echo "Experiment directory: $dest"
if [[ -n $field_suite ]]; then
  if [[ $mode == field ]]; then
    python3 benchmarks/field-12/restrict.py "$dest/$mode"
  else
    python3 benchmarks/field-12/replay.py --stage "$dest/$mode"
  fi
  check_args=(--suite "$dest/$mode")
  args+=(--suite "$dest/$mode")
fi
printf '{"profile":"%s","deep_model":"%s","prompt_cache_size":2,"port":%s}\n' \
  "$profile" "$model" "$port" > "$dest/models.json"
if [[ -n ${window:-} ]]; then
  mlx-2b-bench/.venv/bin/python -B scripts/validate_profile.py "$model" "$window" "$dest/models.json"
fi
mlx-2b-bench/.venv/bin/python -B scripts/swarm_server.py --host 127.0.0.1 --port "$port" \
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
if [[ $mode == field && -n ${FIELD_RESUME:-} ]]; then
  python3 -u benchmarks/field-12/resume.py "$FIELD_RESUME" "$dest" --wall-power
else
  python3 -u benchmarks/pilot-24/run_pilot.py --server-metadata "$dest/models.json" \
    --out-dir "$dest/results" --timeout "$timeout" "${args[@]}"
fi
python3 benchmarks/pilot-24/check_results.py "$dest/results" "${check_args[@]}"
cat "$dest/results/SCORECARD.md"
