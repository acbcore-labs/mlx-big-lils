# mlx-big-lils: the control-maximization pass

## Context

You asked what it takes to make this system work masterfully, doing everything on our side while Counterfield is still being built. I explored both checkouts and found that reality is **two live experiments ahead of the tracked plan**:

| Ran today (2026-12-21) | Result | Recorded in our plan? |
|---|---|---|
| Stage 1 matched smoke, `solo-9b.NHY757k9` (binary `bda8dfab…`, rev `8d87ce1`) | default 3/5 (2 false accepts), observe 1/5 (4 false accepts), **0 unpinned**, observe lost `py_06`+`rs_07`; 2/5 audits unavailable (truncated), 25.5 s per verdict | No — still `[ ]` |
| Stage 2 live calibration (E3 + E2, `--stop-eliminated`) | **E3: 0 of 4 incorrect patches flagged.** **E2: no contract survives** — A and B truncated on call one (eliminated, 13 calls skipped each); C approved all 14 including all 4 incorrect | No — still "live run pending" |

Two problems follow from that:
1. **The calibration evidence was produced by uncommitted code.** `--stop-eliminated` exists only in this working tree, and Counterfield's roadmap step 2 calls it by name.
2. **The prose auditor is dead on this model, three independent measurements running** (68.75% wrong-block in `zAJP06Vc`; today's smoke; today's calibration). Yet 169 of the 443 planned executions are audit arms, and our own protocol already says to defer them.

Meanwhile Counterfield's *main* rules (repeat / progress / cost, voted at starts) need four facts our binary does not record — actual starts, normalized call signatures, verified milestones, settled per-call usage — and its launcher freezes our binary and every `benchmarks/pilot-24/*.py` for a whole series. **Whatever isn't recorded before the freeze is lost for all 443 runs.** Its reader also hard-rejects unknown schemas and any non-allowlisted field, so new facts cannot ride in the v1 export.

Your decisions (all taken): redesign the live plan around the baseline · additive binary fields + a separate ledger export · I author the blind suite · PR when green.

---

## Goals and expectations (sharpened, same vision)

The vision is unchanged: a zero-dependency Rust swarm pushing 2B–12B local models above their weight class on a 16 GB M1 Pro, fully offline; Counterfield is a shadow ledger that can recommend but never change a patch. *"Verification is the product, so safety belongs in pins, not prose."*

| # | Goal | Status after today |
|---|---|---|
| G1 | **Trust**: zero unpinned applies; no prose verdict authorizes an apply; every fact replayable offline | Holding (10/10 pinned today) |
| G2 | **Capability** (unchanged target): ≥22/24 verified solves, ≤1 false accept, matched budget | 21/24, 2 false accepts |
| G3 | **Auditor, demoted**: advisory only. Reopen only if a contract clears <10% unavailable, <20% wrong-block **and** detects ≥1 incorrect patch on the blind suite | Closed negative |
| G4 | **Executable verification, promoted**: caller checks, TDD red/green, candidate disagreement, mechanical boundary inputs. Phase 4 decides which earns an arm | Undecided by design |
| G5 | **Evidence completeness**: from the freeze on, every run records the four ledger facts; the v1 export stays byte-stable | Not recorded today |
| G6 | **Independence**: no default change until a policy clears all eight gates on the blind suite | No blind suite exists |
| G7 | **Earned integration**: Counterfield earns its keep only by explaining a disagreement or exposing a decision error the scorecard misses | Unproven (their own word) |

**What we control:** every fact the swarm records, the export formats and their versions, the suites and locks, all offline checks, the declared goals, and what gets frozen. **What we don't:** Counterfield's readers/rules/launcher job list, Jev, the model.

---

## Work plan (ordered so you can stop after any phase; each ends green)

**Scratch for all disposable output:** `~/Projects/acbcore-labs/ScratchDirs/mlx-big-lils/2026-12-21-control/` (tests run with `TMPDIR` there).

### Phase 0 — Ground truth, and land the evidence-producing code
- Run `make clippy && make build && make test` + `python3 -B -m unittest discover -s benchmarks/pilot-24`; record real counts. Confirm the release binary still hashes `bda8dfab…` (sources unchanged since the smoke).
- Add the missing loop-integration test for the stop rule (skipped-call accounting + scorecard block; the mock-HTTP-server pattern already in `test_calibrate_auditor.py`), tidy the two-terms-on-one-line at [calibrate_auditor.py:1680](/Users/kaizenpro/mlx-big-lils/benchmarks/pilot-24/calibrate_auditor.py), then **commit** `calibrate_auditor.py` + `test_calibrate_auditor.py`.
- Re-derive six headline numbers from raw `pilot_runs.jsonl` / `calibration_results.jsonl`; run `check_results.py` on the smoke receipts.
- *Left untouched:* `download_models.sh` (your unrelated `sopher`-tier edit; not pinned by Counterfield).

