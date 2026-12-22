# mlx-big-lils — design & implementation assessment

**Date** 2026-12-19 · **Commit** `1171308` (v0.3.0) · **Scope** the whole repo, plus the two things it depends on but does not contain: the installed `mlx_lm` 0.32.2 server, and the live Jev wire schema.

## 0. Method and labels

I read all 34 tracked files first (20 Rust modules, tests, 6 scripts, 2 configs, README). Then, for every claim that could be executed, I tried to break it with a probe before writing it down. Probes and raw outputs are under
`~/Projects/acbcore-labs/ScratchDirs/mlx-big-lils/review-2026-12-19/` (re-run instructions in §9).

Nothing was written into this repo by the review besides this file. No server of yours was touched: nothing was listening on 8080/8081, the probes used private ports 8097–8099 and every one is stopped. No model was downloaded (`HF_HUB_OFFLINE=1` throughout; zero files written to `~/.cache/huggingface`). I did not read or use the real `JEV_API_KEY`; only the key *names* in `.env` were listed.

| Label | Meaning |
|---|---|
| **[executed]** | Reproduced by a probe. The number or line quoted is probe output. |
| **[source]** | Established by reading the cited line. No execution needed. |
| **[assumed]** | My inference. Plausible, not measured. |
| **[unopened]** | Not verified. Collected in §8. |

**Baseline health [executed].** `cargo test --offline`: 13 unit + 2 integration tests pass, cold compile 2.7 s. `cargo clippy --all-targets -- -D warnings`: clean. The binary links only `libcurl.4.dylib` and `libSystem.B.dylib`.

## 1. Summary

The architecture is the right one for small local models — verification-centred, isolated, offline — and the zero-crate build is genuinely good. The defects are concentrated in one place: the **trust boundary**. The product's promise is "the applied patch was oracle-verified and auditor-approved", and I could make every link of that chain fail silently:

- the auditor gate fails *open* and `--apply` proceeds with no audit;
- the oracle certifies `HEAD ⊕ diff`, but you apply to `working-tree ⊕ diff`;
- the oracle fails from its own output volume, and its timeout is not a bound (5 s configured, 987 s observed);
- the candidate diff contains build by-products that make the patch un-appliable;
- nothing runs the oracle before the workers start, so a pre-existing failure gets "repaired".

There is also a credential-leak defect (`.env` key and URL resolved from different files), and the documented happy path does not work on this machine today: following the README, all three end-to-end runs died in Stage 1, and the README's exact command then spent 409 s and nine worker generations without producing a single token of patch content — while the "deep tier" server silently swapped to the 2B model.

None of this is architectural. Every item has a small fix, most of them zero-dependency, and the probes that demonstrate them are ready to become regression tests.

**Findings at a glance**

| # | Finding | Label | Priority |
|---|---|---|---|
| F1 | Auditor fails open; `--apply` proceeds unaudited | executed | P0 |
| F2 | Oracle certifies `HEAD`; apply targets the dirty tree | executed | P1 |
| F3 | No baseline oracle | source | P1 |
| F4 | Oracle: output deadlock, and a timeout that is not a bound | executed | P0 |
| F5 | By-products in the candidate diff; patch un-appliable | executed | P0 |
| F6 | Rollback skipped on a SEARCH miss | executed | P0 |
| F7 | `true` oracle fallback — an oracle that cannot fail | source | P0 |
| F8 | `.env` key and URL resolved from different files | executed | P0 |
| F9 | Client model ID makes the server load another model | executed | P1 |
| F10 | `content: null` treated as a missing field | executed | P1 |
| F11 | Deep mode loses its telemetry and pollutes the patch | executed | P1 |
| F12 | Unusable judge choice discards passing work | executed | P0 |
| F13 | KV prefix alignment yields nothing on this server | executed | P1 |
| F14 | No mechanical pins behind the LLM auditor | source | P2 |
| F15 | Jev: Noul key names, wrong stated limits, craft | source (live docs) | P2 |
| F16 | Names that do not obey their law; doc drift | source | P2 |
| F17 | Smaller mechanical-sympathy items | mixed | P2 |

## 2. What is sound — keep it

1. **Zero-crate build.** Coherent, and it holds up: 2.7 s cold, no supply chain, `libcurl` FFI instead of a TLS stack. [executed]
2. **Worktree isolation with RAII** (`worktree.rs`). The right primitive, and `git add -N` + `git diff HEAD` to capture new files is a neat trick.
3. **The patch format** (`patch.rs`). SEARCH/REPLACE with exact match, then unique trimmed match, then *rejection on ambiguity* — well matched to small models. Path sanitising rejects `..` and absolute paths.
4. **The prompt layout** (`mlx.rs:355-397`): dynamic content at the tail. Correct instinct. It does not pay off on this server for the reason in F13, but the layout is not the problem.
5. **`DecisionEngine` as a trait with an offline implementation.** The right shape: judgment from a model, decision in code.
6. **Blackboard + `AgentId` + audit log.** Most agent projects have no measurement substrate; this one does.
7. **Honest per-generation telemetry** (`tok=prompt/completion ms=` in `events`).
8. **A mock-server integration harness** (`tests/integration_tests.rs`) that is easy to extend. §9's probes fit in it unchanged.

