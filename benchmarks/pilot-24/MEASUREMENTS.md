# Pilot-24 local measurements

December 19, 2026 · M1 Pro · 16 GB unified memory · local MLX · one model resident at a time. See [task-level measurements](measurements.csv). The models were cached 4-bit MLX builds. The prompt cache held two sequences. No Jev, planner, auditor or fast tier was used in these comparisons. Each experiment started with a new model server, each task with a disposable repository. The runner supplied target paths, applied patches only in those repositories and added hidden tests after the agent exited.

## Original binary, complete runs

Both runs used revision `13b5372`, one worker, auto edits, up to three attempts and a 120-second task timeout. These are separate complete runs of the pre-change binary. The earlier two-tier composite score was excluded.

| Solo model | Visible | Verified | Python | C++ | Rust | False accepts | Median | P95 | Solves/min |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Qwen3.5 9B | 22/24 | 19/24 | 6/8 | 7/8 | 6/8 | 3 | 14.9 s | 33.5 s | 2.74 |
| Gemma 4 12B | 24/24 | 21/24 | 8/8 | 8/8 | 5/8 | 3 | 20.5 s | 34.5 s | 2.38 |

Gemma independently reached the old 21/24 headline in one run. Every Gemma miss passed the visible check. Both models accepted incorrect edits on `rs_04` and `rs_05`. The other false accepts were `py_06` (9B) and `rs_07` (12B). No out-of-scope or failed-exit application was observed. Scope compliance and correctness measure different things.

## Updated binary, strategy comparison

Qwen3.5 2B, six development tasks per arm. Each task had a 90-second scheduling budget, a 100-second external timeout and a shared 2,048 completion-token limit. Each worker had at most two attempts. Fixed and adaptive could use up to two workers. The single-worker arm used one. Adaptive includes additional context and changes how the controller retries, so this compares policies as a whole.

| Strategy | Verified | False accepts | Attempts | Tokens per solve | Median | P95 | Solves/min |
|---|---:|---:|---:|---:|---:|---:|---:|
| single | 2/6 | 0 | 11 | 727.0 | 6.1 s | 8.8 s | 3.33 |
| fixed | 2/6 | 1 | 19 | 1276.0 | 8.8 s | 13.1 s | 2.42 |
| adaptive | 3/6 | 0 | 15 | 766.7 | 8.4 s | 17.6 s | 3.19 |

Tokens per solve includes failed tasks. Durations cover the agent process, excluding the runner's subsequent independent checks. The baseline binary lacked structured token and memory reporting, so those cells are empty. Measured host memory includes unrelated applications. Swap was already in use at launch (5.66, 7.35 and 8.37 GiB respectively). Compilation and tests overlapped parts of these runs. Treat latency as indicative.

