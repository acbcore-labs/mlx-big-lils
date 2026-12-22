# Recommendations — efficiency, effectiveness and throughput on the solo-9B profile

**Date** 2026-12-20 · **Commit** `d940bea` · **Evidence** experiment `solo-9b.zAJP06Vc` (`policy-smoke`: 7 arms × 5 tasks, 35 runs, 861 s), plus one offline replay I ran of its 32 saved patches. No model was started and nothing was downloaded; the only things written are this file and scripts under the scratch directory (§7).

## 0. Method and labels

I read the scorecard, the 35 run logs and reports, the Counterfield export, and the auditor / parser / gate / repair / pin code at HEAD. Then I closed the one gap your own roadmap names ("a blocked patch has no measured hidden outcome", `docs/VERIFICATION_ROADMAP.md:40`): I applied every saved patch — including the 16 the harness never measured — to a fresh copy of its task and ran the hidden oracle. On the 16 patches the harness did measure, the replay agrees with it 16/16.

| Label | Meaning |
|---|---|
| **[executed]** | Produced by a script in this session. The number or behaviour quoted is its output. |
| **[source]** | Established by reading the cited line. |
| **[assumed]** | My inference. Plausible, not measured. |
| **[unopened]** | Not verified. Collected in §6. |

## 1. The short answer

**On this slice the auditor is the bottleneck, and most of the bottleneck is its output, not its judgement.** With the auditor off, the 9B solves 3 of 5 tasks in 8–11 s for about 460–480 completion tokens per solve. Turn an enforcing audit policy on and the *same worker output* yields 1 solve in 20 task-cells: of 12 patches that pass the hidden tests, 11 were blocked — 6 because the auditor's reply could not be read, 5 by veto — while one false accept was approved and applied. The audit stage took 37% of the experiment's wall time.

Your roadmap poses the decision as: *does reviewing the winning patch prevent enough wrong applications to justify the correct patches it blocks and the additional cost?* (`docs/VERIFICATION_ROADMAP.md:3`). On this evidence the answer is **no**, and the roadmap's own escape clause applies: "If reviews mostly reject correct patches, prioritize independent verification before expanding the search" (`:58`).

What I would do, in order:

1. **Make three false records true** (small, no model needed): give blocked candidates a hidden outcome; make an unreadable audit reply `Unavailable` instead of a verdict; take the enforcing auditor out of the default config.
2. **Stop asking the auditor for prose.** Ask it for counterexamples and let the machine decide. A veto should require a reproduced failure.
3. **Buy false-accept protection with tests, not judgements.** Every false accept in this run is a thin-visible-test failure on a boundary the task statement already names.
4. **Spend the saved audit seconds on decode speed and fewer calls**, which is the only place efficiency headroom exists: 94% of wall time is inference.

## 2. What this run shows

### 2.1 Without the auditor, the 9B is already lean [executed]

| Arm | Verified solves | Applied | False accepts | Seconds (5 tasks) | Solves/min | Tokens/solve |
|---|---:|---:|---:|---:|---:|---:|
| `single` | 3/5 | 4 | 1 | 81.1 | 2.22 | 484 |
| `adaptive` | 3/5 | 5 | 2 | 76.5 | 2.35 | 455 |

- A first-attempt fix costs 122–214 completion tokens and 8–11 s. The whole harness — index, baseline oracle, worktrees, verification, replay, apply — accounts for **55 s of 861 s**. There is nothing worth optimising outside the inference path on tasks this size.
- Decode is **20.2 tok/s median** over 77 calls (p25 18.0, p75 21.8). Each call also carries a fixed cost of about **2.8 s** (least-squares intercept; 26% of inference time), so *fewer calls* matters as much as *fewer tokens*.
- Neither adaptive nor single wins here, which matches the 24-task result in `MEASUREMENTS.md` (21/24 each; single has fewer false accepts and higher solves/min). Single has fewer false accepts on this slice too (1 vs 2): adaptive's first attempt on `rs_04` passed the visible suite and failed hidden, where single's two attempts failed visible.
- `--budget-tokens 2048` and `--budget-seconds 90` never bind (maximum used: 1,208 tokens, 62.7 s). The binding caps are the audit's 512 tokens and two attempts per worker.

### 2.2 With the auditor enforcing, throughput collapses [executed]

Truth is the hidden oracle replayed against each saved patch. `hidden-pass` means "passes the benchmark's hidden tests".