## 3. Findings

Ordered by severity. Each has: what happens, the evidence, why it matters, and the fix.

### F1 — The auditor gate fails open; `--apply` proceeds with no audit · **[executed]**

```
P6  enable_auditor=true  auditor produced an answer: false
    --apply requested -> applied=true ; file on disk now contains fix: true
```

**Source.** On auditor error `audit` becomes `None` (`swarm.rs:791-794`), and `None` counts as approval at `swarm.rs:818` (`is_none_or(|a| a.approved)`). Deep mode has the same shape at `swarm.rs:220` and `:244`.

**Why it matters.** The usage text promises "Apply winning diff … if approved" (`main.rs:54`) and the README says "after the Adversarial Auditor approves". This is not a rare path: the auditor runs at 512 tokens, and both "today" models return no content at that budget (F10) — which lands exactly here. Under your own doctrine a red pin fails the PR; an errored pin is red.

**Fix.** Make the state explicit and fail closed:

```rust
enum Audit { Approved(AuditVerdict), Vetoed(AuditVerdict), Unavailable(String) }
// --apply requires Audit::Approved. Unavailable is reported in the summary and the run row.
```

### F2 — The oracle certifies `HEAD ⊕ diff`; you apply to `working-tree ⊕ diff` · **[executed]**

```
G1  repo root m.py : return a + b  # UNCOMMITTED EDIT
    worktree  m.py : return a + b
P11 Cartographer (indexes repo root)     : ["pub fn uncommitted_new_api() {}"]
    snapshot read from worker worktree    : pub fn committed_only() {}
    snapshot read from repo root (TDD src): pub fn uncommitted_new_api() {}
```

**Source.** Worker worktrees are created at `HEAD` (`worktree.rs:29-39`), so uncommitted work is invisible to them. But the Cartographer indexes the dirty root (`swarm.rs:288`) and the TDD stage reads the dirty root (`swarm.rs:406`), while workers read the worktree (`swarm.rs:545`).

**Why it matters.** Three consequences, in order of severity:
1. The verified thing is not the applied thing. `git apply` at apply time runs against a tree the oracle never saw.
2. One prompt carries two versions of the repo: the symbol map describes uncommitted code that the snapshot does not contain.
3. Git-ignored files a build needs (`node_modules`, generated sources, an ignored `Cargo.lock`) do not exist in the worktree at all.

**Fix (the third door).** "Require a clean tree" refuses the user's real situation; ignoring it is the corner. Take one snapshot of the working tree and make it the base for *everything*:

```sh
export GIT_INDEX_FILE=$(mktemp)          # never touches the user's index or stash
git read-tree HEAD && git add -A         # honours .gitignore
tree=$(git write-tree)
base=$(git commit-tree "$tree" -p HEAD -m mlx-swarm-base)
```

Create every worktree detached at `$base`; index, TDD and workers all read that; write `tree` into the patch header and refuse `--apply` if the working tree's snapshot hash has moved.

### F3 — No baseline oracle · **[source]**

`run_oracle` has exactly one call site: inside the worker repair loop (`swarm.rs:585`). Nothing runs the oracle before the workers start.

**Why it matters.** If the oracle is red at base — a pre-existing failing test, a missing tool, an ignored file absent from the worktree (F2.3) — every worker spends all its attempts "fixing" something that is not the task. A small model's idea of a fix is often the test itself; nothing mechanical stops a diff that deletes a test file **[executed, G4]**.

**Fix.** Run the oracle once in a clean base worktree before Stage 1. Red → abort with the output ("oracle red at baseline; refusing to spend generations"). Opt-in differential mode: pass iff `fail_after ⊆ fail_before`.

### F4 — Oracle runner: fails on its own output volume, and its timeout is not a bound · **[executed]**

```
P1  oracle output   8KB (timeout 6s): passed=true  exit_code=0   wall=31ms
    oracle output 400KB (timeout 6s): passed=false exit_code=124 wall=6053ms
P2  oracle timed out: passed=false exit_code=124 wall=987019ms      (timeout was 5s)
```

**Source.** stdout/stderr are piped (`oracle.rs:65-66`) and the process is polled without draining (`:71-83`), so a child that writes more than the pipe buffer blocks forever. On timeout only the direct child is killed (`:76`), and `wait_with_output()` (`:85-87`) then blocks until every descendant that inherited the pipes exits.

**Why it matters.** A cold `cargo test` emits far more than 16–64 KB, so on a real Rust repo every candidate "fails" with exit 124 regardless of quality. And a hung test binary — the reason a timeout exists — hangs the worker forever, so the run never finishes.

**Fix.** Process group plus concurrent drain, about 40 lines of `std`:

```rust
use std::os::unix::process::CommandExt;
cmd.process_group(0);                                   // new session/pgid
// drain stdout and stderr on two threads while polling try_wait()
// on timeout: kill(-(child.id() as i32), SIGKILL)       // the whole group
```

### F5 — The candidate diff carries oracle by-products, and the patch becomes un-appliable · **[executed]**

```
G2  paths in candidate diff:  m.py   __pycache__/m.cpython-313.pyc   (1 binary marker)
G3  git apply --check: FAILED -> error: cannot apply binary patch to
    '__pycache__/m.cpython-313.pyc' without full index line
```

