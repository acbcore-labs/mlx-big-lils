# Contract verification screen

**Frozen for a first 9B draw.** The local lock is
`764f60ac9c7836056eab2df3674cf79c3dcad83786fdd8997a442fa19bb9f907`.
The release CLI has passed a scripted integration test. No live results yet.

## What the comparison measures

One Qwen3.5-9B-MLX-4bit worker gets one attempt per repair, planning enabled,
no file hints, no auditor and no Counterfield intervention. Only the prompt,
buggy module and a visible example enter the disposable repository. Each
application must match the archived patch, base tree, final replay and
application receipts. Changing the visible test or adding files invalidates
the run. All decisions below use the same applied bytes.

| Policy | Would accept when |
| --- | --- |
| single | The baseline applies within budget |
| probes | The baseline qualifies and all literal contract probes pass |
| selective | The probes qualify and any selected review approves |

The selective rule requests a review after a probe pass if the resulting
module contains at least two Python AST nodes of types If, IfExp, BoolOp,
Match or Try. This unvalidated heuristic targets branching logic. The review
uses the existing auditor prompt and strict verdict parser, thinking off,
at most 512 tokens from the remaining budget. No verdict can override a
probe failure. All three policies share the same per-task ceiling of 90
seconds and 2,048 completion tokens. A late decision cannot accept.

The scorecard charges each policy its observed CLI time plus its own checks.
It excludes server startup, repository setup, receipt validation and hidden
scoring. These are paired estimates of verified solves per minute, with no
repair or second draw. A gate can only remove applications. Measure recovery
and end-to-end speed in a later intervention trial. Review calls can affect
cache state on subsequent tasks. Missing patches, timeouts, unsupported
outcomes and unavailable reviews remain separate. Budget and unavailable
blocks never earn detection credit. Unknown hidden outcomes suppress rates.

## Independence and limits

[Exercism canonical data](https://github.com/exercism/problem-specifications/tree/b16732a05e6796c6873c302e6df2a56d5fab140c/exercises)
supplies the independently authored expected answers. The loader verifies
all 16 SHA-256 hashes, drops superseded and duplicate inputs, restricts rail
fence to decode and run length to encode, and excludes visible and probe
inputs. It maps error cases to ValueError. Conflicting labels abort. The
first diamond probe set left too few distinct inputs, so a larger diamond
replaced one overlapping case before the freeze.

All 16 local references passed 16 visible examples, 55 probes and 248 held-out
cases. Buggy implementations fail each check group. Constant answers that
pass the visible example fail both other groups. These are harness controls.
The repair prompts, bugs, references and probes share a local author. The
public exercises may occur in model training. This small Python screen cannot
establish independent production qualification. Retire the draw after inspection.

The macOS agent profile denies checkout reads, limits writes to scratch space
and device sinks, and permits outbound traffic to the local server port.
A separate restricted Python process receives the candidate and arguments
for each check group. The parent retains the labels and compares typed JSON
results. Preflight verifies both children are denied checkout reads. This
bounds accidental leakage on the tested Mac. Use trusted local inputs and
do not treat the harness as a general hostile-code sandbox.

## Reproduce

From the repository root on this Mac, the local cache and lock already exist.
The tests use a loopback stub on port 18768. Neither command loads MLX.

```sh
python3 -B -m unittest discover -s benchmarks/contract-screen -v
bash benchmarks/contract-screen/run.sh --dry-run
```

For a fresh checkout only, prepare the release binary and cached model first.
Fetching downloads only JSON data. Freeze once before inspecting candidates.

```sh
python3 -B benchmarks/contract-screen/fetch.py .mlx-swarm/experiments/contract-v1/upstream
python3 -B benchmarks/contract-screen/screen.py freeze
```

Only on confirmed wall power, with other model servers stopped, run the
following once. A battery bank can report AC. The launcher checks before
starting the server and between tasks. It refuses to overwrite a draw.
Preserve partial runs separately and never pool selective retries.

```sh
bash benchmarks/contract-screen/run.sh --wall-power
```

The launcher stops the server before scoring. Receipts and score.json stay
under the ignored `.mlx-swarm/experiments/contract-v1/` directory. Recheck
the complete draw offline with `python3 -B benchmarks/contract-screen/screen.py score`.
The freeze pins the model cache revision, Python version, binary, task order,
scripts and data hashes. The receipt manifest detects local drift.