| Enforcing arm | Audited | hidden-pass → approved | → vetoed | → unavailable | hidden-fail → approved | → vetoed | → unavailable |
|---|---:|---:|---:|---:|---:|---:|---:|
| `single_gate` | 4 | 0 | 3 | 0 | 0 | 1 | 0 |
| `adaptive_gate` | 5 | 0 | 1 | 2 | 0 | 1 | 1 |
| `adaptive_repair` | 5 | 0 | 1 | 2 | **1** | 0 | 1 |
| `adaptive_caller` | 4 | 1 | 0 | 2 | 0 | 1 | 0 |
| **Total** | **18** | **1** | **5** | **6** | **1** | **3** | **2** |

- 12 correct patches in, 1 applied. 6 incorrect patches in, 1 applied. **Applied-patch precision fell from 67% (6 of 9, no-auditor arms) to 50% (1 of 2)** while solves/min fell from 2.2–2.4 to 0–0.29.
- Over all 23 audits (the five `observe` audits included): 3 approved, 9 vetoed, **11 unavailable**.
- Cost: 24 audit calls, 7,331 tokens, **316 s**. The median audit call is 10.9 s — longer than the fix it is judging. The ten truncated calls alone took **202 s**.

### 2.3 Five mechanisms, each reproduced in a log

**A. The auditor reasons inside the findings array and runs out of tokens — 9 of 23.** Thinking is forced off for this role (`mlx.rs:835`), the cap is 512 tokens (`config.rs:128`), and the only place left to think is a JSON string. `observe/py_06.log` ends mid-sentence at `finish=length tokens=512/512` with *"Wait, let's trace: s='KEY=…'"* inside `"findings"`. The same truncation hit `py_06`, `cpp_06` and `rs_04` in `observe`, `adaptive_gate` and `adaptive_repair` — nine calls, all `unavailable`, all on patches that had just passed the visible oracle.

**B. One escaped quote kills the verdict — 1 of 23.** `adaptive_repair/py_06.log`: a complete 201-token reply, `"approved": false` intact, but a finding quotes `key=\"hello \\"world\"\"` and the document is no longer JSON. The swarm refused a patch that solves the task.

**C. A truncated reply is recorded as a verdict — 1 of 23.** `parse_first_object` returns the first *balanced* object anywhere in the text (`json.rs:299-343`). In `adaptive_caller/cpp_06.log` the reply is truncated and the first balanced object is the code snippet `` `{}` `` inside a finding. `audit_diff` then defaults every field (`mlx.rs:840-857`) and the summary prints **`VETOED (risk=medium)`** although the model wrote `risk_level: "high"` and never finished. I reproduced this with a Python replica of the two functions (`parse_replica.py`): both the real reply and a copy beginning `"approved": true` parse to `{}`. `audit_diff` never looks at `finish_reason` [source `mlx.rs:835-838`]; `write_patch` does (`mlx.rs:782`). The direction is safe; the record is false, and it contaminates the scorecard and Counterfield (`shadow_veto` instead of `coverage_gap`).

**D. The verdict is decoupled from the findings.** `single_gate/cpp_06.log`: five findings — *"This is the correct fix for the underflow issue"*, *"Wait, re-evaluating the diff… This is safe"*, *"Actually, looking closer… the correct fix"* — and then `"approved": false, "risk_level": "high"`. Conversely all three approvals are the same **32-token** reply `{"approved": true, "risk_level": "low", "findings": []}`, and two of them approve patches that fail the hidden tests (`rs_07` in `observe` and `adaptive_repair`: only `audit.rs` changed, `decide_apply(None)` still returns `true`).

**E. The findings text is unreliable even when the verdict is right.** All five `rs_05` audits (four arms plus the pre-repair audit) returned the same 177-token veto: *"fails to distinguish between absolute paths ('/foo/..') and relative paths ('foo/..'), leading to incorrect rejection of valid relative paths"*. The code handles both correctly. The real defect — `rel.contains("..")` rejects `a/b..c/d.rs` — is never named.

Being fair to the auditor: of the 9 vetoes, **6 coincide with a real defect** and 3 are unfounded (`rs_07` twice, `cpp_06` once). One veto was right where the hidden tests are incomplete: the `single_gate/py_06` candidate uses `s.index('=')`, and I ran it — `'NOEQUALS'` raises `ValueError` where the base returned `None`; `test_hidden.py` has no such case. So a veto is a moderately useful alarm. An approval carries no information at all.

### 2.4 The repair loop turns a wrong finding into a weakened test [executed]