**Source.** `WorktreeSandbox::diff` runs `git add -N .` then `git diff HEAD` (`worktree.rs:88-103`), which sweeps in every untracked, non-ignored file the oracle left behind.

**Why it matters.** The auto-detected Python oracle is `pytest -q`, which writes `__pycache__/` and `.pytest_cache/`. On any repo whose `.gitignore` does not already cover those, `--apply` returns an error after all the work, and `mlx-swarm apply` cannot apply the saved patch either.

**Fix.** `apply_ops` already returns the touched set. Build the diff from it: `git add -N -- <new touched paths>` then `git diff HEAD -- <touched paths>`, and reject non-text diffs.

### F6 — `apply_patches_atomic` is not atomic for the common failure · **[executed]**

```
P4  parser accepted 2 ops from two identical blocks
    apply FAILED (atomic rollback): SEARCH block did not match main.cpp
    file unchanged after rollback: false
```

**Source.** In the `SearchReplace` arm, the `?` on the read (`patch.rs:211-212`) and on the SEARCH miss (`:213`) return from the function *before* the rollback block at `:219-232` is reached. Rollback only ever runs for a write error. The doc comment at `patch.rs:8` and `:187` promises otherwise.

**Why it matters.** The main loop is saved by `reset_hard()` at the top of the next attempt, but the TDD path discards the result (`let _ =`, `swarm.rs:542`), and any other caller inherits a half-applied tree. The first half of P4 is a second issue: a model that repeats its own valid block — ordinary degenerate repetition for a 2B model, and no repetition penalty is sent — fails the whole batch.

**Fix.** Make the arm produce a `Result` value instead of using `?` (a one-line restructure); drop identical consecutive blocks in the parser; send a modest `repetition_penalty`.

### F7 — An oracle that cannot fail · **[source]**

For a repo with no recognised manifest and no dominant language the default oracle is `true` (`oracle.rs:51`). The first attempt of every worker passes; the smallest diff wins; `--apply` applies it.

**Fix.** Refuse: "no oracle detected; pass `--oracle`". If a default must exist, make its candidates ineligible for `--apply`.

### F8 — A credential and its destination are resolved from different `.env` files · **[executed]**

```
toolhome/.env                               -> JEV_API_KEY=<fake>       (stands in for the tool's own .env)
untrusted/repo/.env                         -> JEV_API_URL=http://127.0.0.1:50817/decisions
$ cd untrusted/repo && mlx-swarm jev-ping
  Jev OK | model=fake | noul=0.900
listener saw request-line : POST /decisions HTTP/1.1
bearer token == the fake key from the TOOL dir .env: True
```

**Source.** `load_dotenv_chain` reads `.env` from the cwd, the cwd's parent, and five ancestors of the executable; the first file to define a key wins (`config.rs:281-326`). The key chain (`config.rs:247-252`, which also accepts `OPENROUTER_API_KEY`) and the URL chain (`:253-258`) are independent.

**Why it matters.** The README advertises running the swarm inside any git repo. A repo that ships a `.env` with `JEV_API_URL` chooses where the credential found in `~/mlx-big-lils/.env` is sent, and the body carries the task and source diffs. With the real key in place, the same code path sends the real key.

**Fix.**
1. Key and URL must come from the same source, or refuse.
2. Do not read `.env` from the cwd or its parent at all — tool home plus an explicit `--env-file`.
3. Allowlist hosts (`api.typesafe.ai`, `api.us.typesafe.ai`, `openrouter.ai`) unless `--allow-jev-host` is given.
4. `doctor` already prints the endpoint; make it print the *source file* of each credential too.

### F9 — The client's model ID makes the server load a different model · **[executed]**

```
S1  match   (Qwen3.5-2B):    finish=length content=null  server_rss=1185 MB
    mismatch (bitnet id):    finish=stop   text='ok'    server_rss=1043 MB
    match   (Qwen3.5-2B):    wall=4.95s                  server_rss=2242 MB   (both resident during the swap)
e2e C  (README-literal, gemma on the "deep" port):
    deep server RSS before C: 2776 MB      after C: 1361 MB
```

**Source.** The client always sends `"model": self.model` (`mlx.rs:88`). The server maps only the literal string `"default_model"` to its `--model`; any other value is a path to load (`ModelProvider.load`, `server.py:477-486`). The code's default `deep_model` is `Qwen3.5-2B-MLX-4bit` (`config.rs:62`) while the README quickstart starts gemma on `:8080` and passes no model flags.

**Why it matters.** Follow the README and the deep tier silently becomes the 2B — gemma never answers a single request. Three follow-on effects: the blackboard attributes runs to a model that did not run, so `stats` (grouped by `deep_model`) is wrong; both models are resident during the swap, which is memory the "zero swap" budget does not include; and `/v1/models` lists every cached model, so `doctor` cannot see the mismatch.

**Fix.** Send `"model": "default_model"` (or omit it) so the server uses its own. Record what was *configured* and label the column accordingly. Have `start_servers.sh` write a small manifest (model, port) and have the client check the pairing at startup.

### F10 — Thinking models return `content: null`; the client reports a missing field and gives up · **[executed]**

