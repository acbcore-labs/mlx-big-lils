# `mlx-swarm` Architecture Deep Dive (`v0.6.0`)

`mlx-swarm` is a zero-dependency Rust coding swarm orchestrator designed specifically for **local 2B–12B MLX models on 16 GB Apple Silicon**. Rather than relying on a single large cloud frontier model to get code right in one shot, `mlx-swarm` surrounds small local models with **deterministic engineering scaffolding**: isolated `git worktree` sandboxes, real compiler/test oracles, KV-prefix-aligned repair loops, mechanical trust-boundary pins, Best-of-N judging, and an Adversarial Auditor with a 1-turn Deep self-repair loop.

---

## 1. Zero-Dependency Philosophy

`mlx-swarm/Cargo.toml` has **zero external crates**.
- Compiles offline in ~2–10 seconds (`cargo build --release --offline`, 0 bytes network).
- Uses Rust `std` for RFC 8259 JSON (`json.rs`), HTTP/1.1 (`http.rs`), multi-threaded `git worktree` management (`worktree.rs`), Unix domain sockets (`daemon.rs`), and JSON-RPC stdio (`lsp.rs`).
- Uses macOS native `/usr/bin/sqlite3` (WAL mode) for the blackboard and native `libcurl` for optional Jev 1.16 calls.

---

## 2. Macro–Meso–Micro Pipeline (Stages 0 through 6)

```text
User Task + Target Repo
  │
  ├─[Macro Layer]─ RepoMemory (.mlx-swarm/lessons.jsonl) ──► Verified lessons from past runs
  │
  ├─[Meso Layer (--deep)]─ Deep Decomposer splits complex tasks into 2–4 sequential
  │                        milestones on an isolated staging worktree, passing
  │                        `milestone_handoff` notes forward, then audits the cumulative diff.
  │
  └─[Micro Layer (Single Stage)]
       │
       ├─ Stage 0: Cartographer RepoGraph + Strict Oracle Resolution (never silent `true`)
       │           Dirty-working-tree snapshot via temporary GIT_INDEX_FILE (F2)
       │
       ├─ Stage 0.5: Baseline Oracle Check in ephemeral worktree (records baseline test count)
       │
       ├─ Stage 1: Resolve one clear target or ask the planner for targets and advisory notes
       │           Optional Headless LSP type hover enrichment (--lsp)
       │
       ├─ Stage 2: Optional Red-Team TDD (--tdd) -> separate red and green test worktrees
       │
       ├─ Stage 3: Parallel Git Worktree Workers (Wave 1 -> Wave 2 escalation ladder)
       │     ├─ Worker 0 (T=0.15): Fast tier (:8081) attempt 1 -> escalates to Deep (:8080) on repair
       │     ├─ Worker 1 (T=0.45): Deep tier (:8080) direct (prevents 2B high-T repetition loops)
       │     ├─ Worker 2 (T=0.75): Deep tier (:8080) direct
       │     └─ SharedScratchpad exchanges peer dead-ends & discoveries; Convergence Judge prunes loops
       │
       ├─ Stage 4: Best-of-N Decision Engine (Jev 1.16 Choice/Noul or Deterministic Min-Diff)
       │           Strict F12 winner validation (only oracle-passing candidates are eligible)
       │
       ├─ Stage 4.5: Mechanical Pins Verification (`ProposedPatch` -> `VerifiedPatch`)
       │             [1] Real Oracle  [2] Scope Lock  [3] Protected Paths  [4] Test Preservation
       │
       ├─ Stage 5: Fail-Closed Adversarial Auditor (Deep tier reviews diff against the original task)
       │
       ├─ Stage 5.5: Post-Audit / Post-Jev-Reject 1-Turn Deep Repair Loop (v0.5.0)
       │             If a pin-verified candidate is Vetoed by Auditor or Rejected by Jev,
       │             feeds exact findings into 1 Deep repair turn (T=0.15) -> re-runs
       │             Oracle + 4 Mechanical Pins + Adversarial Auditor + Jev Judge.
       │
       └─ Stage 6: Type-State Finalizer (`VerifiedPatch` -> `ApprovedPatch`)
                   Atomic pinned patch export (.mlx-swarm/patches/run-*.patch)
                   Fail-closed `--apply` under OS `flock` + Macro Lesson Reflection (Fast tier)
                   SQLite WAL Blackboard + JSONL telemetry & custody audit trail
```

---

See [adaptive execution](ADAPTIVE.md) for the alternative scheduling policies, budgets, verified memory, checkpoint recovery and clean final replay shared across modes.

## 3. Fail-Closed Trust Boundary (`finalize.rs`)

