# mlx-big-lils design and implementation review

19 December 2026 · v0.3.0 · commit `1171308` · Apple M1 Pro, 16 GB

## Recommendation

**Keep the worktree and verification loop. Make the next release prove that one small model can reliably produce a reviewable, tested edit.** I would use the current version for supervised patch proposals on trusted repositories, with an explicit test command. I would leave automatic application and multi-milestone runs off for daily work.

Two findings drive that recommendation. The cached Qwen 2B often failed before a compiler could help it. Separately, the orchestrator sometimes declared success when a check failed or never ran. Increasing the worker count can multiply both problems.

The most valuable idea here is to let Rust handle everything it can determine exactly. Rust can select an editable region, retain the original text, build a diff, enforce scope and run tests. The model can spend its limited output budget writing the replacement. On this machine, I would optimize for **independently verified fixes per minute** and track incorrect approvals separately.

## What happened with a real model

I used the cached `mlx-community/Qwen3.5-2B-MLX-4bit` through the installed MLX server on localhost. The environment had MLX 0.33.0 and mlx-lm 0.32.2. All runs used disposable Git repositories, offline judging and no model downloads. I made no calls to Jev.

### Two distinct failures

1. **The model ran out of tokens before answering.** On a Python off-by-one fix, I kept the default token budgets and limited each worker to one attempt. Neither the one-worker nor the three-worker run returned usable content. In an instrumented repeat, the planner used all 512 tokens and the worker used all 1,536. Both returned `finish_reason=length`, a reasoning field and no final content. [The client](mlx-swarm/src/mlx.rs#L94) reports a missing content field before reading usage.
2. **The model struggled with the edit format.** With `chat_template_kwargs.enable_thinking=false`, the planner produced usable plans on the Python task. Workers often produced Markdown fences inside incomplete patch blocks. Adding a worked example still yielded zero valid patches in three attempts on that task.

### A small comparison of edit formats

I tried three deliberately small tasks with one explicit file each. Python needed an inclusive upper bound in `sum_to_n`. Rust needed `capacity.saturating_sub(used)`. C++ needed a leaf check to require both children to be null. In all three cases the task gave a strong hint about the intended fix.

Each row below uses the first three-worker run for each task with thinking disabled, one attempt per worker and temperatures 0.15, 0.45 and 0.75. The last two rows used a temporary localhost adapter to change the implementer instructions and translate its answer into the existing patch format. Neither adapter is part of the project.

| Requested output | Workers reaching the check | Python matches | Rust matches | C++ matches | Tasks with a match |
| --- | ---: | ---: | ---: | ---: | ---: |
| Current SEARCH/REPLACE blocks | 1/9 | 0/3 | 0/3 | 0/3 | 0/3 |
| JSON with line number and replacement | 5/9 | 2/3 | 0/3 | 0/3 | 1/3 |
| Entire tiny file in one code block | 9/9 | 1/3 | 0/3 | 2/3 | 2/3 |

The checks compared Python syntax trees and whitespace-split Rust and C++ source against fixed references outside the worker checkout. They can reject equivalent solutions. They did not compile or run the generated programs. These were unseeded, exploratory runs on three tiny files, with fresh plans and no repair turns. The counts measure format handling and reference agreement. They cannot establish general coding accuracy or a speedup from parallelism.

**The useful signal is how often an edit reached verification.** Every whole-file candidate got that far, but only three matched. All three Rust candidates missed the reference even with a usable format. And the lowest-temperature worker already found both successful whole-file fixes. That makes a single conservative worker a good baseline to beat.

My next experiment would ask for a complete **function** in a single code block. Give it a fixed region from the base revision and a few relevant declarations. Let Rust splice it into the original, reject unchanged or out-of-scope edits and show the resulting diff. Keep whole-file replacement for tiny fixtures. Keep the existing patch format as a comparison for larger edits.

## Fix these before trusting automatic application

I reproduced the following behaviors with deterministic localhost responses and temporary repositories. These checks isolate orchestration behavior from model quality.

| Priority | Reproduced behavior | Change and regression test |
| --- | --- | --- |
| 1 | A malformed auditor response still allowed `--apply` to change the file. Both [single-stage](mlx-swarm/src/swarm.rs#L791) and [deep](mlx-swarm/src/swarm.rs#L217) paths allow absent approval. | Distinguish disabled, approved, vetoed and unavailable. When review is enabled, only explicit approval may apply. Test malformed output, timeout and veto in both paths. Save a clearly marked review patch on failure. |
| 2 | A JavaScript fixture with no detected test command ran `true`. A C++ fixture with a failing test target passed because [the fallback build](mlx-swarm/src/oracle.rs#L31) succeeded. | Record unchecked, syntax-only, build and test outcomes separately. Preserve a failed test result. Require a real, successful check for automatic application. Use an explicit repo command when detection is ambiguous. |
| 3 | A test-created `build.log` entered the winning patch. In a target repo without an ignore rule, `--deep` included SQLite files, locks, telemetry and a nested patch. The parent database had no run summary. | Capture the candidate diff from declared edits before running tests. Replace [broad worker staging](mlx-swarm/src/worktree.rs#L89) and [milestone staging](mlx-swarm/src/swarm.rs#L931) with explicit paths. Keep runtime state outside staging, persist a parent run, then replay and test the cumulative patch on a fresh checkout. |
| 4 | A two-operation TDD patch failed its second search. The first test file survived and appeared in the winner. [Early returns](mlx-swarm/src/patch.rs#L197) bypass rollback and [the worker](mlx-swarm/src/swarm.rs#L541) ignores the error. | Validate the whole edit set in memory first. Reject ambiguous exact matches and attempts to create an existing file. Require a failed batch to leave all files unchanged. Check that a new regression test fails on the original for the intended reason and passes after the fix. |
| 5 | A command writing 1 MiB to stdout timed out after five seconds. [The runner](mlx-swarm/src/oracle.rs#L61) waits for exit before draining both pipes. | Drain stdout and stderr concurrently into bounded buffers. Test large output on both streams and enforce the deadline on the process group. |
| 6 | An explicit veto correctly prevented application, yet [`stats`](mlx-swarm/src/blackboard.rs#L245) counted the run as 100% solved. A run with no winner also exited successfully. | Report selected, verified, approved and applied independently. Give automation a distinct unsuccessful outcome. Exclude vetoed and unverified candidates from [durable lessons](mlx-swarm/src/swarm.rs#L840). |

## How I would shape the architecture

### Keep the parts that make experiments cheap

The detached worktrees, automatic cleanup, explicit oracle command, patch export and [decision interface](mlx-swarm/src/decision.rs#L65) form a useful core. The [C++ integration tests](mlx-swarm/tests/integration_tests.rs) exercise real Git operations, compilation, repair, selection and application. Keep those tests as a fast way to verify the machinery independently of sampling.

The offline Rust build is valuable on a metered connection. I would keep it working and avoid making the crate count a goal in itself. The custom JSON, HTTP and native curl bindings need maintenance. Revisit those costs after the verification and model issues are measured.

### Give both execution modes one approval path

I would extract a shared finalization step from [the orchestrator](mlx-swarm/src/swarm.rs). Give it the pinned base commit, exact diff, changed paths, verification evidence and audit outcome. Let it decide what may be exported, applied, counted as solved or saved as a lesson. The CLI, daemon and statistics should all read that same decision.

Rust can enforce the key invariant in the types. A worker produces a proposed patch. A successful check against that patch produces a `VerifiedPatch`. The judge can only select among verified patches. The finalizer can issue an `ApprovedPatch` after checking the review policy, and automatic application accepts only that type. Any subsequent edit requires fresh verification. Keep manual patch inspection available for rejected proposals.

### Spend model calls where they help

1. **Start with one low-temperature worker for a well-localized task.** Skip planning when the user has already identified the edit site. Reserve decomposition for work with independently testable milestones. The current [quorum check](mlx-swarm/src/swarm.rs#L527) can save later attempts, but the first generation may already be running on every worker.
2. **Give each failure a different next step.** For a token-limit stop, record usage and retry with a model-specific thinking setting. For invalid output, simplify the response format. For a compiler failure, include the previous diff and exact diagnostic together. The [current reset](mlx-swarm/src/swarm.rs#L537) restores the original code, so the next prompt can describe an error in code the worker can no longer see.
3. **Budget the whole prompt.** The repository map has a limit, but [the prompt builder](mlx-swarm/src/mlx.rs#L379) appends entire target files. Prioritize the editable function, relevant types, one caller and the failing test. Measure how often the needed symbol is present before adding another reranking model.
4. **Escalate deliberately.** Try a second strategy or the larger cached model when the first attempt fails for a reason it can address. Deduplicate equal diffs before repeating expensive tests. Compare parallel workers with sequential retries at equal total token and time budgets.
5. **Keep the judge advisory.** Validate any returned ID against the exact eligible candidates. [The online judge](mlx-swarm/src/decision.rs#L365) parses an ID that the [coordinator](mlx-swarm/src/swarm.rs#L749) then looks up across all workers. The configured merge threshold is unused, and [the deterministic judge](mlx-swarm/src/decision.rs#L527) assigns 1.0 to any winner. Report the ranking rule until confidence can be calibrated against independent outcomes.

### Make local operation predictable

- **Use one model profile for the launcher and client.** [`serve-today`](scripts/start_servers.sh#L28) starts Gemma on port 8080, while [the Rust default](mlx-swarm/src/config.rs#L61) requests Qwen 2B there. [The client](mlx-swarm/src/mlx.rs#L87) sends that name on every call. Check the effective model at startup and record the requested and served model, quantization and thinking setting for each role. Label unmeasured memory estimates in [the registry](config/models.json) accordingly.
- **Make offline scope clear.** `--offline` disables Jev. It does not constrain arbitrary model URLs, test commands or their package managers. The [daemon client](mlx-swarm/src/main.rs#L421) also omits the offline flag from run requests. On a hotspot, use cached local paths, loopback endpoints, an offline server and explicitly offline test commands. Refuse a missing model locally. Require explicit per-project opt-in before sending tasks, diffs or diagnostics to a remote judge.
- **Treat worktrees as checkout isolation.** Generated code and test commands run with local process permissions. Use trusted repositories, keep evaluation checks outside editable files and limit the environment passed to subprocesses. Resolve planner file names and patch paths against the same allowed project scope. Pin the base commit and check for conflicting local edits before applying.
- **Keep Git identity consistent.** [Milestone commits](mlx-swarm/src/swarm.rs#L936) currently override Git identity. Use the configured Git user or avoid creating temporary commits. Keep worker identifiers in telemetry.

## How to decide whether the swarm earns its cost

The [checked-in benchmark](mlx-2b-bench/results/bench.jsonl) contains four throughput samples. The [coding suite](scripts/bench_suite.py#L91) compiles and runs standalone programs whose assertions come from the same model. Neither measures whether a selected repository patch fixes a bug under independent tests.

I would build a small offline evaluation next.

1. **Freeze 24 tasks** as a pilot, split between localized fixes, boundary cases and changes involving callers. Use small Rust, C++ and Python repositories with pinned dependencies. For each, record a base commit, visible reproduction, held-out regression tests and allowed edit scope. Confirm the original fails and a reference fix passes. Keep some tasks untouched while tuning prompts.
2. **Compare one change at a time.** Start with one worker and the existing protocol. Compare bounded replacement, then repair with the prior diff, then three workers. Add planning, audit, shared notes and routing individually. Keep model revisions, starting state, task order policy and budgets fixed. Separate cold starts from warm runs.
3. **Measure where attempts disappear.** Record final content returned, edit parsed, edit applied, visible checks passed, hidden checks passed and winning patch accepted. Include failures and timeouts in denominators. Track distinct diffs, total tokens, median and p95 elapsed time, peak memory and swap change. Report both whether any worker solved the task and whether the judge chose a correct solution.
4. **Use the results to choose defaults.** If a correct candidate exists but the winner fails, improve selection. If all workers repeat a format error, improve the interface. If parallelism adds no verified fixes at equal cost, leave it opt-in. Revisit larger models after WiFi is available and a baseline exists.

I would first fix approval, oracle results and patch isolation, with regression tests for the table above. Then ship a bounded edit experiment behind a flag and collect the pilot results. Expand the swarm only where the measurements show an advantage.

### Review scope

All 13 Rust unit tests and both integration tests passed, including the live localhost mock-server path. Strict Clippy passed with `--all-targets --offline -- -D warnings`. The additional checks above ran in temporary fixtures and have not been added to the test suite. The review did not evaluate live cloud decisions, larger uncached models, sustained memory pressure or long-running production workloads.