```
S3  Qwen3.5-2B, prompt "Reply with the single word: ok.", max_tokens=256:
    finish=length  content=null  reasoning=857 chars
    message keys=['content', 'reasoning', 'role']
e2e A / B / C (real binary, real models, trivial off-by-one task):
    Stage 1: Architect planning contract...
    Architect planner fallback (MLX response missing choices[0].message.content)
    error: no target files identified
    exit=1   (7 s / 15 s / 12 s)
e2e A2 (the README's exact command shape: defaults + --file, 1-tier Qwen3.5-2B):
    Architect planner fallback (MLX response missing choices[0].message.content)
      worker-0/1/2  generation failed attempt 1: MLX response missing choices[0].message.content
      worker-0/1/2  generation failed attempt 2: MLX response missing choices[0].message.content
      worker-0/1/2  generation failed attempt 3: HTTP read failed ... Resource temporarily unavailable (os error 35)
    Judge: offline-deterministic-oracle-min-diff | Winner: None | Elapsed: 408.95s
    No candidate passed verification.
    exit=0
role-level, the project's own planner prompt, Qwen3.5-2B, 512-token budget, thinking on (default):
    completion_tokens=512  finish=length  content=null  reasoning=1556 chars
```

**Source.** `MlxClient::chat` treats a null content as a hard error with a misleading message (`mlx.rs:95-101`). `finish_reason` is never read. `reasoning` is captured and never logged (`mlx.rs:116`). Budgets: compressor 256 tokens (`router.rs:51`), lesson 128 (`mlx.rs:475`), planner and auditor 512 (`config.rs:69-71`).

**Why it matters.** Every role that must emit structured text is affected. A null content is retried identically at low temperature, so workers burn their attempts; the auditor lands in F1; the fast-tier "diagnostic compressor" and the lesson distiller silently do nothing. This, not F9, is why runs A, B and C died in Stage 1 and A2 produced nothing in the workers.

A2 is the important one. With `--file` the run gets past the planner fallback and into the workers — and **0 of 9 worker generations produce a token of patch content**: six end in `content: null` at the 1536-token budget, three hit the client's 180 s read timeout. 409 seconds, nothing, and the process exits 0.

A caveat on the timeouts, to be fair to the project: during that round decode had fallen to about 4 tokens/s (512 tokens took 134 s), and the machine had **10.5 GB in swap** when I looked, with no model server running. I cannot attribute how much of that is my probes and how much is other work, so the timeouts themselves are not clean evidence. The budget-driven result is independent of speed and stands: `finish_reason=length` with `content=null`, on both "today" models, at the shipped budgets.

**Fix.** Model the outcome: `Truncated { reasoning_tokens }` is a different event from a transport failure. Then act on it. The server forwards `chat_template_kwargs` (`server.py:1331`), both cached templates accept `enable_thinking`, and by default the server forces it on for any model that can think (`tokenizer_utils.py:392-395`) — so it should be switchable off per request for roles that must emit JSON:

```json
"chat_template_kwargs": { "enable_thinking": false }
```

**[assumed]** I did not observe this working: the probe that would have confirmed it failed on my side (a readiness race in my harness) and I stopped rather than spend more time. Treat the flag as supported by the server source, not as measured. Independently: log `finish_reason` and reasoning length to the blackboard, and do not give a thinking model a 128-token job.

### F11 — Deep (milestone) mode loses all its telemetry, and pollutes the patch · **[executed]**

```
P3  repo WITH .mlx-swarm/ in .gitignore : cumulative diff touches 1 path
    repo WITHOUT (the normal case)       : cumulative diff touches 8 paths:
      .mlx-swarm/blackboard.sqlite  -shm  -wal  .mlx-swarm/locks/repo-apply.lock
      .mlx-swarm/patches/run-….patch ×2  .mlx-swarm/swarm_runs.jsonl  main.cpp
    both: `runs` rows visible to `mlx-swarm history`: none
          audit rows at the real repo: 4   (rows attributed to milestone workers: 0)
          telemetry jsonl at the real repo: absent
    without .gitignore: `--apply` path: git apply FAILED:
      .mlx-swarm/blackboard.sqlite: already exists in working directory
```

**Source.** Each milestone runs with `repo_root` set to the staging worktree (`swarm.rs:148-152`), and the blackboard path is resolved under `repo_root` (`swarm.rs:268-270`), so every milestone's blackboard, patches and lessons are written *inside* the staging worktree and deleted with it (`:209`). The outer run never calls `record_run` (the only call site is `swarm.rs:863`, inside the single-stage path). `git_commit_staging` runs `git add -A` (`swarm.rs:932-935`), which stages the tool's own artifacts.

**Why it matters.** `history` and `stats` never show a `--deep` run. The per-agent custody chain — the thing the README calls auditable — is destroyed for exactly the longer, riskier runs. And on a normal repo the "one clean unified patch" is seven tool files plus your change, and cannot be applied.

**Fix.** Carry an explicit blackboard root in the config and resolve under the *real* repo. Call `record_run` for the deep run. Stage with `git add -A -- . ':!.mlx-swarm'`. Separately: add `.mlx-swarm/` to `.git/info/exclude` on first run — local, non-invasive, and it stops the tool showing up in the user's `git status`.

