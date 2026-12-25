"""Freeze, collect and replay a paired, manual 9B verification screen."""

import argparse
import json
import os
import subprocess
import sys
from collections import Counter
from pathlib import Path

from isolation import check, verify_isolation
from suite import HERE, ROOT, load, sha
from tasks import TASKS
from trial import (
    BINARY,
    FLAGS,
    MLX,
    MODEL,
    PILOT,
    SECONDS,
    TOKENS,
    audit_needed,
    draw,
    require,
    validate,
    verdict,
)

BASE = ROOT / ".mlx-swarm/experiments/contract-v1"
LOCK = BASE / "freeze.json"
OUT = BASE / "draw"
ARMS = ("single", "probes", "selective")


def save(path, data):
    with path.open("x") as f:
        json.dump(data, f, indent=2, allow_nan=False)
        f.write("\n")


def model_revision():
    cache = Path(
        os.environ.get(
            "HF_HUB_CACHE", Path(os.environ.get("HF_HOME", Path.home() / ".cache/huggingface")) / "hub"
        )
    )
    hub = cache / ("models--" + MODEL.replace("/", "--"))
    revision = (hub / "refs/main").read_text().strip()
    snapshot = hub / "snapshots" / revision
    require(
        (snapshot / "config.json").is_file() and any(snapshot.glob("*.safetensors")), "missing cached model"
    )
    return revision


def freeze(data):
    files = [
        BINARY,
        MLX,
        HERE / "upstream.sha256",
        HERE / "run.sh",
        *(
            HERE / name
            for name in (
                "tasks.py",
                "controls.py",
                "fetch.py",
                "suite.py",
                "trial.py",
                "isolation.py",
                "screen.py",
            )
        ),
        *(PILOT / name for name in ("run_pilot.py", "check_results.py", "calibrate_auditor.py")),
    ]
    return {
        "inputs": {str(p.relative_to(ROOT)): sha(p) for p in files},
        "model": MODEL,
        "model_revision": model_revision(),
        "flags": FLAGS,
        "python": sys.version,
        "tasks": list(TASKS),
        "hidden": {k: len(v) for k, v in data.items()},
        "probes": sum(len(t.probes) for t in TASKS.values()),
    }


def verify_controls(data):
    source = (HERE / "controls.py").read_text()
    for name, task in TASKS.items():
        reference = source + "\nsolve = " + name.replace("-", "_")
        require(
            check(reference, [task.visible, *task.probes, *data[name]]) == "pass",
            f"{name} isolated reference failed",
        )
        partial = task.source(f"return {task.visible[1]!r}")
        require(check(partial, [task.visible]) == "pass", f"{name} visible control failed")
        for label, cases in (("visible", [task.visible]), ("probe", task.probes), ("hidden", data[name])):
            require(check(task.files()["logic.py"], cases) == "fail", f"{name} {label} buggy control")
            if label != "visible":
                require(check(partial, cases) == "fail", f"{name} {label} partial control")


def verify_lock(data):
    require(json.loads(LOCK.read_bytes()) == freeze(data), "frozen inputs changed")


def on_ac():
    require(
        "AC Power" in subprocess.check_output(["pmset", "-g", "batt"], text=True),
        "power disconnected, stopping",
    )


def receipts(folder):
    return {str(path.relative_to(folder)): sha(path) for path in sorted(folder.glob("*/*")) if path.is_file()}


def collect():
    OUT.mkdir()
    for name in TASKS:
        on_ac()
        folder = OUT / name
        row = draw(name, folder)
        save(folder / "decision.json", row)
        print(name, row["status"], flush=True)
    verify_lock(load(BASE / "upstream"))
    save(OUT / "complete.json", {"lock": sha(LOCK), "files": receipts(OUT)})


def score_row(row, folder, cases):
    name = row["task_id"]
    task = TASKS[name]
    if row["status"] == "timeout":
        require(row["exit"] == 124 and not row["files_changed"], "invalid timeout")
        return row
    source = validate(row, folder)
    if source is None:
        require(row["status"] == "no_patch", "missing application")
        return row
    require(row["status"] == "applied" and check(source, [task.visible]) == "pass", "invalid visible result")
    require(check(source, task.probes) == row["probes"], "probe replay changed")
    selected = row["probes"] == "pass" and audit_needed(source)
    audit = row["audit"]
    status = verdict(audit)
    require((status != "skipped") == selected, "incorrect audit selection")
    require("response" in audit or status in ("budget", "unavailable", "skipped"), "missing response")
    if selected:
        cap = min(512, TOKENS - row["charged"])
        budget = cap <= 0 or row["seconds"] + row["probe_s"] >= SECONDS
        require((status == "budget") == budget, "incorrect audit budget")
        if not budget:
            require(audit.get("response", {}).get("completion_tokens", 0) <= cap, "over audit budget")
            require(
                audit["cap"] == cap and status in ("unavailable", "approved", "vetoed"),
                "invalid audit receipt",
            )
    return dict(row, hidden=check(source, cases), review=status)


