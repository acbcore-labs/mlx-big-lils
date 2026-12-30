# mlx-big-lils — Local Apple Silicon MLX Coding Swarm (`mlx-swarm v0.6.0`)

A **zero-dependency Rust** multi-role coding swarm orchestrator engineered to push 2B–12B local MLX models on a **16 GB Apple Silicon MacBook Pro (M1 Pro)** far above their stock weight class—with **fail-closed mechanical & adversarial verification**, **1-turn post-veto Deep self-repair**, optional **TypeSafe Jev 1.16** decision routing, and **100% offline fallback**.

---

## v0.6.0 experimental policies

[Bounded context](docs/USAGE_GUIDE.md#bounded-context-and-recovery) is on by default. [Bounded recovery](config/bounded.example.json) remains optional. See the [Phase 1 offline checks](docs/PHASE1.md) for scope protection, prompt changes and replay results. An unchanged post-veto repair is now rejected before another audit. See the [qualification record and stopping rules](docs/V06_QUALIFICATION.md) for offline evidence, manual wall-power trials and release criteria.

[Phase 2 offline evaluation](docs/PHASE2.md) covers function edits, clean retries and independent examples. The optional mutation gate missed both promotion targets on the archived patches.

[Autonomous capability campaign](docs/CAPABILITY.md) covers offline acceptance, the frozen baseline, manual sessions and decision reports. Start with `make capability-preflight`.

## Adaptive coding and evaluation

[Field-12](benchmarks/field-12/README.md) tests Python implementation in excerpts from Counterfield, Sopher and mlx-big-lils without providing file paths. In the [first Qwen 9B comparison](benchmarks/field-12/MEASUREMENTS.md), single verified **2/12** and adaptive **1/12**. Eight of eleven accepted patches failed hidden checks. Neither strategy fixed the separate historical scorecard issue. Run `make field-prepare` to check the fixtures without inference.

[Adaptive usage and checks](docs/ADAPTIVE.md) covers the opt-in controller, shared budgets, repository indexing, regression challenges, dependency-aware milestones and frozen evaluations. Start with `make serve-solo-9b` and `make pilot-compare`. The existing scheduling policy remains the default.

For a complete offline comparison with one cached model, run `scripts/pilot_e2e.sh solo-9b full`. On the 16 GB M1 Pro, single and adaptive each solved **21/24** in one matched Qwen 9B run. Single accepted two incorrect patches and adaptive accepted three. Prefer `--strategy single` for similar tasks until independent evidence favors escalation. See [the paired results](benchmarks/pilot-24/MEASUREMENTS.md#full-9b-comparison).

Pilot-24 contains eight tasks per language and normally supplies the edit paths. All 24 tasks have been exposed during development. The earlier two-tier **21/24** Gemma figure combined 16 successes in one run with five additional successes in a targeted six-task rerun. The earlier Qwen 9B run scored 17/24. See the [fresh local measurements](benchmarks/pilot-24/MEASUREMENTS.md) for separate complete runs and their limits.

*Highlights:*
- **KV Prefix Caching**: An earlier run with system-message prefix alignment reduced repair-turn prompt prefill from **6.16s to 0.16s** (`Prompt processing progress: 1/1`).
- **Fail-Closed Safety**: On live 4-worker + Jev 1.16 runs (`rs_04`, `rs_07`), the Adversarial Auditor and Jev 1.16 caught subtle 3/4-byte UTF-8 and fail-open state bugs that passed visible tests and blocked `--apply` before any bad diff touched the working tree. `v0.5.0` adds **Stage 5.5 Post-Audit / Post-Jev-Reject 1-Turn Deep Repair** so those caught findings automatically trigger a targeted Deep-tier fix and full re-verification.

---

## Documentation Suite

| Document | What You'll Find |
|---|---|
| **[`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md)** | Full Macro–Meso–Micro pipeline breakdown (Stages 0–6 + Stage 5.5 repair), Fail-Closed Trust Boundary & 4 Mechanical Pins, 2-Tier Routing, Bounded Edit Modes, KV Prefix Alignment, Agent Custody/Leases/WAL Blackboard, and Jev 1.16 security. |
| **[`docs/USAGE_GUIDE.md`](docs/USAGE_GUIDE.md)** | Exhaustive CLI reference & copy-pasteable recipes for every subcommand (`run`, `plan`, `map`, `daemon`, `client`, `lsp-hover`, `history`, `stats`, `audit`, `note`, `notes`, `apply`, `jev-ping`, `doctor`), config layering, Pilot-24 benchmarking, and 16 GB tuning tips. |
| **[`docs/MODELS_AND_ONBOARDING.md`](docs/MODELS_AND_ONBOARDING.md)** | Empirical 6-model benchmark matrix, 16 GB unified memory & swap physics, model-specific quirks (Gemma-4 `### FILE:`, Qwen-2B `T <= 0.2`), and the **Step-by-Step New Model Onboarding Playbook** for future MLX releases. |

---

## 60-Second Quickstart

### 1. Build, Test, and Check Preflight (0 bytes network)
```bash
make build
make test      # Rust integration and unit tests plus Python runner tests
make clippy    # Zero warnings (-D warnings)
make doctor    # Checks hardware, Metal GPU, Rust/C++/Python toolchains, cached models
```

### 2. Download Models (one-time on WiFi)
```bash
./download_models.sh coding    # Qwen3.5-9B (~5.6 GB) + Gemma-4-12B (~6.7 GB)
./download_models.sh fast      # Qwen3.5-2B (~1.6 GB) + Gemma-4-E2B + BitNet-2B
# Or ./download_models.sh all
```

### 3. Terminal 1 — Start 2-Tier Local MLX Servers
```bash
make serve-wifi-12b            # Max IQ: Gemma-4-12B (:8080) + Qwen3.5-2B (:8081), ~8.3 GB
# Alternatives:
# make serve-wifi-9b           # Fast Daily Driver: Qwen3.5-9B (:8080) + Qwen3.5-2B (:8081), ~7.0 GB
# make serve-today             # Light 2-tier: Gemma-4-E2B (:8080) + Qwen3.5-2B (:8081), ~3.7 GB
# make serve-2b                # Ultra-light: Qwen3.5-2B solo (:8080), ~1.2 GB
```

### 4. Terminal 2 — Verify Connectivity & Run the Swarm
```bash
./mlx-swarm/target/release/mlx-swarm doctor

./mlx-swarm/target/release/mlx-swarm run \
  --repo /path/to/your/git-repo \
  --file src/main.rs \
  --task "Add bounded timeout support to the worker pool" \
  --oracle "cargo test" \
  --offline \
  --workers 3 \
  --quorum 1 \
  --max-repairs 3 \
  --apply
```

Without `--apply`, `mlx-swarm` saves a base-tree-pinned patch to `.mlx-swarm/patches/run-<id>.patch` that you can inspect and apply later under an OS `flock`:
```bash
./mlx-swarm/target/release/mlx-swarm apply \
  --repo /path/to/your/git-repo \
  --patch .mlx-swarm/patches/run-<id>.patch
```

### 5. Inspect Telemetry, Model Stats, and Audit Trail
```bash
./mlx-swarm/target/release/mlx-swarm history --repo /path/to/your/git-repo
./mlx-swarm/target/release/mlx-swarm stats   --repo /path/to/your/git-repo
./mlx-swarm/target/release/mlx-swarm audit   --repo /path/to/your/git-repo --limit 30
```

---

## Optional: Enabling TypeSafe Jev 1.16 Decision Routing

Start with `--jev-observe` to keep routing, retries and approval local. After local approval it sends the task, invariants and final diff to the configured provider for one advisory review. With credentials, legacy runs use Jev gating by default. Other CLI strategies require `--jev` for gating. See [Jev modes and offline replay](docs/USAGE_GUIDE.md#jev-modes-and-replay).

On [23 saved 9B patches](benchmarks/pilot-24/MEASUREMENTS.md#jev-safety-replay), Jev was uncertain about both incorrect patches and rejected one correct patch. Keep the local judge for routine single-worker runs.

Configure a trusted `.env` in the `mlx-big-lils` root (ignored by git).

```bash
JEV_API_KEY="your_typesafe_or_openrouter_key"
JEV_API_URL="https://api.typesafe.ai/v1/systemone"
JEV_MODEL="jev-1.16.0"
```

Verify with `mlx-swarm jev-ping`, or pass `--offline` (or `SWARM_OFFLINE=1`) at any time to force 100% local deterministic judging.

---

## Repository Layout

```text
mlx-big-lils/
├── mlx-swarm/                     # Zero-dependency Rust orchestrator (v0.5.0)
│   ├── src/
│   │   ├── main.rs                # 14 CLI subcommands & flag parser
│   │   ├── swarm.rs               # Macro-Meso-Micro orchestrator + Stage 5.5 repair loop
│   │   ├── finalize.rs            # Fail-closed type-state trust boundary & 4 mechanical pins
│   │   ├── mlx.rs                 # OpenAI-compatible MLX client, KV-aligned prompts, trace logging
│   │   ├── router.rs              # 2-tier Deep/Fast routing & repair escalation
│   │   ├── decision.rs            # Jev 1.16 client + offline deterministic judge
│   │   ├── patch.rs               # Atomic SEARCH/REPLACE + NEW_FILE parser & path guard
│   │   ├── region.rs              # Bounded whole-file (### FILE:) & region-scoped edit engine
│   │   ├── worktree.rs            # RAII git worktrees, dirty-tree snapshots, OS flock apply
│   │   ├── oracle.rs              # Real build/test oracle runner with process-group timeout
│   │   ├── cartographer.rs        # Multi-language symbol indexer & 1-hop dependency cone
│   │   ├── lsp.rs                 # Headless JSON-RPC LSP client (clangd/rust-analyzer/pyright)
│   │   ├── custody.rs             # AgentId, LeaseManager, atomic_write, OS flock
│   │   ├── blackboard.rs          # SQLite WAL telemetry + JSONL run/audit logs
│   │   ├── memory.rs              # Persistent Macro lessons.jsonl + peer SharedScratchpad
│   │   ├── daemon.rs              # Warm Unix-socket daemon & client protocol
│   │   ├── thinking.rs            # Deterministic <think> & <|channel>thought stripper
│   │   ├── config.rs              # Layered config + allowlisted Jev host & trusted .env
│   │   ├── http.rs                # Pure-std HTTP/1.1 client (chunked + keep-alive safe)
│   │   └── json.rs                # Pure-std RFC 8259 JSON parser & serializer
│   └── tests/integration_tests.rs # 14 end-to-end & P0 trust-boundary regression tests
├── docs/
│   ├── ARCHITECTURE.md            # Deep-dive system design & trust boundaries
│   ├── USAGE_GUIDE.md             # Full CLI cookbook, recipes & 16 GB tuning
│   └── MODELS_AND_ONBOARDING.md   # Empirical matrix & future model onboarding playbook
├── config/
│   ├── models.json                # Verified 6-model registry & 16 GB pairings
│   └── swarm.example.json         # Layered JSON configuration template
├── benchmarks/pilot-24/           # 24-task Python/C++/Rust benchmark suite & runner
├── scripts/
│   ├── start_servers.sh           # Offline-safe 1-tier / 2-tier MLX server launcher
│   ├── doctor.sh                  # Zero-download hardware & toolchain preflight
│   └── bench_suite.py             # Compile-verified Rust/C++23 micro-benchmark
├── download_models.sh             # Unified HuggingFace MLX model downloader
└── Makefile                       # Convenience targets (build, test, clippy, serve-*)
```