No model output is ever trusted directly. A patch must traverse three Rust types before `--apply` can touch your working tree:

1. **`ProposedPatch`**: Raw diff + touched paths + oracle output produced inside a worker worktree.
2. **`VerifiedPatch`**: The finalizer checks four conditions.
   - **Pin 1 (`real_oracle`)**: `oracle_passed == true`, `oracle_kind != Unchecked`, and diff is non-empty. Passing `--oracle true` or running on a repo with no detectable build/test system fails closed immediately.
   - **Pin 2 (`scope`)**: Every modified path must belong to the nonempty explicit or resolved target set, including whitespace-only changes. Deep runs check each stage and the cumulative change.
   - **Pin 3 (`protected_path`)**: Protects test files unless `--allow-test-edits` is set. Always blocks sensitive or infrastructure paths (`.env`, `.env.*`, `.git/`, `.mlx-swarm/`, `.github/`, `.cargo/config*`).
   - **Pin 4 (`test_preservation`)**: Compares `tests_after` against `tests_before` (from Stage 0.5 baseline oracle) and rejects patches that silently delete tests to make the suite pass.
3. **`ApprovedPatch`**: Constructed **only** by `finalize::approve_patch(verified, audit)`:
   - `AuditOutcome::Approved(_)` -> **Allowed** (unless Jev returned `MergeDecision::Reject`).
   - `AuditOutcome::Disabled` (`--no-auditor`) -> **Allowed** (unless Jev returned `Reject` or `Undecided`).
   - `AuditOutcome::Vetoed(_)` -> **Blocked** (triggers Stage 5.5 repair once; still blocked if re-audit vetoes).
   - `AuditOutcome::Unavailable(_)` -> **Blocked (fail-closed)** — server crashes, timeouts, or malformed auditor JSON never silently approve a patch.

### Dirty Working Tree & Pinned Patch Safety
- **Dirty-Tree Snapshotting (`worktree.rs`, F2)**: Before Stage 1, `snapshot_working_tree` writes your current uncommitted edits into a temporary `GIT_INDEX_FILE` and creates an ephemeral tree/commit object without touching your real Git index or `HEAD`. Every worker worktree starts from your exact live edits.
- **Touched-Path-Only Diffs (`F5`)**: `sandbox.diff_paths(&touched)` diffs *only* the files explicitly written by `apply_ops`, so build byproducts (`__pycache__`, `target/`, `*.o`, test binaries) can never leak into patches.
- **Base-Tree Pinning**: Every exported `.patch` starts with `# mlx-swarm-base-tree: <sha>`. Both `--apply` and `mlx-swarm apply --patch` verify the current tree matches before applying under an exclusive OS `flock`.

---

## 4. Stage 5.5: Post-Audit / Post-Jev-Reject 1-Turn Deep Repair (`v0.5.0`)

Empirical Pilot-24 runs revealed a high-value failure mode: a worker produces a patch that passes all visible unit tests and all 4 mechanical pins, yet either:
- The **Adversarial Auditor** spots a real hidden-edge-case bug (e.g., on `rs_04`, Gemma-4-12B caught that `end_index -= 1` only handles 2-byte UTF-8 and panics on 3/4-byte UTF-8), or
- **Jev 1.16** flags the diff as `MergeDecision::Reject` (e.g., on `rs_07`, Jev caught a fail-open `state.is_none_or(...)` bug).

In `v0.5.0`, `format_post_audit_feedback` + `run_post_audit_repair` closes that loop without weakening any fail-closed invariant:
1. Triggers **only** when a candidate already passed the oracle and all 4 mechanical pins, and was either `AuditOutcome::Vetoed` or `MergeDecision::Reject` (never on `AuditOutcome::Unavailable`).
2. Spawns a fresh isolated `audit-repair` worktree at `base_snap.commit_hash`.
3. Calls the **Deep tier** (`T=0.15`, 1 turn max) with the previous diff and exact Auditor findings / Jev rejection context.
4. Runs the repaired diff back through the **entire** trust boundary: Real Oracle -> 4 Mechanical Pins -> Re-Audit -> Re-Judge.
5. If the repaired diff fails any step or is vetoed again, `mlx-swarm` fails closed (`solved=false`, `applied=false`) and preserves the patch for human inspection. On normal passing runs, Stage 5.5 adds **0.00s** overhead.

---

## 5. Two-Tier Routing, Escalation Ladder & Edit Modes

