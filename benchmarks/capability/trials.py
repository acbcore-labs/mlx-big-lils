"""A frozen Field schedule and self-checking per-task receipts."""
import json
import math
from pathlib import Path
import random
import time

from inputs import (BASE, CONFIG, PORT, SUITE, V2_SHA256, cache, digest, encode, environment,
                    fingerprint, require, save, sha, sources)
from metrics import classify, comparisons, score, stop_reason
from check_results import check_report
from run_pilot import run_task


def schedule(tasks, arms, repeat=0):
    ids = sorted(t["task_id"] for t in tasks)
    require(len(ids) == len(set(ids)) and len(set(arms)) == len(arms), "duplicate trial")
    random.Random(CONFIG["seed"]).shuffle(ids)
    return [dict(task_id=tid, arm=arm, repeat=repeat) for i, tid in enumerate(ids)
            for arm in (arms[::-1] if (i+repeat) % 2 else arms)]


def options(arm):
    endpoint = f"127.0.0.1:{PORT}"
    flags = ["--strategy", "single", "--apply", "--offline", "--env-file", "/dev/null",
             "--deep-url", endpoint, "--fast-url", endpoint, "--no-auditor", "--no-auto-tier",
             "--workers", "1", "--thinking", "off", "--max-swap-mb", "4096",
             "--max-repairs", "2", "--budget-seconds", "90", "--budget-tokens", "2048"]
    assisted = arm in {"B", "C", "D", "E", "direct", "existing", "grounded"}
    evidence = {"A":"map", "B":"diagnostic", "C":"repository", "D":"repository",
                "E":"repository", "repository":"repository", "direct":"repository",
                "existing":"repository", "grounded":"repository"}
    if arm in evidence:
        flags += ["--evidence-policy", evidence[arm]]
    if arm in ("direct", "existing", "grounded"):
        flags += ["--planning-policy", arm]
    elif arm in ("D", "E"):
        flags += ["--planning-policy", "grounded"]
    if arm in ("E", "function"):
        flags += ["--edit-mode", "function"]
    return dict(flags=flags, discover=not assisted, partition="assisted" if assisted else "autonomous",
                suite="field", binary="baseline" if arm == "baseline" else "candidate")


def experiment_order(name, tasks):
    """Freeze all three ladder repetitions before observing any outcome."""
    arms = CONFIG["experiments"][name]
    repetitions = 3 if name == "ladder" else 1
    return [trial for rep in range(repetitions) for trial in schedule(tasks, arms, rep)]


def planned(spec, rows):
    """Only the follow-up mechanism experiments select repeats by first-round gain."""
    order = spec["order"]
    if spec["name"] in ("baseline", "ladder") or len(rows) < len(order):
        return order
    selected = set()
    for pair in comparisons(spec["name"], rows[:len(order)]):
        if pair["material"]:
            selected.update(pair["arms"])
    arms = [a for a in spec["definition"]["experiments"][spec["name"]] if a in selected]
    return order + [item for repetition in (1, 2) for item in schedule(spec["tasks"], arms, repetition)]


def assignment(task, arm):
    if arm in ("D", "E"):
        from contracts import EXAMPLES
        return dict(task, prompt=task["prompt"] + "\nAdditional public behavioral examples:\n" +
                    EXAMPLES[task["task_id"]])
    return task


def manifest(folder, name):
    require(fingerprint(SUITE) == V2_SHA256, "Field inputs changed")
    arms = CONFIG["experiments"][name]
    choices = {arm: options(arm) for arm in arms}
    tasks = json.loads((SUITE/"manifest.json").read_bytes())
    return dict(definition=CONFIG, name=name, choices=choices, baseline=BASE,
                tasks=tasks, order=experiment_order(name, tasks), inputs=sources(), environment=environment(),
                model=cache("9b"), binaries={c["binary"]: digest(folder/c["binary"]) for c in choices.values()},
                suites={c["suite"]: fingerprint(folder/c["suite"]) for c in choices.values()})


def read(file):
    return json.loads(file.read_bytes())


def freeze(folder, name):
    spec = manifest(folder, name)
    save(folder/"experiment.json", spec)
    save(folder/"checkpoint.json", dict(experiment=digest(folder/"experiment.json"), trials=[],
                                        active=None, sessions=[]))
    return spec


