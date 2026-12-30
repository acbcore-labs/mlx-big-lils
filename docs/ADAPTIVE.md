# Local coding on a shared 16 GB Mac

## Start with a reviewable patch

Use a trusted Git repository with a configured Git identity and a test command that works in a fresh worktree. Worktrees isolate edits. They do **not** sandbox code execution. Oracles, generated programs and generated tests run as the local user.

Start one cached model with `make serve-solo-9b` or `make serve-solo-12b`. In another terminal run the following from the project root.

```sh
make build
./mlx-swarm/target/release/mlx-swarm run \
  --config config/adaptive.example.json --offline \
  --repo /path/to/repo --file src/parser.rs \
  --task 'Fix parse_record when the final record has no newline' \
  --oracle 'cargo test --offline' \
  --challenge 'cargo test --offline --release'
```

The example points both tiers to the same server, avoids model switching and keeps automatic application off. Inspect the summary and the pinned patch. A saved patch can be rejected. Only a successful exit confirms approval. Add `--apply` to apply an approved edit after the base tree is checked under the repository lock.

## Scheduling and evidence

| Strategy | Work policy |
|---|---|
| `legacy` | Existing default. An implicit worker count on a one-file task starts one worker, then fans out on failure. |
| `single` | One Deep worker, including repairs. No fast server probe. |
| `fixed` | Request the configured worker count. Quorum can stop later attempts. |
| `adaptive` | Try one branch at a time, up to `--workers`. Stop on an oracle pass or unavailable infrastructure. The remaining verification gates still apply. |

For CLI runs the three new strategies use local judging by default. `--jev` opts into configured routing. The existing offline environment settings still win. `--offline` disables Jev. Use local MLX URLs and offline build tools to avoid other network calls.

- `--budget-tokens` reserves MLX **completion** tokens under one lock across roles, tiers and milestones. Unused reservations are refunded when the server reports usage. Unknown usage and failed calls retain their reservation. Cached and input tokens are reported separately.
- `--budget-seconds` limits scheduling and caps HTTP and test timeouts in whole seconds. Local Git, LSP and cleanup work can extend elapsed time. The controller checks the budget again before accepting a patch.
- `--memory-mb` samples system-wide usage in MiB at scheduling boundaries. macOS uses anonymous, wired and compressed resident pages. Linux uses total minus available memory. Within 1 GiB of the limit new waves run serially. At the limit the controller stops scheduling. There is no hard allocation cap or continuous peak measurement.
- Zero disables each limit. Config fields are `budget_tokens`, `budget_seconds` and `memory_mb`. Per-request ceilings are `max_tokens_plan`, `max_tokens_patch` and `max_tokens_audit`.

Swap usage is sampled at startup and completion. At 4,096 MiB the CLI warns. An explicit `--max-swap-mb` limit blocks startup at the threshold.

The local JSON report at `.mlx-swarm/reports/<id>.json` includes settings, phase timings, inference usage, selected paths, branch hypotheses, diagnostics, verification, audit and application status. Diagnostic text may include source code. An interrupted process may have no report.

## Context, edits and learning

The index in `.mlx-swarm/index-v1.jsonl` reuses symbol, import and first call-site facts for unchanged file contents. Each scan still reads source to detect changes. All workers can see the last 60 lines of a failing baseline (up to 2,400 characters) and up to 120 lines of related visible tests. These have a separate budget from the repository map. Adaptive workers also see possible callers and definitions. On context or compiler failures the next branch reranks evidence. `--lsp` adds references and hover results for relevant symbols in the first target file. Name matching is approximate, especially with overloads and aliases.

One explicit file or a unique matching path or definition skips planning. When a planner runs, its notes are advisory. The original task remains in the prompt. Every stage enforces its resolved edit scope, with test files protected by default. Region edits use a matching declaration, a diagnostic location or a bounded lexical window. The splicer checks the original region and preserves surrounding bytes. Large multi-file edits still use the patch protocol.

Adaptive repairs distinguish output format, context, compilation and behavior failures. They retain a prior diff with its matching diagnostic, prefer behavioral progress to a compile error and stop repeated failed edits. Additional branches start from the original snapshot. The final winner must pass the original oracle on a fresh replay.

