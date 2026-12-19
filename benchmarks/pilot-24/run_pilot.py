#!/usr/bin/env python3
"""
Equal-budget offline A/B pilot runner for `mlx-swarm` across the frozen 24-task suite.

Usage example on Mac:
  python3 benchmarks/pilot-24/run_pilot.py \
    --swarm-bin ./mlx-swarm/target/release/mlx-swarm \
    --arm n1_whole:"--workers 1 --max-repairs 3 --no-planner --no-auditor --offline --edit-mode whole --apply" \
    --arm n3_region:"--workers 3 --max-repairs 3 --no-planner --no-auditor --offline --edit-mode region --apply"
"""

import argparse
import json
import pathlib
import shlex
import shutil
import statistics
import subprocess
import tempfile
import time

BASE = pathlib.Path(__file__).resolve().parent


def init_git_repo(src_dir: pathlib.Path, dst_dir: pathlib.Path) -> None:
    shutil.copytree(src_dir, dst_dir)
    subprocess.run(["git", "init", "-q"], cwd=dst_dir, check=True)
    subprocess.run(["git", "config", "user.email", "pilot@mlx-swarm.local"], cwd=dst_dir, check=True)
    subprocess.run(["git", "config", "user.name", "Pilot Runner"], cwd=dst_dir, check=True)
    subprocess.run(["git", "add", "."], cwd=dst_dir, check=True)
    subprocess.run(["git", "commit", "-q", "-m", "buggy baseline"], cwd=dst_dir, check=True)


def run_task(swarm_bin: str, arm_name: str, extra_flags: list[str], meta: dict, timeout_s: int) -> dict:
    tid = meta["task_id"]
    lang = meta["language"]
    tdir = BASE / "tasks" / tid
    ext = {"python": "py", "cpp": "cpp", "rust": "rs"}[lang]
    hidden_src = tdir / f"test_hidden.{ext}"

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
            proc = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout_s)
            timed_out = False
            rc = proc.returncode
            out = proc.stdout + "\n" + proc.stderr
        except subprocess.TimeoutExpired:
            timed_out = True
            rc = 124
            out = "TIMEOUT"
        elapsed = time.monotonic() - t0

        # Check scope pin: did any modified file fall outside target_files?
        diff_names = subprocess.run(
            ["git", "diff", "--name-only"],
            cwd=repo,
            capture_output=True,
            text=True,
        ).stdout.splitlines()
        out_of_scope = [p for p in diff_names if p not in meta["target_files"]]

        vis = subprocess.run(meta["visible_oracle"], shell=True, cwd=repo, capture_output=True, text=True)
        shutil.copy2(hidden_src, repo / hidden_src.name)
        hid = subprocess.run(meta["hidden_oracle"], shell=True, cwd=repo, capture_output=True, text=True)

        return {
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
            "verified_solve": (vis.returncode == 0 and hid.returncode == 0 and not out_of_scope),
            "unpinned_apply": bool(out_of_scope),
        }


def write_scorecard(rows: list[dict], out_md: pathlib.Path) -> None:
    arms = sorted({r["arm"] for r in rows})
    lines = [
        "# mlx-swarm Pilot-24 A/B Scorecard\n",
        "| Arm | Tasks | Visible Pass | Hidden Pass | Verified Solve | Fixes/Min | Median (s) | Unpinned Applies |",
        "|---|---:|---:|---:|---:|---:|---:|---:|",
    ]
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
    ap.add_argument("--swarm-bin", required=True)
    ap.add_argument("--arm", action="append", required=True, help="name:flags")
    ap.add_argument("--include-holdout", action="store_true")
    ap.add_argument("--timeout", type=int, default=180)
    ap.add_argument("--out-dir", default=str(BASE / "results"))
    args = ap.parse_args()

    manifest = json.loads((BASE / "manifest.json").read_text())
    if not args.include_holdout:
        manifest = [m for m in manifest if not m["holdout"]]

    out_dir = pathlib.Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    jsonl_path = out_dir / "pilot_runs.jsonl"

    rows = []
    for spec in args.arm:
        arm_name, flag_str = spec.split(":", 1)
        flags = shlex.split(flag_str)
        print(f"\n=== Arm: {arm_name} ({flag_str}) ===")
        for meta in manifest:
            res = run_task(args.swarm_bin, arm_name, flags, meta, args.timeout)
            rows.append(res)
            with jsonl_path.open("a") as f:
                f.write(json.dumps(res) + "\n")
            status = "SOLVED" if res["verified_solve"] else ("TIMEOUT" if res["timed_out"] else "FAIL")
            print(f"  [{status:7s}] {meta['task_id']} ({res['elapsed_s']}s)")

    write_scorecard(rows, out_dir / "SCORECARD.md")
    print(f"\nWrote scorecard to {out_dir / 'SCORECARD.md'}")


if __name__ == "__main__":
    main()
