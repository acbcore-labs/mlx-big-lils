# Models, Hardware Physics & Future Model Onboarding Playbook

This document captures our **empirical 6-model benchmark matrix** on an **Apple M1 Pro (16 GB unified RAM, 1 TB SSD)**, explains the memory/swap physics governing local MLX coding swarms, documents model-specific quirks handled inside `mlx-swarm`, and provides a **step-by-step playbook** for onboarding newer models whenever they release.

---

## 1. Empirical 6-Model Matrix (16 GB M1 Pro)

All models below are stored in `config/models.json` and downloadable via `./download_models.sh [fast|coding|moe|all]`.

| Model ID | Tier | Download | Peak Metal | Speed / Warm TTFT | Pilot-24 Verified | Best Role(s) |
|---|---|---:|---:|---:|---:|---|
| **`mlx-community/gemma-4-12b-it-4bit`** | Deep | 6.74 GB | ~7.1 GB | ~20–28 tok/s | **21/24 composite after targeted rerun** *(Py 8/8, C++ 8/8, Rs 5/8, Holdout 5/6)* | **Primary Max-IQ Implementer**, Architect Planner, Adversarial Auditor |
| **`mlx-community/Qwen3.5-9B-MLX-4bit`** | Deep | 5.60 GB | ~5.8 GB | ~35–42 tok/s | **17/24 (70.8%)** *(9.2s median, 2.94 fixes/min)* | **Fast Daily-Driver Deep Tier**, low-latency multi-file edits |
| **`mlx-community/Qwen3.5-2B-MLX-4bit`** | Fast | 1.63 GB | 1.16 GB | **112.55 tok/s** / 0.374s | Fast tier paired | **Fast Worker-0 (`T <= 0.2`)**, Macro Lesson Reflector, offline smoke test |
| **`mlx-community/gemma-4-e2b-it-4bit`** | Fast/Reason | 3.18 GB | 2.57 GB | 78.19 tok/s / 3.056s | Light baseline | Lightweight fallback planner / multimodal edge |
| **`mlx-community/bitnet-b1.58-2B-4T-4bit`** | Ultra-Fast | 0.72 GB | 0.75 GB | 90.03 tok/s / 1.072s | Baseline | Extreme low-RAM triage / benchmark floor |
| **`LiquidAI/LFM2.5-24B-A2B-MLX-4bit`** | 24 GB+ Exp | 13.50 GB | ~13.8 GB | — | OOM (`Killed: 9`) on 16 GB | **24 GB+ Apple Silicon only** (exceeds 16 GB wired Metal ceiling) |

### Recommended 16 GB Pairings

| Profile (`scripts/start_servers.sh`) | Deep (`:8080`) | Fast (`:8081`) | Total Metal | When to Use |
|---|---|---|---:|---|
| **`wifi-12b`** *(default Max IQ)* | `gemma-4-12b-it-4bit` | `Qwen3.5-2B-MLX-4bit` | **~8.3 GB** | Hard bugs, subtle edge cases, multi-file refactors, Adversarial Auditing |
| **`wifi-9b`** *(fast daily driver)* | `Qwen3.5-9B-MLX-4bit` | `Qwen3.5-2B-MLX-4bit` | **~7.0 GB** | Snappy iteration (~9s median) with solid C++/Rust/Python quality |
| **`today`** *(lightweight)* | `gemma-4-e2b-it-4bit` | `Qwen3.5-2B-MLX-4bit` | **~3.7 GB** | Heavy IDE/Docker/browser workload running alongside the swarm |
| **`single-2b`** *(ultra-light)* | `Qwen3.5-2B-MLX-4bit` | *(none)* | **~1.2 GB** | Battery life, travel, trivial edits, CI smoke tests |

---

## 2. Unified Memory & Swap Physics on 16 GB Apple Silicon

macOS defaults to a wired Metal GPU memory ceiling of roughly **~68% of physical RAM** (~10.9 GB on a 16 GB Mac). Understanding this budget prevents OOM crashes and swap thrashing:

$$\text{Total Metal Footprint} \approx \text{Deep Weights} + \text{Fast Weights} + \text{KV Prompt Cache} + \text{Active Forward Pass}$$

