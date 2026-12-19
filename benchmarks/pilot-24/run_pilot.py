#!/usr/bin/env python3
"""
Equal-budget offline A/B pilot runner for `mlx-swarm` across the frozen 24-task suite.

Usage examples on Mac:
  # Fast 6-task stratified slice (1 localized + 1 caller per language):
  python3 benchmarks/pilot-24/run_pilot.py \
    --swarm-bin ./mlx-swarm/target/release/mlx-swarm \
    --slice 6 \
    --arm 9b_auto:"--workers 1 --max-repairs 3 --no-planner --no-auditor --offline --edit-mode auto --apply" \
    --arm 9b_patch:"--workers 1 --max-repairs 3 --no-planner --no-auditor --offline --edit-mode patch --apply"

  # Full 24-task suite (including 6 holdout tasks):
  python3 benchmarks/pilot-24/run_pilot.py \
    --swarm-bin ./mlx-swarm/target/release/mlx-swarm \
    --include-holdout \
    --arm 9b_full:"--workers 3 --max-repairs 3 --offline --edit-mode auto --apply"
"""

import argparse
import json
import os
import pathlib
import re
import shlex
import shutil
import signal
import statistics
import subprocess
import tempfile
import time

BASE = pathlib.Path(__file__).resolve().parent
REPO_ROOT = BASE.parent.parent
STRATIFIED_6 = ["py_01", "py_07", "cpp_02", "cpp_07", "rs_01", "rs_07"]


def enriched_env() -> dict[str, str]:
    env = os.environ.copy()
    env["PATH"] = f"/opt/homebrew/bin:/usr/local/bin:{env.get('PATH', '')}"
    return env


def read_swap_used_gb() -> float | None:
    try:
        out = subprocess.run(
            ["sysctl", "-n", "vm.swapusage"],
            capture_output=True,
            text=True,
            check=False,
        ).stdout
        m = re.search(r"used\s*=\s*([0-9.]+)M", out)
        if m:
            return round(float(m.group(1)) / 1024.0, 2)
    except Exception:
        pass
    return None


def read_server_metadata() -> dict:
    p = REPO_ROOT / ".mlx-swarm" / "servers.json"
    if p.exists():
        try:
            return json.loads(p.read_text())
        except Exception:
            pass
    return {}


def init_git_repo(src_dir: pathlib.Path, dst_dir: pathlib.Path) -> None:
    shutil.copytree(src_dir, dst_dir)
    subprocess.run(["git", "init", "-q"], cwd=dst_dir, check=True)
    subprocess.run(["git", "config", "user.email", "pilot@mlx-swarm.local"], cwd=dst_dir, check=True)
    subprocess.run(["git", "config", "user.name", "Pilot Runner"], cwd=dst_dir, check=True)
    subprocess.run(["git", "add", "."], cwd=dst_dir, check=True)
    subprocess.run(["git", "commit", "-q", "-m", "buggy baseline"], cwd=dst_dir, check=True)


def check_oracle(command, repo, env, timeout_s):
    # A generated loop may hang on inputs only exercised after swarm exits.
    with subprocess.Popen(
        command, shell=True, cwd=repo, env=env, start_new_session=True,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, errors="replace",
    ) as proc:
        try:
            stdout, stderr = proc.communicate(timeout=timeout_s)
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.communicate()
            return subprocess.CompletedProcess(command, 124, "", "oracle timeout")
        return subprocess.CompletedProcess(command, proc.returncode, stdout, stderr)


def summarize(stdout, stderr, visible, hidden, timed_out, out_of_scope, rc):
    def compact(message):
        return " ".join(message.split())[-320:]

    if timed_out:
        return "timeout", "swarm timeout"
    if out_of_scope:
        return "pin_violation", compact(", ".join(out_of_scope))
    if "Mechanical Pin Violations:" in stdout:
        return "pin_violation", compact(stdout.split("Mechanical Pin Violations:")[-1].strip().partition("\n")[0])
    if rc == 0:
        if visible.returncode == hidden.returncode == 0:
            return "solved", ""
        label, failed = ("visible", visible) if visible.returncode else ("hidden", hidden)
        lines = (failed.stderr + "\n" + failed.stdout).splitlines()
        useful = [line for line in lines if re.search(r"assert|panicked|error|timeout", line, re.I)]
        return "oracle_fail", f"{label}: " + compact(" ".join(useful or lines))
    for line in reversed(stdout.splitlines()):
        if "patch apply failed attempt" in line:
            return "patch_apply_fail", compact(line)
        if "generation failed attempt" in line:
            stage = "parse_fail" if "parse error:" in line else "gen_fail"
            return stage, compact(line)
        if "FAIL on attempt" in line:
            return "oracle_fail", compact(stdout.split("No candidate passed verification.")[-1])
    return "swarm_fail", compact(stderr or stdout)


