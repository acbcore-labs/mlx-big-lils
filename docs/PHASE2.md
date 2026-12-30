# Phase 2 offline evaluation

## Decision

**Keep the mutation gate experimental and disabled by default.** On the 58
previously applied patches, it reduced the fraction of approvals that were
wrong from 22.4% to 15.0%. It also withheld 24.4% of the verified solutions.
The E1 criteria required at least a 50% relative reduction in that fraction
(to 11.2% or less) and at most 15% verified loss. The 20% loss stop rule
also fired. Live spending and promotion remain on hold.

| Development replay | Verified retained | Wrong approvals | Wrong / approved | Verified withheld |
|---|---:|---:|---:|---:|
| Original applications | 45/45 | 13 | 13/58 | 0/45 |
| Phase 1 pins | 45/45 | 12 | 12/57 | 0/45 |
| Initial mutation checks, 50% | 24/45 | 5 | 5/29 | 21/45 |
| Expanded checks, 50% | 34/45 | 6 | 6/40 | 11/45 |
| ↳ Field-12 only | 1/3 | 2 | 2/3 | 2/3 |
| ↳ Pilot-24 only | 33/42 | 4 | 4/37 | 9/42 |

The trials are exposed, with repeated tasks across arms. Both replays use
the same recorded winners, without reranking or model calls. Changes to the
sampler followed inspection of the initial results. These figures describe
that archive only. The original historical bug had no accepted edit to score.

The expanded checks add conditional and mapping mutations and discriminate
process signals. At 50%, four verified patches had fewer than three usable
variants, three ran out of time and four had too many surviving variants.
Even a 1% floor can retain at most 38/45. At least 39 are needed. No integer
floor from 1 to 100 qualifies with the observed sample and timeouts held fixed.
A strong score can still miss an entire requirement. For example, all three
usable mutations of the incorrect adaptive `rs_07` edit failed visible tests.

## Behavior

Set `--mutation-floor-pct 50` or JSON `mutation_floor_pct` (1 through 100)
to experiment. Omit both to disable. The finalizer checks only a selected,
replayed patch after the mechanical and review checks. In deep mode it uses
the cumulative patch once. Each static check and each mutant starts from a
fresh worktree at the pinned base. No hidden checks are used in selection.

* An **approved** patch can be applied automatically when requested.
* An **abstained** patch is saved with the suffix `.abstained.patch` for
  manual review. It is unsolved, exits nonzero and cannot trigger automatic
  application or lesson capture.
* A **rejected** patch failed an earlier requirement or a static check.
  It cannot be rescued by mutation evidence.

Python checks syntax with warnings for syntax mistakes promoted to errors.
Rust uses offline Cargo check or a standalone test crate rooted at `lib.rs`.
C++ uses a standalone C++20 syntax check. Projects with custom flags, includes
or build layouts may need their own checks. Use trusted disposable repositories.
Worktrees isolate file changes and do not contain arbitrary build scripts.

The deterministic, line-oriented sampler selects up to eight variants of
added source lines. It cannot parse every language construct, distinguish
equivalent mutations, or isolate all tests embedded in production files.
The command budget for static and mutation checks is ten seconds in total,
also subject to the run and oracle limits. Missing tests or tools, unsupported
files and timeouts cannot qualify. Only recognizable assertion failures count
as kills. Compiler failures and unrelated errors are inconclusive. The ratio
is killed / (killed + survived), inclusive at the configured floor, with at
least three conclusive results. Receipts include counts, reason and diff ID.
A kill measures visible test sensitivity to that specific change.

## Reproduction

The two CSVs contain only development metrics. Check the threshold sweep
without access to the private repositories or any models.

```sh
python3 -B benchmarks/field-12/gate_replay.py --score benchmarks/field-12/gate-initial.csv
python3 -B benchmarks/field-12/gate_replay.py --score benchmarks/field-12/gate-expanded.csv
```

