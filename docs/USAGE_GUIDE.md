# `mlx-swarm` Usage Guide & Cookbook (`v0.6.0`)

This guide breaks down every subcommand, flag, configuration layer, and workflow pattern so you can get maximum accuracy and throughput out of `mlx-swarm` on a **16 GB Apple Silicon Mac**.

---

## 1. Starting & Managing Local MLX Servers

Always start your local MLX servers in Terminal 1 using `scripts/start_servers.sh` (which enforces `HF_HUB_OFFLINE=1`, bounds `--prompt-cache-size 4`, and writes `.mlx-swarm/servers.json`):

```bash
# Gemma 12B with a fast tier (~8.3 GB model memory)
make serve-wifi-12b

# Fast Daily Driver (17/24 = 70.8%, 9.2s median, ~7.0 GB Metal)
make serve-wifi-9b

# Light 2-Tier (good when browser/IDE RAM is tight, ~3.7 GB Metal)
make serve-today

# Ultra-Light Single-Tier (travel / battery / heavy Xcode load, ~1.2 GB Metal)
make serve-2b
```

Verify both tiers and Jev connectivity before running:
```bash
./mlx-swarm/target/release/mlx-swarm doctor
```

---

## 2. Core Recipes (Copy-Paste Examples)

### Recipe A: Fast Surgical Bugfix (1 File, Auto-Escalation)
Best for everyday bugfixes where you know the file. Leaving `--workers` unset lets `mlx-swarm` try 1 worker first (Fast tier attempt 1 -> Deep tier on repair) and escalate to 3 workers only if Wave 1 fails:
```bash
./mlx-swarm/target/release/mlx-swarm run \
  --repo /path/to/repo \
  --file src/parser.rs \
  --task "Reject unclosed quote strings instead of panicking on slice bounds" \
  --oracle "cargo test" \
  --apply
```

### Recipe B: Multi-File Refactor (Explicit Targets + Quorum Early-Stop)
When an edit spans 2–4 files (e.g., library + caller + header), pass `--file` for each file and use `--workers 3 --quorum 1 --no-planner` to get parallel diversity and stop immediately on the first verified solve:
```bash
./mlx-swarm/target/release/mlx-swarm run \
  --repo /path/to/repo \
  --file src/auth.py \
  --file src/routes.py \
  --task "Add optional scope parameter to verify_token and update all callers" \
  --oracle "pytest -q" \
  --workers 3 \
  --quorum 1 \
  --max-repairs 3 \
  --no-planner \
  --apply
```

### Recipe C: Maximum-Safety Autonomous Mode (Hard Edge-Case Bugs)
Uses **Gemma-4-12B (`wifi-12b`)** + **4 parallel workers** + **Jev 1.16 safety judge** + **Adversarial Auditor** + **Stage 5.5 1-Turn Post-Veto Deep Repair**:
```bash
./mlx-swarm/target/release/mlx-swarm run \
  --repo /path/to/repo \
  --file src/utf8.rs \
  --task "Truncate UTF-8 strings safely to max_bytes without splitting multi-byte chars" \
  --oracle "cargo test" \
  --workers 4 \
  --quorum 1 \
  --max-repairs 3 \
  --apply
```
If a worker passes visible tests with a subtle 3/4-byte bug and the Auditor or Jev catches it, Stage 5.5 automatically runs 1 targeted Deep repair turn with the exact findings, then re-verifies Oracle + 4 Mechanical Pins + Auditor + Jev before applying.

### Recipe D: Complex Feature with Meso Multi-Milestone Decomposition (`--deep`)
For tasks that naturally break into 2–4 sequential steps (e.g., data model -> core logic -> CLI wiring -> tests), `--deep` splits the task into milestones on an isolated staging worktree, commits each verified milestone, carries handoff notes forward, and audits the cumulative diff at the end:
```bash
./mlx-swarm/target/release/mlx-swarm run \
  --repo /path/to/repo \
  --task "Add JSON export format with schema validation and CLI --format json flag" \
  --oracle "cargo test" \
  --deep \
  --workers 2 \
  --max-repairs 3
```
*(Inspect the generated `.mlx-swarm/patches/run-<id>-deep.patch` first, or add `--apply` to apply automatically if approved.)*

### Recipe E: Red-Team TDD (`--tdd`) + Headless LSP Type Grounding (`--lsp`)
Use an oracle that discovers new tests. Generated tests run in temporary worktrees and cannot expand the allowed source files.