### 2-Tier Routing (`router.rs` + `swarm.rs`)
- **Fast Tier (`:8081`, e.g., `Qwen3.5-2B-MLX-4bit`, ~1.16 GB, 112 tok/s)**:
  - Used **only** for `worker-0` (`T=0.15`) on Attempt 1 of fast-eligible tasks (`fast_attempts = 1`), and for post-solve Macro Lesson Reflection.
  - Pinned to `worker_id == 0` because 2B models degenerate into repetition loops at `T >= 0.45`.
  - If Attempt 1 fails, Attempt 2+ automatically escalates to the **Deep Tier (`:8080`)**, even with `--workers 1`.
- **Deep Tier (`:8080`, e.g., `gemma-4-12b-it-4bit` or `Qwen3.5-9B-MLX-4bit`)**:
  - Handles Architect Planning, Meso Decomposition, all exploratory workers (`worker-1..N`), all repair turns (`attempt >= 2`), Adversarial Auditing, and Stage 5.5 post-audit repair.

### Conservative Escalation Ladder
- When `--workers` is **not** explicitly passed on a single-file task, `mlx-swarm` runs **Wave 1 (`N=1`)** first. If Wave 1 passes, it finishes immediately without burning extra Metal compute. Only if Wave 1 fails does it launch **Wave 2 (workers `1..N`)** on the Deep tier.
- Passing `--workers N` explicitly launches all `N` workers in parallel immediately; combine with `--quorum 1` to early-stop peers as soon as the first verified candidate passes.

### Bounded Edit Modes (`region.rs` & `patch.rs`)
Small 2B–12B models struggle with fragile unified diffs. `mlx-swarm` supports 4 modes via `--edit-mode`:

| Mode | Behavior |
|---|---|
| **`auto`** *(default)* | **Single file `<= 120` lines**: requests one fenced whole-file block.<br>**Multi-file `<= 250` total lines** (within output token budget): requests labeled complete files using angle-bracket-free `### FILE: <path>` headers (eliminating Gemma-4 `<|channel>` token collisions; `<<<FILE:` and `=== FILE: ... ===` remain accepted for backward compatibility).<br>**Larger files/sets**: automatically switches to `SEARCH/REPLACE` blocks. |
| **`whole`** | Forces complete-file output (best for small files and 2B models). |
| **`region`** | Extracts a bounded line window around the target symbol and splices the edited block back in. |
| **`patch`** | Forces `<<<FILE: ... / <<<SEARCH / === / >>>REPLACE` blocks (atomic multi-op apply with full rollback on any mismatch, plus symlink & path-traversal rejection). |

### KV Prefix Caching (`mlx.rs`)
`mlx_lm.server` caches the KV state of matching prompt prefixes across sequential turns. `mlx-swarm` keeps the static system prompt, repo map, and file snapshots invariant in the system/prefix portion of the prompt while appending repair diagnostics at the tail. Verified live on M1 Pro: repair-turn prefill drops from **6.16s to 0.16s** (`Prompt processing progress: 1/1`).

---

## 6. Agent Custody, Memory, LSP & Daemon

- **Agent Custody (`custody.rs`)**: Every actor carries a canonical `AgentId` (`run-<id>/worker-0`, `run-<id>/auditor`, `run-<id>/audit-repair`). An in-process `LeaseManager` enforces R/W exclusivity on worktrees and patch paths, while `atomic_write` (temp + fsync + rename) and POSIX `flock` protect `.mlx-swarm/` and repo applies against concurrent runs.
- **Blackboard (`blackboard.rs`)**: Persists `runs`, `events`, and `audit_trail` tables in `.mlx-swarm/blackboard.sqlite` (SQLite WAL mode) alongside append-only `.mlx-swarm/swarm_runs.jsonl`.
- **Two-Layer Memory (`memory.rs`)**:
  - *Micro (`SharedScratchpad`)*: In-memory per-run bulletin board so parallel workers share dead-ends and discoveries without echoing their own notes.
  - *Macro (`RepoMemory`)*: Persistent `.mlx-swarm/lessons.jsonl` storing repo-specific invariants. Automated reflection writes lessons **only** from verified + audit-approved solves (`solved && audit.allows_lesson_capture()`).
- **Headless LSP (`lsp.rs`)**: Speaks standard LSP JSON-RPC over stdio to `clangd`, `rust-analyzer`, or `pyright-langserver` to inject exact type signatures into worker prompts (`--lsp` or `mlx-swarm lsp-hover`).
- **Warm Daemon (`daemon.rs`)**: `mlx-swarm daemon` keeps the Cartographer `RepoGraph` and optional LSP server warm in memory behind a Unix domain socket (`/tmp/mlx-swarm.sock`) for sub-second `client` queries (`ping`, `status`, `reindex`, `map`, `hover`, `run`, `shutdown`).

---

