# Boundary-4 development screen

These four Python tasks are now exposed. Retire them from any future unseen
evaluation. The probes are hand-written literal checks. Separate hidden tests
check distance and tie direction, simulated clock membership, substring
enumeration and interval coverage. Both sets share an author. The blind lock
checks drift and suppresses file hints. It does not isolate the filesystem.

## Replay and controls

From the mlx-big-lils root, use a trusted local archive with the matching
release binary. Each patch is applied to a disposable copy. Changed visible
tests or extra files disqualify the patch. Probes and hidden checks get separate
copies of the implementation. Missing patches, timeouts and unavailable checks
must remain separate from correctness counts.

```bash
d=.mlx-swarm/experiments/boundary-4-discovery
python3 -B benchmarks/boundary-4/score.py "$d"
(cd benchmarks/boundary-4 && python3 -B -m unittest test_score)
```

For a new development draw on confirmed wall power, build the release binary
offline and run the following command with a fresh output path.

```bash
bash benchmarks/boundary-4/run.sh --wall-power .mlx-swarm/experiments/boundary-4-repeat
```

The launcher checks all three implementations per task before starting the
server. The buggy version fails all checks, the reference passes all and
the deliberately incomplete version passes only the visible example. It
then freezes the inputs, runs one 9B single arm with discovery enabled and
audit off, unloads the model and verifies the receipts. Run score.py on the
new directory to compare probes against hidden labels.

## First draw, 2026-12-21

Experiment `e2d3078bb1b44890b85db56d01705597` used revision `71c1b9f` with
local changes and mlx-community/Qwen3.5-9B-MLX-4bit. The binary SHA-256 was
`bda8dfabc17eabf3596571d712d87d8cd44ea04e24f08e56eb3e2b17bf49f166`.
The SHA-256 of lock.json was
`5dde7562af30ae3175a1f06f8ff6c184ffed6c6d6262f4995982b6c139f8b0e7`.
Each task had a 90-second, 2,048-token budget with one worker and one attempt.
All four found the target and passed visible tests. No scope violations,
unavailable checks or timeouts occurred. Swap started at 8.24 GB, so avoid
latency comparisons.

| Task | Completion tokens | Frozen probes | Hidden |
| --- | ---: | --- | --- |
| Rounding | 177 | Fail | Fail |
| Clock | 209 | Pass | Pass |
| Overlapping matches | 233 | Pass | Pass |
| Interval union | 372 | Pass | Pass |

The selected rounding patch returns -1 for nearest(-3, 2), which requires -2.
The screen caught this offline after application. It has no measured retry
outcome. Synthetic controls remain separate from these four candidate labels.

Preflight initially missed a wraparound case in the buggy clock implementation.
A positive wrap case was added before freezing. The first launch in
boundary-4-locked disabled planning and produced zero attempts and zero
completion tokens. The scored launch enabled planning with the same lock.
No patch from the first launch enters the results.