```bash
./mlx-swarm/target/release/mlx-swarm run --strategy adaptive --offline --tdd --lsp \
  --repo /path/to/python-repo --file parser.py \
  --task "Fix parse_record when the last line lacks a newline" \
  --oracle "python3 -m unittest discover"
```

### Recipe F: 100% Offline / Airplane Mode
Add `--offline` (or `export SWARM_OFFLINE=1`) to bypass Jev 1.16 completely and use the deterministic local judge:
```bash
./mlx-swarm/target/release/mlx-swarm run \
  --repo /path/to/repo \
  --file src/lib.rs \
  --task "Fix integer overflow in backoff calculation" \
  --oracle "cargo test" \
  --offline \
  --apply
```

### Recipe G: Deep-Only Mode (Bypassing Fast Tier)
If you want even `worker-0` Attempt 1 to start on the Deep tier (`:8080`) for maximum reasoning quality from token 1:
```bash
./mlx-swarm/target/release/mlx-swarm run \
  --repo /path/to/repo \
  --file src/engine.rs \
  --task "Refactor state machine transitions to fail closed" \
  --oracle "cargo test" \
  --no-auto-tier
```

---

## 3. Complete CLI Subcommand Reference

| Subcommand | Purpose | Example |
|---|---|---|
| `run` | Execute the full coding swarm pipeline | `mlx-swarm run --repo . --file a.py --task "..." --oracle "pytest"` |
| `plan` | Dry-run Stage 1 Architect Planner (prints JSON contract & invariants) | `mlx-swarm plan --repo . --task "Add retry backoff"` |
| `map` | Render Cartographer's task-relevance-scored repo map & 1-hop cone | `mlx-swarm map --repo . --task "patch parser" --max-chars 4000` |
| `daemon` | Start persistent warm Unix-socket server (`/tmp/mlx-swarm.sock`) | `mlx-swarm daemon --repo /path/to/repo --lsp` |
| `client` | Send fast JSON commands to a running daemon (`ping\|status\|reindex\|map\|hover\|run\|shutdown`) | `mlx-swarm client --op map --task "auth"` |
| `lsp-hover` | Query a single headless LSP type hover at 0-based line/col | `mlx-swarm lsp-hover --repo . --file src/main.rs --line 42 --col 10` |
| `history` | List recent runs from SQLite WAL blackboard | `mlx-swarm history --repo . --limit 20` |
| `stats` | Head-to-head model scorecard aggregated from SQLite | `mlx-swarm stats --repo .` |
| `audit` | Chronological per-agent custody trail (filterable by `--run`) | `mlx-swarm audit --repo . --run run-12345 --limit 50` |
| `note` | Manually record a persistent repo invariant in `.mlx-swarm/lessons.jsonl` | `mlx-swarm note --repo . --tag rust --text "Never use unwrap() in finalize.rs"` |
| `notes` | List or search persistent institutional repo lessons | `mlx-swarm notes --repo . --task "finalize"` |
| `apply` | Apply a saved base-tree-pinned `.patch` under OS `flock` | `mlx-swarm apply --repo . --patch .mlx-swarm/patches/run-....patch` |
| `jev-review` | Send one task and raw UTF-8 diff for a JSON judgment without running MLX or applying edits | `mlx-swarm jev-review --task "Fix parsing" < change.diff` |
| `jev-ping` | Verify live TypeSafe Jev 1.16 latency, auth, and cost | `mlx-swarm jev-ping` |
| `doctor` | Check Deep/Fast MLX server health and Jev configuration | `mlx-swarm doctor` |

---

## 4. Run flags

See the [adaptive guide](ADAPTIVE.md) for JSON equivalents, hardware limits, stage-specific checks and examples. [Phase 2](PHASE2.md) covers the experimental editing, retry and review controls and their limitations.

