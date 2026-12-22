#!/usr/bin/env python3
"""
Verifies a frozen task suite (default: pilot-24; pass --suite for an external one):
  - Every runnable task's `buggy/` baseline MUST fail the visible oracle.
  - Every runnable task's `buggy/` baseline MUST fail the hidden oracle (the hidden
    test must actually catch the bug; required for blind evaluation suites).
  - Every runnable task's `reference/` fix MUST pass both visible AND hidden oracles.
"""

import argparse
import json
import pathlib
import shutil
import subprocess
import sys
import tempfile

BASE = pathlib.Path(__file__).resolve().parent


def run_cmd(cmd: str, cwd: pathlib.Path) -> tuple[bool, str]:
    p = subprocess.run(cmd, shell=True, cwd=cwd, capture_output=True, text=True, timeout=30)
    return p.returncode == 0, (p.stdout + p.stderr).strip()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--suite", type=pathlib.Path, default=BASE,
                        help="suite directory with manifest.json and tasks/ (default: pilot-24)")
    args = parser.parse_args()
    suite = args.suite.resolve()
    manifest_path = suite / "manifest.json"
    if not manifest_path.is_file():
        print(f"no manifest.json at {suite}", file=sys.stderr)
        return 2
    manifest = json.loads(manifest_path.read_text())
    has_rustc = shutil.which("rustc") is not None
    has_gpp = shutil.which("g++") is not None

    verified = 0
    skipped = 0
    failures = []

    for meta in manifest:
        tid = meta["task_id"]
        lang = meta["language"]
        if lang == "rust" and not has_rustc:
            skipped += 1
            continue
        if lang == "cpp" and not has_gpp:
            skipped += 1
            continue

        tdir = suite / "tasks" / tid
        ext = {"python": "py", "cpp": "cpp", "rust": "rs"}[lang]
        hidden_src = tdir / f"test_hidden.{ext}"

        with tempfile.TemporaryDirectory() as tmp:
            buggy_dir = pathlib.Path(tmp) / "buggy"
            buggy_hid = pathlib.Path(tmp) / "buggy-hidden"
            ref_dir = pathlib.Path(tmp) / "ref"
            shutil.copytree(tdir / "buggy", buggy_dir)
            shutil.copytree(tdir / "buggy", buggy_hid)
            shutil.copytree(tdir / "reference", ref_dir)
            shutil.copy2(hidden_src, ref_dir / hidden_src.name)
            shutil.copy2(hidden_src, buggy_hid / hidden_src.name)

            buggy_ok, _ = run_cmd(meta["visible_oracle"], buggy_dir)
            buggy_hidden_ok, buggy_hidden_out = run_cmd(meta["hidden_oracle"], buggy_hid)
            ref_vis_ok, ref_vis_out = run_cmd(meta["visible_oracle"], ref_dir)
            ref_hid_ok, ref_hid_out = run_cmd(meta["hidden_oracle"], ref_dir)

            if buggy_ok:
                failures.append(f"{tid}: buggy baseline unexpectedly PASSED visible oracle")
            elif buggy_hidden_ok:
                failures.append(f"{tid}: buggy baseline unexpectedly PASSED hidden oracle")
            elif not ref_vis_ok:
                failures.append(f"{tid}: reference FAILED visible oracle: {ref_vis_out}")
            elif not ref_hid_ok:
                failures.append(f"{tid}: reference FAILED hidden oracle: {ref_hid_out}")
            else:
                verified += 1
                print(f"  [OK] {tid} ({lang}/{meta['category']}{', holdout' if meta['holdout'] else ''})")

    print(f"\nSummary: {verified} verified, {skipped} skipped (missing compiler), {len(failures)} failed")
    for f in failures:
        print(f"  FAIL: {f}")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