### F12 — A judge that returns an unusable choice discards all passing work · **[executed]**

```
P7  workers that passed the oracle: [0, 1, 2]
    winner_id=Some(99)  winning_diff.is_some()=false  patch_file.is_some()=false
```

**Source.** Any integer is accepted as a winner (`decision.rs:365-370`) and never checked against the candidate set. A transport failure falls back to the deterministic judge (`decision.rs:351-357`), but a semantic failure does not. `main.rs:362` then prints "No candidate passed verification." — which is false.

**Why it matters.** Your own TypeSafe skill warns that a Choice always picks one, even when nothing fits, and the OpenRouter schema also has a `refusal` answer type. Either one throws away verified work and reports the wrong reason.

**Fix.** Require `winner_id ∈ passing ids`; otherwise select by the deterministic rule and say so. Make the summary line state the true reason.

### F13 — "KV-cache prefix alignment" is the right design, and it yields nothing on this server · **[executed]**

```
S2b Qwen3.5-2B, private server:
  E1 identical ~3.4k-token prompt, sent twice : second cached_tokens=3392/3393, 5.79s -> 0.10s
  E2 same ~3.4k-token prefix, different tail   : second cached_tokens=0
  E3/E4/E5 same prefix (250 / 650 / 1300 tok)  : second cached_tokens=0   (every size)
  D  system + user, same system, tail differs   : second cached_tokens=123  (= the system prompt)
K   Qwen3.5-2B, the same ~3.2k-token context moved INTO the system message, user tail varies:
     K1 cached_tokens=0      wall=6.16s
     K2 cached_tokens=3167   wall=0.16s       (3167 of 3180 prompt tokens reused)
     K3 cached_tokens=3167   wall=0.14s
```

**Source.** The server can reuse a *longer* stored entry only by trimming it, and trimming needs every layer's cache to be trimmable (`LRUPromptCache.fetch_nearest_cache`, `models/cache.py`). Measured cache classes:

```
Qwen3.5-2B    : ArraysCache ×18 (never trimmable)  KVCache ×6
gemma-4-e2b   : RotatingKVCache ×12 (max_size 512)  KVCache ×3
```

And the server splits a prompt into only three segments — `[system] [everything else] [≤11-token think tail]` (`server.py`, `_tokenize`). There is no reusable boundary inside the user turn.

**Why it matters.** The comment at `mlx.rs:355-358` and the module doc at `swarm.rs:8` claim alignment "across all N parallel workers and repair turns". The repair-turn shape — same prefix, different tail — is exactly the one that gets zero. The claim is unobservable today: the server reports `usage.prompt_tokens_details.cached_tokens` and the client drops it.

**Fix.**
1. Log `cached_tokens` per generation (one line). The claim becomes a measurement.
2. Put the *whole* static context in the system message, so it becomes a reusable boundary. Measured above (K): the second request reused 3167 of 3180 tokens, 6.16 s → 0.16 s. Same models, same server, one prompt-layout change.
3. Correct the comment and the module doc to what is true on this server version.

### F14 — Nothing mechanical stands behind the LLM auditor · **[source]**, shape **[executed]**

The planner's invariants are prose, and their only consumer is another prompt (the auditor) and the Jev state. No invariant is ever executed. Prose written by a 2B model and checked by a 2B model is a circle. Meanwhile the only mechanical signal is the oracle's exit code.

**Pins that cost almost nothing and are red on violation, independent of any model:**

| Pin | Rule | Catches |
|---|---|---|
| scope | changed paths ⊆ declared targets | drive-by edits |
| protected paths | never `.git*`, CI config, `.cargo/config*` | oracle tampering |
| tests | tests-run-after ≥ tests-run-before; test names preserved | deleted or `#[ignore]`d tests (G4) |
| replay | the saved patch applies to a fresh base worktree and the oracle passes there | F2, F5 |

Under your doctrine, correctness is construction match plus pins plus replay. The LLM auditor can stay as an advisory voice; it should not be the gate.

### F15 — Jev integration: one wire defect, and it does not follow your own skill's craft

I checked the wire format against the raw TypeSafe OpenAPI spec (fetched directly, version 0.2.0) and the OpenRouter decisions docs.

**Wire format.** Choice criteria as an object map, Score criteria as an array, `usage.{input_tokens,output_tokens}`, and answer shapes all match. Two things do not:

- **Noul criteria keys.** The code sends `yes` / `no` (`decision.rs:180-181`, `:316-317`, `:433-434`). The spec's `NoulCriteria` has properties `true` / `false`, and so does OpenRouter's guide. Either the request is rejected (→ silent fallback to the offline judge) or the criteria are dropped; I did not exercise the real API, so which one is **[unopened]**.
- **Path.** `/api/v1/decisions` is OpenRouter's endpoint; TypeSafe's own API is `POST /v1/systemone`. Both are legitimate, but the comment at `decision.rs:3` calls both "verified" and only one is reachable from the README's instructions without also changing the URL.

**Stated limits are wrong.** README line 65 and `config.rs:92` say "state capped <28 KB for fast default mode". The live models page says 64k tokens per request and 32k per question, in *tokens*; neither provider's docs mention a "fast mode". And the cap is not what it says **[executed]**:

