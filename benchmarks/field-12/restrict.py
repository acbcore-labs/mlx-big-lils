"""Stage the frozen suite and check that its macOS Python oracles can run."""
import argparse
import json
from pathlib import Path
import shutil
import subprocess
import tempfile

from prepare import HERE, SUITE_SHA256, V2_SHA256, fingerprint

PROFILE = (
    '(version 1)(allow default)(deny network*)(deny file-write*)(deny process-fork)'
    '(deny file-read* (subpath "/Users") (subpath "/Volumes") '
    '(subpath "/private/var/folders") (subpath "/private/tmp"))'
    '(allow file-read* (subpath (param "WORK")))'
)
PREFIX = (
    '/usr/bin/env -i PATH=/opt/homebrew/bin:/usr/bin:/bin '
    '/usr/bin/sandbox-exec -D "WORK=$(pwd -P)" '
    f"-p '{PROFILE}' "
)


def stage(source, dest, *, expected=SUITE_SHA256, contracts=False):
    shutil.copytree(source, dest, symlinks=True)
    if fingerprint(dest) != expected:
        raise ValueError("Field-12 inputs changed since preparation")
    manifest = dest / "manifest.json"
    tasks = json.loads(manifest.read_text())
    for task in tasks:
        if contracts:
            from contracts import install
            name = task["task_id"]
            install(dest / "tasks" / name / "buggy", name)
        for key in ("visible_oracle", "hidden_oracle"):
            task[key] = PREFIX + task[key]
    manifest.write_text(json.dumps(tasks, indent=2) + "\n")
    # Detect an unavailable sandbox or interpreter before reserving model memory.
    with tempfile.TemporaryDirectory() as work:
        first = tasks[0]
        shutil.copytree(dest / "tasks" / first["task_id"] / "buggy", work, dirs_exist_ok=True)
        result = subprocess.run(first["visible_oracle"], shell=True, cwd=work,
                                capture_output=True, text=True, timeout=5)
        if result.returncode != 1 or not result.stderr.rstrip().endswith("NotImplementedError: field task"):
            raise RuntimeError(f"Field-12 sandbox preflight failed: {result.stderr}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dest", type=Path)
    parser.add_argument("--v2", action="store_true")
    parser.add_argument("--contracts", action="store_true")
    args = parser.parse_args()
    stage(HERE / ("local/field-12-v2" if args.v2 else "local/suite"), args.dest,
          expected=V2_SHA256 if args.v2 else SUITE_SHA256, contracts=args.contracts)
