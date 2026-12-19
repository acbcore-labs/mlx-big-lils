# mlx-big-lils — Local Apple Silicon MLX Coding Swarm

A zero-dependency Rust multi-role coding swarm orchestrator (`mlx-swarm`) built specifically to push 2B–12B local MLX models on a **16 GB Apple Silicon MacBook Pro (M1 Pro)** far above their stock weight class—with optional **TypeSafe Jev 1.16** decision routing (~$0.00005/call) and **100% offline fallback**.

## Architecture

```
                         +-----------------------------+
                         |   Cartographer + Headless   |
                         |   LSP (clangd / rust-ana)   |
                         |  (1-hop dependency cone)    |
                         +--------------+--------------+
                                        |
                                        v
                         +-----------------------------+
                         |  Stage 1: Architect Planner |
                         |  (Strict JSON contract &    |
                         |   invariants)               |
                         +--------------+--------------+
                                        |
                         (Optional Stage 2: Red-Team TDD)
                                        |
          +-----------------------------+-----------------------------+
          |                             |                             |
          v                             v                             v
  +---------------+             +---------------+             +---------------+
  | Worker 0      |             | Worker 1      |             | Worker 2      |
  | git worktree  |             | git worktree  |             | git worktree  |
  | T=0.15        |             | T=0.45        |             | T=0.75        |
  | Repair Loop   |             | Repair Loop   |             | Repair Loop   |
  +-------+-------+             +-------+-------+             +-------+-------+
          |                             |                             |
          +--------------+--------------+--------------+--------------+
                         |  Local Diagnostic           |
                         |  Compressor + Convergence   |
                         |  Circuit-Breaker (Jev/Off)  |
                         +--------------+--------------+
                                        |
                                        v
                         +-----------------------------+
                         | Stage 4: Best-of-N Judge    |
                         | (Jev 1.16 Choice/Noul/Score |
                         |  or Deterministic Min-Diff) |
                         +--------------+--------------+
                                        |
                                        v
                         +-----------------------------+
                         | Stage 5: Adversarial Auditor|
                         | (Reviews diff vs invariants |
                         |  with veto power)           |
                         +--------------+--------------+
                                        |
                                        v
                         +-----------------------------+
                         | Stage 6: SQLite WAL         |
                         | Blackboard + Patch Export   |
                         | (+ optional --apply)        |
                         +-----------------------------+
```

### Key Engineering Decisions
- **Zero External Rust Crates**: Compiles completely offline in ~2 seconds with `cargo build --release --offline` (0 bytes downloaded on hotspot data). Uses pure `std` for RFC 8259 JSON, HTTP/1.1, multi-threaded `git worktree` sandboxes, and LSP JSON-RPC stdio, plus macOS native `/usr/bin/curl` (TLS for Jev 1.16) and `/usr/bin/sqlite3` (WAL blackboard).
- **RAII Worktree Safety**: Every worker runs inside an isolated detached `git worktree` with a `Drop` guard so temporary worktrees never leak even on error or panic.
- **Thinking-Token Aware**: Deterministic state-machine stripper handles both Gemma 4 (`<|channel>thought...<channel|>`) and Qwen3.5 / Mellum2.1 (`<think>...</think>`) reasoning blocks cleanly without brittle regexes.
- **Verified Jev 1.16 Schema**: Implements the verified `/api/v1/decisions` schema (`state` capped <28 KB for fast default mode, `instructions` + `criteria`, `choice`, `noul`, `score`, and per-call USD cost accounting).
- **Two-tier routing** gives Fast (`:8081`) one attempt on eligible tasks by default. Deep (`:8080`) handles repairs even with `--workers 1`. The JSON setting `fast_attempts` caps Fast turns within `--max-repairs`, reserving at least one Deep turn if there are two or more attempts. Use `--no-auto-tier` for Deep only.
- **Automatic editing** uses one fenced block for a single file up to 120 lines. For multiple targets, `auto` requests complete files labeled `<<<FILE: path` up to 250 total lines and an estimated three bytes per output token including label overhead. Larger sets use SEARCH/REPLACE. Explicit `--edit-mode patch` always requests patches.