- **Safe 16 GB Zone (`<= 9.0 GB` combined weights)**: `wifi-12b` (~8.3 GB) and `wifi-9b` (~7.0 GB) leave ~7–9 GB for macOS, your IDE, Cargo/Clang compilers, and KV prompt caches. Zero OOM kills across all Pilot-24 runs.
- **Danger Zone (`11.0–13.8 GB` weights)**: `LFM2.5-24B-A2B-MLX-4bit` (~13.8 GB) starts and listens on `:8080`, then gets terminated by the macOS kernel OOM killer (`Killed: 9` / `SIGKILL`) on the very first inference allocation when KV cache + activations push past the wired limit.
  - *If you test a 12–14 GB model on 16 GB*, close all browsers/Docker, cap cache to `MLX_PROMPT_CACHE_SIZE=2`, and optionally raise the wired limit temporarily:
    ```bash
    sudo sysctl iogpu.wired_limit_mb=13312
    ```
  - *Practical rule*: On a 16 GB Mac, target **7B–14B 4-bit** (or **16B–20B 3-bit / sparse MoE under 9.5 GB**) for the Deep tier, and **1.5B–3B 4-bit (<= 2 GB)** for the Fast tier.

---

## 3. Model-Specific Quirks Built Into `mlx-swarm`

Every quirk below was discovered empirically on live Pilot-24 runs and permanently engineered into `mlx-swarm`:

1. **Gemma-4 Special-Token Collision (`### FILE:` headers)**:
   - Gemma-4 uses `<|channel>thought...<channel|>` control tokens. Prompting Gemma-4 with angle-bracket file delimiters (`<<<FILE: path`) caused it to emit special-token loops and hit 180s timeouts on multi-file tasks.
   - **Fix**: `mlx.rs` and `region.rs` use angle-bracket-free `### FILE: <path>` headers for multi-file whole-file edits (while keeping `<<<FILE:` and `=== FILE: ... ===` accepted in the parser). Result on Pilot-24 caller tasks: jumped from **0/6** to **5/6 solved** in 19–29s each.
2. **Qwen3.5-2B Temperature Ceiling (`T <= 0.2`)**:
   - At `T >= 0.45`, `Qwen3.5-2B` frequently enters 1,536-token repetition loops on harder Rust tasks.
   - **Fix**: `swarm.rs` pins the Fast tier strictly to `worker_id == 0` (`T=0.15`); all exploratory workers (`worker_id > 0`, `T=0.45..0.75`) run directly on the Deep tier.
3. **Qwen Patch Delimiter Variants**:
   - Qwen models occasionally emit `===` variations, abbreviated terminators, or repeated new-file headers. `patch.rs` normalizes these cleanly while preserving strict path-traversal and symlink rejection.
4. **Adversarial Auditor JSON Quote Escaping**:
   - Local 9B–12B models sometimes write unescaped double quotes inside JSON findings strings (e.g., ``"The check `part == "."` ..."``), breaking RFC 8259 JSON parsing and triggering a fail-closed `Unavailable` audit.
   - **Fix**: `mlx.rs` instructs `audit_diff` to use single quotes inside finding text so the JSON parses reliably every time.
5. **Deterministic Thinking-Tag Stripping (`thinking.rs`)**:
   - Handles both `<think>...</think>` (Qwen / DeepSeek / Mellum) and `<|channel>thought...<channel|>` (Gemma 4) with a deterministic state machine (no brittle regexes), including graceful handling of unclosed thought blocks.

---

## 4. New Model Onboarding Playbook (For Future MLX Releases)

Whenever a strong new coding model drops on HuggingFace (`mlx-community/*`, `Qwen/*`, `google/*`, `LiquidAI/*`, `mistralai/*`, `deepseek-ai/*`) that fits Apple Silicon, follow this exact 7-step playbook to evaluate and promote it into your daily driver without guessing.

### Step 1: Check Hardware Fit Before Downloading
Estimate peak Metal RAM before pulling weights:

$$\text{Est. Peak Metal (GB)} \approx \text{Weight Size on Disk (GB)} \times 1.12 + \text{KV Cache (0.4–1.0 GB)}$$

| Your Mac RAM | Max Solo Deep Model (Disk) | Max 2-Tier Deep + 2B Fast (Disk) | Sweet Spot Quantization |
|---|---:|---:|---|
| **16 GB** | ~9.5 GB | **~7.5 GB** (+ 1.6 GB Fast) | 4-bit (7B–14B) or 3-bit (14B–20B) |
| **24 GB** | ~16.5 GB | **~14.5 GB** (+ 1.6 GB Fast) | 4-bit (14B–32B dense or 24B–35B MoE) |
| **32 GB+** | ~23.0 GB | **~21.0 GB** (+ 1.6 GB Fast) | 4-bit/6-bit (32B dense or 30B–40B MoE) |

### Step 2: Download & Cache Offline
Add the HuggingFace repo ID to `download_models.sh` (or pull once directly into the shared HF cache):
```bash
mlx-2b-bench/.venv/bin/python -c \
  'from huggingface_hub import snapshot_download; snapshot_download("mlx-community/<NEW-MODEL-4bit>")'
```
*(Optional: upgrade `mlx` / `mlx-lm` in `mlx-2b-bench/.venv` if the new model introduces a brand-new architecture not yet supported by your installed `mlx-lm` version.)*

