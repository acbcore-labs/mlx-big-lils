# Pilot-24 on wifi-9b, six-task development slice

On 2026-12-19, both arms passed visible and hidden checks for all six tasks with the code at `677c5bc`. The slice was used to diagnose and tune prompts. These numbers describe one run on those tasks. They do not estimate holdout performance or repeatability.

| Revision | Arm | Visible | Hidden | Verified | Fixes/min | Median seconds | Total seconds | Unpinned applies |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| 1571876 | auto | 2/6 | 2/6 | 2/6 | 0.97 | 19.7 | 123.44 | 0 |
| 1571876 | patch | 0/6 | 0/6 | 0/6 | 0.00 | 26.7 | 175.62 | 0 |
| 677c5bc | auto | 6/6 | 6/6 | 6/6 | 4.39 | 11.2 | 82.06 | 0 |
| 677c5bc | patch | 6/6 | 6/6 | 6/6 | 4.10 | 14.7 | 87.88 | 0 |

Times measure the swarm process and exclude separate post-apply verification. Swap usage at start was 8.62 GB for the supplied baseline and 5.45 GB for the final run. The original scorecard lacked model metadata. For the final run, the running server arguments confirmed Qwen3.5-9B-MLX-4bit on port 8080 and Qwen3.5-2B-MLX-4bit on 8081. Both returned three completion tokens and no reasoning with thinking disabled on a short arithmetic probe. With thinking enabled, both exhausted the 32-token probe limit.

## What failed

The original JSONL had no stage labels. An instrumented replay reproduced the solve counts. Auto ended with two parse failures, one unchanged generation and one hidden failure. Patch ended with five parse failures and one hidden failure. In both arms the visible Rust caller test could pass with only the enum file changed.

The 9B model used `>>>REPLACE` or `<<<REPLACE` as the separator before a final `>>>END_FILE`, or ended a conventional block with `>>>REPL`. On the Python sum task the 2B model copied the input in auto and repeated new-file headers to the 1,536-token limit in patch. An intermediate full run reached 4/6 auto and 3/6 patch. The remaining errors involved caller semantics and missing SEARCH blocks. Final prompts emphasized caller contracts and demonstrated the patch opening with the target path.

## Final attempts

F denotes Fast and D denotes Deep. The table excludes post-solve lesson generation. Every caller solve changed both requested targets.

| Task | Auto seconds | Auto tiers | Patch seconds | Patch tiers |
|---|---:|---|---:|---|
| py_01 | 8.09 | F → D | 9.64 | F → D |
| py_07 | 9.31 | D | 13.26 | D |
| cpp_02 | 13.08 | D | 23.43 | D → D |
| cpp_07 | 13.50 | D | 16.15 | D |
| rs_01 | 3.37 | F | 8.83 | F → D |
| rs_07 | 34.71 | D → D | 16.57 | D |

Auto repaired an unchanged Python file and a failing Rust assertion. Patch repaired a Python assertion, a missing C++ SEARCH block and a Rust anchor copied from the example. Same-tier repairs reused 400 and 353 prompt tokens respectively. No third attempt or timeout occurred. The Rust patch passed behavior checks but duplicated the approval logic in the caller. The tests do not enforce delegation to the helper.

## Reproduction

Run from the repository root with the wifi-9b servers already listening. For manual servers, pass `--server-metadata` with their profile and model IDs. A fresh output directory preserves previous logs.

```sh
make clippy && make test && make build
python3 -m unittest discover -s benchmarks/pilot-24
python3 benchmarks/pilot-24/run_pilot.py --slice 6 \
  --arm 9b_auto:"--workers 1 --max-repairs 3 --no-planner --no-auditor --offline --edit-mode auto --apply" \
  --arm 9b_patch:"--workers 1 --max-repairs 3 --no-planner --no-auditor --offline --edit-mode patch --apply" \
  --out-dir benchmarks/pilot-24/results/replay
```

The runner copies hidden tests only after the swarm exits. It counts a verified solve only after successful swarm exit, in-scope changes, and passing visible and hidden checks. The final logs also showed a failing baseline and a successful locked apply for every task. The auditor was explicitly disabled for both benchmark arms. Fail-closed audit behavior is covered separately by integration tests.
