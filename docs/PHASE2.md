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
