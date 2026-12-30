"""Replay the E1 gate on the two original, trusted macOS development archives."""
import argparse
import csv
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

from audit import audit, check_results, require
from prepare import HERE
from restrict import PREFIX
from run_pilot import check_oracle, init_git_repo

PILOT = HERE.parent / "pilot-24"
# Frozen receipts pin the measurement labels, test inputs and tool identities
# independently of the mutable directories supplied on the command line.
ARCHIVES = {
    "field": ("af5687eb9dbef78795fd9866ece34dbf27c89ee98ec68b99a326ff516e7486f2",
              "f75d24ee76919d723b6f4d06c6e146034680c34151c345dc4880db1178ec7133"),
    "pilot": ("40029d2cbf006fd9eda9b2ef047f4af9777135ae96d3ae8642c3d00edbe4b75d",
              "9b96939f621c5f30db8fabf8e638dba2242f9e304210620b1dc23dc643464bf5"),
}
COLUMNS = ("suite", "arm", "task", "verified", "verdict", "reason", "static_passed",
           "attempted", "killed", "survived")


def load(path):
    return json.loads(path.read_text())


def pilot_diff(log, files):
    text = log.read_text()
    require(text.count("=== WINNING DIFF ===\n") == 1, "missing or ambiguous logged patch")
    diff = text.split("=== WINNING DIFF ===\n")[1].split("\n\n=== stderr ===")[0]
    headers = re.findall(r"^diff --git a/(\S+) b/\1\nindex ([0-9a-f]{7,40})\.\.([0-9a-f]{7,40}) 100644\n",
                         diff, re.M)
    require(len(headers) == diff.count("diff --git ") == len(files) and
            {h[0] for h in headers} == files, "invalid Pilot diff layout")
    return diff, headers


def git(repo, *args, data=None):
    return subprocess.check_output(["git", *args], cwd=repo, input=data, text=True, timeout=10).strip()


def command(task, group):
    # The command comes from the checked-in manifest. Restrict execution of
    # the test program, leaving the compiler outside the no-write sandbox.
    if task["language"] == "python":
        return PREFIX + f"python3 -ESB test_{group}.py"
    build, run, _ = task[group + "_oracle"].split(" && ")
    require(build.startswith(("rustc --test ", "g++ -std=c++20 ")) and run.startswith("./test_"),
            "unexpected compiler or test executable")
    return build + " && " + PREFIX + run


def verify_pilot(src, task, row, diff, headers):
    with tempfile.TemporaryDirectory() as tmp:
        repo = Path(tmp)
        shutil.copytree(src / "buggy", repo, dirs_exist_ok=True)
        for name, old, _ in headers:
            require(git(repo, "hash-object", name).startswith(old), "wrong original blob")
        git(repo, "apply", "--whitespace=nowarn", *["--include=" + h[0] for h in headers], "-", data=diff)
        for name, _, new in headers:
            require(not (repo / name).is_symlink() and git(repo, "hash-object", name).startswith(new),
                    "wrong reconstructed blob")
        for group in ("visible", "hidden"):
            if group == "hidden":
                test, = src.glob("test_hidden.*")
                shutil.copy2(test, repo / test.name)
            result = check_oracle(command(task, group), repo, os.environ.copy(), 20)
            require((result.returncode == 0) == row[group + "_pass"], "Pilot outcome changed")
            if result.returncode:
                output = (result.stdout + result.stderr).lower()
                require(result.returncode in (1, 101, 134, -6) and
                        ("assert" in output or "panicked" in output), "unexpected Pilot failure")


def check_contract(repo, task):
    result = check_oracle(command(task, "visible"), repo, os.environ.copy(), 20)
    if result.returncode == 0:
        return True
    output = (result.stdout + result.stderr).lower()
    python_failure = (task["language"] == "python" and result.returncode == 1
                      and "traceback (most recent call last)" in output
                      and 'test_visible.py", line' in output)
    rust_failure = result.returncode == 101 and "panicked" in output
    require(python_failure or rust_failure,
            "contract execution error: " + output[-500:])
    return False