def validate_row(row, trial):
    require(all(row[k] == v for k, v in trial.items()), "duplicate or unexpected trial")
    for key in ("prompt_tokens", "completion_tokens", "charged_tokens", "attempts",
                "peak_host_used_mb", "inference_ms", "elapsed_s"):
        n = row[key]
        require(type(n) in (int, float) and math.isfinite(n) and n >= 0, f"missing {key}")
    require(row["elapsed_s"] > 0 and row["peak_host_used_mb"] and row["completion_complete"] is True
            and row["swap_delta_gb"] is not None, "missing usage or host telemetry")
    require(len(row["samples"]) == 2 and all(type(s["ac"]) is bool and s["pressure"] > 0
            and math.isfinite(s["swap_gib"]) and s["swap_gib"] >= 0 for s in row["samples"]),
            "missing pressure samples")
    require(row["hidden_exposed"] is False, "hidden-test exposure")
    require(row["verdict"] in ("approved", "abstained", "rejected"), "unknown decision")
    approved = row["verdict"] == "approved"
    solved = approved and row["visible_pass"] and row["hidden_pass"] and not row["unpinned_apply"]
    require(row["verified_solve"] is solved and row["false_accept"] is (approved and not solved)
            and row["first_attempt_solve"] is (solved and row["attempts"] == 1),
            "contradictory scoring")


def receipt(folder, trial, choice):
    raw = read(folder/"result.json")
    row = raw["row"]
    log = (folder/"agent.log").read_text()
    report = read(folder/"agent.json")
    require(report["schema"] == 2, "missing schema 2 telemetry")
    check_report(row, report, choice["flags"])
    events = report["events"]
    settings, = (e for e in events if e["event"] == "settings")
    flags = choice["flags"]
    limit = int(flags[flags.index("--max-repairs")+1])
    require(settings["workers"] == 1 and settings["attempt_limit"] == limit
            and not settings["allow_test_edits"] and not settings["mutation_floor_pct"]
            and settings["spec_probe"] == ("--spec-probe" in flags), "unmatched worker policy")
    calls = [e for e in events if e["event"] == "inference"]
    attempts = [e for e in events if e["event"] == "attempt"]
    require(row["attempts"] == len(attempts) <= limit and all(e["tier"] == "deep" and
            e["model"] == "default_model" for e in calls), "unmatched attempts or tier")
    information_condition(trial["arm"], calls)
    require(calls or row["context_rejections"] or "error" in report, "missing inference evidence")
    require(row["peak_host_used_mb"] == report["peak_host_used_mb"], "changed memory measurement")
    if row["verdict"] in ("approved", "abstained"):
        require(row["patch_sha256"] == digest(folder/"agent.patch"), "missing or altered patch")
    row.update(repeat=trial["repeat"], samples=raw["samples"], partition=choice["partition"],
               hidden_exposed=len(raw["checkouts"]) != 2 or any("test_hidden.py" in c for c in raw["checkouts"]), charged_tokens=report["charged_tokens"],
               inference_ms=sum(e["elapsed_ms"] for e in calls),
               wall_exhausted=row["timed_out"] or "wall-clock budget exhausted" in log
               or (report["seconds"] >= 90 and not row["verified_solve"]))
    validate_row(row, trial)
    row["failure"] = classify(row, events)
    return row


def information_condition(arm, calls):
    """Check the A/B prompt sections recorded for worker inference calls."""
    if arm not in ("A", "B"):
        return
    for call in calls:
        if call["role"] in ("whole", "region", "patch"):
            sections = {s["name"] for s in call["sections"]}
            require("visible_tests" not in sections and ("baseline" in sections) == (arm == "B"),
                    "wrong information condition")


def audit(folder, spec, state, evaluator=receipt):
    require(state["experiment"] == sha(encode(spec)), "changed experiment definition")
    rows = []
    for i, record in enumerate(state["trials"]):
        order = planned(spec, rows)
        require(i < len(order), "duplicate trials")
        trial = order[i]
        require(record["trial"] == trial, "non-contiguous or duplicate trials")
        path = folder/f"trial-{i:03d}"
        require(record["files"] == files(path), "changed trial evidence")
        row = evaluator(path, trial, spec["choices"][trial["arm"]])
        require(record["row"] == row, "changed result")
        rows.append(row)
    return rows


