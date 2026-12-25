"""Fetch pinned upstream test data only. No upstream Python code is run."""

import json
import sys
import urllib.request
from pathlib import Path

from tasks import TASKS

REV = "b16732a05e6796c6873c302e6df2a56d5fab140c"
URL = f"https://raw.githubusercontent.com/exercism/problem-specifications/{REV}"


def fetch(folder):
    folder.mkdir(parents=True)
    for name in TASKS:
        with urllib.request.urlopen(f"{URL}/exercises/{name}/canonical-data.json", timeout=20) as response:
            data = response.read()
        if json.loads(data)["exercise"] != name:
            raise ValueError(name)
        (folder / f"{name}.json").write_bytes(data)


if __name__ == "__main__":
    fetch(Path(sys.argv[1]))