### Diagnosing Pilot-24 runs

The [pilot runner](benchmarks/pilot-24/run_pilot.py) records `failure_stage` and `last_error` in `results/pilot_runs.jsonl`. It enables `MLX_SWARM_TRACE_OUTPUT=1` for the run so `results/logs/<arm>/<task_id>.log` includes raw model text, port, completion budget, cache hits, stdout and stderr. These local logs can contain source code. Use a fresh `--out-dir` per comparison to preserve earlier logs. For manually started servers, `--server-metadata` accepts the same JSON format as `.mlx-swarm/servers.json`.

---

## Directory Layout

- `mlx-swarm/` — Zero-dependency Rust CLI & library (`src/`, `tests/integration_tests.rs`)
- `config/models.json` — Verified 16 GB M1 Pro model registry (cached Fast Tier + WiFi Deep Tier queue)
- `config/swarm.example.json` — Layered configuration template
- `scripts/doctor.sh` — Zero-download hardware, Metal GPU, toolchain, and cache preflight check
- `scripts/start_servers.sh` — Offline-safe 1-tier / 2-tier MLX server launcher
- `scripts/download_wifi_models.sh` — Tomorrow's WiFi Deep Tier pull script (`HF_XET_HIGH_PERFORMANCE=1`)
- `scripts/bench_suite.py` — Empirical coding benchmark that actually compiles & runs generated Rust and C++23 code
- `mlx-2b-bench/` — Existing MLX `.venv` and baseline benchmark results (preserved intact)

---

## Quickstart Today (0 MB Extra Downloads)

1. **Verify your environment & build:**
   ```bash
   make build
   make test
   make doctor
   ```

2. **Terminal 1 — Start cached 2-tier MLX servers (`gemma-4-e2b` on `:8080` + `Qwen3.5-2B` on `:8081`, ~3.7 GB Metal):**
   ```bash
   make serve-today
   ```
   *(Or `make serve-2b` for ultra-light 1.16 GB single-tier mode.)*

3. **Terminal 2 — Run the swarm on any Rust, C++, Python, TypeScript, or Go git repo:**
   ```bash
   ./mlx-swarm/target/release/mlx-swarm run \
     --repo /path/to/your/git-repo \
     --file src/main.rs \
     --task "Add bounded timeout support to the worker pool" \
     --oracle "cargo test" \
     --workers 3 \
     --max-repairs 3
   ```
   Add `--apply` to automatically apply the winning diff after the Adversarial Auditor approves, or inspect the saved `.patch` in `.mlx-swarm/patches/` and apply later via:
   ```bash
   ./mlx-swarm/target/release/mlx-swarm apply --repo /path/to/repo --patch .mlx-swarm/patches/run-....patch
   ```

4. **View Blackboard Telemetry History:**
   ```bash
   ./mlx-swarm/target/release/mlx-swarm history --repo /path/to/your/git-repo
   ```

---

## Upgrading Tomorrow on WiFi (Deep Coding Tier)

When you're on WiFi, pull the 16 GB Deep Tier models (`Qwen3.5-9B-MLX-4bit` ~5.6 GB and `gemma-4-12b-it-4bit` ~6.7 GB):

```bash
./scripts/download_wifi_models.sh core
```

Then launch your full 2-tier daily driver (~7.0–8.3 GB total Metal RAM, zero swap):
```bash
make serve-wifi-9b     # Qwen3.5-9B (:8080) + Qwen3.5-2B (:8081)
# or
make serve-wifi-12b    # Gemma 4 12B (:8080) + Qwen3.5-2B (:8081)
```

---

## Enabling TypeSafe Jev 1.16 Decision Routing

To swap from the offline deterministic judge to **Jev 1.16** (~$0.00005/decision, ~90–140ms):

```bash
export JEV_API_KEY="your_openrouter_or_typesafe_key"
export JEV_API_URL="https://openrouter.ai/api/v1/decisions"
export JEV_MODEL="typesafe/jev-1.16"
```

Pass `--offline` (or `SWARM_OFFLINE=1`) at any time to force 100% offline deterministic judging.
