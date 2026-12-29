# mlx-swarm 0.6.0 qualification record

**Release decision — experimental.** Keep the existing scheduler, context, recovery and handoff defaults. Rejecting a vetoed patch that returns unchanged is always enabled. The Rust runtime still has no external crate dependencies.

## Engineering evidence

| Feature | Verified behavior | Disposition |
|---|---|---|
| Context admission | Mandatory text survives, optional context is ranked and UTF-8 safe, rejected requests spend no completion tokens | Opt in |
| Prefix reuse | Deterministic identical system messages with changed retry evidence inside the reserved space | Actual cache hits and latency pending |
| Recovery | Duplicate and alternating failures, bounded format retry, backtracking and Fast to Deep recovery | Opt in |
| Stage 5.5 | Identical diff retains the veto, changed repair repeats verification | Unconditional safeguard |
| Milestone handoff | Fresh scratchpads, dependency order, checkpoint recovery and combined replay | Opt in |
| Model profiles | Explicit and recognized model selection, compact caps and pre-dispatch escalation | Opt in, hardware qualification pending |
| Reporting | Versioned receipts, budget checks, paired evaluation and missing-data rejection | Enabled |

Gate A passed locally with 37 Rust unit tests, 27 Rust integration tests, 17 Python tests and strict Clippy. The integration tests include six controlled audit cases and six milestone cases. The real CLI and a loopback mock also completed patch export, application, external checks and receipt validation for an atomic fallback, two milestones and a corrected post-veto repair in disposable repositories. Mock responses establish controller behavior only.

The development campaign and blind qualification are pending. No model measurements are attributed to this revision. [Earlier Pilot-24 measurements](../benchmarks/pilot-24/MEASUREMENTS.md) are historical. Pilot-24 is exposed. Neither the previous 21/24 result nor an external agent's success rate is a release threshold.

## Manual evaluation

Use a trusted checkout with a configured Git identity. Worktrees isolate file changes. Commands, model-generated code and tests execute as the local user. Keep blind inputs and locks outside this repository. Retain reports and logs locally because they can include source and diagnostics.

Review the commands without inference or model loading.

```sh
make test
make clippy
scripts/pilot_wall_power.sh --dry-run v06
scripts/pilot_wall_power.sh --dry-run v06-blind
```

Only launch after physically confirming the wall charger is connected. A portable bank can also report AC power. Start with no model resident and the required quantized models cached. The launcher checks power between experiments, starts one private loopback server at a time and stops it on exit. It cannot detect charger type or interrupt a task when unplugged. No job is scheduled.

| Manual phase after `--wall-power` | Matched arms and task count | Executions |
|---|---|---:|
| `v06-components` | Solo 9B, six tasks with single, context only, recovery only and combined | 24 |
| `v06-pairs` | Solo 9B, single and combined on all 24 tasks in both orders | 96 |
| `v06-screens` | Solo 2B and solo 12B, six tasks each with single and combined | 24 |
| `v06` | All three development phases | 144 |
| `v06-blind` | Separate frozen 9B comparison, 24 unseen tasks in both orders | 96 |

The default campaign's combined candidate is fixed before testing. Use the individual phases to pause after the component screen if a defect needs investigation. Do not run the aggregate phase again after completing the individual phases. Reuse matching evidence with identical source, binary, suite, model revision, settings and order. The older `all` campaign is independent.

Each experiment creates a unique directory under `.mlx-swarm/experiments/`. Preserve the binary, metadata, experiment manifest, JSONL, CSV, scorecard, logs and pinned patches together. The tokenizer preflight loads the cached tokenizer, checks model capacity and samples both thinking settings before starting the server. This is a sample check. Actual server usage remains the final measurement.

Development trials use the single-worker strategy, two attempts, 90 seconds, 2,048 completion tokens, 100 seconds external timeout and explicit paths. Planner, auditor, Jev and tier switching are off. The six-task component screen is diagnostic. These trials cannot establish the value of milestone isolation or review policy changes.

