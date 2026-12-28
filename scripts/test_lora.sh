#!/usr/bin/env bash
# Exercise the launchers with local stubs. No models or network required.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
bin="$tmp/mlx-2b-bench/.venv/bin"
mkdir -p "$bin" "$tmp/scripts" "$tmp/my adapter"
cp scripts/{start_servers,train_lora}.sh "$tmp/scripts/"
cd "$tmp"
export PATH="$bin:$PATH"
unset MLX_HOST MLX_ADAPTER_PATH MLX_LORA_DATA HF_HUB_OFFLINE

expect_error() {
  local message="$1"
  shift
  if "$@" >log 2>&1 || ! grep -Fq "$message" log; then
    cat log >&2
    exit 1
  fi
}

expect_error MLX_HOST env MLX_HOST= scripts/start_servers.sh solo-9b
expect_error /nonexistent env MLX_ADAPTER_PATH=/nonexistent scripts/start_servers.sh solo-9b
expect_error /nonexistent env MLX_LORA_DATA=/nonexistent scripts/train_lora.sh train

export MLX_LORA_DATA=. MLX_LORA_ADAPTER_PATH='./my adapter'
expect_error train.jsonl scripts/train_lora.sh
touch train.jsonl
expect_error valid.jsonl scripts/train_lora.sh
expect_error test.jsonl scripts/train_lora.sh test
touch valid.jsonl test.jsonl
expect_error /nonexistent env MLX_LORA_ADAPTER_PATH=/nonexistent scripts/train_lora.sh test

cat > "$bin/mlx_lm.lora" <<'STUB'
#!/bin/bash
[[ "$HF_HUB_OFFLINE" == 1 ]] || exit 1
printf '%s\n' "$@"
STUB
cat > "$bin/mlx_lm.server" <<'STUB'
#!/bin/bash
if [[ "$1" == --help ]]; then
  echo --prompt-cache-size
  exit 0
fi
printf '%s\n' "$@" > "$4.args"
# Capture metadata before the launcher cleans up on exit.
for i in {1..100}; do
  if grep -q '^}' .mlx-swarm/servers.json 2>/dev/null; then
    cp .mlx-swarm/servers.json "$4.json"
    exit 0
  fi
  sleep 0.05
done
exit 1
STUB
cat > "$bin/nc" <<'STUB'
#!/bin/bash
echo "$@" >> probes
STUB
chmod +x "$bin"/*
scripts/train_lora.sh > train.args
scripts/train_lora.sh test > test.args
grep -Fxq -- --grad-checkpoint train.args
grep -Fxq -- --test test.args
if grep -Fxq -- --grad-checkpoint test.args; then exit 1; fi

export MLX_HOST=100.64.1.2 MLX_ADAPTER_PATH="$MLX_LORA_ADAPTER_PATH"
MLX_DEEP_PORT=8080 MLX_FAST_PORT=8081 scripts/start_servers.sh wifi-9b
python3 - <<'PYTHON'
import json
import os
from pathlib import Path

host = os.environ["MLX_HOST"]
adapter = os.environ["MLX_ADAPTER_PATH"]
metadata = json.loads(Path("8080.json").read_text())
assert metadata["deep_host"] == metadata["fast_host"] == host
assert metadata["deep_adapter_path"] == adapter
for port in (8080, 8081):
    args = Path(f"{port}.args").read_text().splitlines()
    assert args[args.index("--host") + 1] == host
    assert f"-z {host} {port}" in Path("probes").read_text().splitlines()
    if port == 8080:
        assert args[args.index("--adapter-path") + 1] == adapter
    else:
        assert "--adapter-path" not in args
PYTHON