| Flag | Default | Description |
|---|---|---|
| `--repo <DIR>` | `.` (`$SWARM_REPO`) | Target git repository path |
| `--file <REL>` | automatic | Restrict edits to this repo-relative path (repeatable) |
| `--task <DESC>` | `$SWARM_TASK` | Natural-language task specification |
| `--oracle <CMD>` | *(auto-detected)* | Shell command returning 0 on pass; fails closed if none detected or no-op |
| `--edit-mode <MODE>` | `auto` | `auto` \| `whole` \| `function` \| `region` \| `patch` |
| `--thinking <on\|off>` | `off` | Control worker reasoning tokens (keep `off` for fast coding loops) |
| `--strategy <MODE>` | `legacy` | `legacy`, `single`, `fixed` or `adaptive` |
| `--budget-seconds <N>` | 0 | Run-wide scheduling deadline |
| `--budget-tokens <N>` | 0 | MLX completion tokens shared by all roles |
| `--memory-mb <N>` | 0 | Host memory admission threshold in MiB |
| `--challenge <CMD>` | unset | Extra independent check in a fresh worktree |
| `--jev-observe` | unset | Keep decisions local and request one advisory review of the approved final diff |
| `--jev` | unset | Enable configured Jev for non-legacy strategies |
| `--workers <N>` | `3` *(1->3 ladder)* | Parallel git worktree workers (passing explicitly disables 1->N ladder) |
| `--quorum <N>` | `0` *(run all)* | Early-stop remaining workers once `N` workers pass oracle |
| `--max-repairs <N>` | `3` | Max generate-and-repair attempts per worker |
| `--deep` | `false` | Enable Meso multi-milestone decomposition on isolated staging worktree |
| `--no-auto-tier` | `false` | Force Deep tier on all attempts (disable Fast tier on worker-0) |
| `--deep-url <URL>` | `127.0.0.1:8080` | Deep-tier MLX server endpoint |
| `--deep-model <ID>` | `default_model` | Deep-tier model ID sent in API requests |
| `--fast-url <URL>` | `127.0.0.1:8081` | Fast-tier MLX server endpoint |
| `--fast-model <ID>` | `default_model` | Fast-tier model ID sent in API requests |
| `--config <FILE>` | *(none)* | Load layered JSON config (see `config/swarm.example.json`) |
| `--env-file <FILE>` | *(tool-home `.env`)* | Explicit trusted `.env` for Jev credentials |
| `--allow-jev-host` | `false` | Allow non-allowlisted Jev API hostnames |
| `--mutation-floor-pct <N>` | unset | Require static checks and 1–100% mutation kills on at least three usable variants |
| `--spec-probe` | `false` | Request independent examples for one Python function and abstain on disagreement |
| `--caller-check` | `false` | Run a temporary standalone caller regression for Python, Rust or C++ (single stage) |
| `--tdd` | `false` | Require generated tests to fail on base and pass on candidate |
| `--lsp` | `false` | Enable Headless LSP type-hover context injection |
| `--no-planner` | `false` | Skip planning. Supply target files or name one unambiguous path or symbol |
| `--no-auditor` | `false` | Skip the auditor and automatic lesson capture |
| `--no-planner-invariants` | `false` | Omit planner suggestions from worker prompts |
| `--allow-test-edits` | `false` | Allow edits to test files within the resolved scope |
| `--visible-test-chars <N>` | `3600` | Limit visible test excerpts across all files. Zero omits the excerpts |
| `--max-swap-mb <N>` | unset | Refuse startup when swap usage reaches N MiB or cannot be measured |
| `--offline` | `false` | Force offline deterministic judge (ignore Jev key) |
| `--apply` | `false` | Apply winning diff to repo under OS `flock` if approved |

---

## 5. Persistent Warm Daemon Workflow

On larger repos, indexing symbols and spinning up `clangd` or `rust-analyzer` on every invocation adds seconds of cold start. Run the daemon once per repo:

```bash
# Terminal 1: Start warm daemon
./mlx-swarm/target/release/mlx-swarm daemon --repo /path/to/repo --lsp

# Terminal 2: Instant queries & runs over /tmp/mlx-swarm.sock
./mlx-swarm/target/release/mlx-swarm client --op ping
./mlx-swarm/target/release/mlx-swarm client --op status
./mlx-swarm/target/release/mlx-swarm client --op map --task "token validator" --max-chars 3000
./mlx-swarm/target/release/mlx-swarm client --op run --file src/auth.rs --task "Fix expiry check" --apply
./mlx-swarm/target/release/mlx-swarm client --op shutdown
```

---

## 6. Institutional Repo Memory (`note` / `notes`)

Teach `mlx-swarm` project-specific rules once so every future Architect, Worker, and Repair turn sees them automatically:

```bash
./mlx-swarm/target/release/mlx-swarm note \
  --repo /path/to/repo \
  --tag rust --tag security \
  --text "All state-machine fallbacks must fail closed; never use Option::is_none_or to allow execution."

# Inspect what gets injected for a given task:
./mlx-swarm/target/release/mlx-swarm notes --repo /path/to/repo --task "state machine apply"
```

---

## 7. Benchmarking & Debugging with Pilot-24

Run controlled A/B evaluations across models, flags, or code changes:

```bash
# Fast 6-task smoke gate (~1–2 min)
python3 benchmarks/pilot-24/run_pilot.py \
  --slice 6 \
  --out-dir benchmarks/pilot-24/results/smoke-check \
  --arm auto:"--workers 1 --max-repairs 3 --no-planner --no-auditor --offline --edit-mode auto --apply"

# Full 24-task evaluation including all exposed tasks
python3 benchmarks/pilot-24/run_pilot.py \
  --slice 24 --include-holdout \
  --out-dir benchmarks/pilot-24/results/full-eval \
  --arm wifi12b:"--workers 1 --max-repairs 3 --no-planner --no-auditor --offline --edit-mode auto --apply"

# Targeted re-run on specific hard tasks with four workers and auditor
python3 benchmarks/pilot-24/run_pilot.py \
  --tasks rs_04,rs_05,rs_07 --timeout 300 \
  --out-dir benchmarks/pilot-24/results/hard-rust \
  --arm swarm4_local:"--workers 4 --quorum 1 --max-repairs 3 --no-planner --edit-mode auto --apply"
```

Every run writes:
- `SCORECARD.md` — Markdown summary table (verified solves, visible/hidden pass, fixes/min, median latency, unpinned applies).
- `pilot_runs.jsonl` — Per-task metrics, `failure_stage`, and `last_error`.
- `logs/<arm>/<task_id>.log` — Full raw model trace (`MLX_SWARM_TRACE_OUTPUT=1`), prompt/completion tokens, KV cache hits, stdout, and stderr.

*(Note: `benchmarks/pilot-24/results/` is gitignored so local traces containing source code are never accidentally committed.)*

---

## 8. Maximizing Performance on 16 GB Apple Silicon

1. **Watch Swap (`sysctl vm.swapusage`)**: Keep macOS swap under **4 GB**. Heavy Chrome tabs, Docker Desktop, or Electron apps competing with an 8.3 GB Metal model can slow token generation by 2–4x. `run_pilot.py` warns automatically when swap exceeds 4 GB.
2. **Keep `--thinking off` for Workers**: Enabling worker reasoning tokens burns 500–1,500 tokens per attempt without improving compile-verified pass rate on 2B–12B models. Keep thinking `off` and spend those tokens on real compiler repair turns instead.
3. **Use `--quorum 1` with `--workers 3..4`**: On single-GPU Apple Silicon, MLX serializes requests across workers. `--quorum 1` cancels remaining workers the instant one passes the oracle, cutting wall-clock time dramatically.
4. **Bound KV Cache RAM**: `scripts/start_servers.sh` defaults to `MLX_PROMPT_CACHE_SIZE=4`. If you are tight on RAM, launch with `MLX_PROMPT_CACHE_SIZE=2 ./scripts/start_servers.sh wifi-12b`.
5. **Use `--file` to narrow scope.** One explicit file skips the planner. The scope check also runs when the swarm selects the targets.

## Bounded context and recovery

For an already running solo 9B or 12B server, start with a reviewable patch in a trusted Git checkout.

```sh
./mlx-swarm/target/release/mlx-swarm run \
  --config config/bounded.example.json --offline \
  --repo /path/to/repo --file src/parser.rs \
  --task 'Fix parsing when the last record has no newline' \
  --oracle 'cargo test --offline'
```

For a solo 2B server on the Deep endpoint add `--deep-profile compact --deep-context-tokens 8192`. Add `--deep` to request milestone decomposition. The example uses one worker and one server. Use `--strategy adaptive` for the optional one-time milestone replan. Pass `--apply` only when an approved change should be applied. Worktrees isolate edits. Verification commands execute with your local permissions.

| CLI option | JSON field | Default | Choices |
|---|---|---|---|
| `--context-policy` | `context_policy` | bounded | legacy, bounded |
| `--recovery-policy` | `recovery_policy` | legacy | legacy, bounded, clean |
| `--handoff-policy` | `handoff_policy` | legacy | legacy, verified |
| `--fast-profile` | `fast_profile` | auto | auto, legacy, compact, standard |
| `--deep-profile` | `deep_profile` | auto | auto, legacy, compact, standard |
| `--fast-context-tokens` | `fast_context_tokens` | 8192 | Integer above 512 |
| `--deep-context-tokens` | `deep_context_tokens` | 16384 | Integer above 512 |

