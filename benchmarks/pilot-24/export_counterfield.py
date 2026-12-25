#!/usr/bin/env python3
"""Read-only Counterfield exporter and post-freeze evaluator cross-tabulator for mlx-swarm pilots.

Validates a completed pilot experiment directory via ``check_results.py`` (strictly read-only),
translates each task report into Counterfield's redacted ``mlx-swarm-export/1`` JSONL format,
and optionally replays ``counterfield.swarm.evaluate_stream()`` before joining frozen
recommendations against a separate evaluator table.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shlex
import statistics
import sys
from pathlib import Path
from typing import Any

BASE = Path(__file__).resolve().parent
ROOT = BASE.parents[1]
if str(BASE) not in sys.path:
    sys.path.insert(0, str(BASE))

import check_results  # noqa: E402

SCHEMA = "mlx-swarm-export/1"
LEDGER_SCHEMA = "mlx-swarm-ledger/1"
SAFE_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_.:@+-]{0,127}$")
SHA256_RE = re.compile(r"^[0-9a-f]{64}$")
TREE_RE = re.compile(r"^(?:[0-9a-f]{40}|[0-9a-f]{64})$")
AUDIT_VERDICTS = frozenset(("approved", "vetoed", "unavailable"))
DEFAULT_COUNTERFIELD_ROOT = Path.home() / "Projects" / "Counterfield"


def _safe(value: Any) -> str | None:
    if isinstance(value, str) and SAFE_RE.fullmatch(value):
        return value
    return None


def _sha256(value: Any) -> str | None:
    if isinstance(value, str) and SHA256_RE.fullmatch(value):
        return value
    return None


def _tree(value: Any) -> str | None:
    if isinstance(value, str) and TREE_RE.fullmatch(value):
        return value
    return None


def _elapsed_ms(raw_event: dict[str, Any]) -> int | None:
    ms = raw_event.get("ms")
    if type(ms) is int and ms >= 0:
        return ms
    return None


def _sanitize_opaque_id(raw: str, fallback: str) -> str:
    cleaned = re.sub(r"[^A-Za-z0-9_.:@+-]+", ":", raw).strip(":")
    if not cleaned or not cleaned[0].isalnum():
        cleaned = f"id:{cleaned}" if cleaned else fallback
    cleaned = cleaned[:128]
    return cleaned if SAFE_RE.fullmatch(cleaned) else fallback


def _attempt_id(raw_event: dict[str, Any], index: int) -> str:
    agent = raw_event.get("agent")
    attempt = raw_event.get("attempt")
    if isinstance(agent, str) and agent:
        tail = agent.split("/", 1)[1] if "/" in agent else agent
        suffix = f":a{attempt}" if type(attempt) is int and attempt >= 0 else ""
        return _sanitize_opaque_id(f"{tail}{suffix}", f"a{index}")
    if type(attempt) is int and attempt >= 0:
        return f"a{attempt}"
    return f"a{index}"


def _lineage_fields(raw_event: dict[str, Any], include_parent: bool = True) -> dict[str, str]:
    out: dict[str, str] = {}
    rev = _safe(raw_event.get("candidate_rev"))
    if rev is not None:
        out["candidate_rev"] = rev
    if include_parent:
        parent = _safe(raw_event.get("parent_rev"))
        if parent is not None and parent != rev:
            out["parent_rev"] = parent
    tree = _tree(raw_event.get("base_tree"))
    if tree is not None:
        out["base_tree"] = tree
    patch_sha = _sha256(raw_event.get("patch_sha256"))
    if patch_sha is not None:
        out["patch_sha256"] = patch_sha
    return out


def compute_suite_sha256(inputs: dict[str, str]) -> str:
    canonical = json.dumps(inputs, sort_keys=True, separators=(",", ":")).encode("utf-8")
    return hashlib.sha256(canonical).hexdigest()


def _infer_audit_policy_from_flags(flags: list[str]) -> str:
    if "--no-auditor" in flags:
        return "off"
    if "--audit-policy" in flags:
        idx = flags.index("--audit-policy")
        if idx + 1 < len(flags):
            return flags[idx + 1]
    return "off"


def build_run_records(
    *,
    experiment: str,
    arm: str,
    task: str,
    binary_sha256: str,
    suite_sha256: str,
    report: dict[str, Any] | None,
    row: dict[str, Any] | None = None,
    arm_flags: list[str] | None = None,
) -> tuple[list[dict[str, Any]], dict[str, Any]]:
    """Translate one raw swarm report (or missing report) into redacted export records
    plus a separate evaluator join row.

    Privacy guarantee: export records contain ONLY allowlisted structural fields
    (no prompts, source, diffs, paths, findings text, raw errors, or hidden scores).
    """
    exp_id = _sanitize_opaque_id(experiment, "exp")
    arm_id = _sanitize_opaque_id(arm, "arm")
    task_id = _sanitize_opaque_id(task, "task")
    if not _sha256(binary_sha256):
        raise ValueError(f"invalid binary_sha256: {binary_sha256!r}")
    if not _sha256(suite_sha256):
        raise ValueError(f"invalid suite_sha256: {suite_sha256!r}")

    if report is None:
        run_id = _sanitize_opaque_id(f"missing-report-{arm_id}-{task_id}", "missing-report")
        header = {
            "record": "run",
            "schema": SCHEMA,
            "experiment": exp_id,
            "arm": arm_id,
            "task": task_id,
            "run_id": run_id,
            "binary_sha256": binary_sha256,
            "suite_sha256": suite_sha256,
        }
        policy = (row or {}).get("audit_policy") or (
            _infer_audit_policy_from_flags(arm_flags) if arm_flags is not None else "unknown"
        )
        eval_row = _build_evaluator_row(exp_id, arm_id, task_id, run_id, policy, row, report=None)
        return [header], eval_row

    raw_run_id = report.get("id")
    run_id = _safe(raw_run_id) or _sanitize_opaque_id(f"run-{arm_id}-{task_id}", "run-0")
    header = {
        "record": "run",
        "schema": SCHEMA,
        "experiment": exp_id,
        "arm": arm_id,
        "task": task_id,
        "run_id": run_id,
        "binary_sha256": binary_sha256,
        "suite_sha256": suite_sha256,
    }

    raw_events = report.get("events")
    if not isinstance(raw_events, list):
        raise ValueError(f"run {run_id}: report missing events array")

    # Integrity check: archived patch SHA-256 must match instrumented report patch digest when both exist.
    row_patch_sha = (row or {}).get("patch_sha256")
    report_patch_sha = _sha256(report.get("patch_sha256"))
    if row_patch_sha and report_patch_sha and row_patch_sha != report_patch_sha:
        raise ValueError(
            f"{arm}/{task} archived patch_sha256 disagrees with report patch_sha256"
        )

    audit_policy = "unknown"
    exported_events: list[dict[str, Any]] = []
    seq = 0
    attempt_counter = 0
    saw_application = False

    def emit(kind: str, raw_event: dict[str, Any] | None = None, **fields: Any) -> None:
        nonlocal seq
        rec: dict[str, Any] = {
            "record": "event",
            "seq": seq,
            "event_id": f"e{seq}",
            "kind": kind,
        }
        if raw_event is not None:
            ms = _elapsed_ms(raw_event)
            if ms is not None:
                rec["elapsed_ms"] = ms
        for k, v in fields.items():
            if v is not None:
                rec[k] = v
        exported_events.append(rec)
        seq += 1

    # Preserve exact report array index order; never sort by elapsed_ms.
    for raw_event in raw_events:
        if not isinstance(raw_event, dict):
            continue
        ev_name = raw_event.get("event")
        if ev_name == "settings":
            pol = raw_event.get("audit_policy")
            if isinstance(pol, str) and pol:
                audit_policy = pol
            elif raw_event.get("audit") is False:
                audit_policy = "off"
        elif ev_name == "attempt":
            attempt_counter += 1
            emit("attempt_start", raw_event, attempt_id=_attempt_id(raw_event, attempt_counter))
        elif ev_name == "verification":
            phase = _safe(raw_event.get("phase"))
            exit_code = raw_event.get("exit")
            exit_val = exit_code if type(exit_code) is int else None
            lineage = _lineage_fields(raw_event)
            if phase == "final_replay":
                outcome = "pass" if exit_val == 0 else "fail"
                emit(
                    "final_replay",
                    raw_event,
                    phase="final_replay",
                    exit=exit_val,
                    outcome=outcome,
                    **lineage,
                )
            else:
                emit("verification", raw_event, phase=phase, exit=exit_val, **lineage)
        elif ev_name == "caller_inconclusive":
            emit("caller_waiver", raw_event, waiver=True)
        elif ev_name == "candidate_selected":
            emit("candidate_selected", raw_event, **_lineage_fields(raw_event))
        elif ev_name == "winner_audit":
            verdict = raw_event.get("status")
            if verdict in AUDIT_VERDICTS:
                emit(
                    "winner_audit",
                    raw_event,
                    verdict=verdict,
                    **_lineage_fields(raw_event, include_parent=False),
                )
        elif ev_name == "post_audit_repair":
            failed = raw_event.get("status") == "failed" or raw_event.get("passed") is False
            repair_verdict = "failed" if failed else "repaired"
            lineage = _lineage_fields(raw_event, include_parent=True)
            emit("post_audit_repair", raw_event, verdict=repair_verdict, **lineage)
            # Schema bridge rule for Stage 5.5 repair: emit candidate B's re-audit as a
            # winner_audit record at the next contiguous seq so counterfield.swarm scores
            # both parent A and replacement B independently.
            reaudit = raw_event.get("audit")
            if reaudit in AUDIT_VERDICTS:
                reaudit_lineage = _lineage_fields(raw_event, include_parent=False)
                emit("winner_audit", raw_event, verdict=reaudit, **reaudit_lineage)
        elif ev_name == "application":
            saw_application = True
            outcome = "applied" if raw_event.get("outcome") == "applied" else "not_applied"
            lineage = _lineage_fields(raw_event)
            if row_patch_sha and "patch_sha256" in lineage and lineage["patch_sha256"] != row_patch_sha:
                raise ValueError(
                    f"{arm}/{task} archived patch_sha256 disagrees with application event"
                )
            emit("application", raw_event, outcome=outcome, **lineage)

    if not saw_application and report.get("applied") is True:
        # Legacy pre-instrumentation reports do not emit an explicit application event.
        emit("application", None, outcome="applied")

    if audit_policy == "unknown":
        audit_policy = (row or {}).get("audit_policy") or (
            _infer_audit_policy_from_flags(arm_flags) if arm_flags is not None else "unknown"
        )

    audit_label = _safe(report.get("audit")) or "disabled"
    report_rec = {
        "record": "report",
        "audit": audit_label,
        "events": len(exported_events),
    }

    records = [header, *exported_events, report_rec]
    eval_row = _build_evaluator_row(exp_id, arm_id, task_id, run_id, audit_policy, row, report)
    return records, eval_row


def _build_evaluator_row(
    experiment: str,
    arm: str,
    task: str,
    run_id: str,
    audit_policy: str,
    row: dict[str, Any] | None,
    report: dict[str, Any] | None,
) -> dict[str, Any]:
    r = row or {}
    applied = (
        bool(report["applied"])
        if report is not None and "applied" in report
        else bool(r.get("files_changed")) and r.get("exit_code") == 0
    )
    return {
        "experiment": experiment,
        "arm": arm,
        "task": task,
        "run_id": run_id,
        "audit_policy": audit_policy,
        "applied": applied,
        "verified_solve": bool(r.get("verified_solve")) if "verified_solve" in r else None,
        "false_accept": bool(r.get("false_accept")) if "false_accept" in r else None,
        "unpinned_apply": bool(r.get("unpinned_apply")) if "unpinned_apply" in r else None,
        "proposal_visible_pass": (
            bool(r["proposal_visible_pass"]) if r.get("proposal_visible_pass") is not None else None
        ),
        "proposal_hidden_pass": (
            bool(r["proposal_hidden_pass"]) if r.get("proposal_hidden_pass") is not None else None
        ),
        "proposal_eval_status": r.get("proposal_eval_status"),
        "timed_out": bool(r.get("timed_out")) if "timed_out" in r else None,
        "completion_tokens": (
            report.get("completion_tokens")
            if report is not None and "completion_tokens" in report
            else r.get("completion_tokens")
        ),
        "elapsed_s": r.get("elapsed_s"),
    }


def serialize_jsonl(records: list[dict[str, Any]]) -> str:
    return "".join(json.dumps(rec, sort_keys=True, separators=(",", ":")) + "\n" for rec in records)


def export_experiment(
    folder: Path,
    suite: Path,
    binary: Path,
    *,
    out_path: Path | None = None,
    evaluator_out: Path | None = None,
    validate: bool = True,
) -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
    """Validate and export a completed pilot experiment directory without modifying it."""
    folder = Path(folder)
    suite = Path(suite)
    binary = Path(binary)
    if validate:
        check_results.check_results(folder, suite, binary)

    experiment = json.loads((folder / "experiment.json").read_text(encoding="utf-8"))
    exp_id = experiment["experiment"]
    binary_sha256 = experiment["binary_sha256"]
    suite_sha256 = compute_suite_sha256(experiment["inputs"])
    arm_flags_map = {
        spec.split(":", 1)[0]: shlex.split(spec.split(":", 1)[1])
        for spec in experiment.get("arms", [])
    }

    rows = [
        json.loads(line)
        for line in (folder / "pilot_runs.jsonl").read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]

    all_records: list[dict[str, Any]] = []
    evaluator_rows: list[dict[str, Any]] = []
    for row in rows:
        arm = row["arm"]
        task = row["task_id"]
        log_json = folder / "logs" / arm / f"{task}.json"
        report = json.loads(log_json.read_text(encoding="utf-8")) if log_json.is_file() else None
        run_records, eval_row = build_run_records(
            experiment=exp_id,
            arm=arm,
            task=task,
            binary_sha256=binary_sha256,
            suite_sha256=suite_sha256,
            report=report,
            row=row,
            arm_flags=arm_flags_map.get(arm),
        )
        all_records.extend(run_records)
        evaluator_rows.append(eval_row)

    if out_path is not None:
        out_path = Path(out_path)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(serialize_jsonl(all_records), encoding="utf-8")

    if evaluator_out is not None:
        evaluator_out = Path(evaluator_out)
        evaluator_out.parent.mkdir(parents=True, exist_ok=True)
        evaluator_out.write_text(serialize_jsonl(evaluator_rows), encoding="utf-8")

    return all_records, evaluator_rows


def load_counterfield(counterfield_root: Path | None = None):
    root = (
        Path(counterfield_root)
        if counterfield_root is not None
        else Path(os.environ.get("COUNTERFIELD_ROOT", str(DEFAULT_COUNTERFIELD_ROOT)))
    )
    root_str = str(root.resolve())
    if root_str not in sys.path:
        sys.path.insert(0, root_str)
    from counterfield import inspection, swarm

    return swarm, inspection


def replay_recommendations(
    export_path: Path,
    *,
    counterfield_root: Path | None = None,
) -> tuple[list[Any], tuple[Any, ...]]:
    """Read a redacted export JSONL and freeze Counterfield recommendations before any join."""
    swarm, _ = load_counterfield(counterfield_root)
    runs = swarm.read(export_path)
    recs = swarm.evaluate_stream(runs)
    return runs, recs


def _candidate_outcome(run: Any, candidate_rev: str | None, eval_row: dict[str, Any]) -> str:
    if candidate_rev is not None:
        for ev in reversed(run.events):
            if ev.kind == "application" and ev.get("candidate_rev") == candidate_rev:
                return "applied" if ev.get("outcome") == "applied" else "blocked"
        for ev in run.events:
            if (
                ev.kind == "post_audit_repair"
                and ev.get("parent_rev") == candidate_rev
                and ev.get("verdict") == "repaired"
            ):
                return "replaced"
        return "blocked"
    if run.report is None:
        return "unknown"
    return "applied" if eval_row.get("applied") else "blocked"


def _rate(numerator: int, denominator: int) -> dict[str, Any]:
    return {
        "numerator": numerator,
        "denominator": denominator,
        "ratio": round(numerator / denominator, 6) if denominator else None,
    }


def join_and_crosstab(
    runs: list[Any],
    recommendations: tuple[Any, ...] | list[Any],
    evaluator_rows: list[dict[str, Any]],
) -> dict[str, Any]:
    """Join frozen Counterfield recommendations with separate evaluator outcomes.

    Keyed by ``(experiment, arm, task, run_id)``. Preserves disabled reviews separately
    from missing/unavailable coverage gaps. Blocked proposals only receive a known
    ``hidden_outcome`` when ``proposal_eval_status`` is ``"evaluated"`` (or omitted on
    legacy rows) so ``patch_apply_failed`` / ``oracle_infra_error`` stay ``"unknown"``.
    """
    run_by_id = {r.run_id: r for r in runs}
    eval_by_key = {
        (row["experiment"], row["arm"], row["task"], row["run_id"]): row
        for row in evaluator_rows
    }
    if len(eval_by_key) != len(evaluator_rows):
        raise ValueError("duplicate evaluator join key (experiment, arm, task, run_id)")

    join_rows: list[dict[str, Any]] = []
    for rec in recommendations:
        run = run_by_id[rec.run_id]
        key = (run.experiment, run.arm, run.task, run.run_id)
        if key not in eval_by_key:
            raise ValueError(f"missing evaluator row for {key}")
        ev_row = eval_by_key[key]
        policy = ev_row.get("audit_policy") or "unknown"
        review_disabled = (
            rec.verdict == "coverage_gap"
            and rec.reason == "missing_audit"
            and policy == "off"
        )
        cand_outcome = _candidate_outcome(run, rec.candidate_rev, ev_row)
        prop_eval_status = ev_row.get("proposal_eval_status")
        if cand_outcome == "applied":
            if ev_row.get("verified_solve") is True:
                hidden = "correct"
            elif ev_row.get("false_accept") is True:
                hidden = "incorrect"
            else:
                hidden = "unknown"
        elif (
            cand_outcome == "blocked"
            and prop_eval_status in (None, "evaluated")
            and ev_row.get("proposal_hidden_pass") is not None
        ):
            prop_vis = ev_row.get("proposal_visible_pass")
            if ev_row.get("proposal_hidden_pass") is True and prop_vis is not False:
                hidden = "correct"
            else:
                hidden = "incorrect"
        else:
            hidden = "unknown"

        join_rows.append(
            {
                "experiment": run.experiment,
                "arm": run.arm,
                "task": run.task,
                "run_id": run.run_id,
                "candidate_rev": rec.candidate_rev,
                "trigger_seq": rec.trigger_seq,
                "rule": rec.rule,
                "verdict": rec.verdict,
                "reason": rec.reason,
                "audit_policy": policy,
                "review_disabled": review_disabled,
                "candidate_outcome": cand_outcome,
                "hidden_outcome": hidden,
                "proposal_eval_status": prop_eval_status,
            }
        )

    arms = sorted({r.arm for r in runs})
    by_arm: dict[str, Any] = {}
    for arm in arms:
        arm_runs = [r for r in runs if r.arm == arm]
        arm_evals = [
            eval_by_key[(r.experiment, r.arm, r.task, r.run_id)]
            for r in arm_runs
            if (r.experiment, r.arm, r.task, r.run_id) in eval_by_key
        ]
        arm_rows = [j for j in join_rows if j["arm"] == arm]

        verdicts = {"approve": 0, "shadow_veto": 0, "coverage_gap": 0}
        gap_reasons = {
            "disabled_review": 0,
            "review_unavailable": 0,
            "missing_audit": 0,
            "missing_report": 0,
            "ambiguous_patch_identity": 0,
            "broken_lineage": 0,
        }
        applied_buckets = {
            name: {"correct": 0, "incorrect": 0, "unknown": 0, "total": 0}
            for name in (
                "approve",
                "shadow_veto",
                "review_unavailable",
                "disabled_review",
                "other_coverage_gap",
            )
        }
        blocked_counts: dict[str, int] = {}
        blocked_buckets = {
            name: {"correct": 0, "incorrect": 0, "unknown": 0, "total": 0}
            for name in ("approve", "shadow_veto", "review_unavailable", "other")
        }
        blocked_eval_statuses: dict[str, int] = {}
        replaced_counts: dict[str, int] = {}

        for j in arm_rows:
            verdicts[j["verdict"]] = verdicts.get(j["verdict"], 0) + 1
            if j["verdict"] == "coverage_gap":
                gap_key = "disabled_review" if j["review_disabled"] else j["reason"]
                gap_reasons[gap_key] = gap_reasons.get(gap_key, 0) + 1

            if j["candidate_outcome"] == "applied":
                if j["verdict"] == "approve":
                    bucket = "approve"
                elif j["verdict"] == "shadow_veto":
                    bucket = "shadow_veto"
                elif j["review_disabled"]:
                    bucket = "disabled_review"
                elif j["reason"] == "review_unavailable":
                    bucket = "review_unavailable"
                else:
                    bucket = "other_coverage_gap"
                applied_buckets[bucket][j["hidden_outcome"]] += 1
                applied_buckets[bucket]["total"] += 1
            elif j["candidate_outcome"] == "replaced":
                k = f"{j['verdict']}:{j['reason']}"
                replaced_counts[k] = replaced_counts.get(k, 0) + 1
            else:
                k = f"{j['verdict']}:{j['reason']}"
                blocked_counts[k] = blocked_counts.get(k, 0) + 1
                if j["verdict"] == "approve":
                    b_bucket = "approve"
                elif j["verdict"] == "shadow_veto":
                    b_bucket = "shadow_veto"
                elif j["reason"] == "review_unavailable":
                    b_bucket = "review_unavailable"
                else:
                    b_bucket = "other"
                blocked_buckets[b_bucket][j["hidden_outcome"]] += 1
                blocked_buckets[b_bucket]["total"] += 1
                st = j.get("proposal_eval_status") or "unknown"
                blocked_eval_statuses[st] = blocked_eval_statuses.get(st, 0) + 1

        applied_incorrect = sum(b["incorrect"] for b in applied_buckets.values())
        applied_correct = sum(b["correct"] for b in applied_buckets.values())
        veto_incorrect = applied_buckets["shadow_veto"]["incorrect"]
        veto_correct = applied_buckets["shadow_veto"]["correct"]
        unavail_incorrect = applied_buckets["review_unavailable"]["incorrect"]
        unavail_correct = applied_buckets["review_unavailable"]["correct"]
        missed_incorrect = applied_buckets["approve"]["incorrect"]

        obs_blocked_correct = sum(b["correct"] for b in blocked_buckets.values())
        obs_blocked_incorrect = sum(b["incorrect"] for b in blocked_buckets.values())
        obs_blocked_unknown = sum(b["unknown"] for b in blocked_buckets.values())
        obs_blocked_evaluated = obs_blocked_correct + obs_blocked_incorrect
        obs_blocked_total = obs_blocked_evaluated + obs_blocked_unknown
        b_veto = blocked_buckets["shadow_veto"]
        b_unavail = blocked_buckets["review_unavailable"]

        non_disabled_total = len(arm_rows) - gap_reasons["disabled_review"]
        scored_total = verdicts["approve"] + verdicts["shadow_veto"]

        tokens = [e["completion_tokens"] for e in arm_evals if e.get("completion_tokens") is not None]
        elapsed = [e["elapsed_s"] for e in arm_evals if e.get("elapsed_s") is not None]
        by_arm[arm] = {
            "runs": len(arm_runs),
            "recommendations": len(arm_rows),
            "verdicts": verdicts,
            "coverage_gaps": gap_reasons,
            "applied": applied_buckets,
            "blocked": blocked_counts,
            "blocked_outcomes": blocked_buckets,
            "blocked_eval_statuses": blocked_eval_statuses,
            "replaced": replaced_counts,
            "rates": {
                "incorrect_applications_flagged": _rate(veto_incorrect, applied_incorrect),
                "correct_applications_at_risk": _rate(veto_correct, applied_correct),
                "missed_errors": _rate(missed_incorrect, applied_incorrect),
                "coverage": _rate(scored_total, non_disabled_total),
                "fail_closed_gate_sim": {
                    "incorrect_blocked": _rate(
                        veto_incorrect + unavail_incorrect, applied_incorrect
                    ),
                    "correct_blocked": _rate(veto_correct + unavail_correct, applied_correct),
                },
                "observed_blocked": {
                    "total": obs_blocked_total,
                    "evaluated": obs_blocked_evaluated,
                    "unknown": obs_blocked_unknown,
                    "wrong_block_rate": _rate(obs_blocked_correct, obs_blocked_evaluated),
                    "right_block_rate": _rate(obs_blocked_incorrect, obs_blocked_evaluated),
                    "veto_wrong_block_rate": _rate(
                        b_veto["correct"], b_veto["correct"] + b_veto["incorrect"]
                    ),
                    "veto_right_block_rate": _rate(
                        b_veto["incorrect"], b_veto["correct"] + b_veto["incorrect"]
                    ),
                    "unavailable_wrong_block_rate": _rate(
                        b_unavail["correct"], b_unavail["correct"] + b_unavail["incorrect"]
                    ),
                    "unavailable_right_block_rate": _rate(
                        b_unavail["incorrect"], b_unavail["correct"] + b_unavail["incorrect"]
                    ),
                },
            },
            "cost": {
                "verified_solves": sum(1 for e in arm_evals if e.get("verified_solve") is True),
                "false_accepts": sum(1 for e in arm_evals if e.get("false_accept") is True),
                "total_completion_tokens": sum(tokens) if tokens else None,
                "median_elapsed_s": round(statistics.median(elapsed), 3) if elapsed else None,
            },
        }

    return {
        "schema": SCHEMA,
        "join_rows": join_rows,
        "by_arm": by_arm,
    }


def export_ledger(
    folder: Path,
    suite: Path,
    binary: Path,
    out_path: Path,
    *,
    validate: bool = True,
) -> dict[str, Any]:
    """Emit the ordered evidence ledger (``mlx-swarm-ledger/1``) behind the v1 export.

    Counterfield's repeat / progress / cost rules vote at call starts over four
    typed facts this file records run-scoped, with no worker, attempt or transport
    identifiers:

    - ``start``   from each model call: ``signature = role:stage:target_id`` (the
      normalized call identity; feedback and retries change the prompt, not the
      identity) and from each oracle run: ``signature = verify:<phase>[:<cmd_id>]``.
    - ``charge``  from each model call: ``units`` = settled completion tokens
      (the retained reservation when usage is unknown).
    - ``verified`` first passing oracle per (progress domain, phase).
    - ``result``  ``ok:<finish_reason>`` / ``error:<class>`` for calls, and
      ``pass`` / ``fail`` for oracle runs.

    The progress domain is the executed task (``<task>:<run_id>``): one domain
    across worker handoffs and repairs. Rows are ordered by the recorded start
    instant, ties by report array position; ``accepted_ms`` is the monotone clamp
    Counterfield's ledger requires. Reports recorded before per-call facts existed
    contribute explicit coverage gaps — never approximations.
    """
    folder, suite, binary, out_path = Path(folder), Path(suite), Path(binary), Path(out_path)
    if validate:
        check_results.check_results(folder, suite, binary)
    experiment = json.loads((folder / "experiment.json").read_text(encoding="utf-8"))
    exp_id = _sanitize_opaque_id(experiment["experiment"], "exp")
    rows = [
        json.loads(line)
        for line in (folder / "pilot_runs.jsonl").read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]

    ledger_rows: list[dict[str, Any]] = []
    gaps: dict[str, int] = {}
    accepted_ms = 0
    seq = 1  # Counterfield's ledger schema is 1-based: seq > 0.

    def gap(name: str) -> None:
        gaps[name] = gaps.get(name, 0) + 1

    for row in rows:
        arm = _sanitize_opaque_id(row["arm"], "arm")
        task = _sanitize_opaque_id(row["task_id"], "task")
        log_json = folder / "logs" / row["arm"] / f"{row['task_id']}.json"
        report = json.loads(log_json.read_text(encoding="utf-8")) if log_json.is_file() else None
        if report is None:
            gap("missing_report")
            continue
        run_id = _safe(report.get("id")) or _sanitize_opaque_id(f"run-{arm}-{task}", "run-0")
        domain = f"{task}:{run_id}"
        raw_events = report.get("events")
        if not isinstance(raw_events, list):
            gap("missing_report")
            continue

        pending: list[tuple[int, int, int, str, str, dict[str, Any]]] = []
        for index, ev in enumerate(raw_events):
            if not isinstance(ev, dict):
                continue
            candidate_rev = _safe(ev.get("candidate_rev"))
            name = ev.get("event")
            if name == "inference":
                role, stage, start_ms = ev.get("role"), ev.get("stage"), ev.get("start_ms")
                if not (isinstance(role, str) and type(start_ms) is int and start_ms >= 0):
                    gap("legacy_inference")
                    continue
                target = ev.get("target_id")
                signature = f"{role}:{stage}:{target if isinstance(target, str) else ''}"
                within = 0
                pending.append((start_ms, index, within, "start", signature, ev))
                settled = ev.get("settled")
                if type(settled) is int and settled >= 0:
                    within += 1
                    pending.append((start_ms, index, within, "charge", settled, ev))
                ok = ev.get("ok")
                if ok is True:
                    finish = ev.get("finish_reason")
                    if isinstance(finish, str) and finish:
                        within += 1
                        pending.append((start_ms, index, within, "result", f"ok:{finish}", ev))
                    else:
                        gap("missing_finish_reason")
                elif ok is False:
                    err = ev.get("error_class")
                    within += 1
                    pending.append((
                        start_ms, index, within, "result",
                        f"error:{err if isinstance(err, str) else 'unknown'}", ev,
                    ))
            elif name == "verification":
                phase = ev.get("phase")
                if not isinstance(phase, str) or not phase:
                    continue
                passed, cmd = ev.get("passed"), ev.get("cmd_id")
                ms = ev.get("ms")
                if type(ms) is not int or ms < 0:
                    gap("missing_ms")
                    continue
                signature = f"verify:{phase}:{cmd}" if isinstance(cmd, str) and cmd else f"verify:{phase}"
                if passed is None:
                    gap("legacy_verification")
                within = 0
                pending.append((ms, index, within, "start", signature, ev))
                if passed is True:
                    pending.append((ms, index, 1, "verified", phase, ev))
                    pending.append((ms, index, 2, "result", "pass", ev))
                elif passed is False:
                    pending.append((ms, index, 1, "result", "fail", ev))

        seen_milestones: set[tuple[str, str]] = set()
        for ms, _index, _within, kind, value, ev in sorted(
            pending, key=lambda item: (item[0], item[1], item[2])
        ):
            if kind == "verified":
                key = (domain, value)
                if key in seen_milestones:
                    continue
                seen_milestones.add(key)
            accepted_ms = max(accepted_ms, ms)
            rec: dict[str, Any] = {
                "record": "ledger",
                "schema": LEDGER_SCHEMA,
                "seq": seq,
                "event_id": f"{run_id}:{seq}",
                "source_ms": ms,
                "accepted_ms": accepted_ms,
                "task_revision": domain,
                "run_id": run_id,
                "arm": arm,
                "task": task,
                "kind": kind,
            }
            if kind == "start":
                rec["signature"] = value
            elif kind == "charge":
                rec["units"] = value
            elif kind == "verified":
                rec["check_id"] = value
                phase = ev.get("phase")
                if isinstance(phase, str) and phase:
                    rec["phase"] = _safe(phase) or phase
            else:
                rec["result"] = value
            if kind in ("start", "verified", "result"):
                candidate = _safe(ev.get("candidate_rev"))
                if candidate is not None:
                    rec["candidate_rev"] = candidate
            ledger_rows.append(rec)
            seq += 1

    header = {
        "record": "ledger_header",
        "schema": LEDGER_SCHEMA,
        "experiment": exp_id,
        "runs": len(rows),
        "rows": len(ledger_rows),
        "gaps": gaps,
    }
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(serialize_jsonl([header, *ledger_rows]), encoding="utf-8")
    return header


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("folder", type=Path, help="Completed pilot experiment directory")
    ap.add_argument("--suite", type=Path, default=BASE, help="Frozen task suite directory")
    ap.add_argument(
        "--binary",
        type=Path,
        default=ROOT / "mlx-swarm/target/release/mlx-swarm",
        help="mlx-swarm binary used for the experiment",
    )
    ap.add_argument(
        "--out",
        type=Path,
        help="Output path for redacted mlx-swarm-export/1 JSONL (default: <folder>/counterfield/export.jsonl)",
    )
    ap.add_argument(
        "--evaluator-out",
        type=Path,
        help="Optional output path for separate evaluator join table JSONL",
    )
    ap.add_argument(
        "--recommendations-out",
        type=Path,
        help="Optional output path for frozen Counterfield recommendations JSON (implies --replay)",
    )
    ap.add_argument(
        "--crosstab-out",
        type=Path,
        help="Optional output path for post-freeze cross-tabulation JSON (implies --replay)",
    )
    ap.add_argument(
        "--counterfield-root",
        type=Path,
        default=None,
        help="Path to Counterfield checkout (default: $COUNTERFIELD_ROOT or ~/Projects/Counterfield)",
    )
    ap.add_argument(
        "--replay",
        action="store_true",
        help="Replay exported JSONL through counterfield.swarm and cross-tabulate",
    )
    ap.add_argument(
        "--ledger-out",
        type=Path,
        help="Optional output path for the mlx-swarm-ledger/1 evidence ledger (per-call starts, "
        "settled charges, verified milestones, results)",
    )
    args = ap.parse_args(argv)

    out_path = args.out or (args.folder / "counterfield" / "export.jsonl")
    records, evaluator_rows = export_experiment(
        args.folder,
        args.suite,
        args.binary,
        out_path=out_path,
        evaluator_out=args.evaluator_out,
    )
    run_count = sum(1 for r in records if r["record"] == "run")
    print(f"Exported {run_count} runs ({len(records)} records) to {out_path}")

    if args.ledger_out:
        header = export_ledger(args.folder, args.suite, args.binary, args.ledger_out)
        print(
            f"Ledger: {header['rows']} rows ({header['runs']} runs) to {args.ledger_out}"
            f" — gaps: {header['gaps'] or 'none'}"
        )

    if args.replay or args.recommendations_out or args.crosstab_out:
        runs, recs = replay_recommendations(out_path, counterfield_root=args.counterfield_root)
        frozen = [r.to_dict() for r in recs]
        if args.recommendations_out:
            args.recommendations_out.parent.mkdir(parents=True, exist_ok=True)
            args.recommendations_out.write_text(
                json.dumps(frozen, indent=2, sort_keys=True) + "\n", encoding="utf-8"
            )
        crosstab = join_and_crosstab(runs, recs, evaluator_rows)
        if args.crosstab_out:
            args.crosstab_out.parent.mkdir(parents=True, exist_ok=True)
            args.crosstab_out.write_text(
                json.dumps(crosstab, indent=2, sort_keys=True) + "\n", encoding="utf-8"
            )
        print(
            f"Replayed {len(runs)} runs -> {len(recs)} recommendations across "
            f"{len(crosstab['by_arm'])} arm(s)"
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
