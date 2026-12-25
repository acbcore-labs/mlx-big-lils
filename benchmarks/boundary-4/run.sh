#!/usr/bin/env bash
# One serial, local development screen. Supply a new output directory on wall power.
set -euo pipefail
[[ ${1:-} == --wall-power && $# == 2 ]] || exit 2
pmset -g batt | grep -q 'AC Power' || exit 2
mkdir "$2"
out=$(cd "$2" && pwd)
cd "$(dirname "$0")/../.."
export HF_HUB_OFFLINE=1
unset JEV_API_KEY
port=18768
if nc -z 127.0.0.1 "$port"; then echo "Port busy" >&2; exit 1; fi
model=mlx-community/Qwen3.5-9B-MLX-4bit
pilot=benchmarks/pilot-24
python3 -B benchmarks/boundary-4/prepare.py "$out"
printf '{"profile":"solo-9b","deep_model":"%s","port":%s,"prompt_cache_size":2}\n' "$model" "$port" > "$out/models.json"
shasum -a 256 "$out/lock.json" benchmarks/boundary-4/{prepare.py,run.sh} "$pilot/run_pilot.py" mlx-swarm/target/release/mlx-swarm > "$out/before.sha256"
mlx-2b-bench/.venv/bin/mlx_lm.server --host 127.0.0.1 --port "$port" --model "$model" --prompt-cache-size 2 > "$out/server.log" 2>&1 &
pid=$!
stop_model() {
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
}
trap stop_model EXIT
trap 'exit 130' INT TERM
for ((i=0;i<90;i++)); do
  kill -0 "$pid" || exit 1
  if nc -z 127.0.0.1 "$port"; then break; fi
  sleep 1
done
((i < 90)) || exit 1
flags="--strategy single --no-auditor --deep-url 127.0.0.1:$port --fast-url 127.0.0.1:$port --apply --offline --no-auto-tier --workers 1 --max-repairs 1 --budget-seconds 90 --budget-tokens 2048"
python3 -B -u "$pilot/run_pilot.py" --suite "$out/suite" --blind-lock "$out/lock.json" --arm "single:$flags" --timeout 110 --server-metadata "$out/models.json" --out-dir "$out/results"
stop_model
trap - EXIT
shasum -a 256 -c "$out/before.sha256"
python3 -B "$pilot/check_results.py" "$out/results" --suite "$out/suite"
