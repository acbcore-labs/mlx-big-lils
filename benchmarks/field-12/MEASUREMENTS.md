# Field-12 measurements

December 29, 2026 · M1 Pro · 16 GB unified memory · cached 4-bit Qwen3.5 9B · revision `a89d744`.

**Keep human review and independent tests in the loop.** The agent found
the target in every trial, but eight of the eleven patches it accepted
failed hidden tests. Single verified two tasks and adaptive verified one.
Only adaptive's `vote` also passed its supplemental edge cases. Neither
strategy fixed the historical issue.

## Matched comparison

[Task metrics](measurements.csv) · [Protocol](README.md) · [Historical trial](#historical-replay)

Experiment `7f6e0e90` used suite `c7bf4663`. Single ran first, then adaptive.
Both used the planner without file hints, a 90-second scheduling budget,
a 100-second outer timeout, 2,048 completion tokens and at most two attempts
per worker. Auditing, tier switching and Jev were off.

**The server restarted after trial 21.** The original 12 single and nine
adaptive rows are byte-identical to the saved prefix. The last three
adaptive cases ran on a fresh server with the same model settings, binary,
runner and suite. The interrupted code-block task restarted from scratch.
Swap was 6.66 GiB at launch and 5.56 GiB on restart. Durations include
failed trials and exclude downtime, the abandoned request and subsequent
independent checks. Treat timing as indicative.

| Strategy | Trials | Visible | Verified | False accepts | Time limit hit | Retries passed visible | Median | Total |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| single | 12/12 | 5 | 2 | 3 | 2 | 0/7 | 52.6 s | 11.6 min |
| adaptive | 12/12 | 6 | 1 | 5 | 5 | 1/8 | 82.0 s | 13.5 min |

On the nine tasks paired before the interruption, each strategy verified
one solve and accepted three incorrect patches. Across all 12, adaptive
gained `vote` and lost `verify` and `policy_metrics` relative to single.
The strategies achieved 0.17 and 0.07 verified solves per minute respectively
for single and adaptive, including failed trials.

| Task | Single | Adaptive |
|---|---|---|
| `counterfield_vote` | visible fail, repeated edit | solved |
| `counterfield_expand` | visible fail, then budget | truncated, visible fail, then budget |
| `counterfield_expected` | false accept | scope violation and hidden fail |
| `counterfield_verify` | solved | false accept |
| `sopher_fields` | visible fail, then budget | repeated edit, then budget |
| `sopher_parse_question` | false accept | visible fail, then budget |
| `sopher_state` | visible fail, repeated edit | false accept |
| `sopher_parse_event` | false accept | visible fail, then budget |
| `mlx_strip_thinking` | tag literals removed | tag literals removed, then budget |
| `mlx_extract_code_block` | tag literals removed | tag literals removed |
| `mlx_policy_metrics` | solved | false accept |
| `mlx_context_metrics` | visible fail | false accept after retry |

All 24 rows passed the receipt checker and `audit.py`. Reapplying all 11
patches in clean directories reproduced every visible and hidden outcome.
The scope violation counts as one of the eight false accepts.

## Where trials failed

**File selection.** The planner included the target in all 24 trials and
chose only the target in 20. Both arms selected all five files for
`expected` and two for `verify`. On `expected`, adaptive's patch added blank
lines to the four other files, including the visible test. That counts as a
scope violation, and the implementation also failed the hidden test.

**Planning.** Planning took a median of 11.4 seconds. Several plans
misstated the contract. The worker prompt labels these statements mandatory.
Single's `vote` plan invented the key `sorted_unique_supporting_seqs`.
Adaptive's `vote` plan named `supporting_seqs` and solved the task on its
first attempt. Both `verify` plans said to raise `SyntaxError`, which
adaptive's patch did. Adaptive's `parse_question` plan said to return `None`
when no time phrase is present, although the contract says zero.

**Implementation.** Both arms read `raw` as a string in `fields`, although
the visible example passes a dictionary. Single's `state` read the wrong
event positions. Single's first `context_metrics` attempt returned the
unchanged stub, and its retry dropped the schema check.

**False accepts.** Eight of the eleven applications failed independent scoring.
Both `expected` patches looked for the plan and review inputs under
`formula`, which also broke the hidden test of `verify` in the same module.
Single's `parse_question` ignored the supplied time value. Single's
`parse_event` mishandled color and withdraw events. Adaptive's `state` used the
value as a key and raised `KeyError` on a withdrawal. Its `policy_metrics`
stopped at the first settings record and skipped subsequent events.
Its `context_metrics` treated a list of sections as a dictionary.

**Retries.** Only one of 15 retries passed the visible test, and that
`context_metrics` patch failed the hidden check. Three retries repeated an
identical failed edit. Seven trials reached the 90-second limit after an
earlier failed attempt. The runner records most of these as generation
errors. No trial reached the external timeout.

**Adaptive limits.** Adaptive caps the first whole-file response by file
size. That cap truncated the first attempt on `expand`, `strip_thinking`
and `context_metrics`. Adaptive started a second worker four times.
Three ran out of time. On `extract_code_block`, both workers produced
edits that failed the visible test.

**Resources.** Sampled host memory peaked at 14,546 MiB, including other
applications. Six trials lack complete usage data, so token totals are
unknown. Charged tokens, which include reservations, were 12,461 for single
and 15,926 for adaptive. Single made 31 inference calls and adaptive made 36.

## Supplemental probes

Two of the eleven applications passed the supplemental probe. Only adaptive's
`vote` passed both the scored tests and its probe. Single's two solves
failed theirs. The single-worker `verify` raised on a lone surrogate character, and
`policy_metrics` fell through to a later `settings` event when the first
lacked `audit_policy`. Single's `parse_event` passed its probe while failing
the hidden test. The probes were written after this run began and do not
change any score.

## Limits of the benchmark and toolchain

**Reasoning tags in source.** The two parsing tasks in `bench_suite.py`
exercise a toolchain failure. The logged response already lacked a literal
`<think>` pair before client parsing. Independently, the Rust client's
[reasoning splitter](../../mlx-swarm/src/thinking.rs) removed all three
literal pairs inside an otherwise correct Python file. In the model-free
`--roundtrip` control, 10 of 12 reference files survived unchanged. Both
corrupted references failed both test groups. All 12 survived when the
client parsed and spliced only the replacement body. This does not show
that the model would solve those tasks with narrower edits. For example,
the adaptive planner also dropped the requested language from fence priority.

**`policy_metrics` contract.** The prompt says missing fields yield `None`.
The pinned implementation raises `KeyError` when a `winner_audit` event has
no `status`. Neither scored test nor the probe covers that input. The frozen
suite is unchanged.

**Scope of the evidence.** These are single-function reconstructions with
named functions and visible stubs. The tasks share helpers and ran once in a
fixed order without fixed sampling seeds. Swap was high, so timings describe
this run only. These results do not support a default change.

## Excluded earlier runs

- `solo-9b.NmgKGcVs` withheld file paths with planning disabled. All 12
  single trials stopped before inference. One adaptive trial ran.
- `solo-9b.9sYPqpf7` enabled planning and stopped after three single trials.
  It used an earlier, looser test sandbox.

## Historical replay

[Experiment `00b5e3d2`](historical.csv) tested the original paired-scorecard
issue separately. Both strategies selected only the right file. Neither
produced an approved fix under the same 90-second scheduling budget. Single
returned a version of `write_scorecard` that still omitted the requested
gain. Its repair timed out. Adaptive reached the deadline waiting for its
first implementation. Neither changed the checkout, and neither reached
the 100-second outer timeout. The elapsed times were 92.04 s and 90.89 s.

The existing tests passed on `4f21233` and `ce99707`. The new visible
example, the original regression and an additional test all failed on the
parent and passed on the fix. This replay uses the intact parent module
and test file in isolation. It does not measure repository-wide diagnosis.

Both result rows passed Pilot's receipt checker and the separate Field
audit. The launch script was edited during the run and its shell exited
after writing the scorecard. The checks were run directly on the original
outputs. No failed trials were replaced.

## What to test next

1. Keep unrelated code out of generated replacements. Compare exact function
   edits with whole-file edits on files containing literal reasoning tags.
2. Give the worker the visible example and check the planner's assertions
   against the original contract. Measure false accepts on different tasks.
3. Stop repeated edits earlier and measure whether a second worker still has
   enough time to submit a useful candidate. Count time spent on failed calls.
