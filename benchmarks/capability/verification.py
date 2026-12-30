"""Evaluate three policies on the same proposals after worker exit."""
import ast
from collections import Counter
import os
from pathlib import Path
import shutil
import tempfile
import time

from contracts import install
from inputs import require
from run_pilot import check_oracle


def signatures(path):
    tree = ast.parse(path.read_bytes())
    return {node.name: ast.dump(node.args) for node in tree.body
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef))}


def probe(repo, public, task):
    start = time.monotonic()
    try:
        stable = all(signatures(public/f).items() <= signatures(repo/f).items()
                     for f in task["target_files"])
    except SyntaxError:
        stable = False
    static_s = time.monotonic()-start
    with tempfile.TemporaryDirectory() as tmp:
        copy = Path(tmp)
        for p in public.iterdir():
            shutil.copyfile(repo/p.name, copy/p.name)
        install(copy, task["task_id"])
        result = check_oracle(task["visible_oracle"], copy, os.environ.copy(), 10)
        require(result.returncode == 0 or (result.returncode == 1 and "test_visible.py" in result.stderr),
                "inconclusive behavioral probe")
    return dict(stable=stable, behavioral=result.returncode == 0,
                static_s=static_s, total_s=time.monotonic()-start)


def calibration(rows):
    output = {}
    for policy in ("visible", "static", "behavioral"):
        counts = Counter()
        for row in rows:
            tests = row["verification"]
            verdict = row["verdict"]
            if verdict == "approved" and policy != "visible":
                if not tests["stable"] or (policy == "behavioral" and not tests["behavioral"]):
                    verdict = "abstained"
            counts[verdict] += 1
            counts["correct"] += row["verified_solve"]
            counts["lost"] += row["verified_solve"] and verdict != "approved"
            counts["wrong"] += row["false_accept"] and verdict == "approved"
        wrong = counts["wrong"]/counts["approved"] if counts["approved"] else None
        lost = counts["lost"]/counts["correct"] if counts["correct"] else None
        output[policy] = dict(counts=counts, wrong_rate=wrong, false_abstention=lost,
                              reject=lost is not None and lost > .25,
                              meets_target=wrong is not None and wrong <= .10 and lost is not None and lost <= .15)
    return output
