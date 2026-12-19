#!/usr/bin/env python3
"""
Verifies the frozen pilot-24 suite:
  - Every runnable task's `buggy/` baseline MUST fail the visible oracle.
  - Every runnable task's `reference/` fix MUST pass both visible AND hidden oracles.
"""

import json
import pathlib
import shutil
import subprocess
import sys
import tempfile

BASE = pathlib.Path(__file__).resolve().parent
MANIFEST = json.loads((BASE / "manifest.json").read_text())


def run_cmd(cmd: str, cwd: pathlib.Path) -> tuple[bool, str]:
    p = subprocess.run(cmd, shell=True, cwd=cwd, capture_output=True, text=True, timeout=30)
    return p.returncode == 0, (p.stdout + p.stderr).strip()


def main() -> int:
    has_rustc = shutil.which("rustc") is not None
    has_gpp = shutil.which("g++") is not None

    verified = 0
    skipped = 0
    failures = []

    for meta in MANIFEST:
        tid = meta["task_id"]
        lang = meta["language"]
        if lang == "rust" and not has_rustc:
            skipped += 1
            continue
        if lang == "cpp" and not has_gpp:
            skipped += 1
            continue

        tdir = BASE / "tasks" / tid
        ext = {"python": "py", "cpp": "cpp", "rust": "rs"}[lang]
        hidden_src = tdir / f"test_hidden.{ext}"

        with tempfile.TemporaryDirectory() as tmp:
            buggy_dir = pathlib.Path(tmp) / "buggy"
            ref_dir = pathlib.Path(tmp) / "ref"
            shutil.copytree(tdir / "buggy", buggy_dir)
            shutil.copytree(tdir / "reference", ref_dir)
            shutil.copy2(hidden_src, ref_dir / hidden_src.name)

            buggy_ok, _ = run_cmd(meta["visible_oracle"], buggy_dir)
            ref_vis_ok, ref_vis_out = run_cmd(meta["visible_oracle"], ref_dir)
            ref_hid_ok, ref_hid_out = run_cmd(meta["hidden_oracle"], ref_dir)

            if buggy_ok:
                failures.append(f"{tid}: buggy baseline unexpectedly PASSED visible oracle")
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
