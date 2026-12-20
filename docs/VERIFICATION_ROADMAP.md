# Verification roadmap and review handoff

**Next decision:** Does reviewing the winning patch prevent enough wrong applications to justify the correct patches it blocks and the additional cost on a 16 GB M1 Pro?

Review `1edf84c` against `faab40f`. The implementation adds audit policies, advisory caller checks, local patch archives, receipt checks and a manual experiment launcher. Scheduling defaults are unchanged. The new policies have **no live model results yet**. Ten Python tests passed, Rust test targets passed `cargo check`, and shell syntax and experiment ordering were checked. Rust tests have not executed on this change. Strict Clippy, release builds and MLX runs remain pending.

In [9B experiment 42004b03](../benchmarks/pilot-24/MEASUREMENTS.md#full-9b-comparison), single and adaptive each solved 21/24 with two and three false accepts respectively. Their union of 23 solves is a retrospective upper bound for that pair. The selector did not know which patches were correct. Pilot-24 is exposed and normally supplies target files.

## Review before running

- [Controller](../mlx-swarm/src/swarm.rs) and [configuration](../mlx-swarm/src/config.rs) — verify that gate blocks a veto or unavailable review, repair rechecks the replacement, and observe cannot trigger repairs or lesson capture. Observe can apply a vetoed patch in a disposable evaluation repo. It consumes the shared budget, so even observation can change completion rates.
- [Caller evidence](../mlx-swarm/src/verification.rs) — check that only inconclusive base evidence can be waived. A validated regression must pass on the candidate. The fixed Rust Boolean query cannot retry by negating its answer. Malformed generation still blocks. Check whether any caller failures are misclassified as inconclusive.
- [Pilot runner](../benchmarks/pilot-24/run_pilot.py) and [receipt checker](../benchmarks/pilot-24/check_results.py) — inspect event ordering, patch pins, false accept accounting, timeouts and missing reports. A digest identifies the archived proposal. It does not prove the proposal was applied or correct.
- Add deterministic controller tests with scripted model responses for approval, veto, unavailable audit, failed repair, successful re-audit and budget exhaustion. Include an advisory waiver followed by a failing trusted challenge. Assert actual worktree state and report events.

## Next wall-power session

Use a wall charger, close other model servers and record initial memory pressure and swap. A battery bank can report AC. The launcher checks between jobs only. Nothing starts automatically. From the repository root, preview the plan and then run it once.

```sh
scripts/pilot_wall_power.sh --dry-run
scripts/pilot_wall_power.sh --wall-power
```

To run in stages instead, append one phase name to the second command. Run checks first. The [operating guide](ADAPTIVE.md#manual-wall-power-run) describes each policy and the launcher.

| Phase | Executions | Evidence to collect |
|---|---:|---|
| checks | 0 | Offline Rust tests, strict Clippy, Python tests |
| baseline | 192 | Single and adaptive on 12B and 9B, then reverse strategy and model order |
| screen | 107 | Seven arms on five diagnostic tasks, then three arms on 24 tasks to measure observation |
| matrix | 144 | Six 9B arms on 24 tasks to isolate gate, repair and advisory caller effects |
| Total | 443 | Seven independent experiment directories |

Stop on a failed check or invalid receipt. Preserve partial runs and restart the affected experiment separately. Phase selection reruns the whole phase. Do not combine targeted retries with complete runs. If the binary changes, repeat the affected comparisons on the same build.

### Results to publish

- [ ] Record revision, binary and suite hashes, model profile, arm order, budgets, experiment IDs and host conditions in [MEASUREMENTS.md](../benchmarks/pilot-24/MEASUREMENTS.md). Keep raw logs, reports and patches under the ignored `.mlx-swarm/experiments/` directory. They may contain source.
- [ ] Compare paired gains and losses by task and language, false accepts per applied patch, unpinned applications, timeouts, unavailable reviews, caller waivers and successful repairs. Report denominators. Separate observation vetoes on correct patches from vetoes on incorrect patches. A blocked patch has no measured hidden outcome just because the unchanged base fails.
- [ ] Compare median and p95 latency, verified solves/minute, tokens/solve, sampled host memory and swap growth. Report both orders separately. Two orders are a variance check, insufficient for strong statistical claims.
- [ ] Inspect disagreements on `py_06`, `cpp_06`, `rs_04`, `rs_05` and `rs_07`. Classify failures as localization, implementation, verification, selection or infrastructure. Avoid task-specific prompt fixes.
- [ ] Record the strongest single-worker baseline and the next experiment. A development target is at least 22/24 with at most one false accept. Keep defaults unchanged pending independent qualification.

## Remaining engineering work

| Priority | Work | Decision or completion criterion |
|---|---|---|
| P0 | Prepare independent evaluation in parallel. Have an independent maintainer validate buggy and reference behavior, remove history and file hints, then freeze a separate external suite before tuning. | Run the agent without filesystem access to hidden tests. The existing blind lock checks drift only. Retire inspected cases. |
| P0 | Calibrate the Auditor. If it misses defects, add bounded unchanged callers, public contracts and related tests. Require a counterexample or precise broken contract. Evaluate malformed caller generation separately from transport and budget errors. | Compare against the current diff-only review. Count correct patches lost as well as defects caught. |
| P1 | Detect risky visible passes using caller changes, uncovered boundaries and missing requirements. Generate a second independent candidate from the original snapshot only when justified. | Compare selective escalation against single and always-escalate under matched budgets. Measure extra calls and verified recoveries. |
| P1 | Build differential, property, boundary and bounded mutation checks. Resolve candidate disagreement using trusted contracts or executable references. | Surviving mutations flag weak coverage. Unsupported model expectations cannot override trusted failures. Surface unresolved ambiguity. |
| P2 | Improve repository indexing, language-aware references and role-specific retrieval. Add tasks without target hints. | Measure file and symbol recall, irrelevant context, prompt cost and verified solves on unseen repositories. |
| P2 | Extend milestone execution with persistent requirements, interruption recovery, verified checkpoints, bounded replanning and final integration replay. | Demonstrate recovery and cross-file correctness on features, refactors and regressions. |
| P3 | Learn from independently verified trajectories with provenance, freshness checks and holdout isolation. | Compare learning enabled and disabled on fresh tasks. Defer fine-tuning until evidence supports it. |
| P3 | Qualify against the strongest local baseline and a frontier reference with equivalent tools and acceptance criteria. | Separate generous-budget capability from matched-cost efficiency. Report paired uncertainty and failure categories. |

Keep one model resident at a time. Measure prompt processing, generation, verification and resource pressure before increasing context or adding more workers. Promote a strategy only after repeated fresh evaluation improves verified solves or efficiency without increasing false accepts, with zero unpinned applications. If reviews mostly reject correct patches, prioritize independent verification before expanding the search.
