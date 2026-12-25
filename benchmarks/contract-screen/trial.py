"""One disposable single-worker draw, followed by two paired shadow decisions."""

import ast
import dataclasses
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from isolation import agent_command, check, environment
from suite import HERE, ROOT, sha
from tasks import TASKS

PILOT = HERE.parent / "pilot-24"
sys.path.insert(0, str(PILOT))
import calibrate_auditor as ca
import run_pilot
from check_results import check_report, require

BINARY = ROOT / "mlx-swarm/target/release/mlx-swarm"
MLX = ROOT / "mlx-swarm/src/mlx.rs"
MODEL = "mlx-community/Qwen3.5-9B-MLX-4bit"
HOST = "127.0.0.1:18768"
SECONDS, TOKENS = 90, 2048
FLAGS = [
    "--strategy",
    "single",
    "--no-auditor",
    "--deep-url",
    HOST,
    "--fast-url",
    HOST,
    "--apply",
    "--offline",
    "--no-auto-tier",
    "--workers",
    "1",
    "--max-repairs",
    "1",
    "--budget-seconds",
    str(SECONDS),
    "--budget-tokens",
    str(TOKENS),
]


def prompt(task):
    return f"Fix solve({task.fields.replace(' ', ', ')}). {task.prompt}"


def audit_needed(source):
    branches = (ast.If, ast.IfExp, ast.BoolOp, ast.Match, ast.Try)
    return sum(isinstance(n, branches) for n in ast.walk(ast.parse(source))) >= 2


def verdict(audit):
    if "response" not in audit:
        return audit["status"]
    response = audit["response"]
    used = response["completion_tokens"]
    if not 0 < used <= audit["cap"] or response["finish_reason"] != "stop":
        return "unavailable"
    return ca.parse_audit_completion(response["content"], "stop", used)["status"]


def review(task, patch, remaining_tokens, remaining_s):
    cap = min(512, remaining_tokens)
    if cap <= 0 or remaining_s <= 0:
        return {"status": "budget"}
    system = ca.extract_auditor_prompt(MLX)
    require(not system["user_template_fragments_missing"], "auditor template changed")
    user = ca.build_audit_user_prompt(
        prompt(task), "Visible example and contract probes passed", ca.patch_diff_text(patch)
    )
    try:
        result = ca.chat_completion(
            f"http://{HOST}/v1/chat/completions",
            MODEL,
            system["system"],
            user,
            max_tokens=cap,
            enable_thinking=False,
            timeout_s=remaining_s,
        )
    except ca.TransportError as exc:
        return {"status": "unavailable", "error": str(exc), "cap": cap}
    return {"response": dataclasses.asdict(result), "cap": cap}


def snapshot(task, folder):
    for path, contents in task.files().items():
        (folder / path).write_text(contents)


def source_in(folder, task):
    names = {p.name for p in folder.iterdir()} - {".git", ".mlx-swarm"}
    require(names == set(task.files()), "file added or deleted")
    for name in names:
        path = folder / name
        require(
            path.is_file() and not path.is_symlink() and not os.access(path, os.X_OK),
            "invalid file type or mode",
        )
    require(
        (folder / "test_visible.py").read_bytes() == task.files()["test_visible.py"].encode(),
        "visible test changed",
    )
    return (folder / "logic.py").read_bytes()


def replay(task, patch):
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        snapshot(task, folder)
        subprocess.run(["git", "apply", "-"], cwd=folder, input=patch.read_bytes(), check=True)
        return source_in(folder, task)


