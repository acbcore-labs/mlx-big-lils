"""Preflight the pinned external cases without displaying inputs or labels."""

import hashlib
import json
from pathlib import Path

from tasks import ERROR, TASKS

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def leaves(group):
    if "cases" not in group:
        yield group
    else:
        for child in group["cases"]:
            yield from leaves(child)


def canonical(value):
    return json.dumps(value, sort_keys=True, allow_nan=False)


def hidden(task, rows):
    replaced = {r["reimplements"] for r in rows if "reimplements" in r}
    public = {canonical(args): expected for args, expected in [task.visible, *task.probes]}
    kept = {}
    for r in rows:
        if r["uuid"] in replaced or (task.prop and r["property"] != task.prop):
            continue
        if set(r["input"]) != set(task.fields.split()):
            raise ValueError("case schema changed")
        args = [r["input"][field] for field in task.fields.split()]
        key = canonical(args)
        expected = r["expected"]
        if isinstance(expected, dict) and isinstance(expected.get("error"), str):
            expected = ERROR
        if key in public:
            if canonical(public[key]) != canonical(expected):
                raise ValueError("public/hidden conflict")
            continue
        if key in kept and canonical(kept[key][1]) != canonical(expected):
            raise ValueError("conflicting labels")
        kept[key] = args, expected
    if len(kept) < 3:
        raise ValueError("insufficient distinct hidden cases")
    return list(kept.values())


def load(folder):
    hashes = {
        Path(file).stem: digest
        for digest, file in (line.split() for line in (HERE / "upstream.sha256").read_text().splitlines())
    }
    if hashes.keys() != TASKS.keys():
        raise ValueError("incomplete suite")
    data = {}
    for name, task in TASKS.items():
        path = folder / f"{name}.json"
        if sha(path) != hashes[name]:
            raise ValueError(f"{name} upstream hash mismatch")
        data[name] = hidden(task, list(leaves(json.loads(path.read_bytes()))))
    return data