These tasks are exposed and each arm ran once, in sequence, without fixed sampling seeds. The six-task comparison does not qualify a default change, establish improvement on the larger models or measure repository-scale performance. Use the [evaluation procedure](../../docs/ADAPTIVE.md#evaluation) before promotion.

## Qwen3.5 9B follow-up at `4f21233`

The same six development tasks and controller budgets as the 2B comparison ran with one cached 9B model. Single ran first, then adaptive. Swap at launch was 7.57 GiB.

| Strategy | Verified | False accepts | Attempts | Tokens per solve | Median | P95 | Solves/min |
|---|---:|---:|---:|---:|---:|---:|---:|
| single | 6/6 | 0 | 6 | 156.8 | 9.5 s | 18.0 s | 5.63 |
| adaptive | 5/6 | 1 | 7 | 200.4 | 11.3 s | 27.1 s | 3.75 |

Both passed every visible check and stayed within scope. The only changed outcome was `rs_07`. Adaptive added an unavailable state in `audit.rs` but left the caller in `lib.rs` accepting a missing state. Fresh replay reproduced the visible pass. The hidden check caught the missing case. A useful next experiment is to generate a separate caller-level regression before editing, then measure both false accepts and lost solves under the same budget. Keep hidden tests out of generation.

One exposed six-task trial gives no basis for promoting adaptive. All 12 reports matched the observed applications, recorded successful final replays and stayed within the token cap.

## Full 9B comparison

Revision `eada093`, experiment `42004b03`. Run with `scripts/pilot_e2e.sh solo-9b full`. Single ran first, then adaptive on the same MLX server. Both used the same explicit target paths, visible commands, 90-second scheduling limit, 100-second outer timeout, 2,048 completion tokens and at most two attempts per worker. Adaptive could start a second worker. Neither arm used a generated caller check. Swap started at 7.43 GiB. Compilation and unrelated processes on the host can affect timings.

| Strategy | Verified | Python | C++ | Rust | False accepts | Attempts | Tokens/solve | Median | P95 | Solves/min |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| single | 21/24 | 8/8 | 7/8 | 6/8 | 2 | 27 | 196.7 | 10.0 s | 29.4 s | 4.14 |
| adaptive | 21/24 | 7/8 | 8/8 | 6/8 | 3 | 29 | 192.6 | 11.2 s | 23.4 s | 4.02 |

Single passed 23 visible suites and adaptive passed all 24. Both solved 19 of the same tasks. Adaptive gained `cpp_06` and `rs_04`, lost `py_06` and `rs_07`, and shared the false accept on `rs_05`. The single worker rejected its own `cpp_06` attempt. All other misses passed the visible suite. A selector that always knew the correct patch could have solved 23 tasks across these two runs. No such selector was evaluated.

The 48 task rows matched their reports, budget settings and suite and binary hashes. No external timeouts or unpinned applications were observed. On this exposed workload, prefer single for its lower false accept count and similar throughput. One sequential trial cannot establish which strategy generalizes better. A separate blind suite with independent evaluation is still needed.

## Caller check development trials

All five trials used `py_07`, `cpp_07` and `rs_07` with the 9B single worker and the full comparison's budgets. Each ran both arms afresh, plain single first. They are exposed development iterations. The CSV includes every trial under its own experiment ID. No rerun contributes to the full scores above.

| Experiment prefix | Revision | Plain single | With caller check | Main observation |
|---|---|---:|---:|---|
| `da1af10e` | pre-commit prototype | 3/3 | 1/3 | Python output truncated, Rust referenced a new variant on the base |
| `20341dcf` | `eada093` | 3/3 | 0/3 | Python already passed, C++ and Rust failed to compile |
| `76f815c5` | `748466d` | 3/3 | 1/3 | One diagnostic retry, still invalid Python and Rust calls |
| `82aa983d` | `319c998` | 3/3 | 1/3 | An incorrect Python expectation rejected a correct change, Rust returned a program instead of a Boolean |
| `d8a5da1a` | `2096da9` | 3/3 | 2/3 | C++ and Rust verified, Python proposed the same passing assertion twice and stopped before editing |

No arm in these trials produced a false accept. In the last trial, plain single achieved 3.76 solves/min and caller checks achieved 2.31. The approved Rust assertion was reconstructed from the second model response and the fixed test template and run against both saved `rs_07` patches from the 24-task comparison. Both patches passed the visible suite. The assertion rejected the adaptive patch and passed the single-worker patch.

The Rust model first predicted `true`, then switched to `false` after the first assertion passed on the base. For a Boolean, choosing the opposite of current behavior can produce a failing test without establishing intent. The hidden check agreed in this case. Generated assertions remain experimental. Prefer an independently specified `--challenge` where available. The final prompt cleanup removed a conflicting code-fence instruction after the last measured trial.

## 2026-12-21 checkpoint: matched smoke and auditor calibration

Both experiments ran on wall power with the release binary at revision `8d87ce1`
(SHA-256 `bda8dfabc17eabf3596571d712d87d8cd44ea04e24f08e56eb3e2b17bf49f166`),
Qwen3.5-9B-MLX-4bit, swap 7.55 GB at the smoke's start. They are development
screens on exposed diagnostic tasks; neither qualifies a default change.

**Matched 5-task smoke** (`solo-9b.NHY757k9`, experiment `f98005689e2342958751e91f0945fad5`,
3 repairs per the older archive's plan): `default_off` verified 3/5 with 2 false
accepts; `adaptive_observe` verified 1/5 with 4 false accepts and 2 shadow vetoes.
All 10 applications were pinned (zero unpinned). Observe lost `py_06` and `rs_07`
on different candidate draws, so the solve difference is not attributable to
observation. 2/5 observe audits were unavailable (truncated) at 25.5 s per verdict.

**Auditor calibration** (`stage2/calibrate-solo-9b-both.hd9799CA`, pairs from the
archived `solo-9b.zAJP06Vc`, `--stop-eliminated`): no auditor contract survived.
Contracts A and B each truncated on their first call (eliminated, 13 calls skipped
each); contract C approved all 14 pairs, detecting 0 of the 4 incorrect ones; E3
model-proposed probes flagged 0/4 incorrect and 0/10 correct. The deterministic
post-hoc boundary replay in the same directory (`regression.jsonl`, now committed
as the E4 mode with `benchmarks/pilot-24/boundary_probes.json`) flagged 4/4 hidden
failures and 1/10 hidden passes — the flagged hidden pass (`rs_05.813100be8879`)
accepts `../a` and `a/../b` where the reference returns `Err("traversal")`, a real
contract violation the hidden oracle misses. Frozen labels stand pending oracle
versioning. Decision: the auditor stays off; executable verification (caller
checks, boundary disagreement) carries the next arms.

**Blind-suite-v1 qualification path** (outside the checkout): 24 new tasks
(8 Python, 8 C++, 8 Rust; localized/boundary/caller, all holdout) verified 24/24
by the strengthened `verify_pilot.py --suite` (buggy fails visible AND hidden;
reference passes both), frozen at 145 inputs, and the `--blind-lock` path ran
end-to-end against a loopback mock model: 24/24 receipts, no file hints, zero
unpinned applies, zero false accepts, scorecard issued after the post-run drift
re-check. Zero real inference was used.