Applied solves with a passing auditor can create a local lesson with base tree, verification command fingerprint, affected files and content fingerprints. Retrieval drops stale evidence while preserving user notes. Old unversioned lessons remain readable. Fingerprints support change detection, not authentication.

## Independent checks and multi-step tasks

- `--challenge '<command>'` or JSON `challenge_cmd` runs an additional trusted property, differential or integration check in a separate clean worktree. Failed challenges block acceptance. Only user-supplied commands run as checks.
- `--tdd` requires a new discoverable test file and an attributable assertion failure on the base. The original suite runs independently. The generated regression must then pass with the proposed edit in a fresh worktree. Test files remain temporary. Use a discovery-based oracle such as `python3 -m unittest discover`. Generation errors, ignored tests on the base, file collisions and inconclusive failures block the run.
- `--caller-check` or JSON `caller_check: true` generates one temporary standalone program before editing. It exercises the outer caller through its existing API and must demonstrate a runtime assertion failure on the base. An inconclusive base run allows one correction using the diagnostic except for a fixed Boolean query. Each generation has a 384-token ceiling within the run budget. The visible suite and the program run separately on the proposed change. This is suitable for Python modules, standalone Rust modules and header-only C++ code. It uses `python3 -E -B`, `rustc --edition=2021` or `c++ -std=c++20`. It requires a single language and stage, and cannot be combined with `--tdd`. Use `--challenge` for a trusted check that requires a custom build system. Generated assertions can encode a mistaken expectation. Inspect the failure before changing the task or its acceptance criteria.
- `--deep` orders milestones by `depends_on`, carries results forward and checkpoints verified patches in detached staging. Adaptive mode can replan a failed stage once from the previous checkpoint. The final combined diff is replayed against the original snapshot and checked against the original file scope. The challenge runs at integration.
- To supply stage-specific checks, add e.g. `"milestone_oracles": {"M1": "cargo test --offline parser", "M2": "cargo test --offline consumers"}` to the config. The plan must include these IDs. Each specified check runs at its stage and again on the combined diff alongside the full oracle. Otherwise the full oracle is required at every stage. Acceptance criteria from the model are text for planning and review.

## Evaluation

For a complete offline run, use `scripts/pilot_e2e.sh solo-9b full`. It builds the release binary, starts one private cached model on loopback, runs all 24 tasks with both single and adaptive strategies, then stops that server. Use `smoke` for six tasks or `callers` for a three-task comparison of single with and without the standalone check. Profiles are `solo-2b`, `solo-9b` and `solo-12b`. Start with no other model resident. The default port is 18768 and can be overridden with `MLX_DEEP_PORT`. Results go under `.mlx-swarm/experiments/`. The launcher checks the suite and binary fingerprints, task coverage, CSV, reported token limits and verification order against the local reports. Recheck with `python3 benchmarks/pilot-24/check_results.py "$RESULTS" --binary "$BINARY"` using the matching release binary. External timeouts can lack a report and are counted separately. A successful runner exit means the experiment completed. Read the scorecard for solve rates.

`make pilot-compare` runs a six-task development comparison on a running local server. It matches time and output limits, disables the planner and auditor, and supplies target paths. Use `--slice 24` with the runner for a complete Pilot-24 run. Every experiment gets its own directory when the destination is already populated. Keep `experiment.json`, `pilot_runs.jsonl`, `measurements.csv`, the scorecard and local logs together. The CSV excludes paths and diagnostics. Multi-arm scorecards list gained and lost solves and changes in false accepts by task against the arm named `single` or, if absent, the first arm. The runner always disables Jev.

Treat Pilot-24 as exposed. For independent evaluation keep a separate trusted suite outside the checkout with the same manifest and per-task layout. Each `tasks/<id>/buggy/` should be a clean source snapshot with visible tests and no solution history. Keep `test_hidden.py`, `test_hidden.cpp` or `test_hidden.rs` beside that directory. Mark each row `holdout: true`. Use issue descriptions without answer hints. Have an independent maintainer verify buggy and reference behavior before freezing.

