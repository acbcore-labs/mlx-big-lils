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