For the expanded replay, build the release library and prepare Field-12 as
described in [the fixture guide](../benchmarks/field-12/README.md). Use the
original macOS archives, including the preserved Field binary. The replay
pins both experiment manifests and result streams, verifies input and binary
hashes, reconstructs Pilot diffs using the recorded Git blob prefixes and
checks every base tree. It repeats the original scoring independently in
temporary directories. Timeouts and usable counts can vary across machines.

```sh
make build
python3 -B benchmarks/field-12/gate_replay.py "$FIELD_ARCHIVE" "$PILOT_ARCHIVE" \
  --pilot-binary "$PILOT_BINARY" --csv benchmarks/field-12/local/new-replay.csv
```

## Opt-in editing and retry controls

These switches are independent. Existing runs keep their selected edit mode,
recovery policy and review settings unless explicitly changed.

| CLI | JSON | Effect |
|---|---|---|
| `--edit-mode function` | `"edit_mode": "function"` | Replace one complete function per selected file |
| `--recovery-policy clean` | `"recovery_policy": "clean"` | Restart from the original snapshot and omit failed behavioral drafts |
| `--mutation-floor-pct 50` | `"mutation_floor_pct": 50` | Run the experimental static and mutation checks |
| `--spec-probe` | `"spec_probe": true` | Check the selected Python implementation against independent examples |

### Function edits

The task's first matching function name selects the target. Without a match,
the file must contain a single function. Overloads with the selected name are
ambiguous. Use explicit paths and name the intended function first. The
worker receives a bounded region with 16 surrounding lines on each side.
The splicer checks the signature and compares every byte outside the edited
function, including surrounding newlines. Each file gets a separate request
against the same base. Selection supports one to four files and validates
every replacement before writing any. The ordinary oracle tests the combined
change. Post-audit repair is limited to one site.

This mode uses the embedded helper with isolated Python 3.10+ and no package
installs. Python uses AST spans and compilation. Native Rust and C/C++ use
balanced delimiters with comment and string masking. The native scanner
handles ordinary definitions and nested blocks, with limited macro, generic
and preprocessor support. Native correctness still depends on the project's
compiler and tests. Ambiguous or unsupported spans fail without silently
expanding the edit. For signature changes or multiple sites in the same
file, select another edit mode explicitly.

### Clean recovery

A worker has at most three attempts including the initial one. Peer notes
and the prior diff are omitted on behavioral retries. One targeted compiler
retry may reuse a diff of at most 30 lines, including Git headers. Runtime
diagnostics retain available assertion values and frames. The normal
duplicate-diff check, bounded recovery and run-wide budgets remain in force.

A failed Python assertion in the supported standalone `test_visible.py`
commands can trigger a diagnostic replay on a fresh worktree. It records
up to three calls from edited Python modules. Small integers, booleans and
null values are preserved. Strings and containers are summarized by length.
The trace is optional evidence for a retry and cannot satisfy verification.
Other commands rely on diagnostics from the existing test runner. No native
debugger is attached. Use these options on disposable, trusted projects.

### Independent examples

After a clean visible replay and any required mutation check, the deep client
gets the original assignment and the base function signature. The independent
request excludes implementation bodies, planner notes, candidate patches,
tests and diagnostics. It allows up to 448 completion tokens within the
shared budget. A fixed Python harness consumes two to four distinct JSON
input/output examples. Invalid JSON, duplicate inputs, unsupported signatures,
generation failures, timeouts and wrong answers produce an abstention.
The generated text is parsed as data. The runner imports and executes the
candidate on an isolated checkout. On macOS the runner also applies the
Field-12 filesystem, process and network restrictions.

