# Field-12 engineering screen

[Results and limitations](MEASUREMENTS.md) · [Task definitions](cases.py) · [Pinned sources](prepare.py)

Field-12 tests whether the local coding agent can implement a named Python
function from a written contract in a small source excerpt. Each task replaces
one real function body with a stub. The tests and prompts were written for
this screen. A [separate historical replay](#historical-replay) tests a bug
in an intact module from before its fix.

| Source revision | Assignments |
| --- | --- |
| Counterfield `6add19f` | Evidence aggregation, dependency expansion, Python source rendering, AST verification |
| Sopher `491b058` | Output validation, time parsing, event replay, event parsing |
| mlx-big-lils `a89d744` | Thinking tag removal, fenced code extraction, policy telemetry, context metrics |

## Offline preparation

From the project root run `make field-prepare`. The builder reads pinned Git
blobs from this clone, `~/Projects/Counterfield` and `~/Projects/sopher`.
Local edits and project dependencies are unnecessary. For other clone
locations use `python3 benchmarks/field-12/prepare.py --counterfield PATH --sopher PATH`.
Keep `local/` private. The builder copies only the listed definitions, checks
the expected SHA-256 fingerprint and refuses to replace different files.

For each task, visible and hidden tests must reject the stub and pass the
reference. A deliberately incorrect implementation must pass the visible
test and fail a hidden assertion. Those six checks per task give 72 controls.
A supplemental probe also runs against each reference in a separate directory.
The probes were added during the first comparison. They never affect the
suite fingerprint, agent feedback or original scores.

Run `python3 -m unittest discover -s benchmarks/field-12` to exercise the
tools without MLX or access to Counterfield or Sopher.

For a model-free parser check, run `make build` and then
`python3 benchmarks/field-12/prepare.py --roundtrip`. This passes each
reference through the release client's reasoning-tag splitter and fenced
code parser. It reports byte equality for a complete file (`whole`) and
for the exact replacement body spliced into the original stub (`body`).
This isolates client behavior. It bypasses the model, server and automatic
region selection.

## Historical replay

`python3 benchmarks/field-12/replay.py` checks the regression without a model.
The parent `4f21233` reports equal solve totals even when two strategies solved
different tasks. The existing failure and scorecard tests pass on both
revisions. A new visible example, the original regression from `ce99707` and
an additional test for missing observations and a nonstandard baseline must
each fail on the parent and pass on the fix.

For the model trial the checkout contains the intact parent versions of
`run_pilot.py` and `test_run_pilot.py`, plus the visible reproduction. It has
fresh Git history. Neither the fix nor the two hidden checks appear in the
checkout during generation. We score only the paired scorecard behavior,
excluding the unrelated CSV export added in the same commit. The trial
requires this clone's history and can run independently of the other projects.

## Manual comparison on macOS

Use **actual wall power**. A battery bank can report AC. These commands
start one private, cache-only Qwen3.5 9B server on loopback, build the
offline release binary, run both strategies and stop the server on exit.
Run one command at a time. The power check runs at startup only.

```sh
make field-compare WALL_POWER=yes   # 12 reconstructions per strategy
make field-replay WALL_POWER=yes    # one historical issue per strategy
```

Use `scripts/pilot_e2e.sh solo-9b field --dry-run` or replace `field` with
`field-replay` to inspect the flags without loading a model. The runner uses
the existing MLX environment at `mlx-2b-bench/.venv` and defaults to port
18768. Override with `MLX_DEEP_PORT` if needed.

If the server or session stops early, first check that the original run
has stopped. To finish the missing trials, set `FIELD_RESUME` to the
interrupted experiment directory printed by the launcher, for example

```sh
make field-compare WALL_POWER=yes FIELD_RESUME=.mlx-swarm/experiments/solo-9b.XXXXXXXX
```

This creates a separate directory, preserves the original experiment ID,
and copies completed rows and logs. It requires the original binary,
runner, inputs, arm order and server settings. Only a contiguous prefix of
completed trials is accepted. An interrupted task with no saved row starts
again. The scorecard marks server restarts, and the audit checks the
preserved bytes against the recorded prefix hash. A restart resets the
model cache and can change timings. Leave `FIELD_RESUME` unset for a fresh run.

Single runs before adaptive. Both use the planner with no file hints, up
to two attempts per worker, 90 seconds and 2,048 completion tokens shared
across the task. The outer timeout is 100 seconds. Adaptive may use a second
worker. Automatic tier switching, auditing and Jev are disabled.

Every task has a disposable repository. Python tests run under macOS
`sandbox-exec` with a cleared environment and restrictions on writes, network
access, forking and reads of user and temporary files outside the checkout.
This profile covers the test processes only. Use a disposable host without
credentials or private mounts for untrusted workloads. Logs, patches and
excerpts under `.mlx-swarm/experiments/` may contain private source.

## Reviewing results

The script prints the experiment directory and runs Pilot's receipt checker.
Require a successful exit before interpreting `results/SCORECARD.md`.
For a second check, pass that directory to the audit command, for example

```sh
python3 benchmarks/field-12/audit.py .mlx-swarm/experiments/solo-9b.XXXXXXXX \
  --csv benchmarks/field-12/local/review.csv
```

The audit needs the measured binary (override with `--binary PATH`) and
the original prepared suite or historical Git objects. It verifies the arms,
inputs, reports, patches and result rows, then reapplies submitted patches
in new temporary directories. It checks that visible and hidden outcomes
repeat. For Field-12 it also runs the supplemental probe and any other Field
tests targeting functions in the edited module. The optional CSV contains
metrics only and must be a new file.

A verified solve requires a successful, in-scope application and both test
groups passing. A false accept means the agent applied an edit that failed
independent scoring. A wall-clock budget failure inside the agent can appear
as a generation error without an external timeout. `charged_tokens` includes
reservations for calls that lack usage data. Treat actual token totals as
unknown when `completion_complete` is false.

Function names, stubs and visible imports give strong location clues. A hit
means the selected set included the target, even if it also included every
other file. Tasks share helpers, run in fixed order and are exposed. Keep
these results separate from blind qualification and use fresh issues and
opposite arm orders before considering a default change.

## Phase 2 controls

The original suite remains pinned to `c7bf4663`. The separate
`local/field-12-v2` suite (`e64ed00e`) changes only the `policy_metrics`
contract and its independent tests. It specifies the pinned implementation's
`KeyError` when the first winner event lacks a status and checks the behavior
of a first settings event without an audit policy. Keep v1 and v2 scores
separate. Historical replay and the original live runner still use v1.

The release controls below use local Git blobs and a loopback reference
server. They never start MLX. Each positive case checks location, prompt
context, function splicing, application, visible and hidden outcomes and the
run receipt. A negative example tests abstention. Reports are temporary.

```sh
make build
python3 -B benchmarks/field-12/prepare.py --roundtrip
python3 -B benchmarks/field-12/prepare.py --v2 --roundtrip
python3 -B benchmarks/field-12/control.py
python3 -B benchmarks/field-12/control.py --v2
```

See [Phase 2 offline evaluation](../../docs/PHASE2.md) for replay instructions,
saved metrics and why the experimental gate remains off.
