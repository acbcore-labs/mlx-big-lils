# Autonomous engineering campaign

The immutable implementation baseline is `e60bfff8808a4bc382e3d7e653bd18f4dad3d6ca`.
The baseline run builds that Git tree offline in a disposable directory.
The ladder builds the candidate from the current checkout, including the
local evidence extractor and its Rust wrapper. The original
[Field measurements](../benchmarks/field-12/MEASUREMENTS.md) and
[Phase 2 replays](PHASE2.md) remain historical, exposed evidence. No result
changes production defaults.

## M1 measurement

Run from this checkout on the original Mac. The two adjacent pinned project
clones, local development archives, existing Python environment and Rust
toolchain are required for full acceptance. The model cache inventory checks
the selected revisions, shard index, blob identities, sizes and timestamps.
It hashes configuration and tokenizer files and skips re-reading model weights.

```sh
make capability-preflight
make capability-offline
make capability-report
```

Preflight reads host, tool and cache metadata. Offline validation runs Rust
and Python tests including scripted loopback requests, the historical
regression, exact reference transport on both Field versions and a fresh
contract replay against all 58 archived applications. It compares every CSV
byte. A missing prerequisite or failed control blocks live sessions. These
commands never launch an MLX model server. To run the campaign unit
controls alone, use `python3 -B -m unittest discover -s benchmarks/capability`.

## Running M2

Confirm an actual wall outlet for each attended session, including
every resume. Use the directory printed by the first command for RUN. Start
a new ladder once, then resume that same run at each session boundary.

```sh
make capability-run EXPERIMENT=ladder WALL_POWER=yes
make capability-report RUN=.mlx-swarm/capability/ladder-EXAMPLE
make capability-resume RUN=.mlx-swarm/capability/ladder-EXAMPLE WALL_POWER=yes
```

One cached Qwen3.5 9B 4-bit model, one worker, a 90-second task budget,
100-second CLI deadline, two total attempts and 2,048 shared completion
tokens. No Jev, auditor, auto-tier, training or network model lookup.
Independent scoring runs after generation. The runner stages only the public
fixture into the disposable Git repository, checks the checkout inventory,
then installs the hidden test after the agent exits. Use trusted local fixtures.
The existing Field sandbox restricts test processes. Keep private logs,
patches and excerpts inside the ignored campaign directory.

A 12-minute session leaves room for the last task. Stop at a task boundary
with Ctrl-C. Checkpoints are atomic. Resume revalidates the experiment, cache,
sources, suites, binaries, receipts and exact ordered trial prefix. Use the
same checkout and environment for resumption. A hard interruption that loses
usage evidence invalidates the experiment. The checkpoint keeps the attempt
and timing evidence for diagnosis. Swap at or above 4 GiB, a power change or
elevated memory pressure stops scheduling. More than 25% wall exhaustions
in at least four trials stops the configuration. These are scheduling checks,
not continuous hardware limits.

## Interpretation

`PASS` applies only to the named screen. `FAIL` records a missed gate or
safety stop. `INCONCLUSIVE` denotes incomplete or insufficient evidence.
`INVALID` excludes runs with inconsistent provenance or missing telemetry.
The per-task checkpoint retains diagnostics and event indices. Automatic
failure labels are hypotheses for review. Recovery divides verified
second or later attempts by tasks entering retry. Every unsuccessful
task still contributes elapsed time and generated tokens. Wrong approvals
use approvals as denominator and include a 95% Wilson interval. A zero
denominator yields null. Energy is unmeasured. The baseline screen tests
the absolute Field thresholds. Relative efficiency requires paired data.

### Decision on December 29, 2026

**M1 PASS** for offline controls at the initial runner revision. The 132
existing tests, seven campaign tests and one MLX text transport control
passed. Both Field versions round-tripped 12/12 in each transport mode.
All 58 contract decisions matched, retaining 45/45 correct edits with
0/13 wrong approvals. Runtime was 86.62 seconds with no model calls or
downloads. This validates measurement and regression coverage only.