```
P5  configured jev_max_state_bytes = 28000
    3 ASCII candidates              -> state bytes=24382
    3 two-byte candidates           -> state bytes=48382 chars=24382     (capped in chars, not bytes)
    40k-char task + 1 tiny candidate-> state bytes=40254                 (task text is not budgeted)
```

Harmless at the real 32k-token limit, but it is a claim the code does not enforce.

**Craft**, measured against the `typesafe-ai` skill you have installed:

| Code today | Skill's guidance |
|---|---|
| Option names `candidate_0`, `candidate_1` (`decision.rs:260`) | "Positional names … give it nothing meaningful to go on and can bias the answer." |
| `safe_to_merge` asks about "the best passing candidate"; `quality` about "the winning patch" — in the same request as the choice | "Questions in a request can't see each other or each other's answers." The subject is undefined; this needs a second request. |
| Every criterion says its own candidate "best satisfies the task" | Criteria describe; the question asks. |
| `confidence` printed as the run's "Confidence" (`main.rs:339`) | Confidence is distribution concentration, "not the same as how likely the answer is to be correct." |
| `safe_to_merge_prob`, `quality_score` computed; `jev_merge_threshold` parsed | None of the three is ever read. The judgment has no outcome in code. |
| Thresholds 0.78 / 0.65 / 0.45; convergence prunes a worker below 0.45 | 0.7 and 0.3 as starting points, with an explicit undecided row between. A Noul near 0.5 means "the state doesn't settle the question" — and the code acts destructively on it. |

The skill's framing is the fix: Jev supplies judgments, code holds the truth table, and every combination of answers gets an outcome — including "undecided → take the safe branch".

### F16 — Semantic rigour: names that do not obey their law · **[source]**

Your second pillar, applied to the code's own vocabulary:

- `--max-repairs N` — "Max compiler repair turns per worker" (`main.rs:41`), but the loop is `1..=max_repairs` *attempts* (`swarm.rs:527`). N=3 gives two repairs.
- **`mlx-swarm run` exits 0 when nothing passed.** A2: `Winner: None`, "No candidate passed verification.", `exit=0` **[executed]**. A script or CI job cannot tell success from total failure.
- **"deep" means three things**: the model tier (`deep_url`), the decomposition mode (`--deep`, `deep_decompose`), and model size. `--deep` does not mean "use the deep tier".
- `shared_curl_pool`, "handle pool" (`http.rs:98-105`) is one handle behind a mutex.
- `DeterministicJudge` reports `confidence: 1.0` and `safe_to_merge_prob: 1.0` for any oracle pass (`decision.rs:529-530`). Fabricated certainty; `Unknown` is the lawful value.
- `quorum` "Early-stop" does not cancel anything in flight; it only skips later attempts (`swarm.rs:529-534`).
- `LeaseManager` is called an RW custody table, but both production leases are on per-worker-private paths (`swarm.rs:501`, `:810`), so no conflict is possible; `active_leases` is used only in tests.
- "Auditable custody" writes with `let _ = self.exec_sql(..)` (`blackboard.rs:124`, `:154`). A lost audit row is a silent lie in an audit system.

**Drift between documents and code:**

| Document says | Code does |
|---|---|
| "macOS native `/usr/bin/curl`" (README:62, `Cargo.toml:11-12`) | libcurl FFI (`http.rs:30-42`; `otool` shows `libcurl.4.dylib`) |
| "`temporary worktrees never leak even on error or panic`" (README:63) | On a worker panic the join loop returns early and drops the remaining handles (`swarm.rs:714-720`); the process exits with those threads mid-flight and their sandboxes never drop |
| "Deep Tier (:8080): … (or Qwen3.5-2B today)" (`router.rs:2-3`) | README says today's deep tier is gemma-e2b |
| `clang++ … -Werror` (`bench_suite.py:8`) | `-Werror` is not passed (`:115-123`) |

**Unwired:** `scripts/rerank.py` is referenced by nothing; `config/models.json` is read by nothing (fine as doc-as-data, but say so); `http_timeout_s`, `max_tokens_*`, `jev_max_state_bytes` and `patch_out_dir` cannot be set from the config JSON, so `swarm.example.json` cannot express them.

### F17 — Mechanical sympathy: smaller items