def decision(row, arm):
    if row["status"] != "applied":
        return row["status"]
    if row["seconds"] > SECONDS:
        return "budget"
    if arm == "single":
        return "accept"
    if row["seconds"] + row["probe_s"] > SECONDS:
        return "budget"
    if row["probes"] != "pass":
        return "probe_block" if row["probes"] == "fail" else "probe_unknown"
    if arm == "probes":
        return "accept"
    if row["seconds"] + row["extra_s"] > SECONDS:
        return "budget"
    return {
        "skipped": "accept",
        "approved": "accept",
        "vetoed": "audit_block",
        "unavailable": "audit_unknown",
        "budget": "budget",
    }[row["review"]]


def ratio(n, d):
    return round(n / d, 4) if d else None


def summarize(rows, arm):
    decisions = [decision(row, arm) for row in rows]
    pairs = [(d, r["hidden"]) for d, r in zip(decisions, rows) if r["status"] == "applied"]
    accepted = [h for d, h in pairs if d == "accept"]
    blocked = [h for d, h in pairs if d != "accept"]
    detected = sum(h == "fail" and d in ("probe_block", "audit_block") for d, h in pairs)
    bad = sum(h == "fail" for d, h in pairs)
    solved = accepted.count("pass")
    time_key = {"probes": "probe_s", "selective": "extra_s"}.get(arm)
    seconds = sum(r["seconds"] + r.get(time_key, 0) for r in rows)
    calls = [r for r in rows if arm == "selective" and r.get("review") not in (None, "skipped")]
    usage = [r["completion_tokens"] for r in rows]
    usage.extend(
        r["audit"].get("response", {}).get("completion_tokens") or None
        for r in calls
        if r["review"] != "budget"
    )
    unknown = sum(h not in ("pass", "fail") for d, h in pairs)
    return {
        "decisions": dict(Counter(decisions)),
        "solved": solved,
        "seconds": round(seconds, 3),
        "tasks": len(rows),
        "pinned_applications": len(pairs),
        "verified_per_minute": ratio(60 * solved, seconds),
        "accepted": len(accepted),
        "false_accepts": accepted.count("fail"),
        "correct_blocked": blocked.count("pass"),
        "incorrect_blocked": blocked.count("fail"),
        "blocked": len(blocked),
        "unknown_hidden": unknown,
        "incorrect_candidates": bad,
        "detected": detected,
        "detection_rate": ratio(detected, bad) if not unknown else None,
        "precision": ratio(solved, len(accepted)) if not unknown else None,
        "wrong_block_rate": ratio(blocked.count("pass"), len(blocked)) if not unknown else None,
        "completion_tokens": sum(usage) if None not in usage else None,
        "selected_reviews": len(calls),
        "reviews": dict(Counter(r["review"] for r in calls)),
        "unavailable_rate": ratio(sum(r["review"] in ("budget", "unavailable") for r in calls), len(calls)),
    }


def score(data):
    done = json.loads((OUT / "complete.json").read_bytes())
    require(done == {"lock": sha(LOCK), "files": receipts(OUT)}, "changed receipts or lock")
    rows = []
    for name in TASKS:
        folder = OUT / name
        row = json.loads((folder / "decision.json").read_bytes())
        require(row["task_id"] == name, "task mismatch")
        rows.append(score_row(row, folder, data[name]))
    require(done["files"] == receipts(OUT), "receipts changed during replay")
    return {
        "scope": "paired shadow decisions only",
        "lock": done["lock"],
        "arms": {arm: summarize(rows, arm) for arm in ARMS},
        "tasks": [
            {
                "name": r["task_id"],
                "hidden": r.get("hidden"),
                "probes": r.get("probes"),
                "review": r.get("review"),
                "decisions": {a: decision(r, a) for a in ARMS},
            }
            for r in rows
        ],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["freeze", "preflight", "collect", "score"])
    parser.add_argument("--wall-power", action="store_true")
    args = parser.parse_args()
    verify_isolation()
    data = load(BASE / "upstream")
    if args.action == "freeze":
        require(not LOCK.exists(), "already frozen")
        verify_controls(data)
        save(LOCK, freeze(data))
    verify_lock(data)
    print(
        f"{len(data)} tasks, {sum(map(len, data.values()))} hidden cases, lock {sha(LOCK)}", file=sys.stderr
    )
    if args.action == "collect":
        if not args.wall_power:
            parser.error("manual wall-power confirmation required")
        on_ac()
        collect()
    elif args.action == "score":
        print(json.dumps(score(data), indent=2))
    elif args.action == "preflight":
        require(not OUT.exists(), "output already exists")
        verify_controls(data)


if __name__ == "__main__":
    main()