def validate(row, folder):
    report = json.loads((folder / "report.json").read_text())
    check_report(row, report, FLAGS)
    settings = next(e for e in report["events"] if e["event"] == "settings")
    require(
        settings["planner"] and settings["workers"] == settings["attempt_limit"] == 1,
        "unexpected discovery or worker settings",
    )
    require(0 <= report["completion_tokens"] <= report["charged_tokens"], "invalid completion usage")
    require(
        report["base_tree"] == row["tree"] and report["charged_tokens"] == row["charged"],
        "base or usage drift",
    )
    if not row["files_changed"]:
        return None
    patch = folder / "selected.patch"
    require(
        row["exit"] == 0
        and report["pins"] == []
        and sha(patch) == report["patch_sha256"] == row["sha256"]
        and patch.read_bytes().startswith(f"# mlx-swarm-base-tree: {row['tree']}\n".encode()),
        "unverified apply",
    )
    events = [e for e in report["events"] if e.get("phase") == "final_replay" or e["event"] == "application"]
    require(
        len(events) == 2
        and events[0].get("exit") == 0
        and events[1].get("outcome") == "applied"
        and all(e["patch_sha256"] == row["sha256"] and e["base_tree"] == row["tree"] for e in events),
        "broken replay/application lineage",
    )
    task = TASKS[row["task_id"]]
    result = replay(task, patch)
    require(result == (folder / "applied.py").read_bytes(), "patch and applied bytes differ")
    return result.decode()


def draw(name, folder):
    task = TASKS[name]
    folder.mkdir()
    row = {"task_id": name, "arm": "single", "swap_start": run_pilot.read_swap_used_gb()}
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp).resolve()
        base, repo = tmp / "base", tmp / "repo"
        base.mkdir()
        snapshot(task, base)
        run_pilot.init_git_repo(base, repo)
        row["tree"] = subprocess.check_output(
            ["git", "rev-parse", "HEAD^{tree}"], cwd=repo, text=True
        ).strip()
        binary = shutil.copy(BINARY, tmp)
        cmd = agent_command(
            tmp,
            binary,
            "run",
            "--repo",
            repo,
            "--task",
            prompt(task),
            "--oracle",
            "python3 -B test_visible.py",
            *FLAGS,
        )
        start = time.monotonic()
        with (
            (folder / "run.log").open("wb") as log,
            subprocess.Popen(
                cmd,
                cwd=repo,
                env=environment(tmp),
                stdout=log,
                stderr=subprocess.STDOUT,
                start_new_session=True,
            ) as proc,
        ):
            try:
                row["exit"] = proc.wait(timeout=SECONDS + 10)
            except subprocess.TimeoutExpired:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait()
                row["exit"] = 124
        row.update(seconds=time.monotonic() - start, swap_end=run_pilot.read_swap_used_gb())
        result = source_in(repo, task)
        changed = result != task.files()["logic.py"].encode()
        row["files_changed"] = ["logic.py"] if changed else []
        if row["exit"] == 124 and not changed:
            return dict(row, status="timeout", charged=None, completion_tokens=None)
        reports = list((repo / ".mlx-swarm/reports").glob("*.json"))
        require(len(reports) == 1 and reports[0].resolve() == reports[0], f"missing report: {folder}")
        report = json.loads(reports[0].read_bytes())
        (folder / "report.json").write_text(json.dumps(report, indent=2))
        row.update(completion_tokens=report["completion_tokens"], charged=report["charged_tokens"])
        if changed:
            (folder / "applied.py").write_bytes(result)
            row["sha256"] = run_pilot.archive_patch(repo, folder / "selected.log", report)
    source = validate(row, folder)
    if source is None:
        return dict(row, status="no_patch")
    require(check(source, [task.visible]) == "pass", "visible replay failed")
    started = time.monotonic()
    probes = check(source, task.probes)
    probe_s = time.monotonic() - started
    audit = {"status": "skipped"}
    if probes == "pass" and audit_needed(source):
        audit = review(
            task, folder / "selected.patch", TOKENS - row["charged"], SECONDS - row["seconds"] - probe_s
        )
    return dict(
        row, status="applied", probes=probes, probe_s=probe_s, audit=audit, extra_s=time.monotonic() - started
    )