CLI values override the config. The new JSON options are `no_planner_invariants`, `allow_test_edits`, `visible_test_chars` and `max_swap_mb`. Under bounded admission, `auto` recognizes the supported Qwen3.5 2B and 9B and Gemma 4 12B model identifiers. Unknown identifiers, including `default_model`, retain legacy capability selection. Select the profile explicitly when using an alias. Endpoint windows must fit the actual model. They are separate from `--budget-tokens`, which limits run-wide completion tokens.

Compact profiles limit map, LSP and peer sections to 1,200, 384 and 240 bytes. They accept small labeled whole-file sets and route complex multi-file patch requests to a standard Deep client when available. A solo compact client can return `unsupported_profile`. For `context_exhausted`, inspect `admission_rejected` in the run report, narrow the requested files or use a validated larger window. Never remove required checks to make the prompt fit.

Omit the example configuration to restore defaults. See [offline checks, evaluation and release decisions](V06_QUALIFICATION.md).

## Jev modes and replay

| Mode | Activation | Effect |
|---|---|---|
| Local | `--offline`, offline environment, or missing credentials | Zero Jev requests |
| Observe | `--jev-observe` | One review at most, after local approval and any requested apply. Includes the combined patch for a multi-milestone run |
| Gate | Configured legacy default, or `--jev` on other strategies | May affect routing, convergence, ranking, repair and approval |

Choose one flag. `SWARM_OFFLINE=1` and process `HF_HUB_OFFLINE=1` take precedence. For socket runs set the mode when starting the daemon. Observation sends task text, invariants and the full approved diff. It can delay the final summary by one request. Gate mode may also send diagnostic summaries and competing patches. Use local mode for private work that must stay on the machine.

Inspect `.mlx-swarm/reports/<run-id>.json` for `settings.jev_mode`, `jev_calls`, `jev_circuit_open`, and events named `jev_request`, `jev_rank`, `jev_route`, `jev_convergence` and `jev_review`. Request events report state bytes, elapsed milliseconds, status and available cost information. A successful transport can still return an unusable judgment. Check the review probability and fallback events. Cost uses provider-reported cost or a historical token estimate and can be zero when usage is missing.

| JSON setting | Default | Valid range |
|---|---|---|
| `jev_timeout_ms` | 1500 | 1–10000 per call |
| `jev_max_calls` | 12 | 1–100 shared across a swarm run |
| `jev_max_state_bytes` | 28000 | 1–28000 serialized UTF-8 bytes. Oversized state skips the call |
| `jev_merge_threshold` | 0.70 | 0.50–1.00 |
| `jev_convergence_threshold` | 0.30 | 0–0.50 |

If a gated run is undecided and lacks a blocking auditor approval, inspect the saved patch and the request status. Fix authentication or endpoint errors before retrying. For a state limit, narrow the task. A rejected diff must pass a fresh review after correction. Do not count a service failure as evidence that the patch is incorrect.

### Compare safety judgments on a frozen arm

The standard pilot stays offline. Preview the separate replay on a completed exposed Pilot-24 results directory with archived patches. No model server is needed.

```sh
python3 benchmarks/pilot-24/jev_replay.py "$RESULTS" --arm single
```

A live replay sends only the public task prompt and the archived diff for each applied patch to the configured Jev endpoint. It uses the configured key and may incur charges. Inspect the patches and approve the call budget before running. After building the updated binary with `make build`, add `--live --max-calls 24 --output "$RESULTS/jev-single.jsonl"` to the preview. Each review starts a new client. Latency is cold request time. Hidden test labels stay local. An invalid answer or request failure stops the screen. A partial file without a summary is inconclusive.

Use one complete 24-task arm fixed in advance. A promising result requires at least one known incorrect patch rejected, zero correct patches rejected or undecided, and p95 request time below 1.5 seconds. Count undecided cases separately. Without a known incorrect patch the screen is inconclusive. If the screen misses these targets, keep the new strategies local by default. Allow one correction for a concrete integration defect and stop. This screen measures the review decision only. Routing changes, repair outcomes and default promotion require independent evidence on unseen tasks.
