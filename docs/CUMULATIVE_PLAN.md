# mlx-big-lils — Cumulative Master Plan & Status Tracker

**Last Updated:** 2026-12-20  
**Branch / HEAD:** `feature/counterfield-shadow` @ `60f7aff` (pushed to `origin`)  
**Sources Synthesized:**
1. `ASSESSMENT.md` (2026-12-19, `1171308` v0.3.0 — trust-boundary & mechanical-sympathy audit: `F1`–`F17`)
2. `REVIEW.md` (2026-12-19, `1171308` v0.3.0 — design & implementation review: 6 priority fixes, bounded region editing, unified finalizer, Pilot-24)
3. `RECOMMENDATIONS.md` (2026-12-20, `d940bea` v0.5.0 — empirical replay of `solo-9b.zAJP06Vc`: `R1`–`R10`, `E1`–`E3`)
4. **Assistant Synthesis & Implementation Log** (commits through `60f7aff`, live verification, and next-step sequencing)

---

## 1. Success Criteria

> *With audit policy P on the 24-task suite at matched budget, applied precision is at least the no-auditor baseline and verified solves per minute are at least 90% of it, with zero unpinned applies and a measured hidden outcome for every blocked candidate.*

**Current Verification Baseline (`60f7aff`):**
- `cargo clippy --all-targets --offline -- -D warnings`: **0 warnings**
- `cargo test --lib --offline`: **35/35 passed**
- `cargo test --test integration_tests --offline`: **28/28 passed**
- `python3 -m unittest discover -s benchmarks/pilot-24`: **16/16 passed** (`11` `test_run_pilot.py` + `5` `test_counterfield.py`)
- Release binary (`mlx-swarm/target/release/mlx-swarm`): **built & current**

---

## 2. Completed Work (Done & Verified)

