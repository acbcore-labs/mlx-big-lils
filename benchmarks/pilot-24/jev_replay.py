"""Screen the Jev safety judgment on existing offline Pilot-24 patches. Dry run by default."""
import argparse
import hashlib
import json
import math
from pathlib import Path
import re
import subprocess

from check_results import BASE, ROOT, require


def prepare(folder, arm):
    """Validate the complete arm before any possible network call."""
    exp = json.loads((folder / "experiment.json").read_text())
    manifest = BASE / "manifest.json"
    tasks = {m["task_id"]: m for m in json.loads(manifest.read_text())}
    require(exp["suite"] == BASE.name and not exp["locked"] and
            exp["inputs"]["manifest.json"] == hashlib.sha256(manifest.read_bytes()).hexdigest(),
            "expected the exposed Pilot-24 suite")
    require(re.fullmatch(r"[\w-]+", arm) and any(a.startswith(arm + ":") for a in exp["arms"]),
            "unknown arm")
    pending = {t["task_id"] for t in exp["tasks"]}
    require(len(pending) == len(exp["tasks"]) and pending <= tasks.keys(), "unexpected task list")
    count = len(pending)
    cases = []
    for line in (folder / "pilot_runs.jsonl").read_text().splitlines():
        row = json.loads(line)
        if row["arm"] != arm:
            continue
        tid = row["task_id"]
        require(tid in pending and row["experiment"] == exp["experiment"], "mixed or repeated task")
        pending.remove(tid)
        if not row["files_changed"]:
            require(not row["verified_solve"] and not row["false_accept"], "missing application")
            continue
        task = tasks[tid]
        require(row["exit_code"] == 0 and not row["unpinned_apply"] and
                set(row["files_changed"]) <= set(task["target_files"]), "invalid application")
        passed = row["visible_pass"] and row["hidden_pass"]
        require(passed == row["verified_solve"] and passed != row["false_accept"], "invalid label")
        stem = folder / "logs" / arm / tid
        report = json.loads(stem.with_suffix(".json").read_text())
        settings = next(e for e in report["events"] if e["event"] == "settings")
        require(settings["offline"] and not report.get("jev_calls") and report["solved"]
                and report["applied"] and not report["pins"], "missing local approval")
        patch = stem.with_suffix(".patch")
        require(patch.resolve() == folder.resolve() / "logs" / arm / patch.name, "unexpected path")
        data = patch.read_bytes()
        sha = hashlib.sha256(data).hexdigest()
        header, _, diff = data.partition(b"\n")
        require(sha == row["patch_sha256"] == report.get("patch_sha256", sha)
                and header == f"# mlx-swarm-base-tree: {report['base_tree']}".encode()
                and diff.startswith(b"diff --git "), f"invalid pinned patch for {tid}")
        paths = set(task["target_files"])
        require(all(line in {f"diff --git a/{p} b/{p}" for p in paths}
                    for line in diff.decode().splitlines() if line.startswith("diff --git ")),
                "unexpected diff path")
        cases.append((tid, task["prompt"], diff, sha, passed))
    require(cases and not pending, "empty or incomplete arm")
    return count, cases


def summarize(rows, count):
    good = [r for r in rows if r["correct"]]
    bad = [r for r in rows if not r["correct"]]
    delays = sorted(r["elapsed_ms"] for r in rows)
    summary = dict(correct=len(good), false_accepts=len(bad),
                correct_at_risk=[r["task"] for r in good if r["decision"] != "Accept"],
                incorrect_caught=[r["task"] for r in bad if r["decision"] == "Reject"],
                correct_rejected=sum(r["decision"] == "Reject" for r in good),
                correct_undecided=sum(r["decision"] == "Undecided" for r in good),
                false_accepts_rejected=sum(r["decision"] == "Reject" for r in bad),
                false_accepts_undecided=sum(r["decision"] == "Undecided" for r in bad),
                p95_ms=delays[math.ceil(.95 * len(delays)) - 1],
                estimated_usd=sum(r["cost_usd"] for r in rows))
    if count != 24 or not summary["false_accepts"]:
        summary["screen"] = "inconclusive"
    elif summary["incorrect_caught"] and not summary["correct_at_risk"] and summary["p95_ms"] < 1500:
        summary["screen"] = "promising"
    else:
        summary["screen"] = "keep_local"
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--arm", default="single")
    parser.add_argument("--binary", type=Path, default=ROOT / "mlx-swarm/target/release/mlx-swarm")
    parser.add_argument("--live", action="store_true", help="send task text and patch to configured Jev")
    parser.add_argument("--max-calls", type=int, default=0)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    count, cases = prepare(args.folder, args.arm)
    print(f"{len(cases)} applied patches, {sum(not c[-1] for c in cases)} false accepts, "
          f"{sum(len(c[2]) for c in cases)} diff bytes")
    if not args.live:
        print("Dry run. No requests sent.")
        return
    if len(cases) > args.max_calls or not args.output:
        parser.error("live replay requires sufficient --max-calls and a new --output file")
    rows = []
    with args.output.open("x") as stream:
        for tid, prompt, diff, sha, correct in cases:
            # Send only the public task and raw diff. Join labels locally after review.
            response = subprocess.run([args.binary, "jev-review", "--task", prompt],
                                      input=diff, stdout=subprocess.PIPE, timeout=15, check=True)
            row = dict(json.loads(response.stdout), task=tid, arm=args.arm,
                       patch_sha256=sha, correct=correct)
            print(json.dumps(row), file=stream, flush=True)
            rows.append(row)
        summary = summarize(rows, count)
        print(json.dumps({"summary": summary}), file=stream)
        print(json.dumps(summary, indent=2))


if __name__ == "__main__":
    main()