## 7. TypeSafe Jev 1.16 Integration & Security (`decision.rs`, `config.rs`)

[Jev modes and replay](USAGE_GUIDE.md#jev-modes-and-replay) describes activation and data sent to the service. Observation keeps the deterministic judge for the entire run, including staged work. The final review runs synchronously after local approval and any requested apply. Its result affects only telemetry. An invalid observation endpoint disables the observer.

In gate mode the controller retains these responsibilities.

1. Multi-file routing stays local. Otherwise clear evidence of coordination or complexity selects Deep. Fast requires a localized change with low multi-file probability. Ambiguous answers preserve the local route.
2. Bounded recovery and adaptive branches retain their own stop rules. For other branches a measured improvement skips remote pruning. Identical diagnostics can stop locally. A missing or invalid convergence answer cannot prune a changed diagnostic.
3. The controller screens oracle passes with mechanical pins and groups identical diffs. With at least two distinct eligible patches, a [Choice](https://docs.typesafe.ai/primitives/choice) must have a valid distribution over exactly the supplied options and majority support for the selected label. Otherwise the deterministic winner proceeds to safety review. Ranking alone never grants approval.
4. A [Noul](https://docs.typesafe.ai/primitives/noul) evaluates the entire selected patch against the task and invariants. The default decision is Accept at or above 0.70, Reject at or below 0.30 and Undecided in between. Invalid, missing, skipped and failed safety responses are Undecided with no probability. A real auditor approval is required to proceed through uncertainty. Milestones without a blocking auditor stop on uncertainty without replanning. Rejection can trigger one distinct repair under the existing repair policy. The replacement must pass its own checks.
5. Credentials come from one trusted source. By default only HTTPS on port 443 at `api.typesafe.ai`, `api.us.typesafe.ai` or `openrouter.ai` is allowed. `--allow-jev-host` explicitly overrides this restriction. Never send credentials to an untrusted host.

Each coordinator or worker uses a separate persistent Jev handle. Requests skip scheduling if the run deadline cannot accommodate their timeout plus one second. The last two request slots are reserved for safety reviews. A transport failure, malformed JSON or non-success HTTP response disables subsequent requests for the run. In-flight work may finish. Responses are capped at 256 KiB.

## v0.6 context admission and recovery

The Rust orchestrator owns tools and selects one edit contract per call. Every MLX role builds a fresh system and user message. The client runs admission before reserving completion tokens or sending HTTP. The default bounded policy estimates one token per UTF-8 content byte and reserves the larger of 512 tokens and 10% of the configured window, rounded up, for framing and estimation uncertainty. The request's generation ceiling is reserved in the admission calculation independently of run-wide completion accounting.

The original task, source, output instructions and active repair evidence take precedence. The baseline diagnostic and visible test excerpts come next, ahead of dependency and LSP context, advisory notes, lessons and peer feedback. The builder selects complete lines and leaves up to 3,584 bytes for dynamic strategy and recovery content before filling the static prefix. A larger required diagnostic can displace optional context. Prefix changes are expected when the edit mode, source region or retrieved evidence changes. Cache hits depend on the serving backend.

The oracle continues draining both pipes with a 256 KiB limit per stream, retaining head and tail. Verification uses bounded captured evidence independently of the shorter repair diagnostic. Bounded prompts prioritize previous hunks that match reported files or identifiers. Audit always receives the complete diff or fails admission. A single-target edit can retry admission with a structural region, then route from Fast to Deep. Exhaustion produces a recorded rejection with no charge for an unsent request.

Every strategy stops a worker that repeats a failed Git diff before rerunning the oracle. Bounded recovery also tracks normalized diagnostic signatures. It retains the strongest failure by category, error count and reported test count. A repeated pair or two successive comparisons without improvement stops a Deep branch. Format correction is allowed once. Fast failures leave a Deep opportunity when permitted by the attempt budget. Post-veto repair has one turn. An identical candidate preserves the previous rejection, even under the legacy recovery policy.

Verified handoffs create a fresh scratchpad per stage and replan. Only successful staged checkpoints carry forward. The JSON handoff records dependencies, tree, actual paths, estimated changed declarations, acceptance criteria, invariants, oracle fingerprint and remaining obligations. Symbol attribution is heuristic. Full integration replay, stage oracles, applicable challenges, pins and cumulative review remain authoritative. Automatic repository lessons require an applied change with explicit audit approval.

Version 2 run reports add per-call roles, model profiles, token estimates, section reductions, usage completeness, candidate fingerprints, checkpoint and final decision events. Fingerprints support comparisons only. Keep reports private as they can include source excerpts. See the [qualification record](V06_QUALIFICATION.md).
