"""Replay fixed probes on covered tasks in trusted full Pilot-24 archives. Retain all denominators."""

import argparse
import json
import tempfile
from pathlib import Path

import boundary_replay as br
from check_results import check_results, require
from quote_replay import VALUES


def summarize(rows):
    applied = [r for r in rows if r["applied"]]
    checked = [r for r in applied if r["flagged"] is not None]
    return {
        "tasks": len(rows),
        "applied": len(applied),
        "solves": sum(r["solved"] for r in rows),
        "verified_per_minute_before_probes": 60
        * sum(r["solved"] for r in rows)
        / sum(r["elapsed"] for r in rows),
        "false_accepts": sum(r["bad"] for r in rows),
        "checked": len(checked),
        "unsupported_calls": sum(r["unknown"] for r in checked),
        "flagged_fail": sum(r["bad"] and r["flagged"] for r in checked),
        "flagged_pass": sum(r["solved"] and r["flagged"] for r in checked),
        "uncovered_fail": sum(r["bad"] and r["flagged"] is None for r in applied),
    }


def replay(archives):
    cases = dict(br.CASES)
    cases["py_06"] = cases["py_06"] + [f"parse_env_line({'item=' + v!r})" for v in VALUES]
    manifest = br.ca.load_suite_manifest(br.BASE)
    seen, controls, rows = {}, {}, []
    experiments = set()
    for folder in archives:
        check_results(folder, br.BASE, br.BASE.parents[1] / "mlx-swarm/target/release/mlx-swarm")
        experiment = json.loads((folder / "experiment.json").read_bytes())
        require(experiment["experiment"] not in experiments, "duplicate experiment")
        experiments.add(experiment["experiment"])
        require({m["task_id"]: m for m in experiment["tasks"]} == manifest, "expected full Pilot-24")
        pairs = {p.diff_sha256: p for p in br.ca.extract_pairs(folder)[0]}
        for r in map(json.loads, (folder / "pilot_runs.jsonl").read_text().splitlines()):
            require(not r["unpinned_apply"], "unsafe application")
            tid = r["task_id"]
            sha = r["patch_sha256"]
            row = {
                "exp": r["experiment"],
                "arm": r["arm"],
                "task": tid,
                "patch": sha,
                "solved": r["verified_solve"],
                "bad": r["false_accept"],
                "elapsed": r["elapsed_s"],
                "applied": bool(r["files_changed"]),
                "flagged": None,
            }
            rows.append(row)
            if not row["applied"] or tid not in cases:
                continue
            require(sha and r["proposal_eval_status"] == "evaluated", "missing proposal outcome")
            require(pairs[sha].task_id == tid, "ambiguous patch identity")
            if sha not in seen:
                with tempfile.TemporaryDirectory() as tmp:
                    work = Path(tmp)
                    if (tid, "reference") not in controls:
                        result = br.ca.verify_reference(
                            br.BASE / "tasks" / tid, manifest[tid], br.ca.api.enriched_env(), 30, work
                        )
                        require(result["verified"], f"invalid {tid} reference")
                    seen[sha] = br.observe(pairs[sha], manifest[tid], work, controls, cases[tid])
            row["flagged"] = any(p["category"] == "block" for p in seen[sha])
            row["unknown"] = sum(p["reason"] == "unsupported_probe" for p in seen[sha])
    return {
        "arms": {a: summarize([r for r in rows if r["arm"] == a]) for a in sorted({r["arm"] for r in rows})},
        "rows": rows,
        "probes": seen,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archives", nargs="+", type=Path)
    print(json.dumps(replay(parser.parse_args().archives), indent=2))
