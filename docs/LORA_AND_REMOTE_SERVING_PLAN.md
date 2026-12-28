# Plan: Project-Agnostic Remote Serving & QLoRA Training Support

> **Repository**: `acbcore-labs/mlx-big-lils`  
> **Branch**: `feat/lora-and-remote-serving`  
> **Design Principle**: Keep `mlx-big-lils` 100% project-agnostic. Downstream clients (such as `kaizenhft`) integrate exclusively over OpenAI-compatible HTTP (`/v1/chat/completions`) and versioned JSONL datasets (`{"messages": [...]}`). No client-specific code, prompts, or paths belong in this repository.

---

## 1. Goals

1. **Tailscale / Custom Bind Host (`MLX_HOST`)**: Allow `scripts/start_servers.sh` to bind `mlx_lm.server` to a specific interface IP (e.g., a Tailscale `100.64.0.0/10` IP or LAN IP) instead of hardcoding `127.0.0.1`, while keeping `127.0.0.1` as the safe default.
2. **Unfused QLoRA Adapter Serving (`MLX_ADAPTER_PATH`)**: Allow `scripts/start_servers.sh` to pass `--adapter-path "$MLX_ADAPTER_PATH"` to the Deep-tier `mlx_lm.server` so domain-tuned LoRA adapters can be hot-swapped or rolled back without 4-bit weight-fusing degradation.
3. **16 GB-Safe QLoRA Training & Eval Helpers**: Add a reusable `scripts/train_lora.sh` (plus `Makefile` targets `train-lora` and `test-lora`) wrapping `mlx-2b-bench/.venv/bin/mlx_lm.lora` with safe defaults for 16 GB Apple Silicon unified memory.
4. **Zero Regressions**: Preserve offline-safe defaults (`HF_HUB_OFFLINE=1`), bounded prompt cache (`--prompt-cache-size 4`), `.mlx-swarm/servers.json` metadata, and all existing `make test` / `make clippy` checks.

---

## 2. Implementation Scope

### A. `scripts/start_servers.sh`
- Add `HOST="${MLX_HOST:-127.0.0.1}"` (reject empty values; keep `127.0.0.1` default).
- Add optional `DEEP_ADAPTER_PATH="${MLX_ADAPTER_PATH:-}"`:
  - If set, verify the directory/path exists before starting `mlx_lm.server`, and append `--adapter-path "$DEEP_ADAPTER_PATH"` to the Deep-tier launch arguments.
- Replace hardcoded `127.0.0.1` with `"$HOST"` in:
  - Deep-tier and Fast-tier `"$MLX_SERVER" --host "$HOST"` invocations.
  - `wait_for_port` (`nc -z "$HOST" "$port"`).
  - Startup log lines.
  - `.mlx-swarm/servers.json` (`deep_host`, `fast_host`, plus `"deep_adapter_path": "$DEEP_ADAPTER_PATH"`).
- Document `MLX_HOST` and `MLX_ADAPTER_PATH` in the script header usage comments.

### B. `scripts/train_lora.sh` (New, executable)
- Uses `$ROOT_DIR/mlx-2b-bench/.venv/bin/mlx_lm.lora` and enforces `HF_HUB_OFFLINE="${HF_HUB_OFFLINE:-1}"`.
- Supports two subcommands/modes: `train` (default) and `test`.
- Configurable via env vars or flags with 16 GB M1 Pro-safe defaults:
  - `MLX_LORA_MODEL` (default: `mlx-community/Qwen3.5-9B-MLX-4bit`)
  - `MLX_LORA_DATA` (required path containing `train.jsonl`, `valid.jsonl`, and optional `test.jsonl`)
  - `MLX_LORA_ADAPTER_PATH` (default: `./adapters/custom-v1`)
  - `MLX_LORA_ITERS` (default: `300`)
  - `MLX_LORA_BATCH_SIZE` (default: `1`)
  - `MLX_LORA_NUM_LAYERS` (default: `8`)
  - `MLX_LORA_MAX_SEQ_LEN` (default: `2048`)
  - `MLX_LORA_LR` (default: `1e-4`)
  - `MLX_LORA_STEPS_PER_EVAL` (default: `50`)
- Always passes `--grad-checkpoint` during `train` to stay within 16 GB unified memory.
- Validates that `train.jsonl` and `valid.jsonl` exist before launching training (and `test.jsonl` + adapter path before `test`).

### C. `Makefile`
- Add convenience targets:
  - `train-lora`: invokes `./scripts/train_lora.sh train`
  - `test-lora`: invokes `./scripts/train_lora.sh test`
- Ensure existing `serve-*`, `build`, `test`, `clippy`, and `doctor` targets remain untouched and passing.

### D. Documentation & Tests
- Add a concise section to `docs/USAGE_GUIDE.md` covering:
  - Binding to a Tailscale IP (`MLX_HOST=100.x.y.z make serve-solo-9b`).
  - Training and evaluating a QLoRA adapter (`MLX_LORA_DATA=... MLX_LORA_ADAPTER_PATH=... make train-lora` / `make test-lora`).
  - Serving an unfused adapter (`MLX_HOST=100.x.y.z MLX_ADAPTER_PATH=./adapters/my-adapter-v1 make serve-solo-9b`).
- Add lightweight shell/unit validation (e.g., `bash -n scripts/start_servers.sh scripts/train_lora.sh` and error-path checks for missing `MLX_ADAPTER_PATH` / missing `MLX_LORA_DATA`).

---

## 3. Explicitly Deferred (Phase 2 Only)

- **HTTP-to-Unix-socket shim for `mlx-swarm daemon`** (`/tmp/mlx-swarm.sock` `map`/`hover`/`run`): Do **not** implement in this PR. Wait until downstream interactive workflows prove that remote HTTP-triggered repo patching is needed.

---

## 4. Verification Checklist

- [ ] `bash -n scripts/start_servers.sh scripts/train_lora.sh` passes with zero errors.
- [ ] `MLX_ADAPTER_PATH=/nonexistent ./scripts/start_servers.sh solo-9b` fails fast with a clear error message.
- [ ] `MLX_LORA_DATA=/nonexistent ./scripts/train_lora.sh train` fails fast with a clear error message.
- [ ] `make test` and `make clippy` pass cleanly.
- [ ] `.mlx-swarm/servers.json` records `deep_host`, `fast_host`, and `deep_adapter_path` accurately.
