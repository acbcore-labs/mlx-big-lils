# mlx-big-lils — Cumulative Master Plan & Status Tracker

**Last Updated:** 2026-12-21  
**Checkout at the latest checkpoint** — `feature/counterfield-shadow` at `4601dfc` with local changes. See the [verification checkpoint](#2026-12-21-verification-checkpoint).
**Sources Synthesized:**
1. `ASSESSMENT.md` (2026-12-19, `1171308` v0.3.0 — trust-boundary & mechanical-sympathy audit: `F1`–`F17`)
2. `REVIEW.md` (2026-12-19, `1171308` v0.3.0 — design & implementation review: 6 priority fixes, bounded region editing, unified finalizer, Pilot-24)
3. `RECOMMENDATIONS.md` (2026-12-20, `d940bea` v0.5.0 — empirical replay of `solo-9b.zAJP06Vc`: `R1`–`R10`, `E1`–`E3`)
4. **Independent Verification Review** (2026-12-20, `31070b2` — confirmed 32/32 replay & 68.75% wrong-block rate; surfaced P0 R2/R4 edge cases, P1 R1/R3 gaps, Stage 1 tightening, 4-way probe policy, unseen suite restoration, and 8-gate promotion criteria)
5. **Assistant Synthesis & Implementation Log** (commits through `60f7aff` / `31070b2`)

---

## 1. Success Criteria & Promotion Gates

> *With audit policy P on the 24-task suite at matched budget, applied precision is at least the no-auditor baseline and verified solves per minute are at least 90% of it, with zero unpinned applies and a measured hidden outcome for every blocked candidate.*

No audit policy may be promoted to default unless it clears **all** gates below (the detection gate prevents a rubber-stamp auditor from passing precision/throughput gates without adding protection):

| Metric | Required Gate |
|---|---|
| Applied precision | ≥ matched no-auditor baseline |
| Verified solves / minute | ≥ 90% of matched baseline |
| False accepts | No increase over baseline |
| Unpinned applications | `0` |
| Unavailable audits | `< 10%` |
| Wrong-block rate | `< 20%` |
| Incorrect candidates detected | Demonstrable improvement over baseline |
| Independent evaluation | Required on unseen suite before changing production policy |

**Current Verification Baseline (Stage 1 + Stage 3 offline passes complete):**
- `cargo clippy --all-targets --offline -- -D warnings`: **PASS (0 warnings)**
- `cargo test --lib --offline`: **38/38 passed**
- `cargo test --test integration_tests --offline`: **30/30 passed** (includes deterministic R9 dedup/steer/prune + advisory caller-skip tests)
- `python3 -m unittest discover -s benchmarks/pilot-24`: **69/69 passed** (includes 48 Stage 2 `test_calibrate_auditor.py` tests across Python, Rust, and C++ probe runners, mock HTTP server, prompt extraction, and gate scoring)
- Reproducible E1 re-score of `solo-9b.zAJP06Vc` via `benchmarks/pilot-24/rescore_pilot.py`: **16/16** applied agreement, **32** evaluated patches (`3` no-patch), **1** truncated-salvage flag (`adaptive_caller/cpp_06.log`), **11/16** blocked proposals passing hidden tests (**68.75% wrong-block rate**), **5/16** failing hidden tests.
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
Initial implementation of `RECOMMENDATIONS.md` P0/P2 items (with remaining P0/P1 edge cases tracked in Stage 1 below):
- [x] **R1 (core) — Hidden-oracle scoring on blocked proposals (`358abd0`)**: Added `evaluate_archived_patch()` in `benchmarks/pilot-24/run_pilot.py`, persisted `proposal_visible_pass` / `proposal_hidden_pass` in `pilot_runs.jsonl` + `measurements.csv`, propagated outcomes into `export_counterfield.py` `join_rows`, and added unit coverage in `test_run_pilot.py`.
- [x] **R2 (core) — Strict auditor completion & error offset (`358abd0`)**: Rejected `finish_reason == "length"`, required explicit boolean `"approved"`, and preserved real `JsonError` + byte offset in `json::parse_first_object()`.
- [x] **R3 (core) — Auditor off by default (`358abd0`)**: Set `enable_auditor: false` in `SwarmConfig::default()` (`config.rs`, `verification.rs`).
- [x] **R4 (core) — Mechanical no-test-edits pin in Stage 5.5 (`358abd0`)**: Added `check_no_test_edits()` in `finalize.rs` and enforced it in `run_post_audit_repair()` (`swarm.rs`).
- [x] **R9 (core) — Worker duplicate-diff dedup & stuck-branch pruning (`358abd0`, `60f7aff`)**: Per-worker diff SHA-256 tracking, oracle skip, `+0.15` temp bump (cap `0.85`), steering, and early pruning on repeated identical diffs.

---

## 3. Active & Upcoming Roadmap (Prioritized)

### 2026-12-21 control pass (offline engineering; no inference)

Everything below is committed on `feature/counterfield-shadow` and verified by `make clippy && make build && make test` (clippy clean, Rust 39/39 lib + 30/30 integration, Python green across the four suites) plus `test_contracts.py` against the live Counterfield checkout.

- [x] **Stop rule landed** (`59ff562`): `--stop-eliminated` was uncommitted when the live screen used it; now committed with a loop test reproducing that screen.
- [x] **Counterfield contracts pinned** (`71c1b9f`, `2d17604`): `test_contracts.py` holds five surfaces — adapter argv/env/report, prompt anchors, launcher jobs, replay determinism, and the v1 golden export, which reproduces byte-for-byte after rebuilding the pinned binary offline (`d940bea` → `bcbede1a…`; the build is reproducible). `verify_pilot.py --suite` gained the blind law: buggy must fail the hidden oracle too (pilot-24 passes 24/24 unchanged).
- [x] **Stage report + per-call facts** (`3051e98`, F16): `stage | ran | fell back | reason` with fixed reason identifiers across eleven stages, printed in the summary, embedded in the run report, stored as `stages_json` in the runs row. Every `inference` event gains `role`, `stage`, `target_id`, `start_ms`, `settled`, `finish_reason`, `error_class`; `verification` events gain `passed`, `cmd_id`. Additive only — archived receipts unaffected.
- [x] **Lineage trace closed**: the RECOMMENDATIONS claim (`c1`/`c2` `audit_vetoed` in `adaptive_caller/rs_07`) is a mis-citation — that run's only audit is c3 `approved` (Counterfield labeled it correctly); every `shadow_veto/audit_vetoed` recommendation matches a real per-revision veto in the raw reports. No defect on either side.
- [x] **Ledger** (`7e34661`): `--ledger-out` emits `mlx-swarm-ledger/1` (starts/charges/verified/results, run-scoped, 1-based seq, monotone clock), parity-proven against Counterfield's reference `Reducer`. First distribution: 2B 20 stalled/115 starts, 9B 4/108, smoke 0/31 (legacy ledgers carry oracle starts only and understate repeats until the next freeze).
- [x] **E4 fired** (`a3b0dfc`): frozen boundary probe sets (`boundary_probes.json`) execute offline through the E3 engine; the committed harness reproduces the post-hoc study on the archived pairs — **4/4 incorrect flagged at 1/10 correct** (the flagged hidden pass `rs_05.813100be8879` accepts `../a`/`a/../b` the reference rejects; frozen label stands pending oracle versioning). Decision rule fired: **design candidate-disagreement escalation in Rust next**, gated on the blind suite; audit arms stay withdrawn.
- [x] **Blind suite exists** (`01f4af3`, `2d17604`): 24 unseen tasks outside the checkout (8 Python, 8 C++, 8 Rust; localized/boundary/caller; all holdout), verified 24/24 by the strengthened verifier, frozen at 145 inputs, and the `--blind-lock` path ran end-to-end against a loopback mock (24/24 receipts, no hints, 0 unpinned, scorecard after drift re-check, zero inference). Generator stays outside the repo.
- [x] **Live plan redesigned** (`2d17604`, `73b48b9`): baseline 4×48 unchanged; audit arms (251 executions) withdrawn after the calibration; replacement screen `caller` (96) → `caller_required` (72) → `tdd` (72) as each earns the next; Counterfield's `research/pilot.py::JOBS` needs the matching job list before collection.
- [x] **Review docs tracked** (`99b8497`): ASSESSMENT/REVIEW/RECOMMENDATIONS committed (they were cited but untracked); their drift is historical snapshot, not current truth.
- [ ] **Next (in order)**: (1) Counterfield-side job list for the redesigned screen; (2) 192-execution baseline on wall power; (3) `caller` screen; (4) disagreement-escalation design/implementation if the caller screen leaves false accepts the E4 signal covers; (5) blind-suite qualification before any default change.

### 2026-12-21 live checkpoint

- Solo-9B smoke `solo-9b.NHY757k9` validated all ten receipts with zero unpinned applies. Default emitted no audit events and solved 3/5. Observe solved 1/5 with two vetoes, two unavailable and one incorrect approval. Arms used three repairs per plan, while the older archive used two. Candidate draws differed.
- Stage 2 `stage2/calibrate-solo-9b-both.hd9799CA` used `scripts/pilot_calibrate.sh solo-9b both --stop-eliminated`. E3 flagged 0/4 incorrect and 0/10 correct patches. E2 A and B each truncated on the first correct patch. Even four true blocks would leave 20% wrong, so each skipped 13 calls. Prefix rates cannot estimate full performance. C approved all 14, detecting 0/4.
- **No contract advances.** Keep audit off. Post-hoc deterministic probes flagged 4/4 hidden failures and 1/10 hidden passes. The latter, `rs_05.813100be8879`, accepts parent traversal in `../a` and `a/../b` despite the prompt. Preserve frozen labels and version the oracle before new inference. See `regression.jsonl` in the Stage 2 run directory. Both experiments are development screens. Merge and independent qualification remain open.

### Stage 1 — Establish a Trustworthy Pre-Merge Checkpoint *(Required before merging to `main`)*
Close all four independently reproduced P0/P1 gaps, add essential calibration metrics, and lock in reproducible E1 + matched smoke verification:

- [x] **P0 — Close R2 nested JSON verdict recovery (`mlx-swarm/src/json.rs`, `mlx.rs`)**
  - Added `json::parse_single_object()` and wired `parse_audit_completion()` to it with regression tests blocking nested `{"approved": true}` salvage, trailing tokens, and non-object JSON.
- [x] **P0 — Fix R4 Rust test-region boundaries (`mlx-swarm/src/finalize.rs`)**
  - Added brace-balanced `rust_test_spans()` handling comments, raw/byte/c strings, char literals, `#[cfg(test)]` items, and standalone `#[test]`/`#[<path>::test]` functions, with regression tests.
- [x] **P1 — Harden R1 evaluation status & observed blocked metrics (`benchmarks/pilot-24/run_pilot.py`, `export_counterfield.py`)**
  - Added structured `proposal_eval_status` (`evaluated`, `missing_patch`, `empty_patch`, `patch_apply_failed`, `oracle_infra_error`) and explicit `rates.observed_blocked` / `blocked_outcomes` / `blocked_eval_statuses` separate from `fail_closed_gate_sim`.
- [x] **P1 — Reconcile R3 user-facing config contract (`mlx-swarm/src/main.rs`, `config/*.example.json`, `export_counterfield.py`, docs)**
  - Reconciled CLI help, `swarm.example.json`, `adaptive.example.json`, `_infer_audit_policy_from_flags()`, `docs/ADAPTIVE.md`, and `docs/USAGE_GUIDE.md` to `off` default / `repair` opt-in.
- [x] **Reproducible E1 offline re-score command (`benchmarks/pilot-24/rescore_pilot.py`)**
  - Verified live offline against `solo-9b.zAJP06Vc` without mutating original receipts (`16/16` applied agreement, `11/16` wrong blocks = `68.75%`, `1` truncated-salvage flag).
- [x] **Deterministic R9 controller test (`mlx-swarm/tests/integration_tests.rs`)**
  - Added `controller_duplicate_diff_skips_oracle_bumps_temp_steers_and_prunes` verifying 3 calls, temp `0.15 -> 0.30`, steering prompt, 2 `duplicate_diff` events, 1 oracle run, and `pruned_reason`.
- [x] **Pull 4 essential calibration metrics into Stage 1 scorecard (`benchmarks/pilot-24/run_pilot.py`, `swarm.rs`)**
  - Added `audit_ms` + `unavailable_reason` on `winner_audit` events and the `## Verification and audit calibration` table (`Applied Precision`, `Wrong Blocks`, `Unavailable (trunc / parse / other)`, `Audit s / Verdict`).
- [x] **Matched 5-task smoke check + explicit default-off check (R8)**
  - Run `py_06,cpp_06,rs_04,rs_05,rs_07` with matched original budgets (`--strategy adaptive --no-auto-tier --budget-seconds 90 --budget-tokens 2048 --max-repairs 3`) for comparability and full duplicate-steering coverage, plus a separate run with **no** `--audit-policy` flag to confirm default-off behavior.
- [ ] **Merge checkpoint**: Merge verified `feature/counterfield-shadow` → `main` once all Stage 1 items above are green.

### Stage 2 — Executable Verification First (Auditor v2: R6 / R5 / R7)
*Keep the auditor off by default, Counterfield offline and observational, and invest first in checkable executable evidence. Run **E3 before or alongside E2**.*

- [ ] **E3 / R6 — Base-supplied boundary probes (highest-leverage research step)**
  - **Harness implemented & dry-run verified (`benchmarks/pilot-24/calibrate_auditor.py`, `scripts/pilot_calibrate.sh`)**: Offline dry-run validated 14/14 audited pairs (17/17 total distinct archived patches) from `solo-9b.zAJP06Vc` with verified reference solutions and base/reference/candidate execution plumbing across Python, Rust, and C++. Live screen completed, see the 2026-12-21 checkpoint.
  - Model proposes **inputs only**; harness executes each input against **both** base snapshot and candidate to build an *input → base result → candidate result* table.
  - Because the base snapshot contains the bug being repaired (e.g., `rs_07` requires changing `decide_apply(None)` from `true` to `false`), classify every probe result into four explicit categories:

  | Probe Result | Policy |
  |---|---|
  | Confirmed violation of a trusted contract | **Block** |
  | Expected behavior change required by the task | **Accept** |
  | Unexplained behavioral difference (base vs. candidate) | **Escalate** |
  | Inconclusive or unsupported probe | **Record and investigate** |

  - Keep any 1-token model confirmation (*"does the task require this change?"*) strictly **advisory** until independently qualified.
- [ ] **E2 — Auditor contract calibration on the 14 distinct `(task, diff)` pairs (~15–40 min model time)**
  - **Harness implemented & unit-tested (`benchmarks/pilot-24/calibrate_auditor.py`, `benchmarks/pilot-24/test_calibrate_auditor.py`)**: Extracts live auditor prompt from `mlx-swarm/src/mlx.rs`; live screen completed with early elimination as recorded above.
  - Score 3 contracts against `replay.jsonl` truth labels: (1) strict R2 JSON, (2) thinking-on + `1536` token cap, (3) R5 bounded plain-text probe list.
  - Only carry forward contracts clearing `< 10%` `unavailable` and `< 20%` wrong-block rate.
- [ ] **R5 + R7 — Wire Auditor v2 & Escalation Policy**
  - Always run cheap mechanical pins + base/candidate probes; treat an auditor alarm as escalation (trigger R6 or second independent candidate), never treat prose `approved` as authorization. Feed failing probe triples (not prose) into repair.

### Stage 3 — P2 Efficiency & Protocol Discipline *(Inference tuning deferred until verification quality is established)*
- [x] **Scorecard (`per_call_overhead_s`)**: Added overall and per-arm OLS elapsed-vs-tokens intercept in `run_pilot.py` (with `n/a` fallback for insufficient data or zero token variance).
- [x] **R9 (remaining)**: Advisory `--caller-check` skips generation and logs `caller_skipped` (`no_non_test_caller`) when no non-test caller is indexed (required mode retains fail-closed enforcement); explicit `--workers N > 1` under `--strategy single` emits a warning.
- [x] **R10 (telemetry prep)**: Added median `decode_tok_per_s`, `swap_start_gb`, and `swap_end_gb` to `pilot_runs.jsonl`, `measurements.csv`, `check_results.py`, and `rescore_pilot.py`.
- [ ] **R10 (live inference probes — deferred until E2/E3)**: Run 60-second probe of MLX speculative decoding (`--draft-model Qwen3.5-2B-MLX-4bit --num-draft-tokens`) while watching RSS/swap on 16 GB; benchmark `--kv-bits` and `--prompt-cache-bytes` in `scripts/start_servers.sh`.
- [ ] **Protocol discipline (`R8`)**: Defer the full 144-cell matrix until a policy survives E2/E3 calibration; keep `n >= 2` per cell to control T=0.15 sampling variance.

### Stage 4 — Independent Qualification & P3 Carryover
- [ ] **Independent, unseen evaluation suite *(Mandatory parallel workstream from `docs/VERIFICATION_ROADMAP.md`)***
  - Pilot-24 (and its 14 distinct audited patches) is exposed and suitable only for development/calibration. Maintain a separate, frozen, unseen external suite (`--blind-lock`, no file hints, verified buggy/reference baselines) and require passing all Section 1 promotion gates on it before changing any production default.
- [ ] **Jev wire & craft check (`F15`)** *(when online Jev runs resume)*: Verify `true`/`false` vs `yes`/`no` Noul criteria keys on `POST /v1/systemone`, split winner-specific questions into a second request, use descriptive option names, and enforce an explicit undecided truth-table row.
- [ ] **Behavior-aware candidate selection (`RECOMMENDATIONS.md` P3)**: Compare min-diff judge against fewest unexplained behavioral changes from R6 (single + adaptive union was 23/24 on Pilot-24).
- [ ] **Stage report & observability (`F16`, `ASSESSMENT.md` §4.2)**: Emit compact `stage | ran | fell back | reason` table in run summary; trace Counterfield lineage label discrepancy (`c1`/`c2` marked `audit_vetoed` in `adaptive_caller/rs_07`).
- [ ] **Mechanical sympathy (`F17`)**: Persistent SQLite writer thread (stop swallowing `exec_sql` errors), APFS `cp -Rc` warm-build cache for large Rust/C++ repos, `note --rm` + first-attempt decay for repo lessons, config-JSON parity for remaining CLI knobs, and static-context-in-system-message layout for multi-k-token repo prompts.

---

## 4. Reference Commands

```bash
# Full offline verification suite (Rust lib + integration + Pilot-24 + Counterfield)
make clippy && make build && make test
PYTHONPATH=benchmarks/pilot-24:~/Projects/Counterfield python3 -m unittest benchmarks/pilot-24/test_counterfield.py -v

# Stage 1 matched 5-task smoke check (comparable to zAJP06Vc + default-off check)
python3 benchmarks/pilot-24/run_pilot.py \
  --tasks py_06,cpp_06,rs_04,rs_05,rs_07 \
  --timeout 180 \
  --out-dir benchmarks/pilot-24/results/v050-stage1-smoke \
  --arm default_off:"--strategy adaptive --no-auto-tier --budget-seconds 90 --budget-tokens 2048 --max-repairs 3 --no-planner --edit-mode auto --apply" \
  --arm adaptive_observe:"--strategy adaptive --no-auto-tier --budget-seconds 90 --budget-tokens 2048 --max-repairs 3 --no-planner --audit-policy observe --edit-mode auto --apply"

# Stage 2 E3 + E2 auditor calibration (dry-run offline validation, then live solo-9B run)
./scripts/pilot_calibrate.sh solo-9b both --dry-run
./scripts/pilot_calibrate.sh solo-9b both
```

### Path-v2 regression replay (2026-12-21)

The original rs_05.813100be8879 patch inverted a visible traversal assertion.
The original hidden suite accepted the patch. Path-v2 appends independent
checks for leading, middle and trailing parent components and valid dots in
names. The reference passes and the buggy and partial implementations fail.
Historical receipts, labels and the default suite remain unchanged.

From the repository root, use a fresh output directory and trusted local archives.
Omit the archives to materialize only the suite. The original probes and the
later quote checks are separate so the smoke miss remains visible.

```bash
d="$PWD/.mlx-swarm/experiments"
out="$d/stage2/boundary-v2-new"
archives=("$d"/solo-{9b.zAJP06Vc,9b.NHY757k9,2b.DxCSv5mX}/results)
python3 -B benchmarks/pilot-24/boundary_replay.py --out "$out" "${archives[@]}"
python3 -B benchmarks/pilot-24/quote_replay.py "${archives[@]}" > "$out/quotes.json"
scripts/pilot_e2e.sh solo-9b policy-smoke --suite "$out/path-v2" --dry-run
```

The three archives contain 49 patch receipts across 26 distinct task/diff
pairs. Under path-v2 the first probe set flagged 5/5 failures on the original
9B archive, 4/5 on the 9B smoke and 3/3 on the 2B archive. No passing pair
was flagged. The additional quote probes caught the smoke miss after review.
These are overlapping exposed samples. Keep audit off. Before spending the
policy budget, test contract-derived probes on fresh tasks with independent
oracles and check for changes to embedded tests.

### Fresh four-task screen (2026-12-21)

[Boundary-4](../benchmarks/boundary-4/README.md) used 991 completion tokens.
Frozen probes flagged the only incorrect application and none of the three
correct ones. Keep auditor defaults unchanged. The remaining question is
whether independently authored checks can reproduce this on unseen tasks
with isolated scoring and enough incorrect candidates to estimate detection.

### 2026-12-21 verification checkpoint

The local baseline series stopped after 144 executions. Two complete 9B
orders are available. The reverse 12B run is absent. All 96 9B receipts
passed the checker. Replaying the existing five boundary tasks including
the quote probes against the original labels gave the following results.

| 9B arm, both orders | Solves | Applied | Baseline solves/min | Applied with probes | False accepts flagged | Passing patches flagged |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Single | 42/48 | 46 | 5.07 | 8 | 4/4 | 1 |
| Adaptive | 39/48 | 46 | 4.07 | 10 | 6/7 | 0 |

These are exposed receipts with repeated diffs. The 18 covered applications
represent 13 distinct patches. Seven distinct failing patches were flagged,
along with one passing patch. Four rs_07 calls using Unavailable were
unsupported. The remaining adaptive false accept was outside coverage on
rs_08. The single-arm py_06 patch passed the original hidden tests but
preserved spaces around the equals sign, unlike the reference. Keep the
original labels. One wrong block in five is 20%, missing the strict less
than 20% gate. No throughput claim includes probe costs here.

```sh
d=.mlx-swarm/experiments
python3 -B benchmarks/pilot-24/replay_boundary_subset.py \
  "$d/solo-9b.tRvnjwbx/results" "$d/solo-9b.njZ1tHU4/results"
```

The next [paired contract screen](../benchmarks/contract-screen/README.md)
is frozen and dry-run verified. It compares single, probes and selective
review on the same candidate using 16 new Python tasks, 55 literal probes
and 248 external cases. Live collection awaits confirmed wall power. Keep
audit off and Counterfield observational. Independent qualification and
any production policy change remain open.