### December 30, 2026 offline validation

**M1 PASS** on the updated ladder checkout. The offline command ran 103 Rust
and 51 Python tests in a suite that included 16 campaign tests. Both Field
versions passed all 12 reference checks. All 58 archived decisions matched
byte for byte, with 45 correct edits retained and zero wrong approvals.
Acceptance took 100.53 seconds with no downloads or model calls.

**M2 pending.** A separate temporary loopback server returned pinned reference
answers to the debug CLI across all 60 task and condition combinations in
the first round. Each checked out the public fixture, received the expected
prompt sections, and passed independent scoring. The control restored the
checkpoint between tasks and reported `INCONCLUSIVE` at 60/180. These
scripted runs measure the harness only. Start live measurement with a new
ladder directory.

### Phase B information ladder and failure diagnosis

| Condition | Information provided | Status |
|---|---|---|
| A | Original assignment and repository symbol map | Implemented and tested |
| B | A plus exact target and baseline failure | Implemented and tested |
| C | B plus visible tests, definitions and callers | Implemented and tested |
| D | C plus validated behavioral requirements and examples | Implemented and tested |
| E | D plus deterministic function-level editing | Implemented and tested |

The ladder freezes all 180 trials before generation. Each of the 12 Field-12
v2 tasks receives A through E in each of three repetitions. The condition
order alternates by task and reverses for that task in the next repetition.
A flat first round still receives both repeats. Resource and safety stops
remain in effect. The baseline runs once, and the separate context, planning
and editing experiments repeat only pairs with a material first-round gain.

Compare A/B, B/C, C/D and D/E separately. A pair advances if at least two
of three repetitions gain two verified solves or save at least 20% of elapsed
time or completion tokens per solve without losing solves. Every repetition
must retain at least 95% of the baseline solves per hour, with no additional
wrong approvals, safety violations or visible regressions. Assisted runs
stay separate from autonomous results.

### Phase C context, planning and editing improvements

Use the ladder to select mechanisms for a separate comparison. Each follow-up
changes one option at a time.

- **C1** tests repository-aware context selection after a C over B gain.
  The evidence package filters tests, deduplicates definitions and limits
  callers to three.
- **C2** compares direct, existing and grounded planning after a D over C
  gain. The ladder adds public examples alongside grounded planning, so D
  alone cannot establish the planner's independent effect.
- **C3** tests opt-in function editing after an E over D gain.
- **C4** applies the paired safety, throughput and reproducibility checks
  above to each comparison.

### Phase D: Failure-aware recovery

Recovery policies and evidence-guided retry mechanisms are implemented in
`swarm.rs` with failure-aware diagnostic collection, bounded retry attempts
(<=3), and repeated-patch detection.

### Phase E: Verification trustworthiness

Verification gates and three distinct outcomes (Approved/Abstained/Rejected) are
defined. Independent behavioral verification with structured data and trusted
test harnesses is the design path. Mechanical safety violations are prohibited.

### Phase F: Model and execution comparison

Three cached models are available (Qwen3.5 9B, Gemma 4 12B, Gemma 4 E2B) for
offline comparison once wall power is confirmed. No additional model downloads
are planned.

### Phase G: Independent real-world qualification

Fresh Python qualification and multilingual Blind-36 suites are defined as the
final release gate. These require wall power and are blocked until confirmed.

## Local readiness

The runner requires the full campaign base, the Field-12 fixtures and both
`mlx-swarm/src/evidence.py` and `mlx-swarm/src/evidence.rs`. These two local
files are outside the campaign commits. Keep them in place for acceptance,
generation and resume. A checkout missing them cannot build the candidate.

Use `make capability-preflight` to check the cached revisions, fixture digest
and current resource readings. Run `make capability-offline` after source
changes and confirm `make capability-report` returns a current PASS before
starting M2. A historical PASS cannot authorize a changed checkout. Stop
with Ctrl-C and wait for the current receipt before closing the laptop.