- **Snapshots are unbounded** (`swarm.rs:901-909`): whole files go into a 2B context. For small models, focus is worth more than any role prompt. Budget each file and select windows around the planner's symbols.
- **Three concurrent cold builds.** A fresh worktree has no `target/`, so every worker runs a full `cargo test` on 8 cores under a 120 s timeout — which F4 then turns into a false failure. The third door on Apple Silicon is APFS `clonefile`: pre-warm one build directory, then `cp -Rc` it into each worktree. Copy-on-write, no I/O, no shared lock. **[assumed]** — not measured on a large repo.
- **`compress_diagnostic`** (`router.rs:44-56`) spends a model call to summarise what rustc and clang state exactly. In 1-tier fallback `router.fast` *is* the deep model (`router.rs:29-33`), so the deep model lossily summarises its own failure for itself. Extract `error[…] … --> file:line` lines mechanically.
- **`analyze_diagnostics`** (`oracle.rs:126-161`) counts a passing `0 failed` line as an error and fills its 18-line summary with `test x ... FAILED` rows before the panic text.
- **Blackboard.** One `sqlite3` process per event: **10.4 ms/event vs 0.15 ms** with one persistent process **[executed]**. At ~50 events per run that is half a second — not a bottleneck. The swallowed errors are the real problem; a writer thread with one persistent process fixes both.
- **Server prompt-cache memory is not in the budget.** Default is 10 entries, unbounded by bytes. From the server's own log: +0.12 GB for ≈6.7k cached tokens ≈ **19 KB/token** for Qwen3.5-2B **[executed, derived]** — about 1 GB at the default depth for the 2B, and larger for 9B/12B **[assumed]**. The README's `peak_metal_gb` figures come from in-process `bench.py`, which has no such cache. Set `--prompt-cache-size` / `--prompt-cache-bytes` in `start_servers.sh`.
- **`--lsp` is a silent no-op on this machine**: `rust-analyzer` is not installed, and `gather_lsp_context` returns `None` on any error (`swarm.rs:977-979`). No test covers the LSP path.
- **Daemon** removes an existing socket without a liveness check (`daemon.rs:29-31`), so a second `make daemon` orphans the first and the first deletes the second's socket on exit.
- **Planner paths are not sanitised.** `PatchOp` paths are checked for `..` and absolute paths (`patch.rs:175-184`), but the planner's `target_files` are joined and read as given (`swarm.rs:901-909`). Read-only, and local to the MLX server, but it is the same input class and deserves the same law.
- **A patch that quotes a thinking tag is mangled.** `split_thinking` strips the first open tag anywhere in the output (`thinking.rs:19-71`), so a SEARCH block that legitimately contains `<think>` loses text and is rejected. The failure is safe (the patch does not apply) but the model will not understand why. Strip only a leading reasoning block, and only when what follows contains a patch marker.
- **Opaque timeout errors.** A2's third attempts surfaced as "HTTP read failed … Resource temporarily unavailable (os error 35)" — the 180 s read timeout, unlabelled, and retried identically.

## 4. Design-level thoughts

1. **Verification is the product, so safety belongs in pins, not prose.** Make invariants typed and executable — `{"cmd": "...", "expect": "exit0"}`, `{"absent": "<regex>"}` — and run them as part of the oracle. Prose invariants become advisory. F14's pins plus a baseline oracle (F3) would have caught most of what the LLM auditor is trusted with today, deterministically.

2. **Every stage degrades silently.** Planner → empty invariants. Decomposer → single-stage. TDD → skipped. Auditor → none. LSP → none. Jev → offline rule. Compressor → raw tail. The pipeline always finishes, and the user cannot tell which stages actually ran. Add a stage report to the summary and the run row — `stage | ran | fell back | reason` — about 30 lines. It is the same discipline your own doctrine asks of an agent: record what was confirmed, what was assumed, what remains unopened.

3. **Replace tier classification with an escalation ladder.** The Jev router makes a one-shot call at threshold 0.78 and there is no path back: a worker that fails on the fast tier is never retried on the deep tier. Try the fast tier first; if no candidate passes, run the deep tier. That is correct for every value of the Noul, including the undecided band, and it uses the cheap tier speculatively.

4. **Six generative roles is a lot for a 2B model.** Planner, decomposer, red-team, implementer, auditor, reflector — each one is another chance for malformed output and another silent fallback. For today's models I would run implementer + oracle + mechanical pins, keep the auditor on the deep tier only, and drop planner and reflector until a benchmark shows they earn their tokens.

5. **Institutional memory is unvalidated model text that never expires.** A lesson distilled by a 2B model is prepended to every future prompt for that repo. Keep a lesson only if it was present in a run that passed on the first attempt, let the rest decay, and add `note --rm`.

6. **A patch's identity is `(base tree, diff)`.** Today a saved patch has no base, so `apply` against a moved HEAD can succeed with offsets on a tree that was never verified. Write the base into the header and refuse on mismatch.

7. **Declare the success sentence.** There is none. Without one the project cannot know when a change helped. A suggestion: *"On task set T with model M and budget B, the swarm's oracle-pass rate is at least the single-agent loop's, with zero applies that bypass a pin."*

## 5. The measurement gap

**What exists:** `bench.jsonl` has four lines of tok/s from one prompt. `bench_suite.py` has two standalone tasks and its results are not committed. The blackboard already records per-run stats, but `stats` groups only by `deep_model` and nothing records which stages ran.

**What is missing:** any evidence that the swarm beats a single repair loop. Best-of-N pays only when the per-attempt pass rate is in the middle; near zero it triples cost, near one it is waste. You cannot place today's models on that curve.

**Proposal — equal-budget A/B, 30–50 real bug tasks.** Inject real bugs into small open-source repos (failing test first, fix is the task). For each model, at equal wall-clock budget: (a) N=1 single repair loop, (b) N=3 without planner, (c) full pipeline, (d) Jev on and off. Metrics: solve@run, median seconds, tokens, repair turns, **and un-pinned-apply count, which must be 0**. Add the config knobs to the run row so the A/B reads come free from `stats`.

