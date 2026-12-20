"""Check local offline pilot receipts before comparing experiments."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import shlex

BASE = Path(__file__).resolve().parent
ROOT = BASE.parents[1]


def require(ok, message):
    if not ok:
        raise ValueError(message)


def check_report(row, report, flags):
    label = f"{row['arm']}/{row['task_id']}"
    events = report["events"]
    settings = next((e for e in events if e["event"] == "settings"), {})
    require(settings.get("offline"), f"{label} missing offline setting")
    require(report["applied"] == bool(row["files_changed"]), f"{label} application mismatch")
    require(row["completion_tokens"] == report["completion_tokens"], f"{label} usage mismatch")
    for option, key in [("--budget-tokens", "tokens"), ("--budget-seconds", "seconds")]:
        if option in flags:
            limit = int(flags[flags.index(option) + 1])
            require(limit == report["limits"][key], f"{label} wrong {key} limit")
    if "--strategy" in flags:
        require(report["strategy"].lower() == flags[flags.index("--strategy") + 1],
                f"{label} strategy mismatch")
    cap = report["limits"]["tokens"]
    require(not cap or report["charged_tokens"] <= cap, f"{label} over token limit")
    if "--caller-check" in flags:
        require(settings.get("caller_check"), f"{label} caller check missing")
    if report["applied"]:
        require(report["solved"], f"{label} unapproved application")
        phases = [(e["phase"], e["exit"]) for e in events if e["event"] == "verification"]
        expected = ["candidate", "final_replay"]
        if settings.get("caller_check") or settings.get("tdd"):
            reds = [i for i, (phase, _) in enumerate(phases) if phase == "regression_red"]
            require(reds and phases[reds[-1]][1] in (1, 101, 134), f"{label} missing failing base check")
            phases = phases[reds[-1] + 1:]
            expected = ["candidate", "regression_green", "final_replay"]
        for step in expected:
            for i, (phase, code) in enumerate(phases):
                if phase == step and code == 0:
                    phases = phases[i + 1:]
                    break
            else:
                raise ValueError(f"{label} missing or out-of-order {step}")


def check_results(folder, suite, binary):
    experiment = json.loads((folder / "experiment.json").read_text())
    inputs = [(suite / name, sha) for name, sha in experiment["inputs"].items()]
    inputs.append((binary, experiment["binary_sha256"]))
    for path, digest in inputs:
        require(hashlib.sha256(path.read_bytes()).hexdigest() == digest, f"changed input {path}")
    arms = {spec.split(":", 1)[0]: shlex.split(spec.split(":", 1)[1]) for spec in experiment["arms"]}
    tasks = {task["task_id"]: task for task in experiment["tasks"]}
    pending = {(arm, task) for arm in arms for task in tasks}
    rows = [json.loads(line) for line in (folder / "pilot_runs.jsonl").read_text().splitlines()]
    with (folder / "measurements.csv").open() as stream:
        metrics = list(csv.DictReader(stream))
    require(rows and len(metrics) == len(rows), "missing task metrics")
    required = {"experiment", "binary_sha256", "task_id", "arm", "verified_solve",
                "false_accept", "unpinned_apply", "elapsed_s", "completion_tokens"}
    require(required.issubset(metrics[0]), "incomplete metrics header")
    for row, metric in zip(rows, metrics):
        arm, task = row["arm"], row["task_id"]
        require((arm, task) in pending, "unexpected or duplicate result")
        pending.remove((arm, task))
        require(row["experiment"] == experiment["experiment"], "mixed experiments")
        values = dict(row, binary_sha256=experiment["binary_sha256"])
        for key, value in metric.items():
            require(value == ("" if values[key] is None else str(values[key])), f"CSV mismatch {key}")
        changed = set(row["files_changed"])
        outside = changed.difference(tasks[task]["target_files"])
        applied = bool(changed) and row["exit_code"] == 0
        passed = row["visible_pass"] and row["hidden_pass"] and not outside
        require(row["verified_solve"] == (applied and passed), "incorrect solve")
        require(row["false_accept"] == (applied and not passed), "incorrect false accept")
        require(row["unpinned_apply"] == bool(outside or (changed and not applied)), "incorrect scope")
        log = folder / "logs" / arm / f"{task}.json"
        if not row["timed_out"] or log.exists():
            check_report(row, json.loads(log.read_text()), arms[arm])
    require(not pending, "incomplete experiment")
    return len(rows), sum(r["timed_out"] for r in rows)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--suite", type=Path, default=BASE)
    parser.add_argument("--binary", type=Path, default=ROOT / "mlx-swarm/target/release/mlx-swarm")
    args = parser.parse_args()
    count, timeouts = check_results(args.folder, args.suite, args.binary)
    print(f"Checked {count} task rows, including {timeouts} external timeouts")
