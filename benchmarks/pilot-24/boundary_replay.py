"""Offline, post-hoc Pilot-24 regression replay. Only use trusted local archives."""
import argparse
import dataclasses
import hashlib
import json
import shutil
import tempfile
from pathlib import Path

import calibrate_auditor as ca

BASE = Path(__file__).resolve().parent
HIDDEN = Path("tasks/rs_05/test_hidden.rs")
V1 = "7daadc4ea90c358def6f29194b8c3639e0e6202eb81d53f0dd3b36d41b1036e1"
CASES = {
    "rs_04": [f'truncate_utf8("🌲xy", {n})' for n in range(8)],
    "rs_05": [f'safe_path_join("{s}")' for s in ("", "../a", "a/../b", "a/b..c", "/a", "..")],
    "rs_07": ["decide_apply(None)"] + [f"decide_apply(Some(AuditState::{s}))"
        for s in ("Vetoed", "Unavailable", "Approved", "Disabled")],
    "cpp_06": ['trim_ascii(std::string_view("  abc  "))', 'trim_ascii(std::string_view("\\tx\\t"))'],
    "py_06": ["parse_env_line(' k = v=w ')", "parse_env_line('k=')", "parse_env_line('#k=v')"],
}


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def materialize(out):
    """Produce a separate --suite directory. Never edit the frozen tasks."""
    if digest(BASE / HIDDEN) != V1:
        raise ValueError("unexpected rs_05 v1 oracle")
    if (BASE / "tasks") in out.resolve().parents:
        raise ValueError("output inside frozen tasks")
    out.mkdir(parents=True, exist_ok=False)
    shutil.copy2(BASE / "manifest.json", out)
    shutil.copytree(BASE / "tasks", out / "tasks", ignore=ca.SNAPSHOT_IGNORE)
    (out / HIDDEN).write_bytes((BASE / HIDDEN).read_bytes() + (BASE / "path_v2.rs").read_bytes())


def archive_data(directory):
    experiment = json.loads((directory / "experiment.json").read_text())
    manifest = ca.load_suite_manifest(BASE)
    ids = {m["task_id"] for m in experiment["tasks"]}
    if not ids or not ids <= CASES.keys() or any(m != manifest[m["task_id"]] for m in experiment["tasks"]):
        raise ValueError("expected archived boundary tasks matching the manifest")
    inputs = {"manifest.json": digest(BASE / "manifest.json")}
    for tid in ids:
        for path in (BASE / "tasks" / tid).rglob("*"):
            if path.is_file() and "__pycache__" not in path.parts:
                inputs[str(path.relative_to(BASE))] = digest(path)
    if inputs != experiment["inputs"]:
        raise ValueError("incomplete or mismatched suite fingerprints")
    pairs, stats = ca.extract_pairs(directory)
    if any(p.task_id not in ids for p in pairs):
        raise ValueError("patch outside recorded task set")
    return pairs, dict(stats, experiment=experiment["experiment"],
                       receipts_sha256=digest(directory / "pilot_runs.jsonl"),
                       experiment_sha256=digest(directory / "experiment.json"))


def observe(pair, meta, root, controls, calls):
    tid = pair.task_id
    spec = ca.build_langspec(meta)
    env = ca.probe_env(ca.api.enriched_env(), root)
    sides = ca.build_sides(BASE / "tasks" / tid, ca.patch_diff_text(pair.patch_path), root / "sides", env)
    seen = {}
    for side in ("base", "reference", "candidate"):
        key = tid, side
        if key not in controls:
            observations = ca.execute_probes(getattr(sides, side), spec, calls, env)
            if side != "candidate":
                controls[key] = observations
        else:
            observations = controls[key]
        seen[side] = observations
    table = []
    for i, call in enumerate(calls):
        entry = {side: dataclasses.asdict(values[i]) for side, values in seen.items()}
        table.append(ca._decorate(dict(entry, index=i, call=call)))
    return table


def evaluate(pair, suite, controls):
    tid = pair.task_id
    meta = ca.load_suite_manifest(BASE)[tid]
    env = ca.api.enriched_env()
    task = BASE / "tasks" / tid
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        if (tid, "reference") not in controls:
            if not ca.verify_reference(suite / "tasks" / tid, meta, env, 60, root)["verified"]:
                raise ValueError(f"reference failed for {tid}")

        def score(src):
            result = ca.api.evaluate_archived_patch(
                task / "buggy", pair.patch_path, src, meta["visible_oracle"], meta["hidden_oracle"], env, 60)
            if result["proposal_eval_status"] != "evaluated":
                raise ValueError(f"{pair.key}: {result}")
            return result

        original = score(task / ("test_hidden." + ca.LANG_EXT[meta["language"]]))
        revised = score(suite / HIDDEN) if tid == "rs_05" else original
        if original["proposal_visible_pass"] != revised["proposal_visible_pass"]:
            raise ValueError(f"unstable visible outcome for {pair.key}")
        probes = observe(pair, meta, root, controls, CASES[tid])
    return dict(key=pair.key, diff_sha256=pair.diff_sha256, v1=original, path_v2=revised,
                flagged=any(p["category"] == "block" for p in probes), probes=probes)


def summarize(rows):
    result = dict(pairs=len(rows), probes=sum(len(r["probes"]) for r in rows),
                  unsupported=sum(p["reason"] == "unsupported_probe" for r in rows for p in r["probes"]),
                  changed=[r["key"] for r in rows if r["v1"]["proposal_hidden_pass"] !=
                           r["path_v2"]["proposal_hidden_pass"]])
    for version in ("v1", "path_v2"):
        good = [r for r in rows if r[version]["proposal_hidden_pass"]]
        bad = [r for r in rows if not r[version]["proposal_hidden_pass"]]
        result[version] = dict(hidden_pass=len(good), hidden_fail=len(bad),
                               passing_receipts=sum(len(r["arms"]) for r in good),
                               flagged_pass=sum(r["flagged"] for r in good),
                               flagged_fail=sum(r["flagged"] for r in bad))
    return result


def replay(archives, suite):
    cache, controls, reports = {}, {}, []
    for directory in archives:
        pairs, stats = archive_data(directory)
        rows = []
        for pair in pairs:
            key = pair.task_id, pair.diff_sha256
            if key not in cache:
                cache[key] = evaluate(pair, suite, controls)
            rows.append(dict(cache[key], arms=pair.arms, audited=pair.audited))
        if archive_data(directory) != (pairs, stats):
            raise ValueError("inputs changed during replay")
        report = dict(stats, all_pairs=summarize(rows), audited_pairs=summarize(
            [r for r in rows if r["audited"]]))
        print(directory, json.dumps(report), flush=True)
        reports.append(dict(report, rows=rows))
    return dict(scope="post-hoc exposed regression only", v1_sha256=V1,
                path_v2_sha256=digest(suite / HIDDEN), unique_pairs=len(cache),
                scripts={name: digest(BASE / name) for name in
                         ("boundary_replay.py", "calibrate_auditor.py", "run_pilot.py")},
                archives=reports)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archives", nargs="*", type=Path)
    parser.add_argument("--out", type=Path, required=True, help="new directory for suite and report")
    args = parser.parse_args()
    out = args.out.resolve()
    if any(a.resolve() == out or a.resolve() in out.parents for a in args.archives):
        parser.error("keep output outside source archives")
    if (BASE / "tasks") in out.parents:
        parser.error("output inside frozen tasks")
    out.mkdir(parents=True, exist_ok=False)
    materialize(out / "path-v2")
    if args.archives:
        report = replay(args.archives, out / "path-v2")
        (out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