def files(path):
    require(path.is_dir() and not path.is_symlink(), "missing trial folder")
    return {f.name: digest(f) for f in path.iterdir()}


def complete(folder, spec, state, evaluator=receipt):
    i = len(state["trials"])
    trial = planned(spec, [r["row"] for r in state["trials"]])[i]
    path = folder/f"trial-{i:03d}"
    row = evaluator(path, trial, spec["choices"][trial["arm"]])
    state["trials"].append(dict(trial=trial, files=files(path), row=row))
    state["active"] = None
    save(folder/"checkpoint.json", state)
    return row


def restore(folder):
    spec = read(folder/"experiment.json")
    require(spec == manifest(folder, spec["name"]), "changed source, model, suite or environment")
    state = read(folder/"checkpoint.json")
    rows = audit(folder, spec, state)
    require(state["active"] is None, "interrupted trial without complete telemetry")
    return spec, state, rows


def report(folder):
    try:
        spec, state, rows = restore(folder)
        result = score(spec["name"], rows, len(planned(spec, rows)))
        result.update(experiment=state["experiment"], sessions=state["sessions"],
                      model=spec["model"]["revision"], partitions={
                          k: v["partition"] for k, v in spec["choices"].items()})
        return result
    except (KeyError, OSError, ValueError, TypeError, IndexError, StopIteration) as e:
        result = dict(outcome="INVALID", reason=str(e), promotion=False)
        if (folder/"checkpoint.json").is_file():
            try:
                state = read(folder/"checkpoint.json")
                result.update(interrupted=state["active"], sessions=state["sessions"],
                              completed=len(state["trials"]))
            except (ValueError, TypeError, KeyError):
                pass
        return result


def check_public(repo, cmd, initial, public):
    actual = {f.name: digest(f) for f in repo.iterdir() if f.name not in (".git", ".mlx-swarm")}
    require("test_hidden.py" not in actual and not any("test_hidden" in arg for arg in cmd)
            and not any("reference" in name or "hidden" in name for name in actual),
            "hidden-test exposure")
    if initial:
        require(actual == files(public), "unexpected files in model checkout")
    require(actual.get("test_visible.py") == digest(public/"test_visible.py"), "test changed")
    return actual


def perform(folder, spec, state, before, sample):
    i = len(state["trials"])
    trial = planned(spec, [r["row"] for r in state["trials"]])[i]
    arm, tid = trial["arm"], trial["task_id"]
    choice = spec["choices"][arm]
    suite = folder/choice["suite"]
    require(fingerprint(suite) == spec["suites"][choice["suite"]], "changed task inputs")
    require(digest(folder/choice["binary"]) == spec["binaries"][choice["binary"]], "changed binary")
    task = next(t for t in read(suite/"manifest.json") if t["task_id"] == tid)
    require(task["prompt"] == next(t for t in spec["tasks"] if t["task_id"] == tid)["prompt"],
            "task prompt changed")
    task = assignment(task, arm)
    path = folder/f"trial-{i:03d}"
    path.mkdir()
    start = time.monotonic()
    state["active"] = dict(trial=trial, start=time.time(), before=before)
    save(folder/"checkpoint.json", state)
    checks = []
    def inspect(repo, cmd, initial):
        checks.append(check_public(repo, cmd, initial, suite/"tasks"/tid/"buggy"))
    try:
        row = run_task(str(folder/choice["binary"]), arm, choice["flags"], task, 100,
                       path/"agent.log", suite, choice["discover"], checkout_check=inspect)
        after = sample()
        save(path/"result.json", dict(row=row, samples=[before, after], checkouts=checks))
        return complete(folder, spec, state)
    finally:
        if state["active"]:
            state["active"].update(elapsed_s=time.monotonic()-start, evidence=str(path),
                                   token_usage="unknown")
            if (path/"result.json").exists():
                row = read(path/"result.json")["row"]
                state["active"].update(timed_out=row["timed_out"], known_completion_tokens=row["completion_tokens"],
                                       token_usage="complete" if row.get("completion_complete") else "unknown")
                if (path/"agent.json").exists():
                    agent = read(path/"agent.json")
                    state["active"].update(charged_tokens=agent.get("charged_tokens"), error=agent.get("error"),
                                           inference_ms=sum(e.get("elapsed_ms", 0) for e in agent["events"]
                                                            if e["event"] == "inference"))
            save(folder/"checkpoint.json", state)
