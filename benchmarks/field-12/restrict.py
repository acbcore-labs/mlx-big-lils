"""Stage the frozen suite and check that its macOS Python oracles can run."""
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from prepare import HERE, SUITE_SHA256, fingerprint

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


def stage(source, dest, *, expected=SUITE_SHA256):
    shutil.copytree(source, dest, symlinks=True)
    if fingerprint(dest) != expected:
        raise ValueError("Field-12 inputs changed since preparation")
    manifest = dest / "manifest.json"
    tasks = json.loads(manifest.read_text())
    for task in tasks:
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
    stage(HERE / "local/suite", Path(sys.argv[1]))