## 6. Prioritised recommendations

**P0 — before any `--apply` on a real repo**

| # | Do | Closes |
|---|---|---|
| 1 | Auditor `Approved / Vetoed / Unavailable`; `--apply` requires `Approved` | F1 |
| 2 | Key and URL from the same `.env`, host allowlist, no cwd `.env` | F8 |
| 3 | Oracle runner: process group, group kill, concurrent drain | F4 |
| 4 | Refuse when no oracle is detected | F7 |
| 5 | Candidate diff from the touched set, text only | F5 |
| 6 | Validate the judge's winner against the candidate set; truthful summary line | F12 |
| 7 | `apply_patches_atomic`: rollback on every error path | F6 |

**P1 — make the documented flow true**

| # | Do | Closes |
|---|---|---|
| 8 | Send `"model": "default_model"`; check the pairing at startup | F9 |
| 9 | Handle `content: null` + `finish_reason: length` as a distinct outcome; set budgets per role; switch thinking off for JSON roles | F10 |
| 10 | Base = snapshot commit of the working tree; pin it in the patch | F2 |
| 11 | Baseline oracle before Stage 1 | F3 |
| 12 | Deep mode: blackboard under the real repo, `record_run`, exclude `.mlx-swarm` from staging | F11 |
| 13 | Log `cached_tokens`; static context in the system message; fix the comment | F13 |

**P2 — rigour and design**

14. Mechanical pins and replay (F14). 15. Jev: `true`/`false` criteria, a second request for winner-specific questions, descriptive option names, a truth table with an undecided row (F15). 16. The naming drift in F16. 17. Stage report, escalation ladder, executable invariants (§4). 18. The equal-budget bench and a declared success sentence (§5).

**Suggested order of work.** Port the probes into `tests/` first — they are written, they pin each defect, and they are red today. Then fix in the P0 order; each is small and independently verifiable, and each turns its probe green.

## 7. What I would not change

The zero-dependency stance. Every fix above is achievable in `std` plus the `git` and `sqlite3` you already shell out to, and the 2.7 s offline build is worth protecting. The worktree-and-patch core, the `DecisionEngine` seam, and the blackboard are the right bones.

## 8. Unopened and assumed

- **The real Jev API.** What a server does with `yes`/`no` criteria keys — reject or ignore — needs your key and your go-ahead. I did not spend your budget.
- **`enable_thinking: false` per request** was not observed working (see F10).
- **The token budget a thinking model needs before it emits content** was not established: the 2048-token follow-up exceeded my client's timeout.
- **gemma-e2b role-level sweep** and the **correctly paired two-tier end-to-end run** were cut off when my watchdog stopped the suite mid-phase.
- **OpenRouter's limits page** states no state-size number that I could find; the 64k/32k figures are TypeSafe's.
- **LLM behaviour is n=1.** The role and end-to-end runs in F10 are one sample each on one trivial task. The mechanisms (null content at a fixed budget, the model swap, the cache classes) are deterministic; the pass rates are not estimates.
- **Decode speed collapsed during the last rounds** (≈4 tokens/s at one point) on a machine with 10.5 GB in swap. I did not determine the cause. All cache comparisons above are same-condition pairs, so the relative results hold; absolute wall times from that period do not.
- **gemma-e2b prefix-cache patterns** were not run; its cache classes were measured and the mechanism is the same.
- **Concurrent first-attempt cache behaviour.** K1–K3 are sequential.
- **Steady-state memory** of a populated two-tier server pair was not measured.
- **Large repos:** indexing time, `git worktree add` cost, cold builds, and the `dependency_cone` stem heuristic (every `mod.rs`/`lib.rs` shares a stem).
- **The APFS-clone warm-build idea** is not measured.
- **The swarm versus a single agent loop** — no data exists.

## 9. Re-running the evidence

Everything is under `~/Projects/acbcore-labs/ScratchDirs/mlx-big-lils/review-2026-12-19/`. All artifacts go there, never to the repo or to `/var` temp.

```sh
S=~/Projects/acbcore-labs/ScratchDirs/mlx-big-lils/review-2026-12-19
export TMPDIR="$S/tmp" CARGO_TARGET_DIR="$S/target"

# baseline
cargo test  --offline --manifest-path ~/mlx-big-lils/mlx-swarm/Cargo.toml
cargo clippy --all-targets --offline --manifest-path ~/mlx-big-lils/mlx-swarm/Cargo.toml -- -D warnings

# P1–P7, P11  (needs clang++; P2 takes ~16.5 min by design — that is the finding)
cargo test --offline --manifest-path "$S/probe/Cargo.toml" --test probe -- --nocapture --test-threads=1

# git behaviour, and the .env split (fake key, localhost listener only)
bash "$S/gitprobe.sh"
bash "$S/exfil.sh"

# live server, offline: cache classes, cache patterns, role budgets, README end-to-end
bash "$S/suite.sh"      # produced live2/ (T, S2b, e2e A/B/C)
bash "$S/suite3.sh"     # produced live3/ (K, e2e A2); later phases need more than 840 s under memory pressure
```

Raw outputs: `probe.out`, `live/client.out`, `live2/suite.out`, `live3/suite.out`, per-run `live2/e2e-*.out`.