def replay(adapter, archive, field, binary, contracts=False):
    from contracts import EXAMPLES, install, reference
    checked = set()
    folder = archive / "results"
    expected = ARCHIVES["field" if field else "pilot"]
    for file, digest in zip(("experiment.json", "pilot_runs.jsonl"), expected):
        require(hashlib.sha256((folder / file).read_bytes()).hexdigest() == digest,
                f"archive drift in {file}")
    exp = load(folder / "experiment.json")
    if field:
        require(exp["experiment"] == "7f6e0e9059d64a20b2e559d9df83e6b7", "wrong Field archive")
        suite = HERE / "local/suite"
        rows = audit(archive, archive / "measured-binary")
    else:
        require(exp["experiment"] == "42004b0349be4ef186d2ad70eb288648", "wrong Pilot archive")
        suite = PILOT
        require(exp["tasks"] == load(suite / "manifest.json"), "changed Pilot tasks")
        check_results(folder, suite, binary)
        rows = [json.loads(line) for line in (folder / "pilot_runs.jsonl").read_text().splitlines()]
    tasks = {t["task_id"]: t for t in load(suite / "manifest.json")}
    for row in rows:
        if not row["files_changed"]:
            continue
        name, arm = row["task_id"], row["arm"]
        task = tasks[name]
        src = suite / "tasks" / name
        stem = folder / "logs" / arm / name
        report = load(stem.with_suffix(".json"))
        require(report["solved"] and report["applied"] and row["visible_pass"], "unverified application")
        allowed = next(e["files"] for e in report["events"] if e["event"] == "targets")
        tree = report["base_tree"]
        if field:
            header, _, diff = stem.with_suffix(".patch").read_text().partition("\n")
            require(header == "# mlx-swarm-base-tree: " + tree, "different base pin")
        else:
            files = set(row["files_changed"])
            require(files <= set(allowed) == set(task["target_files"]), "wrong Pilot targets")
            diff, headers = pilot_diff(stem.with_suffix(".log"), files)
            verify_pilot(src, task, row, diff, headers)
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp) / "repo"
            init_git_repo(src / "buggy", repo)
            require(git(repo, "rev-parse", "HEAD^{tree}") == tree, "wrong fixture tree")
            # Only the visible command and Git base are available to the gate.
            result = subprocess.check_output(
                [adapter, tree, ",".join(row["files_changed"]), command(task, "visible"), *allowed],
                cwd=repo, input=diff, text=True, timeout=25,
                env=dict(os.environ, FIELD_GATE="contracts" if contracts else "mutation"))
            if contracts:
                decision, reason = result.strip().split(",")[:2]
                if name in EXAMPLES:
                    if name not in checked:
                        reference(task, src, lambda work: check_contract(work, task))
                        checked.add(name)
                    if decision == "approved":
                        git(repo, "apply", "--whitespace=nowarn", "-", data=diff)
                        install(repo, name)
                        passed = check_contract(repo, task)
                        decision, reason = ("approved", "contract_pass") if passed else ("abstained", "contract_failed")
                elif decision == "approved":
                    reason = "pins_only"
                yield ("field" if field else "pilot", arm, name, row["verified_solve"], decision, reason)
                continue
        fields = result.strip().split(",")
        require(len(fields) == 6, "invalid gate result")
        yield ("field" if field else "pilot", arm, name, row["verified_solve"], *fields)


