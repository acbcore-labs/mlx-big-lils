"""Reapply archived diffs, verify scope, then run frozen probes and hidden tests separately."""
import hashlib
import json
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from prepare import PILOT

sys.path.insert(0, str(PILOT))
from check_results import check_results
from calibrate_auditor import patch_diff_text


def outcome(source, check):
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        shutil.copyfile(source, folder / "logic.py")
        shutil.copyfile(check, folder / "check.py")
        try:
            proc = subprocess.run([sys.executable, "-B", "check.py"], cwd=tmp, timeout=5,
                                  capture_output=True, text=True)
        except subprocess.TimeoutExpired:
            return "timeout"
        if proc.returncode == 0:
            return "pass"
        if proc.returncode == 1 and proc.stderr.rstrip().endswith("AssertionError"):
            return "fail"
        return "unavailable"


def evaluate(task, patch):
    with tempfile.TemporaryDirectory() as tmp:
        repo = Path(tmp) / "repo"
        shutil.copytree(task / "buggy", repo)
        subprocess.run(["git", "apply", "-"], input=patch_diff_text(patch), cwd=repo,
                       text=True, check=True)
        visible = repo / "test_visible.py"
        source = repo / "logic.py"
        if (set(repo.iterdir()) != {source, visible} or source.is_symlink() or visible.is_symlink()
                or visible.read_bytes() != (task / "buggy/test_visible.py").read_bytes()):
            return {"status": "scope_violation"}
        return dict(status="scored", probes=outcome(source, task / "probes.py"),
                    hidden=outcome(source, task / "test_hidden.py"))


def score(root):
    folder, suite = root / "results", root / "suite"
    experiment = json.loads((folder / "experiment.json").read_text())
    lock = (root / "lock.json").read_bytes()
    if not experiment["locked"] or not experiment["discover"] or experiment["inputs"] != json.loads(lock):
        raise ValueError("invalid lock or discovery settings")
    check_results(folder, suite, PILOT.parents[1] / "mlx-swarm/target/release/mlx-swarm")
    results = []
    for line in (folder / "pilot_runs.jsonl").read_text().splitlines():
        row = json.loads(line)
        tid = row["task_id"]
        result = dict(task=tid, sha256=row["patch_sha256"], tokens=row["completion_tokens"],
                      solved=row["verified_solve"], status="no_patch")
        if row["patch_sha256"]:
            patch = folder / "logs" / row["arm"] / f"{tid}.patch"
            result.update(evaluate(suite / "tasks" / tid, patch))
            if result.get("hidden") in ("pass", "fail") and (
                    (result["hidden"] == "pass") != row["proposal_hidden_pass"]):
                raise ValueError(f"hidden replay mismatch on {tid}")
        results.append(result)
    return dict(experiment=experiment["experiment"], lock_sha256=hashlib.sha256(lock).hexdigest(),
                results=results)


if __name__ == "__main__":
    print(json.dumps(score(Path(sys.argv[1])), indent=2))