def run_task(swarm_bin: str, arm_name: str, extra_flags: list[str], meta: dict, timeout_s: int, log_path: pathlib.Path) -> dict:
    tid = meta["task_id"]
    lang = meta["language"]
    tdir = BASE / "tasks" / tid
    ext = {"python": "py", "cpp": "cpp", "rust": "rs"}[lang]
    hidden_src = tdir / f"test_hidden.{ext}"
    env = enriched_env()
    env["MLX_SWARM_TRACE_OUTPUT"] = "1"

    with tempfile.TemporaryDirectory(prefix=f"pilot-{arm_name}-{tid}-") as tmp:
        repo = pathlib.Path(tmp) / "repo"
        init_git_repo(tdir / "buggy", repo)

        cmd = [
            swarm_bin,
            "run",
            "--repo",
            str(repo),
            "--task",
            meta["prompt"],
            "--oracle",
            meta["visible_oracle"],
        ]
        for f in meta["target_files"]:
            cmd.extend(["--file", f])
        cmd.extend(extra_flags)

        t0 = time.monotonic()
        try:
            proc = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout_s, env=env)
            timed_out = False
            rc = proc.returncode
            stdout, stderr = proc.stdout, proc.stderr
        except subprocess.TimeoutExpired as exc:
            stdout = (exc.stdout or b"").decode(errors="replace")
            stderr = (exc.stderr or b"").decode(errors="replace")
            timed_out = True
            rc = 124
        elapsed = time.monotonic() - t0

        log_path.parent.mkdir(parents=True, exist_ok=True)
        log_path.write_text(f"=== stdout ===\n{stdout}\n=== stderr ===\n{stderr}")

        diff_names = subprocess.run(
            ["git", "diff", "HEAD", "--name-only"],
            check=True,
            cwd=repo,
            capture_output=True,
            text=True,
        ).stdout.splitlines()
        diff_names.extend(subprocess.check_output(
            ["git", "ls-files", "--others", "--exclude-standard", "--exclude=.mlx-swarm/"],
            cwd=repo, text=True,
        ).splitlines())
        out_of_scope = [p for p in diff_names if p not in meta["target_files"]]

        vis = check_oracle(meta["visible_oracle"], repo, env, timeout_s)
        shutil.copy2(hidden_src, repo / hidden_src.name)
        hid = check_oracle(meta["hidden_oracle"], repo, env, timeout_s)

        stage, error = summarize(stdout, stderr, vis, hid, timed_out, out_of_scope, rc)
        return {
            "failure_stage": stage,
            "last_error": error,
            "arm": arm_name,
            "task_id": tid,
            "language": lang,
            "category": meta["category"],
            "holdout": meta["holdout"],
            "exit_code": rc,
            "timed_out": timed_out,
            "elapsed_s": round(elapsed, 2),
            "files_changed": diff_names,
            "out_of_scope_files": out_of_scope,
            "visible_pass": vis.returncode == 0,
            "hidden_pass": hid.returncode == 0,
            "verified_solve": stage == "solved",
            "unpinned_apply": bool(out_of_scope or (diff_names and rc != 0)),
        }