Under `repair`, findings are fed back as facts: *"Produce a corrected edit that fixes every finding above"* (`swarm.rs:2126-2128`). Following the confused `rs_05` finding, the repair changed the visible test from `assert!(safe_path_join("src/../etc/passwd").is_err())` to `.is_ok()` and weakened the check to `rel == ".."` (`adaptive_repair/rs_05.patch`). The re-audit happened to catch it, but no pin would have: the test-preservation pin only compares test *counts* (`finalize.rs:149-156`), and it cannot fire at all when the baseline count is unknown — `tests: null` for 3 of these 5 tasks. This is the shipped default (§2.6).

### 2.5 The false accepts are thin-test failures, not randomness [executed]

| Task | What the 9B wrote | Why it is wrong | What the visible suite checks |
|---|---|---|---|
| `rs_05` | `rel.contains("..")` — **the same first-attempt patch in every arm** | rejects `a/b..c/d.rs`; the task says "`..` traversal **components**" | one `..` path, one clean path |
| `rs_04` | backs up over every byte ≥ 0x80 | `truncate_utf8("🦀rust", 4)` returns `""` instead of `"🦀"` (walks back over the lead byte) | one case, `("aé", 2)` |
| `rs_07` | adds the variant, leaves `lib.rs` alone | `decide_apply(None)` is still `true` | the variant only |

In each row the discriminating case is derivable from the task statement, and one extra assertion would have sent the worker into a repair turn — something it is good at (`single/rs_07`: fail, then pass). I also ran each defect as a single input against base and candidate (`probe-regress.out`): base gives `"🦀"`, `Ok("a/b..c/d.rs")` and `None`; the candidates give `""`, `Err("traversal")` and a `ValueError`. All three are regressions of behaviour the base already had.

The caller stage shows both sides of the same coin. On `rs_07` it produced a correct red test and the arm's winner passes the hidden tests. On `rs_04` it wrote `assert_eq!(truncate_utf8("a\u{80}", 1).len(), 0)`. The right answer is `"a"`: I ran the reference solution on that input and it returns `"a"`, so **the arm made `rs_04` unsolvable**. The worker's second attempt passed the visible suite and was rejected only by that test (`test_regression.rs:7:5`). The model chooses good boundary *inputs* and unreliable *expectations*.

### 2.6 The default configuration is the worst-measured policy [source]

`enable_auditor: true`, `audit_mode: AuditMode::Repair` (`config.rs:134, 138`). A plain `mlx-swarm run --apply` therefore behaves like the `adaptive_repair` arm: 0/5 here, three unreadable audits, one test-flipping repair. The roadmap keeps *scheduling* defaults unchanged pending qualification; the auditor default now has direct live evidence against it.

### 2.7 The Counterfield bridge is blind to the blocks that matter [executed]

Every one of the 17 blocked-or-replaced rows in `crosstab.json` carries `hidden_outcome: "unknown"`, because the harness runs the hidden oracle only on applied patches (`run_pilot.py:212-214`). So `fail_closed_gate_sim` is `0/0` for `single_gate` and `adaptive_gate`, and the measurement the roadmap asks for — *"Separate observation vetoes on correct patches from vetoes on incorrect patches"* (`:40`) — cannot be produced for enforcing arms. The replay labels them: 11 wrong blocks, 5 right (plus 1 replaced).

## 3. Recommendations

### P0 — make the records true (no model, each under a day)

| # | Do | Why (evidence) | Where |
|---|---|---|---|
| R1 | Run the hidden oracle on **every archived proposal**, blocked ones included, and write the outcome into `measurements.csv`. | §2.7; unblocks Counterfield's block rates; needs only `git`, the compilers and the hidden tests already in the suite | `run_pilot.py` after `archive_patch` |
| R2 | Audit reply integrity: (a) `finish_reason == "length"` → `Unavailable`; (b) the parsed object must contain `approved: bool`, else `Unavailable`; (c) return the parser's real error and offset instead of "no valid JSON object found in text". | §2.3 A/B/C; `mlx.rs:835-857`, `json.rs:339-342` | `mlx.rs`, `json.rs` |
| R3 | Default the auditor **off**; `observe` only for calibration; no enforcing policy by default. | §2.2, §2.6; `config.rs:134, 138` | `config.rs` |
| R4 | The post-audit repair may not edit tests: reject a repair whose diff touches a test region (`#[cfg(test)]` module, `test_*`, `*_test.*`). | §2.4; the count pin is vacuous when the baseline count is `None` | `finalize.rs` pins, Stage 5.5 |

R2(c) matters more than it looks: today an operator cannot tell a truncated audit from an escaped quote, so the two need different fixes and look identical in the log.

On R3: if you want the shadow record, `observe` keeps it at a median of 10.9 s and up to 22 s per audited run, with no effect on what is applied. That is a fine thing to opt into and a poor thing to ship as the default.

