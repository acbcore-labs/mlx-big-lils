"""Verify one paired Field experiment and replay its applications without inference."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile

import replay
from prepare import HERE, review_probe
from restrict import PREFIX, stage

sys.path.insert(0, str(HERE.parent / "pilot-24"))
from check_results import ROOT, check_results, require
from run_pilot import check_oracle


def check_arms(exp):
    port = exp["servers"]["port"]
    endpoint = f"127.0.0.1:{port}"
    common = ["--no-auditor", "--deep-url", endpoint, "--fast-url", endpoint,
              "--apply", "--offline", "--no-auto-tier", "--workers", "2", "--max-repairs", "2",
              "--budget-seconds", "90", "--budget-tokens", "2048"]
    require(exp["discover"] and not exp["locked"] and exp["timeout"] == 100, "wrong trial settings")
    require([shlex.split(spec) for spec in exp["arms"]] ==
            [[f"{name}:--strategy", name] + common for name in ("single", "adaptive")],
            "expected matched single and adaptive arms with planning")


def replay_patch(suite, tasks, task, patch, row):
    """Retest the selected edit against pristine tests, including same-module siblings."""
    target, = task["target_files"]
    siblings = [t for t in tasks if t["project"] == task["project"] and t != task
                and t["target_files"] == [target]]
    failures = []
    with tempfile.TemporaryDirectory() as temp:
        repo = Path(temp)
        base = suite / "tasks" / task["task_id"] / "buggy"
        shutil.copytree(base, repo, dirs_exist_ok=True)
        allowed = {f.name for f in base.iterdir()}
        changed = set(row["files_changed"])
        require(changed <= allowed, "unexpected file outside the prepared checkout")
        includes = ["--include=" + name for name in sorted(allowed)]
        subprocess.run(["git", "apply", *includes, "--whitespace=nowarn", "-"],
                       input=patch.read_bytes(), cwd=repo, timeout=5, check=True)
        require({f.name for f in repo.iterdir()} == allowed and
                all(f.is_file() and not f.is_symlink() for f in repo.iterdir()), "unexpected patch layout")
        require(changed == {f for f in allowed if (repo / f).read_bytes() != (base / f).read_bytes()},
                "replayed patch does not match changed files")
        # Score scope using the original application. Always restore the trusted
        # tests for replay, even when the submitted diff changed a test itself.
        extra = changed - {target}
        blank_only = all((repo / f).read_bytes().rstrip(b"\n") ==
                         (base / f).read_bytes().rstrip(b"\n") for f in extra)
        for case in [task, *siblings]:
            folder = suite / "tasks" / case["task_id"]
            for group in ("visible", "hidden"):
                test = f"test_{group}.py"
                src = folder / "buggy" / test if group == "visible" else folder / test
                shutil.copyfile(src, repo / test)
                result = check_oracle(case[group + "_oracle"], repo, {}, 10)
                (repo / test).unlink()
                require(result.returncode in (0, 1), f"{case['task_id']} replay exit {result.returncode}")
                if case == task:
                    require((result.returncode == 0) == row[group + "_pass"],
                            f"{row['arm']}/{task['task_id']} {group} result changed on replay")
                elif result.returncode:
                    failures.append(case["task_id"] + "/" + group)
        probe_pass = None
        if task["task_id"] != replay.TASK:
            function = task["task_id"].split("_", 1)[1]
            (repo / "probe.py").write_text(review_probe(target, function))
            result = check_oracle(PREFIX + "python3 -ESB probe.py", repo, {}, 10)
            require(result.returncode in (0, 1), f"probe exit {result.returncode}")
            probe_pass = result.returncode == 0
    return dict(extra_files=len(extra), extra_newlines_only=blank_only if extra else None,
                siblings_checked=len(siblings), sibling_failures=" ".join(failures),
                probe_pass=probe_pass)


def diagnostics(row, report, task, log):
    events = report["events"]
    settings = next(e for e in events if e["event"] == "settings")
    require(settings["planner"] and settings["workers"] == 2 and settings["attempt_limit"] == 2,
            "unexpected planner or worker settings")
    selected = {f for e in events if e["event"] == "targets" for f in e["files"]}
    require(row["located_all"] == set(task["target_files"]).issubset(selected), "wrong location result")
    attempts = [e for e in events if e["event"] == "attempt"]
    require(len(attempts) == row["attempts"], "wrong attempt count")
    failed = [e["diff_id"] for e in events if e["event"] == "attempt_result" and not e["passed"]
              and e.get("diff_id")]
    return dict(selected_files=len(selected), charged_tokens=report["charged_tokens"],
                repeated_failed_diffs=len(failed) - len(set(failed)),
                wall_exhausted="error: wall-clock budget exhausted" in log)


def check_restarts(exp, data):
    """A restart must preserve every recorded byte through its checkpoint."""
    lines = data.splitlines(keepends=True)
    last = 0
    for checkpoint in exp.get("restarts", []):
        count = checkpoint["after_rows"]
        require(last < count < len(lines), "incorrect restart boundary")
        require(hashlib.sha256(b"".join(lines[:count])).hexdigest() == checkpoint["prefix_sha256"],
                "pre-restart results changed")
        last = count


def audit(folder, binary):
    results = folder / "results"
    exp = json.loads((results / "experiment.json").read_text())
    check_arms(exp)
    require(exp["servers"] == json.loads((folder / "models.json").read_text()), "different server metadata")
    # Rebuild trusted inputs independently. Never execute commands from a run receipt.
    with tempfile.TemporaryDirectory() as temp:
        suite = Path(temp) / "suite"
        if exp["suite"] == "field":
            stage(HERE / "local/suite", suite)
        else:
            require(exp["suite"] == "field-replay", "unexpected suite")
            replay.build(suite)
        tasks = json.loads((suite / "manifest.json").read_text())
        require(exp["tasks"] == tasks, "unexpected task set")
        require(set(exp["inputs"]) == {str(f.relative_to(suite)) for f in suite.rglob("*") if f.is_file()},
                "incomplete input hashes")
        check_results(results, suite, binary)
        by_id = {t["task_id"]: t for t in tasks}
        rows = []
        data = (results / "pilot_runs.jsonl").read_bytes()
        check_restarts(exp, data)
        recorded = [json.loads(line) for line in data.splitlines()]
        require([(r["arm"], r["task_id"]) for r in recorded] ==
                [(arm, t["task_id"]) for arm in ("single", "adaptive") for t in tasks],
                "unexpected trial order")
        for row in recorded:
            require(row["server_profile"] == exp["servers"]["profile"] and
                    row["deep_model"] == exp["servers"]["deep_model"], "different model")
            task = by_id[row["task_id"]]
            stem = results / "logs" / row["arm"] / row["task_id"]
            if stem.with_suffix(".json").is_file():
                report = json.loads(stem.with_suffix(".json").read_text())
                row.update(diagnostics(row, report, task, stem.with_suffix(".log").read_text()))
            if row["files_changed"]:
                row.update(replay_patch(suite, tasks, task, stem.with_suffix(".patch"), row))
            rows.append(row)
        return rows


# Only export metrics. Keep logs, prompts, generated code and diagnostics private.
COLUMNS = ("experiment arm task_id visible_pass hidden_pass verified_solve false_accept unpinned_apply "
           "failure_stage timed_out wall_exhausted located_all selected_files attempts first_attempt_solve "
           "repair_attempts repair_successes repeated_failed_diffs inference_calls inference_failures "
           "completion_complete prompt_tokens completion_tokens charged_tokens elapsed_s peak_host_used_mb "
           "swap_delta_gb extra_files extra_newlines_only siblings_checked sibling_failures probe_pass").split()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path, help="experiment directory containing results/")
    parser.add_argument("--binary", type=Path, default=ROOT / "mlx-swarm/target/release/mlx-swarm")
    parser.add_argument("--csv", type=Path, help="create a new metrics file")
    args = parser.parse_args()
    rows = audit(args.folder, args.binary)
    if args.csv:
        with args.csv.open("x", newline="") as stream:
            writer = csv.DictWriter(stream, fieldnames=COLUMNS, extrasaction="ignore", lineterminator="\n")
            writer.writeheader()
            writer.writerows(rows)
    print(f"Checked {len(rows)} trials. Replayed {sum(bool(r['files_changed']) for r in rows)} applications.")
    for row in rows:
        if row.get("sibling_failures"):
            print(row["arm"], row["task_id"], "broke", row["sibling_failures"])
        if row.get("probe_pass") is False:
            print(row["arm"], row["task_id"], "failed the supplemental probe")