### Phase 1 — Pin the contracts Counterfield holds on us
New `benchmarks/pilot-24/test_contracts.py`, so drift fails loudly here before it fails there:
- **Adapter**: run the release binary with the exact argv and minimal env of `counterfield/worker.py::mlx` against an in-process mock server; assert everything `tests/test_mlx_binary.py` asserts (`solved`, `applied`, `candidate_rev=="c1"`, 64-hex digest, one `winner_audit` with `status=="approved"`) plus the `adversarial code auditor` literal.
- **Prompt anchors**: `extract_auditor_prompt()` and `AUDIT_USER_FRAGMENTS` still resolve against `mlx.rs`.
- **Launcher**: `scripts/pilot_e2e.sh <profile> <mode> --dry-run` for Counterfield's seven jobs.
- **Exporter**: its exact flag set (no `--replay`) yields byte-identical files twice; `sum(by_arm[*].runs)` matches.
- **V1 golden bytes**: re-export of archived `solo-9b.zAJP06Vc` equals its stored `export.jsonl` — this is what lets Phase 3 change the exporter safely.

### Phase 2 — Binary: one stage vocabulary + per-call facts (additive, no behaviour change)
- **Stage report (F16)** — [execution.rs](/Users/kaizenpro/mlx-big-lils/mlx-swarm/src/execution.rs): a `stage | ran | fell back | reason` record with fixed reason identifiers (never free text); printed by `cmd_run` in [main.rs](/Users/kaizenpro/mlx-big-lils/mlx-swarm/src/main.rs), added to the report and to `RunSummaryRecord`. Stages: planner, decomposer, TDD, caller check, implementer (fast→deep), oracle, auditor, judge, post-audit repair, LSP, lesson.
- **Per-call facts** — the single choke point [mlx.rs:116–141](/Users/kaizenpro/mlx-big-lils/mlx-swarm/src/mlx.rs) (all nine model roles pass through it): add `role`, `stage`, `start_ms` (captured at actual send), `settled` (tokens charged after `settle`; the retained reservation when usage is unknown), `finish_reason` / `error_class`, `target_id` (opaque digest). `verification` events gain `cmd_id` and `passed`.
- Tests: extend an existing scripted-model integration test to assert the new fields; one test for the stage table under `off` and `observe`.
- **Lineage trace**: replay `adaptive_caller/rs_07` from the archived export + `recommendations.json` to settle whether `c1`/`c2 → audit_vetoed` is true or an exporter artifact; fix with a test if it's ours.

### Phase 3 — Ledger export (`mlx-swarm-ledger/1`), v1 bytes unchanged
In [export_counterfield.py](/Users/kaizenpro/mlx-big-lils/benchmarks/pilot-24/export_counterfield.py), new `--ledger-out`, rows shaped like Counterfield's own deliveries:

| kind | from | value |
|---|---|---|
| `start` | `inference` | signature = `role:kind:target_id:feedback` — no worker, attempt or transport IDs |
| `charge` | `inference` | settled completion tokens |
| `result` | `inference` | `ok:<finish_reason>` / `error:<class>` |
| `start` / `result` | `verification` (candidate, challenge, regression_green, final_replay) | `verify:<phase>:<cmd_id>` / `pass`·`fail` |
| `verified` | first pass per (domain, phase) | `check_id = <phase>` |

- **Progress domain** = the task being fixed (one domain across worker handoffs and repairs); the candidate is a non-key column.
- **Order** by recorded start instant, ties by array position; `accepted_ms` monotone-clamped. Legacy reports without the new fields yield an explicit coverage gap — no approximations.
- **Parity test**: our stream replays clean through Counterfield's reference `Reducer` (`research/replay.py`) and is prefix-invariant.
- Emit ledgers for both archived experiments into scratch and report the first real vote distribution.

### Phase 4 — Missed-error study, E4 (no model, minutes, fully offline)
The declared next step once no auditor survives: *"study the missed errors before spending the policy budget."*
- [calibrate_auditor.py](/Users/kaizenpro/mlx-big-lils/benchmarks/pilot-24/calibrate_auditor.py) gains `--mode e4`: mechanical boundary inputs (empty, whitespace, `é`, `😀`, `..`, `a/../../b`, 0, 1, MAX, `None`…) generated from signatures parsed out of the target sources, fed through the existing `build_sides` → `verify_reference` → `execute_probes` → `Observation.equivalent_to` path. `LangSpec` carries no signature today, so a small per-language extractor is the one new piece.
- Over every visible-passing archived patch: which inputs separate candidate from reference, and where two passing candidates for one task disagree.
- **Decision declared up front:** a production-feasible signal (candidate disagreement needs no reference) that flags ≥3 of 4 false accepts at ≤1 of 10 correct → design the disagreement-escalation feature in Rust. Otherwise record the negative result and keep the arms on caller/TDD.