### P1 — buy safety with checkable evidence

**R5. Auditor v2: counterexamples in, machine verdict out.** The roadmap already asks for this ("Require a counterexample or precise broken contract", `docs/VERIFICATION_ROADMAP.md:50`). Concretely:

- Call 1, free text, bounded (about 80–120 tokens): *list up to three inputs this diff may handle wrongly, one per line as `probe(<call>) => <expected>`; print `NONE` if none.* No JSON, so nothing to escape; a hard cap, so nothing to truncate into. The model's expected value is a claim, not a fact — the next step checks it.
- The machine compiles and runs each probe against **both** the candidate and the base snapshot (the harness already does this for caller tests: phases `regression_red` and `regression_green`).

| Probe result | Class | Effect |
|---|---|---|
| passes on base, fails on candidate | regression of existing behaviour | blocking-eligible |
| fails on both | pre-existing or wrong expectation | advisory |
| passes on both | refuted | dropped, logged |
| will not compile or parse | unavailable (per probe) | advisory |

- Call 2, one token, only for regressions: *does the task require this behaviour change?* This replaces free-form auditing with a yes/no on one concrete triple.

How this run would have scored: the `py_06` `ValueError`, the `rs_05` `a/b..c/d.rs` rejection and the `rs_04` empty result are regressions of base behaviour on one input each [executed, §2.5], so they would be blocking-eligible; the hallucinated `cpp_06` and `rs_07` findings would pass on both sides and drop out [assumed — I reasoned those from the diffs, I did not run them]. The known false-flag is an *intended* behaviour change (`rs_07`: `decide_apply(None)` from `true` to `false`), which is what call 2 is for. Measure it in `observe` before trusting it (§5, E3).

