"""Consume a separately prepared, externally locked holdout exactly once."""
from collections import Counter
import json
from pathlib import Path
import re
import shutil

from inputs import ROOT, STORE, PILOT, SUITE, digest, encode, require, save, sha
from metrics import changes, summarize
from qualify import assess

PRIVATE = {"fresh-python": {"python": 12}, "blind-36": dict(python=12, rust=12, cpp=12)}
HOME = Path.home()/".mlx-qualification"


def suite_hash(path):
    require(path.is_dir() and not path.is_symlink(), "invalid suite root")
    files = {}
    for file in path.rglob("*"):
        require(not file.is_symlink(), "linked suite input")
        if not file.is_dir():
            files[str(file.relative_to(path))] = digest(file)
    return sha(encode(files))


def read(path):
    return json.loads(path.read_bytes())


def validate(suite, name, lock):
    require(not suite.resolve().is_relative_to(ROOT) and suite_hash(suite) == lock["sha256"],
            "public or changed qualification suite")
    tasks = read(suite/"manifest.json")
    require(Counter(t["language"] for t in tasks) == PRIVATE[name], "wrong language balance")
    known = [t for root in (PILOT, SUITE) for t in read(root/"manifest.json")]
    if name == "blind-36":
        known.extend(read(HOME/"fresh-python/manifest.json"))
        require(lock["independent_review"] == lock["sha256"], "missing independent review")
        require(any(t.get("deep") for t in tasks) and any(len(t["target_files"]) > 1 for t in tasks)
                and {"caller", "long-context"} <= {t["category"] for t in tasks}, "missing task families")
    for key in ("task_id", "prompt"):
        values = [t[key] for t in tasks]
        require(len(set(values)) == len(tasks) and not set(values).intersection(t[key] for t in known),
                "duplicate or exposed qualification task")
    for task in tasks:
        tid = task["task_id"]
        require(task["holdout"] is True and re.fullmatch(r"[a-zA-Z0-9_-]+", tid), "exposed or unsafe task")
        src = suite/"tasks"/tid
        public = src/"buggy"
        ext = dict(python="py", cpp="cpp", rust="rs")[task["language"]]
        require(all(p.is_file() and "hidden" not in p.name and "reference" not in p.name
                    for p in public.iterdir()) and (public/f"test_visible.{ext}").is_file()
                and (src/f"test_hidden.{ext}").is_file(), "hidden-test exposure or missing tests")
        require(task["target_files"] and all(Path(f).name == f and (public/f).is_file()
                and not f.startswith("test_") and f not in task["prompt"] for f in task["target_files"]),
                "target hints or missing target")
        proof = lock["checks"][tid]
        require(proof["buggy"] == [False, False] and proof["reference"] == [True, True],
                "missing independent fixture validation")
        if name == "blind-36":
            require(0 < proof["mutants"] and .7 <= proof["killed"]/proof["mutants"] <= 1,
                    "inadequate hidden mutation coverage")
    return tasks


def prerequisite(name, lock, report):
    prev = "models" if name == "fresh-python" else "fresh-python"
    run = STORE/lock["previous"]
    require(run.resolve().parent == STORE and run.name.startswith(prev+"-"), "wrong experiment order")
    require(read(run/"experiment.json")["name"] == prev, "wrong prerequisite")
    result = report(run)
    require(result["outcome"] == "PASS" and result["experiment"] == lock["previous_sha256"],
            "missing successful development comparison")
    return result["selected"]


def stage_private(folder, name, report):
    suite = HOME/name
    lock = read(HOME/(name+".json"))
    validate(suite, name, lock)
    prerequisite(name, lock, report)
    shutil.copytree(suite, folder/"field", symlinks=True)
    save(folder/"lock.json", lock)
    with (HOME/(name+".used")).open("x") as out:
        out.write(folder.name)


def private_inputs(folder, name, choices, report):
    lock = read(folder/"lock.json")
    require(lock == read(HOME/(name+".json")) and (HOME/(name+".used")).read_text() == folder.name,
            "changed or reused private lock")
    tasks = validate(HOME/name, name, lock)
    require(suite_hash(folder/"field") == lock["sha256"], "changed private copy")
    selected = prerequisite(name, lock, report)
    choices["combined"]["model"] = selected
    return tasks, lock


def qualify_rows(result, rows, name):
    trials = [[r for r in rows if r["repeat"] == i] for i in (0, 1)]
    a, b = [result["arms"][k] for k in ("single", "combined")]
    result["languages"] = {
        lang: {arm: summarize([r for r in rows if r["language"] == lang and r["arm"] == arm])
               for arm in ("single", "combined")} for lang in PRIVATE[name]}
    if not a["solves"] or not b["solves"]:
        result.update(outcome="INCONCLUSIVE" if not a["solves"] else "FAIL", reason="zero solves")
        return
    result["paired"] = []
    for trial in trials:
        wins, losses = changes(*[[r for r in trial if r["arm"] == k] for k in ("single","combined")])
        result["paired"].append(dict(wins=wins, losses=losses))
    decision = assess(trials)
    failed = decision["reasons"]
    if b["wrong_rate"] > min(.05, a["wrong_rate"]):
        failed.append("wrong approval rate")
    if name == "blind-36" and not any(r["arm"] == "combined" and r["verified_solve"]
                                     and r["checkpoints"] >= 2 for r in rows):
        failed.append("missing multi-stage solve")
    if result["outcome"] == "FAIL":
        failed.append(result["reason"])
    result.update(outcome="FAIL" if failed else "PASS", reason=", ".join(failed) or "paired thresholds met",
                  assessment=decision)
