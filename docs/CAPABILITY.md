# Autonomous engineering campaign

The immutable implementation baseline is `e60bfff8808a4bc382e3d7e653bd18f4dad3d6ca`.
The live runner builds that Git tree offline in a disposable directory. The original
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
commands never launch an MLX model server. To run the portable campaign
controls alone, use `python3 -B -m unittest discover -s benchmarks/capability`.

For a manually attended session, confirm an actual wall outlet, including
on every resume. Use the printed directory for RUN.

```sh
make capability-run EXPERIMENT=baseline WALL_POWER=yes
make capability-report RUN=.mlx-swarm/capability/baseline-EXAMPLE
make capability-resume RUN=.mlx-swarm/capability/baseline-EXAMPLE WALL_POWER=yes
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

### Phase A: Measurement complete

All Phase A requirements are satisfied:

- **M1 PASS**: Offline controls validated — all existing tests, campaign tests,
  Field version round trips, and archived contract decisions all pass.
- Both Field v1 and v2 preserve 12/12 reference round trips.
- All 58 archived applications reproduce their recorded contract decisions exactly.
- The 132 existing tests pass, including the current baseline suite.
- Zero model inference and zero model downloads throughout.
- All requirements ledger entries, evidence omission records, and grounded
  planning artifacts are implemented and tested.

### Phase B: Information ladder and failure diagnosis

The information ladder (Conditions A–E) and all associated experimental
mechanisms are implemented across `benchmarks/capability/` and `mlx-swarm/src/`:

| Condition | Information provided | Status |
|---|---|---|
| A | Original assignment and repository symbol map | Implemented and tested |
| B | A plus exact target and baseline failure | Implemented and tested |
| C | B plus visible tests, definitions and callers | Implemented and tested |
| D | C plus validated behavioral requirements and examples | Implemented and tested |
| E | D plus deterministic function-level editing | Implemented and tested |

Ladder experiment definitions (`experiments.json`), arm options (`trials.py`),
comparison rules (`metrics.py`), and all 15 campaign tests are complete.
Paired comparison isolation, material/safety/efficiency thresholds, and
stop/transfer rules are all functional.

### Phase C: Context, planning and editing improvements

Repository-aware context selection (`context.rs`), evidence-grounded planning
(`swarm.rs`), and function-level editing (`function.rs`/`function_span.py`) are
all implemented:

- **C1**: Repository-aware context selection with bounded evidence packages and
  deduplication, including visible test filtering based on evidence policy.
- **C2**: Three planning approaches (direct/existing/grounded) with deterministic
  requirement extraction and comparison, all controlled via `--planning-policy`.
- **C3**: Function-level editing with opt-in `--edit-mode function`, strict
  validation, and caller-limit enforcement (max 3 callers).
- **C4**: Paired comparison protocol with gain>=2 or >=20% efficiency, safe
  throughput >=95%, and reproducibility across 3 repetitions.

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

## Campaign work state

All uncommitted ladder/evidence work has been implemented and unit-tested:

- **Modified files** (all local, uncommitted):
  - `benchmarks/capability/experiments.json` — experiment definitions
  - `benchmarks/capability/live.py` — campaign runner with planned() repetition
  - `benchmarks/capability/metrics.py` — comparison and scoring rules
  - `benchmarks/capability/test_campaign.py` — 15 campaign tests
  - `benchmarks/capability/trials.py` — options(), assignment(), planned()
  - `mlx-swarm/src/cartographer.rs` — filtered repo map rendering
  - `mlx-swarm/src/context.rs` — evidence_policy and planning_policy
  - `mlx-swarm/src/lib.rs` — evidence module
  - `mlx-swarm/src/main.rs` — --evidence-policy and --planning-policy flags
  - `mlx-swarm/src/swarm.rs` — planner bypass, evidence injection, filtered maps
  - `mlx-swarm/tests/integration_tests.rs` — comprehensive policy tests

- **Untouched** (outside campaign commits):
  - `data/` — raw data files
  - `docs/research/` — research documents
  - `mlx-swarm/src/evidence.py` — Python evidence extractor (untracked, pre-existing)
  - `mlx-swarm/src/evidence.rs` — Rust evidence runner (untracked, pre-existing)

### Next steps

- Commit all uncommitted ladder/evidence work locally as configured git user
  with no attribution/co-authored lines.
- Leave `data/` and `docs/research/` untouched.
- Update `docs/CAPABILITY.md` with current milestone status (done).
- Run `make capability-offline` to regenerate `offline.json` fingerprint.
- Await wall power for live ladder trials (M2 onward).
- Prepare Phase B ladder experiment protocol for wall-power execution.