**R6. Boundary probes before trust, not after.** This is R5 with one more thing taken away from the model. It supplies **inputs only**; the **base snapshot** supplies the expectation, and the candidate must agree wherever the task has not asked for a change. The `rs_04` caller test is the argument: its input was good, its expectation was wrong, and the base already knew the right answer. The resulting behaviour-change table (*input → base result → candidate result*) is useful three times over: as repair feedback (a failing case, not a paragraph), as the risk signal that justifies a second independent candidate (the roadmap's P1), and as the review artifact a human actually wants to read.

**R7. A veto should escalate; an approval should not authorise.** Treat `vetoed` as a 67%-reliable alarm (6 of 9, §2.3) that triggers R6, and treat `approved` as no signal (1 of 3). Under that rule neither `gate` nor `repair` is the right shape; a policy of *always run the cheap checks, escalate on any alarm* is.

### P2 — efficiency

**R8. Change the experiment protocol before spending the wall-power budget.** The planned matrix is 144 enforcing executions (`docs/VERIFICATION_ROADMAP.md:32`). The three adaptive enforcing arms reproduced `observe`'s audit failure pattern task for task, and once R1 lands, `observe` plus replay gives the full confusion matrix without blocking anything. So: fix R1–R2, re-screen on these five tasks with `observe` only (about 2 minutes), and run the matrix only for a policy that survives. Keep n ≥ 2 per cell: sampling at T=0.15 gave `rs_07` three different fates across arms.

**R9. Skip work that cannot pay.**
- An attempt whose diff hash equals the previous attempt's should skip the oracle and change something (temperature, strategy). 2 of 46 attempts regenerated a byte-identical patch: 510 tokens, 24 s [executed].
- The caller stage should require a non-test caller in the index before spending a call. Four of these five tasks have none.
- `--workers N` is inert under `--strategy single` (`swarm.rs:963-964`); the arm descriptions suggest otherwise.

**R10. Decode and per-call overhead are the only real efficiency levers.** In order of certainty:
- Record decode tok/s against swap at launch. Swap was 4.85 GB here and 5.7–8.4 GiB in the earlier runs; whether it costs decode speed is unmeasured.
- One 60-second probe of speculative decoding: the installed server accepts `--draft-model` and `--num-draft-tokens` [executed: `--help`], and `Qwen3.5-2B-MLX-4bit` is already cached. It should add roughly 1.3 GB of resident memory [assumed] on a host that peaked at 14.4 GB, so it may lose more to swap than it gains.
- The server also exposes `--kv-bits` and `--prompt-cache-bytes`, both untried.

### P3 — later, with evidence

- **Selection.** Single and adaptive missed different tasks in the 24-task run (union 23). A cheap mechanical preference — fewest unpinned behaviour changes from R6 — is a candidate selector worth measuring; the current min-diff judge cannot see behaviour.
- **Prompt layout at repo scale.** Prefix reuse works within a run (240–573 cached tokens on retries) but prompts here are 250–700 tokens, so it buys little. It will matter when prompts are thousands of tokens; the earlier measurement (3167 of 3180 tokens reused when the static context sits in the system message) still stands.

## 4. Metrics the scorecard should add

| Metric | Definition | Why |
|---|---|---|
| Wrong blocks | blocked candidates with hidden-pass ÷ blocked candidates | the cost the current scorecard cannot see (11 here) |
| Unavailable rate | `unavailable` audits ÷ audits, by cause (truncated / unparsable) | 48% here; two causes, two fixes |
| Audit seconds per verdict | audit-stage seconds ÷ parseable verdicts | 26 s here (316 s ÷ 12) |
| Applied precision | verified solves ÷ applied patches | 67% → 50% under enforcement |
| Per-call overhead | intercept of elapsed-vs-tokens per run | 2.8 s; makes "fewer calls" a measured goal |

## 5. A success sentence and the next three experiments

> *With audit policy P on the 24-task suite at matched budget, applied precision is at least the no-auditor baseline and verified solves per minute are at least 90% of it, with zero unpinned applies and a measured hidden outcome for every blocked candidate.*

| # | Experiment | Cost | Answers |
|---|---|---|---|
| E1 | Port the replay into `run_pilot.py` (R1); re-score `zAJP06Vc`. | none (no model) | do Counterfield's block rates match Table 2.2? |
| E2 | Auditor calibration on the 14 distinct (task, diff) pairs behind the 24 audits, each under three contracts: current JSON; current prompt with thinking on and 1,536 tokens; R5's probe list. Score against `replay.jsonl`. | about 15–40 min of model time | does any contract get unavailable under 10% with fewer than 1 wrong block in 5? |
| E3 | R6 on the three false-accept patches and the three clean ones: model proposes inputs, base supplies expectations; count real defects flagged and false flags. | a few minutes | is "inputs from the model, expectations from the base" accurate enough to gate on? |

Do E1 first: it is free and every later number depends on it.

## 6. Unopened and assumed

- **Small sample.** Five tasks, one run per cell, two of which the 9B never solves; three tasks carry the gate question. The mechanisms in §2.3 are deterministic and visible in the logs; the rates are not estimates.
- **Whether a bounded or thinking-enabled auditor judges better.** Not run; E2 is designed to answer it.
- **Whether R5/R6 work.** The three real defects are executed single-input regressions. Whether the 9B *proposes* those inputs, and whether the hallucinated findings drop out, is untested.
- **Decode speed without swap; speculative decoding gain and its memory cost; `--kv-bits`.** All unmeasured.
- **Whether `enable_thinking=false` is honoured for the 9B**, or the model simply does not think by default. All 77 calls show `reasoning_bytes=0`, which fits either.
- **Counterfield lineage labels.** `recommendations.json` marks revisions `c1` and `c2` of `adaptive_caller/rs_07` as `audit_vetoed`; in the run's own event log both failed the visible oracle and were never audited. They do not enter `join_rows`, so the crosstab is unaffected. I did not trace the rule inside Counterfield.
- **Jev** was off in every arm and is not assessed.

## 7. Re-running the evidence

Everything is under `~/Projects/acbcore-labs/ScratchDirs/mlx-big-lils/replay-2026-12-20/`. Nothing in the repository was changed except this file.

```sh
S=~/Projects/acbcore-labs/ScratchDirs/mlx-big-lils/replay-2026-12-20
E=~/mlx-big-lils/.mlx-swarm/experiments/solo-9b.zAJP06Vc/results

python3 -I $S/replay_hidden.py "$E" ~/mlx-big-lils/benchmarks/pilot-24 "$S"   # hidden oracle on all 32 patches → replay.jsonl
python3 -I $S/summarize_run.py "$E" $S/replay.jsonl                            # every number in §2 → summary.out
python3 -I $S/parse_replica.py "$E"/logs/adaptive_caller/cpp_06.log            # the `{}` salvage → parse_replica.out
```

The single-input checks behind §2.3 and §2.5 were run inline against scratch copies of the task files; their outputs are kept beside the scripts: `probe-py06.out` (the vetoed `py_06` candidate raises `ValueError` where base returns `None`), `probe-regress.out` (base vs candidate on the `rs_04` and `rs_05` defect inputs), `probe-rs04.out` (the rejected `rs_04` attempts against visible and hidden suites) and `probe-rs04ref.out` (the reference solution fails the generated caller test's expectation). Raw outputs of the scripts above: `replay.out`, `summary.out`, `parse_replica.out`.
