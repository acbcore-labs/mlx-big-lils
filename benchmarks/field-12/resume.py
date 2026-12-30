"""Continue the unfinished suffix of one Field-12 run on a new model server."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import shlex
import shutil
import subprocess

from audit import ROOT, check_arms, require
from check_results import check_report
import run_pilot as pilot


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def remaining(exp, rows):
    order = [(arm, task["task_id"]) for arm in ("single", "adaptive") for task in exp["tasks"]]
    require(0 < len(rows) < len(order), "need a nonempty interrupted run")
    require([(r["arm"], r["task_id"]) for r in rows] == order[:len(rows)],
            "results must be a contiguous prefix of the original run")
    require(all(r["experiment"] == exp["experiment"] for r in rows), "mixed experiments")
    return order[len(rows):]


def resume(previous, dest):
    old = previous / "results"
    out = dest / "results"
    suite = dest / "field"
    binary = ROOT / "mlx-swarm/target/release/mlx-swarm"
    exp = json.loads((old / "experiment.json").read_text())
    check_arms(exp)
    servers = json.loads((dest / "models.json").read_text())
    require(exp["servers"] == servers and exp["suite"] == "field", "different server or suite")
    require(digest(binary) == exp["binary_sha256"] and digest(Path(pilot.__file__)) == exp["runner_sha256"],
            "binary or runner changed")
    tasks = json.loads((suite / "manifest.json").read_text())
    require(exp["tasks"] == tasks and exp["inputs"] == {
        str(f.relative_to(suite)): digest(f) for f in suite.rglob("*") if f.is_file()
    }, "different suite contents")
    by_id = {t["task_id"]: t for t in tasks}
    flags = {a.partition(":")[0]: shlex.split(a.partition(":")[2]) for a in exp["arms"]}
    original = old / "pilot_runs.jsonl"
    data = original.read_bytes()
    require(data.endswith(b"\n") and not (old / "measurements.csv").exists(), "invalid interruption")
    rows = [json.loads(line) for line in data.splitlines()]
    pending = remaining(exp, rows)
    out.mkdir()
    for row in rows:
        stem = Path("logs") / row["arm"] / row["task_id"]
        log = old / stem
        if not row["timed_out"] or log.with_suffix(".json").exists():
            check_report(row, json.loads(log.with_suffix(".json").read_text()), flags[row["arm"]])
        if row["patch_sha256"]:
            require(digest(log.with_suffix(".patch")) == row["patch_sha256"], "changed patch")
        (out / stem).parent.mkdir(parents=True, exist_ok=True)
        for suffix in (".log", ".json", ".patch"):
            if log.with_suffix(suffix).exists():
                shutil.copyfile(log.with_suffix(suffix), (out / stem).with_suffix(suffix))
    exp.setdefault("restarts", []).append(dict(
        after_rows=len(rows), at=datetime.now(timezone.utc).isoformat(),
        prefix_sha256=hashlib.sha256(data).hexdigest(), swap_gb=pilot.read_swap_used_gb()))
    (out / "experiment.json").write_text(json.dumps(exp, indent=2))
    (out / "pilot_runs.jsonl").write_bytes(data)
    print(f"Verified {len(rows)} previous rows. Resuming {len(pending)} remaining trials.")
    for arm, tid in pending:
        require("AC Power" in subprocess.check_output(["pmset", "-g", "batt"], text=True),
                "power disconnected")
        row = pilot.run_task(str(binary), arm, flags[arm], by_id[tid], exp["timeout"],
                             out / "logs" / arm / (tid + ".log"), suite, discover=True)
        row.update(experiment=exp["experiment"], server_profile=servers["profile"],
                   deep_model=servers["deep_model"])
        with (out / "pilot_runs.jsonl").open("a") as stream:
            stream.write(json.dumps(row) + "\n")
        rows.append(row)
        print(arm, tid, row["failure_stage"], row["elapsed_s"])
    require(digest(binary) == exp["binary_sha256"] and
            all(digest(suite / path) == value for path, value in exp["inputs"].items()),
            "suite or binary changed during run")
    pilot.write_measurements(rows, out / "measurements.csv", exp["binary_sha256"])
    card = out / "SCORECARD.md"
    pilot.write_scorecard(rows, card, servers, exp["swap_gb"])
    breaks = ", ".join(str(s["after_rows"]) for s in exp["restarts"])
    card.write_text(f"**Interrupted comparison.** Server restarted after row(s) {breaks}.\n\n"
                    + card.read_text())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("previous", type=Path)
    parser.add_argument("dest", type=Path)
    parser.add_argument("--wall-power", required=True, action="store_true")
    args = parser.parse_args()
    resume(args.previous, args.dest)
