# Counterfield integration plan

**Status — implemented (offline bridge verified).** Built on the verification policies in `3134ef7`, pinned against Counterfield (`~/Projects/Counterfield`) commit `e08baf76569ccbda8c496ce3db616edf4fce5ab8` (`counterfield.swarm`, schema `mlx-swarm-export/1`, rule `winner-review-v1`). Offline Rust tests, strict Clippy, Python bridge tests, and `scripts/pilot_wall_power.sh --dry-run` pass with zero external Rust crates; live wall-power MLX runs remain manual.

**First question.** When visible tests pass, can a shadow reviewer flag incorrect applications without blocking too many correct ones? Start with the Auditor's recorded verdict on the exact patch that was applied. Count the tradeoff before attempting to predict which worker will win.

In the [paired 9B run](../benchmarks/pilot-24/MEASUREMENTS.md#full-9b-comparison), single and adaptive each solved 21/24 and missed different tasks. Their union of 23 solves is a retrospective upper bound. Replay can evaluate a veto on an observed patch. It cannot establish what a retry or a different worker would have produced.

## First session — one fixture, no inference

1. Read [the receipt checker](../benchmarks/pilot-24/check_results.py), [the report writer](../mlx-swarm/src/execution.rs) and the winner audit and repair paths in [swarm.rs](../mlx-swarm/src/swarm.rs). Check the current Counterfield checkout at `~/Projects/Counterfield` against its `docs/system.md`, `research/replay.py` and available ledger code. Record the actual revision and any local changes used. The ledger was still under development when this plan was written.
2. Add a synthetic, source-free report fixture and tests in `benchmarks/pilot-24/test_counterfield.py`. Model an observe run with a passing candidate, a veto, a successful final replay and an application. Expect a shadow veto even though the final report says audit disabled. Add an approved case and an unavailable review.
3. Build a standard-library Python exporter in `benchmarks/pilot-24/export_counterfield.py`. Read one completed experiment, validate its receipts against the matching suite and binary, then emit a deterministic, versioned JSONL file under the ignored experiment directory. Keep the original evidence read-only.
4. In Counterfield, implement a separate offline reader and a versioned winner-review rule. Return one recommendation per eligible review with the triggering sequence, supporting event IDs and reason. Preserve approvals and unavailable reviews. Compare against hand labels and the existing receipt metrics.

**First checkpoint.** Repeat the export and replay with identical results. A changed hidden score must leave every recommendation unchanged. A missing report, ambiguous patch identity or missing audit must show up as a coverage gap. No model, JVM or running service should be required.

## Evidence contract

The swarm owns execution, budgets, verification, repair and application. Counterfield reads a local export after the run. The Rust binary keeps its current dependencies and works with Counterfield absent. Neither a shadow vote nor a replay failure can change a patch.

| Fact | Export and validation |
|---|---|
| Run | Schema version, experiment, arm, task, run ID, binary and suite digests. Keep run boundaries even for retries of the same task. |
| Order | Use the position in the report's event array as the recorded sequence. Preserve elapsed milliseconds separately. Never sort by time or infer concurrent start order from completion records. |
| Evidence | Allowlist settings, attempt identifiers, verification phase and exit, caller waiver, winner verdict, repair verdict, final replay and application outcome. Keep end-of-run facts out of earlier decisions. |
| Patch | Bind review, repair and application to a candidate revision and base tree. Keep the archived patch SHA-256 as an integrity check. A final archive alone cannot identify an earlier rejected proposal. |
| Privacy | Exclude prompts, source, diffs, paths, findings text and raw errors. Keep hidden results and scoring fields in a separate evaluator input. |

Before the large run, opaque candidate revision lineage (`candidate_rev`, `base_tree`, `patch_sha256`, and `parent_rev` on Stage 5.5 repairs) is stamped across selection (`candidate_selected`), verification, `winner_audit`, `post_audit_repair`, `final_replay`, and `application` while keeping raw report events backward-compatible with [check_results.py](../benchmarks/pilot-24/check_results.py). When bridging a Stage 5.5 `post_audit_repair` event, [export_counterfield.py](../benchmarks/pilot-24/export_counterfield.py) emits the repair event plus a contiguous `winner_audit` record for the replacement revision so `counterfield.swarm.evaluate()` scores parent and child independently. Ambiguous pre-instrumentation reports remain marked `ambiguous_patch_identity`.

Counterfield's current repeat, progress and cost rules vote at starts. A review verdict needs its own trigger. Defer loop and cost analysis until actual starts, normalized signatures, distinct verified milestones and per-call settled usage are recorded. Run totals cannot reconstruct those events.

## Evaluate on the planned pilot

Use the [existing wall-power schedule](VERIFICATION_ROADMAP.md#next-wall-power-session) once its checks pass. Keep the same 443 planned executions and manual launch. Freeze the exporter, policy version and instrumented binary before collecting comparable arms. Run replay after inference to avoid competing for memory on the 16 GB host:

```sh
python3 benchmarks/pilot-24/export_counterfield.py \
  .mlx-swarm/experiments/<experiment-dir>/results \
  --suite benchmarks/pilot-24 \
  --binary mlx-swarm/target/release/mlx-swarm \
  --out .mlx-swarm/experiments/<experiment-dir>/counterfield/export.jsonl \
  --evaluator-out .mlx-swarm/experiments/<experiment-dir>/counterfield/evaluator.jsonl \
  --recommendations-out .mlx-swarm/experiments/<experiment-dir>/counterfield/recommendations.json \
  --crosstab-out .mlx-swarm/experiments/<experiment-dir>/counterfield/crosstab.json \
  --counterfield-root ~/Projects/Counterfield \
  --replay
```

| Phase | Use |
|---|---|
| Baseline, 192 | Check coverage and ordering across both models and strategy orders. Preserve disabled reviews as disabled. |
| Screen, 107 | Validate verdicts on the five diagnostic tasks, then score observe arms on the 24-task suite. |
| Matrix, 144 | Compare actual gate, repair and advisory caller outcomes with their matched controls. Separate original and replacement verdicts. |

Freeze recommendations before joining evaluation outcomes. For applied observe patches, cross-tabulate approved, vetoed and unavailable against correct and incorrect. Report incorrect applications flagged, correct applications at risk, missed errors and coverage with denominators. Show unavailable reviews separately and include them in a fail-closed gate simulation. For blocked patches the hidden outcome is unknown. Observation already consumes model budget, so compare its actual cost and solve rate against the control.

**Decision.** Keep the integration offline unless it explains a disagreement or exposes a decision error the existing scorecard misses. If it does, reproduce on an independent suite before changing defaults. Pilot-24 is exposed. The offline pilot disables Jev, so it cannot establish Jev agreement.

## Later experiments

- Compare repeated attempts across workers with and without verified progress. Measure useful repairs incorrectly flagged as loops.
- Change one prerequisite in a synthetic multi-patch run. Check that only dependent reviews reopen and stale approvals cannot authorize the replacement.
- Compare a local reducer with optional Deephaven projections only if additional queries justify the memory and startup cost. Treat live intervention as a separate design and approval decision.