### Step 3: Smoke-Test Serving & Inspect Raw Tokens
Start the new model on `:8080` directly via environment override — **no script edits needed yet**:
```bash
MLX_DEEP_MODEL="mlx-community/<NEW-MODEL-4bit>" ./scripts/start_servers.sh wifi-12b
```
In Terminal 2, check health and watch for new thinking tags or formatting quirks:
```bash
./mlx-swarm/target/release/mlx-swarm doctor

# Run 1 traced task to inspect raw model output, tok/s, and KV cache hits:
python3 benchmarks/pilot-24/run_pilot.py \
  --tasks py_01,cpp_07 \
  --out-dir benchmarks/pilot-24/results/probe-new-model \
  --arm probe:"--workers 1 --max-repairs 3 --no-planner --no-auditor --offline --no-auto-tier --edit-mode auto --apply"
```
Inspect `benchmarks/pilot-24/results/probe-new-model/logs/probe/py_01.log`:
- **Does it emit a new thinking tag** (other than `<think>...</think>` or `<|channel>thought...<channel|>`)? If so, add its open/close markers to `mlx-swarm/src/thinking.rs` and add a unit test.
- **Does it collide with `### FILE:` or `<<<SEARCH` delimiters**? If so, check `region.rs` / `patch.rs`.
- **Does it respect `--thinking off`** (`chat_template_kwargs: {"enable_thinking": false}`)? Verify completion tokens aren't wasted on chain-of-thought.
- **Does `Prompt processing progress` show KV cache hits** on repair turns?

### Step 4: Fast 6-Task Gate (`--slice 6`)
Before spending 15 minutes on a full 24-task sweep, run the 6-task slice (2 Python, 2 C++, 2 Rust) comparing `auto` vs `patch` edit modes:
```bash
python3 benchmarks/pilot-24/run_pilot.py \
  --slice 6 \
  --out-dir benchmarks/pilot-24/results/new-model-slice6 \
  --arm auto:"--workers 1 --max-repairs 3 --no-planner --no-auditor --offline --edit-mode auto --apply" \
  --arm patch:"--workers 1 --max-repairs 3 --no-planner --no-auditor --offline --edit-mode patch --apply"
```
**Promotion Gate**: Require **>= 5/6** verified solves, **0** unpinned applies, and stable swap (< 4 GB) before running the full suite.

### Step 5: Full Pilot-24 Evaluation (`--slice 24 --include-holdout`)
```bash
python3 benchmarks/pilot-24/run_pilot.py \
  --slice 24 --include-holdout \
  --out-dir benchmarks/pilot-24/results/new-model-24 \
  --arm new_deep:"--workers 1 --max-repairs 3 --no-planner --no-auditor --offline --edit-mode auto --apply"
```
Compare `SCORECARD.md` directly against our current champions:
- **Historical composite, superseded for comparisons by [full runs](../benchmarks/pilot-24/MEASUREMENTS.md)**: `wifi-12b` (`gemma-4-12b-it-4bit` + `Qwen3.5-2B`) = **21/24 composite after targeted rerun**, Holdout **5/6 (83.3%)**.
- **Speed/Efficiency bar to beat**: `wifi-9b` (`Qwen3.5-9B` + `Qwen3.5-2B`) = **17/24 (70.8%)** at **9.2s median / 2.94 fixes/min**.

### Step 6: Test as Adversarial Auditor & Swarm4 Worker
A model that is great at writing code can still be a weak Auditor (or vice versa). Test it on the 3 hardest Rust edge-case tasks with Auditor + Stage 5.5 repair enabled:
```bash
python3 benchmarks/pilot-24/run_pilot.py \
  --tasks rs_04,rs_05,rs_07 --timeout 300 \
  --out-dir benchmarks/pilot-24/results/new-model-swarm4 \
  --arm new_swarm4:"--workers 4 --quorum 1 --max-repairs 3 --no-planner --edit-mode auto --apply"
```
Verify in the logs that:
- `audit_diff` returns valid RFC 8259 JSON (zero `AuditOutcome::Unavailable` parse failures).
- Higher temperatures (`T=0.45, 0.75`) do **not** cause repetition loops (if they do, lower `temperatures` in `config/swarm.example.json` or restrict the model to Fast `worker-0`).

### Step 7: Promote to Registry & Launcher
Once verified, record the exact measured numbers:
1. Add the model entry and empirical Pilot-24 scorecard to `config/models.json`.
2. Add a named profile in `scripts/start_servers.sh` and a `make serve-<profile>` target in `Makefile`.
3. Add the model ID to `download_models.sh`.
4. Commit with the scorecard numbers so every model recommendation stays 100% evidence-backed.