def summarize(rows):
    """Hold the sample and all other checks fixed while varying the percentage."""
    total = len(rows)
    verified = sum(r[3] for r in rows)
    require(0 < verified < total, "need both verified and incorrect applications")
    passes = []
    max_retained = 0
    for floor in range(1, 101):
        accepted = [r for r in rows if r[5] in ("passed", "weak_oracle") and
                    100 * int(r[8]) >= floor * (int(r[8]) + int(r[9]))]
        correct = sum(r[3] for r in accepted)
        incorrect = len(accepted) - correct
        max_retained = max(max_retained, correct)
        if floor == 50:
            require(accepted == [r for r in rows if r[4] == "approved"], "wrong 50% gate")
            print(f"False accepts {incorrect}/{len(accepted)}, verified lost {verified-correct}/{verified}")
        if (accepted and 2 * incorrect * total <= (total - verified) * len(accepted)
                and 100 * (verified - correct) <= 15 * verified):
            passes.append(floor)
    print(f"At most {max_retained}/{verified} verified retained. Qualifying floors: {passes}")
    return passes


def score_file(path):
    """Recompute the development decision without any private inputs."""
    with path.open() as stream:
        reader = csv.reader(stream)
        require(tuple(next(reader)) == COLUMNS, "wrong metrics schema")
        rows = []
        for suite, arm, task, verified, verdict, reason, static, attempted, killed, survived in reader:
            require(verified in ("True", "False") and static in ("true", "false"), "invalid boolean")
            attempted, killed, survived = map(int, (attempted, killed, survived))
            require(min(killed, survived) >= 0 and killed + survived <= attempted <= 8, "invalid counts")
            if reason in ("passed", "weak_oracle"):
                require(static == "true" and killed + survived >= 3, "insufficient evidence")
                require((reason == "passed") == (killed >= survived), "wrong floor")
            require((verdict == "approved") == (reason == "passed"), "wrong verdict")
            rows.append((suite, arm, task, verified == "True", verdict, reason, static,
                         attempted, killed, survived))
    require(len(set(r[:3] for r in rows)) == len(rows) == 58, "wrong application set")
    for suite, total, verified in [("field", 11, 3), ("pilot", 47, 42)]:
        sample = [r for r in rows if r[0] == suite]
        require(len(sample) == total and sum(r[3] for r in sample) == verified, "wrong label totals")
    return summarize(rows)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--contracts", action="store_true", help="development contract overlay instead of mutations")
    parser.add_argument("--score", type=Path, help="rescore a saved CSV without local archives")
    parser.add_argument("field", type=Path, nargs="?")
    parser.add_argument("pilot", type=Path, nargs="?")
    parser.add_argument("--pilot-binary", type=Path)
    parser.add_argument("--csv", type=Path)
    args = parser.parse_args()
    replay_args = (args.field, args.pilot, args.pilot_binary, args.csv)
    if args.score and not args.contracts and not any(replay_args):
        score_file(args.score)
        return
    if args.score or not all(replay_args):
        parser.error("use --score CSV or FIELD PILOT --pilot-binary PATH --csv NEW_FILE")
    if args.csv.exists():
        parser.error("choose a new CSV path")
    with tempfile.TemporaryDirectory() as tmp:
        adapter = Path(tmp).resolve() / "gate"
        library = HERE.parents[1] / "mlx-swarm/target/release/libmlx_swarm.rlib"
        subprocess.run(["rustc", "--edition=2021", "-Clto", "--extern", f"mlx_swarm={library}",
                        HERE / "gate.rs", "-o", adapter], check=True)
        output = []
        for field, archive, count in [(True, args.field, 11), (False, args.pilot, 47)]:
            rows = list(replay(adapter, archive, field, args.pilot_binary, args.contracts))
            require(len(rows) == count, "wrong application count")
            output.extend(rows)
            kept = [r for r in rows if r[4] == "approved"]
            print(f"{rows[0][0]} approved {len(kept)}/{count}, verified {sum(r[3] for r in kept)}, "
                  f"incorrect {sum(not r[3] for r in kept)}", flush=True)
        if not args.contracts:
            summarize(output)
        with args.csv.open("x", newline="") as stream:
            writer = csv.writer(stream, lineterminator="\n")
            writer.writerow(COLUMNS[:6] if args.contracts else COLUMNS)
            writer.writerows(output)


if __name__ == "__main__":
    main()