This first probe supports one changed Python file and a synchronous top-level
function with JSON-compatible arguments and outputs. Tuples are compared
as arrays. Dictionary keys must be strings. Examples may expect a designated
exception. When another distinct visible-passing, pin-checked candidate for
the same path and base already exists, the harness checks it against the
same examples. A difference in pass status forces review. No additional
implementation is generated and no probe result enters iterative repair.
The examples can be wrong. Agreement does not establish correctness.

## Offline controls and remaining work

On December 29, 2026 the final release replay reproduced the expanded CSV
byte for byte across all 58 applications. The offline release build, strict
Clippy, Rust formatting and 132 tests passed (53 Rust unit, 45 integration,
22 Pilot and 12 Field). The separate offline MLX text transport test passed
without loading a model.

Both the original Field-12 suite and the [separate v2 contract](../benchmarks/field-12/README.md#phase-2-controls)
preserved all 12 exact references in whole-file, body and function modes.
With a loopback server returning the pinned functions, the release CLI
passed all 12 tasks in each suite without file hints. One deliberately
incorrect example per suite produced an abstention, a saved review patch
and no application. These are pipeline controls with synthetic usage counts.

The threshold sweep rules out a percentage-only fix on the recorded data.
Before a live campaign, evaluate genuinely independent requirements or
trusted behavioral checks for the six incorrect approvals, with a fresh
evaluation partition before promotion. The current replay does not establish
any live reduction in latency, tokens, false approvals or failed retries.
The information ladder, paired ablations, model comparison and blind
qualification remain unrun. Use confirmed wall power and low swap for live
trials. Keep inference manual and preserve the original archived results.

## Follow-up experiment with public examples

The [contract replay](../benchmarks/field-12/gate-contracts.csv) evaluates
a separate policy on the same 58 applications. Keep Phase 1 pins and add
human-written examples to the visible tests for all 12 Field tasks and four
Pilot tasks (py_06, rs_04, rs_05, rs_07). Omit the mutation floor. The
examples cover behaviors such as withdrawing one event while preserving
another, retaining quoted equals signs and handling unavailable audit state.

| Decision path | Verified approved | Wrong approved | Withheld |
|---|---:|---:|---:|
| Existing pins only, no extra examples | 39 | 0 | 0 |
| Additional examples run | 6 | 0 | 12 |
| Failed original pins | 0 | 0 | 1 |

All 45 verified edits survived. None of the 13 incorrect edits would have
been applied. Only three verified edits were from Field. No previously
unsolved task became solved in this replay. We chose examples after seeing
the failures, so this measures regression coverage. It cannot establish the
error rate on new tasks or overturn the mutation experiment's stop decision.
The path check treats whitespace-only input as empty and the audit check
requires missing state to fail closed, consistent with the reference code.

The replay first checks each covered task's reference and then tests the
archived edits on disposable copies. The original outcomes are used for
scoring. No hidden tests are installed in the contract checkouts. Rust
examples are appended to the patched crate root after selection. The
ordinary Field workflow instead stages the examples before generation, so
the worker can use failures for repair. This changes the input fingerprint.

Reproduce on the original development machine from the repository root.
Use a fresh destination for each output.

```sh
python3 -B benchmarks/field-12/gate_replay.py --contracts \
  .mlx-swarm/experiments/solo-9b.Tp0YU6Y7 .mlx-swarm/experiments/solo-9b.mFYNNW4Y \
  --pilot-binary .mlx-swarm/experiments/eada093 --csv .mlx-swarm/phase2/new-contracts.csv
python3 -B benchmarks/field-12/control.py --contracts --v2
python3 -B benchmarks/field-12/restrict.py --contracts --v2 .mlx-swarm/phase2/new-field
```

The loopback control deliberately clears every entry on withdrawal, then
supplies the correct function on the second call. It requires assertion
feedback without the failed draft, checks the applied answer against the
held-back tests and separately verifies abstention on a mismatched vote
example. The server supplies scripted answers. A future generalization test
needs unseen tasks, public examples frozen before generation, paired runs
with and without those examples, and separately held-back scoring.