### Phase A — v0.3.0 → v0.5.0 Trust-Boundary & Architecture Overhaul (`1171308` → `d940bea`)
Closed the P0/P1 defects from `ASSESSMENT.md` (`F1`–`F14`) and `REVIEW.md`:
- [x] **Fail-closed auditor gate (`F1`, Review #1)**: Explicit `Approved / Vetoed / Unavailable / Disabled` states; `--apply` requires approval when enforcing.
- [x] **Dirty-tree snapshot pinning (`F2`, Review #3)**: Snapshot working tree into a base tree hash, pin `# mlx-swarm-base-tree:` in patches, verify before `--apply`.
- [x] **Baseline oracle before Stage 1 (`F3`)**: Run oracle on base worktree prior to spending worker generations.
- [x] **Oracle process-group timeout & concurrent pipe drain (`F4`, Review #5)**: Eliminated pipe-buffer deadlock and orphaned child hangs.
- [x] **Touched-path diff capture (`F5`, Review #3)**: Candidate diffs built strictly from touched files, excluding `__pycache__`, build logs, and `.mlx-swarm/`.
- [x] **Atomic patch rollback (`F6`, Review #4)**: Validated edit sets and rolled back cleanly on mid-batch errors.
- [x] **No `true` oracle fallback (`F7`, Review #2)**: Refuses unchecked/no-op oracles; preserves failed test exits over fallback builds.
- [x] **`.env` credential & host hardening (`F8`)**: Same-source key/URL resolution, no untrusted cwd `.env` hijacking, allowlisted Jev hosts.
- [x] **`default_model` client pairing (`F9`)**: Prevented silent server model swaps; server manifest tracking in `servers.json`.
- [x] **Thinking-model truncation & `content: null` handling (`F10`)**: Distinct handling of `finish_reason=length`, per-role `enable_thinking` control, `cached_tokens` logging (`F13`).
- [x] **Deep-mode telemetry & clean staging (`F11`, Review #3)**: Parent blackboard recording, `.git/info/exclude` for `.mlx-swarm/`, no artifact pollution in cumulative diffs.
- [x] **Validated judge selection & truthful exit/stats (`F12`, Review #6)**: Winner validated against passing candidates; `solved` / `applied` / exit status tracked honestly.
- [x] **Bounded region editing & unified finalizer (Review architecture)**: Region splicing (`region.rs`), 4 mechanical pins (`finalize.rs`), single finalization path.
- [x] **Frozen Pilot-24 benchmark & Counterfield shadow bridge (Review eval, `d940bea`)**: 24-task Rust/C++/Python suite with visible + hidden oracles, `check_results.py`, `export_counterfield.py`, and `test_counterfield.py`.

### Phase B — Post-`zAJP06Vc` P0 & P2 Hardening Sprint (`358abd0`, `60f7aff`)
Closed the immediate truthfulness and waste defects exposed by `RECOMMENDATIONS.md`:
- [x] **R1 — Hidden-oracle scoring on blocked proposals (`358abd0`)**: Added `evaluate_archived_patch()` in `benchmarks/pilot-24/run_pilot.py`, persisted `proposal_visible_pass` and `proposal_hidden_pass` in `pilot_runs.jsonl` + `measurements.csv`, propagated real `"correct"`/`"incorrect"` outcomes into `export_counterfield.py`, and added unit coverage in `test_run_pilot.py`.
- [x] **R2 — Strict auditor completion & JSON parsing (`358abd0`)**: Extracted `parse_audit_completion()` in `mlx-swarm/src/mlx.rs` to reject `finish_reason == "length"` and require an explicit boolean `"approved"` key (eliminating `{}` finding salvage). Updated `json::parse_first_object()` in `mlx-swarm/src/json.rs` to return the first real `JsonError` and byte offset.
- [x] **R3 — Auditor off by default (`358abd0`)**: Set `enable_auditor: false` in `SwarmConfig::default()` (`config.rs`, `verification.rs`); enforcing policies (`observe`/`gate`/`repair`) are strictly opt-in.
- [x] **R4 — Mechanical no-test-edits pin in Stage 5.5 repair (`358abd0`)**: Added `check_no_test_edits()` in `finalize.rs` and enforced it in `run_post_audit_repair()` (`swarm.rs`), rejecting post-audit repairs that modify dedicated test files (`test_*`, `*_test.*`, `tests/`) or inline Rust `#[cfg(test)]`/`#[test]` hunks.
- [x] **R9 (core) — Worker duplicate-diff dedup & stuck-branch pruning (`358abd0`, `60f7aff`)**: Tracked per-worker diff SHA-256 hashes in `run_worker_wave()`. First duplicate skips the redundant oracle run, logs `duplicate_diff`, bumps temperature (`+0.15`, capped at `0.85`), and steers the next attempt; a second duplicate (or duplicate at `max_repairs` on a non-Fast tier) sets `pruned_reason`, logs `convergence_prune`, and exits early.

---

## 3. Active & Upcoming Roadmap (Prioritized)

### Stage 1 — Immediate Validation & Branch Checkpoint (No Code Churn)
- [ ] **E1 — Offline re-score of `solo-9b.zAJP06Vc` (free, ~15s, no model)**
  - Run `evaluate_archived_patch` + `export_counterfield.py` on existing `solo-9b.zAJP06Vc` artifacts.
  - Confirm all 16 previously `"unknown"` blocked cells in Counterfield `crosstab.json` resolve to `"correct"`/`"incorrect"` (expected: 11 wrong blocks, 5 right).
- [ ] **R8 — Live 5-task `observe` smoke check (~2 min)**
  - Run `py_06,cpp_06,rs_04,rs_05,rs_07` under `observe` with binary `60f7aff`.
  - Verify `proposal_hidden_pass`, strict R2 `unavailable` classification, R9 dedup/pruning, and R3 off-by-default in live telemetry.
- [ ] **Merge checkpoint**: Merge `feature/counterfield-shadow` → `main` once E1 + smoke check are clean (locks in verified P0/P2 baseline and Counterfield bridge).

### Stage 2 — P1 Safety Through Checkable Evidence (Auditor v2)
*Core thesis (shared across all 3 reviews): stop asking a 9B model for prose verdicts; ask it for concrete boundary inputs and let the base snapshot + compiler decide.*
- [ ] **E2 — Auditor contract calibration on 14 distinct `(task, diff)` pairs (~15–40 min model time)**
  - Compare 3 contracts against `replay.jsonl` truth labels:
    1. Current JSON contract (with R2 strictness)
    2. Current prompt with thinking enabled + `1536` token cap
    3. **R5** probe-list contract (80–120 tokens, plain text `probe(<call>) => <expected>` or `NONE`)
  - **Gate:** Only promote a contract with `< 10%` `unavailable` rate and `< 20%` wrong-block rate.
- [ ] **E3 / R6 — Base-supplied boundary probes (few minutes)**
  - Model supplies **inputs only**; harness runs each input against **both** base snapshot and candidate to build an *input → base result → candidate result* table.
  - Only unexpected regressions trigger a 1-token confirmation (*"does the task require this behaviour change?"*).
- [ ] **R5 + R7 — Wire Auditor v2 & Escalation Policy**
  - Replace prose-based `gate`/`repair` with: *always run cheap mechanical pins + base/candidate probes; treat auditor alarm as escalation (trigger R6 or second independent candidate), never treat prose `approved` as authorization.*
  - Use concrete failing probe triples (not prose paragraphs) as repair feedback.

### Stage 3 — P2 Efficiency, Scorecard & Harness Polish
- [ ] **Scorecard extensions (`run_pilot.py`)**: Add 5 missing metrics from `RECOMMENDATIONS.md` §4:
  - `wrong_blocks` (blocked `hidden_pass` ÷ blocked)
  - `unavailable_rate` (split by `truncated` vs `parse_error`)
  - `audit_s_per_verdict`
  - `applied_precision` (`verified_solve` ÷ `applied`)
  - `per_call_overhead_s` (elapsed-vs-tokens intercept)
- [ ] **R9 (remaining) — Skip non-paying work**:
  - Caller stage: skip generation if no non-test caller exists in the index.
  - Clarify/enforce `--workers N` behavior when `--strategy single` is active.
- [ ] **R10 — Inference & memory levers**:
  - Log decode `tok/s` alongside host swap at launch to measure swap tax.
  - 60-second probe of MLX speculative decoding (`--draft-model Qwen3.5-2B-MLX-4bit --num-draft-tokens`) while watching peak RSS/swap on 16 GB.
  - Benchmark `--kv-bits` and `--prompt-cache-bytes` caps in `scripts/start_servers.sh`.
- [ ] **Protocol discipline (`R8`)**: Before running the 144-cell matrix, screen policies with `observe` + R1 replay on the 5-task slice first, and use `n >= 2` per cell to control T=0.15 sampling variance.

### Stage 4 — P3 Carryover & Longer-Horizon Improvements (Evidence-Gated)
- [ ] **Jev wire & craft check (`F15`)** *(when online Jev runs resume)*: Verify `true`/`false` vs `yes`/`no` Noul criteria keys against live `POST /v1/systemone`, split winner-specific questions into a second request, use descriptive option names, and implement an explicit undecided truth-table row.
- [ ] **Behavior-aware candidate selection (`RECOMMENDATIONS.md` P3)**: Compare min-diff judge against fewest unpinned behavior changes from R6 (single + adaptive union was 23/24 on Pilot-24).
- [ ] **Stage report & observability (`F16`, `ASSESSMENT.md` §4.2)**: Emit compact `stage | ran | fell back | reason` table in run summary; surface Counterfield lineage label discrepancy (`c1`/`c2` marked `audit_vetoed` in `adaptive_caller/rs_07`).
- [ ] **Mechanical sympathy (`F17`)**: Persistent SQLite writer thread (stop swallowing `exec_sql` errors), APFS `cp -Rc` warm-build cache for large Rust/C++ repos, `note --rm` + first-attempt decay for repo lessons, explicit config-JSON parity for remaining CLI knobs, and static-context-in-system-message layout for multi-k-token repo prompts.

---

## 4. Reference Commands

```bash
# Full offline verification suite (Rust lib + integration + Pilot-24 + Counterfield)
make clippy && make build && make test
PYTHONPATH=benchmarks/pilot-24:~/Projects/Counterfield python3 -m unittest benchmarks/pilot-24/test_counterfield.py -v

# Quick 5-task observe smoke check (Stage 1 / R8)
python3 benchmarks/pilot-24/run_pilot.py \
  --tasks py_06,cpp_06,rs_04,rs_05,rs_07 \
  --timeout 180 \
  --out-dir benchmarks/pilot-24/results/v050-r1r4r9-smoke \
  --arm observe_9b:"--workers 1 --max-repairs 2 --no-planner --audit-policy observe --edit-mode auto --apply"
```
