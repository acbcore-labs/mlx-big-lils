#!/usr/bin/env python3
"""Reproducible offline E1 re-scorer for completed/historical pilot experiment directories.

Strictly read-only with respect to the source experiment directory and never fails on
historical release-binary SHA-256 mismatches. Evaluates every archived ``.patch`` (both
applied and blocked) against the task suite's visible and hidden oracles in isolated temp
directories, computes the Stage 1 calibration scorecard, and optionally replays the derived
evidence through Counterfield into a separate output directory.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import shlex
import sys
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

BASE = Path(__file__).resolve().parent
if str(BASE) not in sys.path:
    sys.path.insert(0, str(BASE))

import export_counterfield as ec  # noqa: E402
import run_pilot as rp  # noqa: E402


def _verify_suite_inputs(suite: Path, inputs: dict[str, str]) -> dict[str, Any]:
    checked = 0
    mismatched: list[str] = []
    missing: list[str] = []
    for rel, expected_sha in sorted(inputs.items()):
        p = suite / rel
        if not p.is_file():
            missing.append(rel)
            continue
        checked += 1
        actual = hashlib.sha256(p.read_bytes()).hexdigest()
        if actual != expected_sha:
            mismatched.append(rel)
    return {
        "checked": checked,
        "missing": missing,
        "mismatched": mismatched,
        "ok": not missing and not mismatched,
    }


def rescore_experiment(
    exp_dir: Path,
    out_dir: Path,
    *,
    suite: Path = BASE,
    timeout_s: int = 60,
    counterfield_root: Path | None = None,
    skip_counterfield: bool = False,
    strict_suite: bool = False,
) -> dict[str, Any]:
    """Re-score an experiment directory without mutating it, writing derived outputs to ``out_dir``."""
    exp_dir = Path(exp_dir).resolve()
    out_dir = Path(out_dir).resolve()
    suite = Path(suite).resolve()

    if out_dir == exp_dir or exp_dir in out_dir.parents:
        raise ValueError(
            f"--out-dir ({out_dir}) must be separate from source experiment dir ({exp_dir})"
        )
    exp_json_path = exp_dir / "experiment.json"
    runs_jsonl_path = exp_dir / "pilot_runs.jsonl"
    if not exp_json_path.is_file() or not runs_jsonl_path.is_file():
        raise FileNotFoundError(
            f"{exp_dir} must contain experiment.json and pilot_runs.jsonl"
        )

    experiment = json.loads(exp_json_path.read_text(encoding="utf-8"))
    exp_id = experiment["experiment"]
    recorded_binary_sha = experiment["binary_sha256"]
    suite_inputs = experiment.get("inputs", {})
    suite_check = _verify_suite_inputs(suite, suite_inputs)
    if strict_suite and not suite_check["ok"]:
        raise ValueError(
            f"suite mismatch: missing={suite_check['missing']} mismatched={suite_check['mismatched']}"
        )

    suite_sha256 = ec.compute_suite_sha256(suite_inputs)
    tasks_by_id = {m["task_id"]: m for m in experiment.get("tasks", [])}
    arm_flags_map = {
        spec.split(":", 1)[0]: shlex.split(spec.split(":", 1)[1])
        for spec in experiment.get("arms", [])
    }
    env = rp.enriched_env()

    orig_rows = [
        json.loads(line)
        for line in runs_jsonl_path.read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]

    rescored_rows: list[dict[str, Any]] = []
    replay_rows: list[dict[str, Any]] = []
    cf_records: list[dict[str, Any]] = []
    cf_eval_rows: list[dict[str, Any]] = []

    applied_checked = 0
    applied_agreed = 0
    status_counts: dict[str, int] = {}

    for row in orig_rows:
        arm = row["arm"]
        tid = row["task_id"]
        meta = tasks_by_id[tid]
        lang = meta["language"]
        ext = {"python": "py", "cpp": "cpp", "rust": "rs"}[lang]
        tdir = suite / "tasks" / tid
        hidden_src = tdir / f"test_hidden.{ext}"

        log_json_path = exp_dir / "logs" / arm / f"{tid}.json"
        log_text_path = exp_dir / "logs" / arm / f"{tid}.log"
        patch_path = exp_dir / "logs" / arm / f"{tid}.patch"

        report = json.loads(log_json_path.read_text(encoding="utf-8")) if log_json_path.is_file() else None
        log_text = log_text_path.read_text(encoding="utf-8", errors="replace") if log_text_path.is_file() else ""
        events = report.get("events", []) if isinstance(report, dict) else []

        am = rp.audit_metrics(events, log_text)
        eval_res: dict[str, Any]
        if patch_path.is_file():
            eval_res = rp.evaluate_archived_patch(
                tdir / "buggy",
                patch_path,
                hidden_src,
                meta["visible_oracle"],
                meta["hidden_oracle"],
                env,
                timeout_s,
            )
        else:
            eval_res = {
                "proposal_visible_pass": None,
                "proposal_hidden_pass": None,
                "proposal_eval_status": "no_patch",
                "proposal_visible_exit": None,
                "proposal_hidden_exit": None,
            }

        st = str(eval_res["proposal_eval_status"])
        status_counts[st] = status_counts.get(st, 0) + 1

        applied = bool(row.get("files_changed")) and row.get("exit_code") == 0
        agrees: bool | None = None
        if applied and st == "evaluated":
            applied_checked += 1
            agrees = (
                eval_res["proposal_visible_pass"] == bool(row.get("visible_pass"))
                and eval_res["proposal_hidden_pass"] == bool(row.get("hidden_pass"))
            )
            if agrees:
                applied_agreed += 1

        rescored = dict(row)
        rescored.update(am)
        rescored.update(rp.inference_metrics(events))
        rescored["proposal_visible_pass"] = eval_res["proposal_visible_pass"]
        rescored["proposal_hidden_pass"] = eval_res["proposal_hidden_pass"]
        rescored["proposal_eval_status"] = eval_res["proposal_eval_status"]
        rescored_rows.append(rescored)

        replay_rows.append(
            {
                "experiment": exp_id,
                "arm": arm,
                "task_id": tid,
                "applied": applied,
                "winner_audit": rescored.get("winner_audit"),
                "audit_unavailable_reason": am["audit_unavailable_reason"],
                "audit_elapsed_s": am["audit_elapsed_s"],
                "audit_log_truncated_salvage": am["audit_log_truncated_salvage"],
                "recorded_visible_pass": row.get("visible_pass"),
                "recorded_hidden_pass": row.get("hidden_pass"),
                "patch_sha256": row.get("patch_sha256"),
                **eval_res,
                "replay_agrees_with_applied": agrees,
            }
        )

        run_recs, eval_row = ec.build_run_records(
            experiment=exp_id,
            arm=arm,
            task=tid,
            binary_sha256=recorded_binary_sha,
            suite_sha256=suite_sha256,
            report=report,
            row=rescored,
            arm_flags=arm_flags_map.get(arm),
        )
        cf_records.extend(run_recs)
        cf_eval_rows.append(eval_row)

    out_dir.mkdir(parents=True, exist_ok=True)
    (out_dir / "replay.jsonl").write_text(
        "".join(json.dumps(r, sort_keys=True) + "\n" for r in replay_rows),
        encoding="utf-8",
    )
    (out_dir / "pilot_runs_rescored.jsonl").write_text(
        "".join(json.dumps(r) + "\n" for r in rescored_rows),
        encoding="utf-8",
    )
    rp.write_scorecard(
        rescored_rows,
        out_dir / "SCORECARD.md",
        experiment.get("servers", {}),
        experiment.get("swap_gb"),
    )

    cf_summary: dict[str, Any] = {"ran": False}
    if not skip_counterfield:
        cf_dir = out_dir / "counterfield"
        cf_dir.mkdir(parents=True, exist_ok=True)
        export_path = cf_dir / "export.jsonl"
        eval_path = cf_dir / "evaluator.jsonl"
        recs_path = cf_dir / "recommendations.json"
        crosstab_path = cf_dir / "crosstab.json"
        export_path.write_text(ec.serialize_jsonl(cf_records), encoding="utf-8")
        eval_path.write_text(ec.serialize_jsonl(cf_eval_rows), encoding="utf-8")
        try:
            runs, recs = ec.replay_recommendations(export_path, counterfield_root=counterfield_root)
            recs_path.write_text(
                json.dumps([r.to_dict() for r in recs], indent=2, sort_keys=True) + "\n",
                encoding="utf-8",
            )
            crosstab = ec.join_and_crosstab(runs, recs, cf_eval_rows)
            crosstab_path.write_text(
                json.dumps(crosstab, indent=2, sort_keys=True) + "\n",
                encoding="utf-8",
            )
            obs_blocked = {
                arm: data["rates"]["observed_blocked"]
                for arm, data in crosstab["by_arm"].items()
                if data["rates"]["observed_blocked"]["total"] > 0
            }
            cf_summary = {
                "ran": True,
                "runs": len(runs),
                "recommendations": len(recs),
                "observed_blocked_by_arm": obs_blocked,
            }
        except Exception as exc:
            cf_summary = {"ran": False, "error": str(exc)}

    manifest = {
        "schema": "pilot-rescore/1",
        "timestamp_utc": datetime.now(timezone.utc).isoformat(),
        "source_dir": str(exp_dir),
        "out_dir": str(out_dir),
        "experiment": exp_id,
        "recorded_binary_sha256": recorded_binary_sha,
        "suite_dir": str(suite),
        "suite_check": suite_check,
        "total_rows": len(orig_rows),
        "proposal_eval_status_counts": status_counts,
        "applied_checked": applied_checked,
        "applied_agreed": applied_agreed,
        "truncated_audit_salvage_count": sum(
            1 for r in replay_rows if r["audit_log_truncated_salvage"]
        ),
        "counterfield": cf_summary,
    }
    (out_dir / "rescore_manifest.json").write_text(
        json.dumps(manifest, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )
    return manifest


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("experiment_dir", type=Path, help="Completed/historical pilot experiment directory")
    ap.add_argument("--out-dir", type=Path, required=True, help="Separate output directory for derived artifacts")
    ap.add_argument("--suite", type=Path, default=BASE, help="Frozen task suite directory")
    ap.add_argument("--timeout", type=int, default=60, help="Per-oracle timeout in seconds")
    ap.add_argument("--counterfield-root", type=Path, default=None, help="Path to Counterfield checkout")
    ap.add_argument("--skip-counterfield", action="store_true", help="Skip Counterfield replay and crosstab")
    ap.add_argument("--strict-suite", action="store_true", help="Fail if any suite input SHA-256 differs")
    args = ap.parse_args(argv)

    manifest = rescore_experiment(
        args.experiment_dir,
        args.out_dir,
        suite=args.suite,
        timeout_s=args.timeout,
        counterfield_root=args.counterfield_root,
        skip_counterfield=args.skip_counterfield,
        strict_suite=args.strict_suite,
    )
    print(
        f"Rescored {manifest['total_rows']} rows from {manifest['experiment']} -> {manifest['out_dir']}"
    )
    print(
        f"  applied agreement: {manifest['applied_agreed']}/{manifest['applied_checked']} | "
        f"statuses: {manifest['proposal_eval_status_counts']} | "
        f"truncated salvage flags: {manifest['truncated_audit_salvage_count']}"
    )
    if manifest["counterfield"].get("ran"):
        print(
            f"  counterfield: {manifest['counterfield']['runs']} runs -> "
            f"{manifest['counterfield']['recommendations']} recs"
        )
    elif "error" in manifest["counterfield"]:
        print(f"  counterfield skipped/error: {manifest['counterfield']['error']}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