```sh
python3 benchmarks/pilot-24/run_pilot.py --suite "$SUITE" --freeze "$LOCK"
python3 benchmarks/pilot-24/run_pilot.py --suite "$SUITE" --blind-lock "$LOCK" \
  --out-dir "$RESULTS" --timeout 310 \
  --arm 'single:--strategy single --budget-seconds 300 --budget-tokens 6000 --apply' \
  --arm 'adaptive:--strategy adaptive --budget-seconds 300 --budget-tokens 6000 --apply'
```

The lock covers file contents and manifest. Locked runs withhold target flags and copy hidden tests only after the agent exits. This is evaluation hygiene, not a filesystem access barrier. Keep the lock and results outside the suite. Retire tasks from blind evaluation after inspection or tuning. Do not merge targeted reruns into full-run results.

Keep legacy scheduling until a matched fresh evaluation beats the strongest single-worker baseline on verified solves or efficiency without increasing false accepts or unpinned applications. Check per-language results, timeouts, tail latency, token use, swap growth and repeated trials before deciding.

### Interpreting caller evidence

For a unique outer Python module with one top-level function, the generator supplies one equality assertion. For a recognized unary Rust function taking an `Option` and returning `bool`, the harness asks for the expected result on `None`. That narrow check is useful only when the task specifies missing-input behavior. The fixed Boolean query never retries because inverting the answer would manufacture a failure. For other signatures the generator writes a standalone program. The import and signature heuristics can miss aliases, nested modules and multiline definitions. A passing replay verifies consistency with the check. It cannot establish that the generated expectation is correct.

## Single-stage verification experiments

Use `--audit-policy` (JSON `audit_policy`) or the legacy auditor switch. Choose only one in each configuration layer.

| Policy | Winner review | Effect |
|---|---|---|
| `off` | None | Same as `--no-auditor`. The independent judge still applies. |
| `observe` | One | Logs findings, disables audit enforcement and skips lesson capture. A veto can still be applied with `--apply`. Use only for evaluation in disposable repositories. |
| `gate` | One | Vetoes and unavailable reviews block application. No post-review repair. |
| `repair` | Existing default | A veto or judge rejection can trigger one repair followed by fresh verification and review. |

Observation consumes time and tokens from the same budget. The report records the initial review in `winner_audit` and the enforced result in `audit`. Observation reports the latter as `disabled`. Deep runs use the existing cumulative review and reject observation mode.

Use `--caller-check-mode` (JSON `caller_check_mode`) with `off` (default), `required` (same as `--caller-check`) or `advisory`. Advisory permits editing after an inconclusive base assertion, records `caller_inconclusive` and emits a warning. Once an attributable failure exists, its green replay is mandatory in both modes. Generation errors, malformed answers, infrastructure errors and budget exhaustion remain blocking. A generated expected value may still be wrong.

## Manual wall-power run

With the wall charger connected, both models cached and no other server resident, run `scripts/pilot_wall_power.sh --wall-power`. No background job is installed. A battery bank can also report AC. The script checks external power between jobs and cannot detect the charger type or interrupt a job on unplug.

Select a phase by appending its name to the command. The default runs all four sequentially.

1. `checks` runs offline Rust tests, strict Clippy and Python runner tests.
2. `baseline` runs full single/adaptive comparisons on 12B and 9B, then repeats in reverse strategy and model order.
3. `screen` runs the seven arms on five exposed disagreement or shared-failure cases, then compares observation with both baselines across Pilot-24.
4. `matrix` runs six 9B arms on all tasks, covering both baselines, both one-review gates, adaptive repair and adaptive gate with advisory caller generation.

Keep each experiment separate. A successful process exit confirms receipt checks, not a quality win. Compare vetoes on correct and incorrect applied patches in observation mode. Check unavailable reviews, timeouts, false accepts, regressions, cost and swap before considering any default change. The five-task screen is diagnostic only.

Use `scripts/pilot_wall_power.sh --dry-run` to print the planned model profiles, tasks and arm flags without running checks, starting servers or building binaries. The full plan covers 443 task executions in seven experiments.

The runner saves the selected pinned patch beside its local log before running external tests, including rejected proposals when a patch was emitted. Treat these files as sensitive, untrusted source. A saved patch does not imply approval. The default output directory is Git-ignored. The checker verifies archived patch digests against the run records.