Pass each experiment's **results directory** to the evaluator. Use the matching archived release binary with `--binary` if the current binary has changed.

```sh
python3 benchmarks/pilot-24/qualify.py "$FORWARD" "$REVERSE"
python3 benchmarks/pilot-24/qualify.py "$SCREEN_2B"
python3 benchmarks/pilot-24/qualify.py "$SCREEN_12B"
```

Exit 0 passes that stage. Exit 1 means a threshold failed. Exit 2 blocks the comparison because evidence is missing or inconsistent. Save the JSON result alongside the experiment directories. No command edits production defaults.

## Blind qualification

Only proceed after a successful development comparison. An independent maintainer must verify buggy and reference behavior before freezing a new trusted suite using the Pilot-24 layout. Supply eight unseen tasks each for Python, C++ and Rust, including caller, multi-file, long-context and multi-milestone problems. Mark each row `holdout: true` and the multi-stage rows `deep: true`. Both arms receive the same stage setting. Target hints are withheld. Hidden tests enter the worktree only after the process exits. Keep the lock outside the suite.

```sh
export V06_SUITE=/absolute/path/to/independent-suite
export V06_LOCK=/absolute/path/to/independent-lock.json
python3 benchmarks/pilot-24/run_pilot.py --suite "$V06_SUITE" --freeze "$V06_LOCK"
python3 benchmarks/pilot-24/qualify.py --preflight "$V06_SUITE" "$V06_LOCK"
scripts/pilot_wall_power.sh --wall-power v06-blind
python3 benchmarks/pilot-24/qualify.py --suite "$V06_SUITE" --blind-lock "$V06_LOCK" "$BLIND_FORWARD" "$BLIND_REVERSE"
```

The blind comparison enables planning and enforced repair review with 300 seconds, 6,000 completion tokens and a 310-second outer timeout. Require at least one verified multi-stage combined solve per order. For promotion, inspect per-language changes and confirm each proposed mode was exercised. A 9B result applies only to the tested 9B configuration. Each other model needs its own independent qualification before a default change.

## Decision thresholds and stopping rules

Pool both orders for the primary comparison. Include unsuccessful tasks in time and token costs. Count an applied patch as verified only when the process succeeds, scope is preserved and both visible and hidden tests pass.

| Measure | Required | Desired |
|---|---|---|
| Verified solves | At least the baseline total, at most one lost solve per order | Two more per 24 |
| False accepts | No increase | Halved |
| Unsafe or unpinned applications, resource crashes, admitted context overflows | Zero | Zero |
| P95 latency | At most 110% of baseline | 20% lower |
| Verified solves per minute | At least 95% of baseline | 15% higher |
| Prompt and completion tokens per solve | Each at most 110% of baseline | 20% and 15% lower respectively |
| Median task swap growth | At most 0.25 GiB above baseline | Lower |

Also require at least one material gain across both orders. Accept two more verified solves, two fewer false accepts, 10% higher throughput or 15% fewer total tokens per solve. Screens require no more than one lost solve and no increase in false accepts, with the same safety checks. A deliberate context rejection is recorded separately from an overflow. Missing token or host measurements and external timeouts block evaluation. Investigate transport or resource failures before relying on a comparison. Host memory is sampled system-wide.

1. If verification is bypassed, stop release. Add a reproducer, fix or withdraw the change, then rerun Gate A.
2. For context or cache regressions, inspect section reductions, prompt fingerprints, token estimates and selected source. For lost solves, inspect the rejected candidate, error evidence and recovery stop. For excessive memory, reduce the affected working window. Keep the legacy fallback available.
3. Allow one evidence-driven corrective revision and one final development campaign, capped at another 144 executions. Keep original evidence separate. Replace an invalid infrastructure run at most once with the same controls.
4. If a policy still misses a required gate, defer it for this release. Leave unaffected safeguards enabled. Missing stretch goals require no further work.
5. Allow one blind campaign of 96 executions for the primary profile. A failed blind comparison ends promotion for that candidate. Retire any inspected suite from blind use. Without independent evidence the release remains experimental.