### Phase 5 — Independent blind suite
- New 24-task suite (8 Python, 8 C++, 8 Rust; localized / boundary / caller; all `holdout`), same manifest and per-task layout, **outside the checkout** at `~/Projects/acbcore-labs/ScratchDirs/mlx-big-lils/blind-suite-v1/`, generator kept with it, never committed, never written to memory.
- Mechanical verification per task (reference passes both oracles, buggy fails hidden, passes visible): `verify_pilot.py` has no flags today, so add `--suite`.
- Freeze with `run_pilot.py --freeze`, then prove the lock path end-to-end against a loopback mock model — zero inference, receipts to scratch. `--blind-lock` already forces an external all-holdout suite with no hints; nothing else in the runner needs to change.

### Phase 6 — Redesigned live plan (designed now, run by you)
- Baseline (4 × 48, audit-free) unchanged.
- New **additive** modes in `scripts/pilot_e2e.sh` (existing modes untouched so Counterfield's launcher keeps working): controls `single`/`adaptive`, `single_caller`/`adaptive_caller` (advisory), `adaptive_caller_required`, `adaptive_tdd`, plus a disagreement arm only if Phase 4 fires.
- Written up with the matching change Counterfield needs in `research/pilot.py` `JOBS` (their side).

### Phase 7 — Docs: goals, gates, evidence
- [CUMULATIVE_PLAN.md](/Users/kaizenpro/mlx-big-lils/docs/CUMULATIVE_PLAN.md): controllable-surface table, the G1–G7 goals, both experiments re-derived, Stage 2 closed negative with its reopen condition, pins refreshed, a confirmed / assumed / unopened ledger, roadmap with triggers. (A first evidence update lands right after Phase 0.)
- [COUNTERFIELD.md](/Users/kaizenpro/mlx-big-lils/docs/COUNTERFIELD.md): re-pin (`e08baf7` is two main commits stale), contracts table, ledger spec, redesigned pilot.
- `MEASUREMENTS.md`: today's two experiments under "Results to publish".
- Commit `ASSESSMENT.md`, `REVIEW.md`, `RECOMMENDATIONS.md` — tracked files cite them, but they aren't in git.
- Verified drift only: v0.4.0 module headers, "14 end-to-end tests", test counts, the `/usr/bin/curl` claim (settle with `otool`), the Jev host allowlist. Historical model headlines get a superseded note, not a rewrite.

### Phase 8 — PR
Push `feature/counterfield-shadow`, open a PR to `main` with the evidence and changes. I do not merge.

---

## Live steps (yours to run; wall power; scripts already force `HF_HUB_OFFLINE=1` and unset the Jev key)
1. Adapter re-check after the rebuild: `CF_TEST_BINARY=…/mlx-swarm python3 -m unittest tests/test_mlx_binary.py` in Counterfield; record the new binary SHA.
2. The 192-execution baseline, one job per invocation.
3. The redesigned verification arms (after Counterfield updates its job list).
4. Blind-suite qualification before any default change.

## Verification
- `make clippy && make build && make test` green after every phase; counts recorded.
- `python3 -B -m unittest discover -s benchmarks/pilot-24` green including the new contract tests; Counterfield-dependent tests also run with `PYTHONPATH=~/Projects/Counterfield`.
- `scripts/pilot_wall_power.sh --dry-run` and `scripts/pilot_calibrate.sh solo-9b both --dry-run` still pass.
- v1 export byte-identical to the archived file; ledger deterministic across two exports.
- E4 completes with a scorecard whose numbers are re-derived from its JSONL.
- No model, no download, no Jev key in this pass: only mocks on loopback and `cargo --offline`.

## Confirmed / assumed / unopened
- **Confirmed by reading receipts today:** both experiments' provenance, arms, outcomes; Counterfield's reader, adapter, launcher and ledger semantics from its source.
- **Assumed (verify in Phase 0, git was blocked in plan mode):** Counterfield HEAD `6add19f` (read from its reflog) and an uncommitted `docs/ROADMAP.md` there.
- **Unopened:** Jev wire checks (your key), decode speed vs swap, whether `enable_thinking=false` is honoured, speculative decoding, the remaining F17 items (persistent SQLite writer, APFS clone cache, lesson decay, config parity).

## Explicitly not done
R5/R7 Auditor v2 in Rust (no contract survived) · Counterfield's code, job list or ledger adoption · any default change · `download_models.sh`.