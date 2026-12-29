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

## Jev safety replay

**Decision on December 29, 2026 — keep local judging.** The [23 live reviews](jev_single_replay.csv) used the exposed 24-task single-worker 9B arm of experiment `817207334f5c4cdebbac66f8c293927c`. The original run produced 21 verified solves and two false accepts. The remaining task, `cpp_06`, had no applied patch. The replay checked the pinned patch hashes before sending the public task prompt and raw diff. No tests, outcomes or unchanged source files were sent. The request used `jev-1.16.0` with an empty invariants list.

| Archived result | Accept (≥0.70) | Undecided | Reject (≤0.30) |
|---|---:|---:|---:|
| Passed visible and hidden tests | 19 | 1 | 1 |
| Failed hidden tests | 0 | 2 | 0 |

Both incorrect patches landed in the uncertain band (`rs_04` 0.58, `rs_05` 0.64). With no blocking auditor and no repair, an Accept-only rule would have withheld both errors and two correct solutions. This misses the predefined screen requiring a clear rejection of at least one incorrect patch and zero correct patches at risk.

The correct `cpp_04` patch scored 0.28. The original [ring buffer](tasks/cpp_04/buggy/ring.hpp) already wrapped the head in `pop`. The correct `rs_08` patch scored 0.35. The existing [caller](tasks/rs_08/buggy/lib.rs) already delegated to the repaired helper. Both requirements were outside the submitted hunks. Missing context is a plausible explanation. These probabilities alone cannot establish why Jev answered that way.

Cold request latency was 112 ms median and 137 ms p95. Total estimated cost was $0.000573 using the client’s usage accounting. This screen ran no MLX inference and measured neither repairs nor end-to-end routing. Do not adjust thresholds on this sample. A future test of extra evidence about unchanged behavior should use independent tasks and explicit approval for any additional source sent.

The archived generation revision was `4601dfcc443e23890595adb10614c90a39141b8f`. The review binary SHA-256 was `940c422921421544c43507f3e2c8e8763ec8a831bb275e41c1f492a486dfeecc`. See the [replay procedure](../../docs/USAGE_GUIDE.md#compare-safety-judgments-on-a-frozen-arm).
