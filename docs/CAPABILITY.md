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

### Follow-up experiments

Start each comparison once with the same run command as the ladder,
substituting the experiment name. Resume by directory. The attended
December 30 sessions after the first resource stop use the explicitly
requested swap advisory mode. Set it again on resume. It removes the
4 GiB scheduling gate and CLI swap cap while recording actual readings.
AC power and pressure level 1 are still checked at scheduling boundaries.

```sh
make capability-run EXPERIMENT=ladder WALL_POWER=yes SWAP_ADVISORY=yes
make capability-resume RUN=.mlx-swarm/capability/NAME WALL_POWER=yes SWAP_ADVISORY=yes
make capability-report RUN=.mlx-swarm/capability/NAME
```

Each experiment freezes its candidate or original binary, source hashes,
task order, input manifests, choices, cache metadata and tool versions.
A model change ends the current session. Resume to start the next server.
The campaign clock asks MLX to finish a truncated response after 88.5
seconds inside the 90-second task budget. A cutoff counts as a wall
exhaustion. The remaining 1.5 seconds allow usage reporting. Missing
usage still invalidates the run. Ordinary server launches have no clock.

| Experiment | Comparison |
|---|---|
| context | Original versus repository evidence with autonomous discovery |
| planning | Assisted direct, existing and grounded planning |
| autoplanning | Autonomous direct, existing and grounded planning, plus a separate public-example condition |
| editing | Automatic versus function editing |
| recovery | Legacy, bounded and clean with the same two attempts and shared token budget |
| verification | Three repetitions of the same autonomous generator scored by visible checks, stable signatures and extra public contracts |
| models | Sequential Qwen 9B, Gemma 12B and Gemma E2B blocks |
| model-9b, model-12b, model-e2b | Independent model screens, ineligible as qualification prerequisites |
| fresh-python | 12 private Python tasks in two opposite orders |
| blind-36 | 12 private tasks per language in two opposite orders |

The verification comparison is a post-generation replay on matched
proposals. The runner copies the checkout into a disposable directory
before adding behavioral probes. A failed policy check converts an
approval into an abstention. CLI rejections remain rejections. The
false-abstention denominator is correct proposals approved by visible
checks. The probes reuse development examples and cannot establish blind
generalization. No policy changes a production decision.

The model comparison uses the unchanged autonomous candidate until
mechanisms demonstrate a reproducible gain. It ranks eligible models by
verified solves per hour. Independent screens cannot substitute for this
comparison. A stop ends a comparison, and missing telemetry prevents
ranking. Completed reports include task diagnoses, counts by arm, paired
changes, latency, cost, memory, and Wilson intervals for solve and wrong
approval rates. Repeated observations on the same tasks are dependent.

### External qualification

The local private suite directory is `~/.mlx-qualification`. The two
freeze files bind each manifest and all fixture bytes to separate hashes.
Keep all assignments, probes, references and reviewer notes outside Git.
Use only trusted local suites. Oracle commands execute locally. The worker
receives just the buggy checkout and visible oracle. The pilot harness
installs hidden tests after the worker exits. The original Pilot-24 protocol
is unchanged.

After a successful models run, bind its directory basename to the Python
freeze. After a successful Python comparison and independent review, bind
the Python run to Blind-36. The private binding helper verifies the preceding
report and requires the review decision and digest for Blind-36. Each
suite is claimed once at staging. Resume that directory only. Retire a
suite after inspecting its results.

```sh
PYTHONPATH=benchmarks/capability python3 -B ~/.mlx-qualification/bind.py fresh-python models-NAME
make capability-run EXPERIMENT=fresh-python WALL_POWER=yes SWAP_ADVISORY=yes
PYTHONPATH=benchmarks/capability python3 -B ~/.mlx-qualification/bind.py blind-36 fresh-python-NAME
make capability-run EXPERIMENT=blind-36 WALL_POWER=yes SWAP_ADVISORY=yes
```

These are newly constructed synthetic repositories. They exercise small
algorithm assignments, selected caller changes, multi-stage runs and
long source files. They cannot establish performance on mature unseen
projects. All 48 buggy implementations failed visible and hidden checks,
and all 48 references passed both. The final Blind-36 freeze killed 180/180 seeded
mutants. Four mechanical changes per task are supplemented by one
algorithm change. All nine caller tasks detect missing final partial
batches. Long-context assignments require indexed calibration tables.
Independent review reproduced all 1,467 visible and hidden expected
outputs. This PASS concerns the specification only. The synthetic
sequence template and stub implementations limit external validity.

Fresh Python SHA-256 is `a6420764332b3971a144f7230cbe111304ae544925beb3a47f91356c7f3af3ff`.
Blind-36 SHA-256 is `acd6dc2c846bbf1e48ce565499dc24397ec9c2524e4fcd4927e727f42a55bee4`.
The earlier blind drafts were retired before inference.

### December 30 live evidence

The original 4 GiB session ended during the first trial after swap rose
above the limit. A second session with the advisory override recorded
one visible approval that failed independent scoring. The next task
hit the wall limit with incomplete usage. Both experiments are INVALID.
The behavioral replay caught the wrong approval and the signature check
missed it. This isolated observation cannot select a verification policy.
The follow-up runner adds a timed server cutoff for token reporting.

The timed runner passed 103 Rust tests and 59 Python tests, both Field
reference suites and all 58 archived decisions in 95.55 seconds. Its
offline receipt is bound to source digest
`b352312af6701d2595fb62eb3eeba7ea4ffcc96f59d5ed80a0d4449b4daeec0a`.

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
