# Phase 1 offline verification

December 29, 2026 · Local changes based on `a89d744` · No model inference

**Keep independent tests and human review.** The parser preserves the pinned
examples. Scope enforcement stops one archived application that touched a
visible test. Twelve other incorrect applications still pass the mechanical
checks. These controls cannot measure improvements in generated solutions.

## What changed

- The client separates consecutive leading reasoning blocks once. Fences and
  edit markers stop prefix parsing, including after an unclosed opening tag.
  Direct callers of `parse_patches` can still submit raw responses.
- One explicit file or a single matching path or definition bypasses the
  planner. Otherwise workers receive optional advisory notes. The original
  task stays intact. Ranking and the blocking auditor receive no planner
  invariants. Use `--no-planner-invariants` to drop worker notes entirely.
- Whole-file edits request the configured patch ceiling (1,536 tokens by
  default), subject to remaining run budget. Every worker stops before
  retesting an identical failed Git diff. A different worker can still try
  another approach.
- The finalizer requires a nonempty target set, including for cumulative
  milestone patches. Test paths are protected by default. `--allow-test-edits`
  permits only in-scope test paths. This check cannot detect changes to
  assertions embedded in a production file.
- All strategies admit bounded prompts by default. The baseline failure
  and related visible tests have priority over the map. Discovery uses names
  and references, so it can miss indirect callers. Keep independent tests
  outside the worker checkout. `--context-policy legacy` restores unbounded
  admission. The default scheduling strategy remains `legacy`.
- `swap_used_mb` records start and end samples. The CLI warns at 4,096 MiB.
  Set `--max-swap-mb 4096` for a blocking preflight. Inference events include
  the requested and reserved budgets, `finish_reason` and token counts.
  `tokens_estimated` marks incomplete server usage. Missing counts use byte
  estimates when text is available. Absent output without usage is unknown.
  `completion_complete` tracks availability of the completion count. A
  truncated reply with exact usage is still rejected. Estimates never refund
  a reservation. Disabling the auditor also disables automatic lesson capture.

## Parser and transport checks

The original client preserved 10/12 whole modules and 12/12 isolated bodies.
The rebuilt release preserved **12/12 in both modes**, using the same frozen
Field-12 suite (`c7bf4663`). A separate loopback control returned the known
reference implementations to the release CLI with no file hints. All 12
selected only the correct file, made one worker request with zero planner
requests, and passed both test groups and the receipt checker. Reference
responses are a pipeline control and are excluded from model scores.

In the installed `mlx-lm 0.32.2`, `enable_thinking=false` affects the chat
template. The HTTP handler still separates reasoning markers in decoded
text. Both local launchers use [swarm_server.py](../scripts/swarm_server.py)
to replace the text parser for each non-thinking chat request without tools
or custom stops. The cached parser and installed package stay unchanged.
The offline test feeds decoded text through the installed state machine.
Other servers can still remove literals upstream. Live generation and resource
use remain untested.

## Archived applications

The replay used original selected paths, original changed files and pristine
test checks. It evaluated scope and protected paths with the new Rust
finalizer. It did not regenerate, rerank or repair the patches.

| Exposed run | Applied | Verified retained | Incorrect blocked | Incorrect still allowed |
|---|---:|---:|---:|---:|
| Field-12 `7f6e0e90` | 11 | 3/3 | 1/8 | 7 |
| Pilot-24 `42004b03` | 47 | 42/42 | 0/5 | 5 |

The Field-12 receipt audit reproduced all original outcomes. Adaptive
`counterfield_expected` edited `test_visible.py`, which the planner had
included in its target list. The test protection alone blocks this patch.
Pilot-24 stored winning diffs in stdout. The local replay checked the suite
hashes and each old and new abbreviated Git blob ID, applied the logged
diffs in fresh directories and reproduced all visible and hidden outcomes.
These are repeated applications across arms and different tasks. The
counts describe the archives only. The Phase 2 mutation gate and a new
wall-powered comparison remain separate experiments.

## Repeat the portable checks

Run from the repository root. Field-12 needs the [pinned local source
repositories](../benchmarks/field-12/README.md). The transport test needs
the local MLX Python environment. Neither check starts a model.

```sh
make fmt
make clippy
make test
make build
python3 benchmarks/field-12/prepare.py --roundtrip
HF_HUB_OFFLINE=1 mlx-2b-bench/.venv/bin/python -B scripts/test_swarm_server.py
```

The original measured binary was preserved with the private Field-12 run.
Use it with `audit.py --binary` for the original receipts. Rebuilding changes
the binary hash. Archived logs and local control inputs remain outside Git.