def write_scorecard(rows: list[dict], out_md: pathlib.Path, server_meta: dict, swap_gb: float | None) -> None:
    arms = sorted({r["arm"] for r in rows})
    lines = ["# mlx-swarm Pilot-24 A/B Scorecard\n"]
    if server_meta:
        lines.append(
            f"- **Server profile**: `{server_meta.get('profile', 'unknown')}` "
            f"(Deep: `{server_meta.get('deep_model', '?')}`, Fast: `{server_meta.get('fast_model', 'none')}`)"
        )
    if swap_gb is not None:
        lines.append(f"- **Swap used at run start**: {swap_gb:.2f} GB")
    lines.extend([
        "",
        "| Arm | Tasks | Visible Pass | Hidden Pass | Verified Solve | Fixes/Min | Median (s) | Unpinned Applies |",
        "|---|---:|---:|---:|---:|---:|---:|---:|",
    ])
    for arm in arms:
        ar = [r for r in rows if r["arm"] == arm]
        n = len(ar)
        vis_n = sum(1 for r in ar if r["visible_pass"])
        hid_n = sum(1 for r in ar if r["hidden_pass"])
        sol_n = sum(1 for r in ar if r["verified_solve"])
        unp_n = sum(1 for r in ar if r["unpinned_apply"])
        tot_min = max(sum(r["elapsed_s"] for r in ar) / 60.0, 1e-6)
        med_s = statistics.median(r["elapsed_s"] for r in ar) if ar else 0.0
        lines.append(
            f"| `{arm}` | {n} | {vis_n}/{n} | {hid_n}/{n} | **{sol_n}/{n}** | {sol_n / tot_min:.2f} | {med_s:.1f} | {unp_n} |"
        )
    out_md.write_text("\n".join(lines) + "\n")


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--swarm-bin", default=str(REPO_ROOT / "mlx-swarm/target/release/mlx-swarm"))
    ap.add_argument("--arm", action="append", required=True, help="name:flags")
    ap.add_argument("--slice", type=int, choices=[6, 18, 24], default=18, help="6=stratified fast slice, 18=dev, 24=all")
    ap.add_argument("--tasks", default="", help="comma-separated task IDs override (e.g. py_01,cpp_02,rs_01)")
    ap.add_argument("--include-holdout", action="store_true")
    ap.add_argument("--timeout", type=int, default=180)
    ap.add_argument("--server-metadata", type=pathlib.Path, help="servers.json for manually started servers")
    ap.add_argument("--out-dir", default=str(BASE / "results"))
    args = ap.parse_args()

    swap_gb = read_swap_used_gb()
    server_meta = json.loads(args.server_metadata.read_text()) if args.server_metadata else read_server_metadata()
    if swap_gb is not None:
        print(f"[host] swap used: {swap_gb:.2f} GB")
        if swap_gb > 4.0:
            print(f"[WARN] swap is high ({swap_gb:.2f} GB) — close heavy apps/browsers for clean latency numbers!")
    if server_meta:
        print(
            f"[servers] profile={server_meta.get('profile')} "
            f"deep={server_meta.get('deep_model')} fast={server_meta.get('fast_model')}"
        )

    manifest = json.loads((BASE / "manifest.json").read_text())
    if args.tasks:
        wanted = {t.strip() for t in args.tasks.split(",") if t.strip()}
        manifest = [m for m in manifest if m["task_id"] in wanted]
    elif args.slice == 6:
        manifest = [m for m in manifest if m["task_id"] in STRATIFIED_6]
    elif args.slice == 18 and not args.include_holdout:
        manifest = [m for m in manifest if not m["holdout"]]

    out_dir = pathlib.Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    jsonl_path = out_dir / "pilot_runs.jsonl"

    rows = []
    for spec in args.arm:
        arm_name, flag_str = spec.split(":", 1)
        if not re.fullmatch(r"[a-zA-Z0-9_-][a-zA-Z0-9_.-]*", arm_name):
            ap.error("invalid arm name")
        flags = shlex.split(flag_str)
        print(f"\n=== Arm: {arm_name} ({flag_str}) [{len(manifest)} tasks] ===")
        for meta in manifest:
            log_path = out_dir / "logs" / arm_name / f"{meta['task_id']}.log"
            res = run_task(args.swarm_bin, arm_name, flags, meta, args.timeout, log_path)
            res["server_profile"] = server_meta.get("profile", "unknown")
            res["deep_model"] = server_meta.get("deep_model", "unknown")
            rows.append(res)
            with jsonl_path.open("a") as f:
                f.write(json.dumps(res) + "\n")
            status = "SOLVED" if res["verified_solve"] else ("TIMEOUT" if res["timed_out"] else "FAIL")
            print(f"  [{status:7s}] {meta['task_id']} ({res['elapsed_s']}s) {res['failure_stage']}")

    write_scorecard(rows, out_dir / "SCORECARD.md", server_meta, swap_gb)
    print(f"\nWrote scorecard to {out_dir / 'SCORECARD.md'}")


if __name__ == "__main__":
    main()
