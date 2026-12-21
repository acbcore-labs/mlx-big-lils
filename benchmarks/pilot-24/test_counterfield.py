"""Offline Counterfield bridge tests for mlx-swarm pilot exports.

Uses only stdlib unittest plus the local Counterfield checkout at
$COUNTERFIELD_ROOT (default: ~/Projects/Counterfield). No model, JVM or service required.
"""

from __future__ import annotations

import csv
import hashlib
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path

BASE = Path(__file__).resolve().parent
if str(BASE) not in sys.path:
    sys.path.insert(0, str(BASE))

import export_counterfield as ec  # noqa: E402
from run_pilot import policy_metrics  # noqa: E402

COUNTERFIELD_ROOT = Path(
    os.environ.get("COUNTERFIELD_ROOT", str(Path.home() / "Projects" / "Counterfield"))
)
if str(COUNTERFIELD_ROOT) not in sys.path:
    sys.path.insert(0, str(COUNTERFIELD_ROOT))

from counterfield import swarm  # noqa: E402
from counterfield.inspection import Broker, MAX_BYTES, MAX_ROWS, canonical  # noqa: E402

BIN_SHA = "b" * 64
SUITE_SHA = "5" * 64
TREE = "1" * 40


def sha(ch: str) -> str:
    return ch * 64


def make_report(
    run_id: str,
    events: list[dict],
    *,
    audit: str = "disabled",
    applied: bool = True,
    solved: bool = True,
    candidate_rev: str | None = "c1",
    patch_sha256: str | None = None,
) -> dict:
    rep = {
        "id": run_id,
        "strategy": "Adaptive",
        "seconds": 1.25,
        "limits": {"seconds": 90, "tokens": 2048, "memory_mb": 0},
        "prompt_tokens": 100,
        "cached_tokens": 20,
        "completion_tokens": 50,
        "charged_tokens": 50,
        "peak_host_used_mb": 4096,
        "solved": solved,
        "applied": applied,
        "base_tree": TREE,
        "audit": audit,
        "winner": 0 if solved else None,
        "merge": "Accept",
        "pins": [],
        "events": events,
    }
    if candidate_rev is not None:
        rep["candidate_rev"] = candidate_rev
    if patch_sha256 is not None:
        rep["patch_sha256"] = patch_sha256
    return rep


def export_one(report: dict | None, *, arm: str = "observe", task: str = "t1", row: dict | None = None):
    records, eval_row = ec.build_run_records(
        experiment="exp-01",
        arm=arm,
        task=task,
        binary_sha256=BIN_SHA,
        suite_sha256=SUITE_SHA,
        report=report,
        row=row,
    )
    jsonl = ec.serialize_jsonl(records)
    (run,) = swarm.parse(jsonl.splitlines())
    return records, jsonl, run, eval_row


class CounterfieldBridgeTests(unittest.TestCase):
    def test_observe_veto_with_passing_replay_and_apply_is_shadow_veto(self):
        patch_a = sha("a")
        events = [
            {"event": "settings", "ms": 1, "offline": True, "audit": True, "audit_policy": "observe"},
            {"event": "attempt", "ms": 5, "agent": "run-1-1-0/worker-0", "attempt": 1},
            {
                "event": "verification",
                "ms": 10,
                "phase": "candidate",
                "exit": 0,
                "summary": "/tmp/secret/path.py ok",
                "candidate_rev": "c1",
                "base_tree": TREE,
                "patch_sha256": patch_a,
            },
            {
                "event": "candidate_selected",
                "ms": 11,
                "worker": 0,
                "candidate_rev": "c1",
                "base_tree": TREE,
                "patch_sha256": patch_a,
            },
            {
                "event": "winner_audit",
                "ms": 15,
                "status": "vetoed",
                "risk": "high",
                "findings": ["sensitive finding text"],
                "candidate_rev": "c1",
                "base_tree": TREE,
                "patch_sha256": patch_a,
            },
            {
                "event": "verification",
                "ms": 20,
                "phase": "final_replay",
                "exit": 0,
                "candidate_rev": "c1",
                "base_tree": TREE,
                "patch_sha256": patch_a,
            },
            {
                "event": "application",
                "ms": 22,
                "outcome": "applied",
                "audit": "disabled",
                "candidate_rev": "c1",
                "base_tree": TREE,
                "patch_sha256": patch_a,
            },
        ]
        rep = make_report("run-1-1-0", events, audit="disabled", applied=True, solved=True, patch_sha256=patch_a)
        _, jsonl, run, eval_row = export_one(
            rep,
            row={"verified_solve": False, "false_accept": True, "patch_sha256": patch_a},
        )
        # Stripped privacy fields never appear in redacted export.
        self.assertNotIn("sensitive finding text", jsonl)
        self.assertNotIn("/tmp/secret/path.py", jsonl)
        self.assertNotIn("false_accept", jsonl)

        (rec,) = swarm.evaluate(run)
        self.assertEqual("c1", rec.candidate_rev)
        self.assertEqual("shadow_veto", rec.verdict)
        self.assertEqual("audit_vetoed", rec.reason)
        self.assertEqual("disabled", run.report["audit"])

        ct = ec.join_and_crosstab([run], [rec], [eval_row])
        arm_ct = ct["by_arm"]["observe"]
        self.assertEqual(1, arm_ct["applied"]["shadow_veto"]["incorrect"])
        self.assertEqual(1, arm_ct["rates"]["incorrect_applications_flagged"]["numerator"])
        self.assertEqual(1, arm_ct["rates"]["incorrect_applications_flagged"]["denominator"])

    def test_stage55_repair_bridges_veto_on_a_and_approved_reaudit_on_b(self):
        patch_a, patch_b = sha("a"), sha("b")
        events = [
            {"event": "settings", "ms": 1, "offline": True, "audit": True, "audit_policy": "repair"},
            {"event": "attempt", "ms": 4, "agent": "run-2-1-0/worker-0", "attempt": 1},
            {
                "event": "verification",
                "ms": 8,
                "phase": "candidate",
                "exit": 0,
                "candidate_rev": "A",
                "base_tree": TREE,
                "patch_sha256": patch_a,
            },
            {
                "event": "candidate_selected",
                "ms": 9,
                "worker": 0,
                "candidate_rev": "A",
                "base_tree": TREE,
                "patch_sha256": patch_a,
            },
            {
                "event": "winner_audit",
                "ms": 12,
                "status": "vetoed",
                "candidate_rev": "A",
                "base_tree": TREE,
                "patch_sha256": patch_a,
            },
            {
                "event": "verification",
                "ms": 18,
                "phase": "candidate",
                "exit": 0,
                "candidate_rev": "B",
                "parent_rev": "A",
                "base_tree": TREE,
                "patch_sha256": patch_b,
            },
            {
                "event": "post_audit_repair",
                "ms": 22,
                "worker": 0,
                "status": "repaired",
                "audit": "approved",
                "passed": True,
                "candidate_rev": "B",
                "parent_rev": "A",
                "base_tree": TREE,
                "patch_sha256": patch_b,
            },
            {
                "event": "verification",
                "ms": 25,
                "phase": "final_replay",
                "exit": 0,
                "candidate_rev": "B",
                "parent_rev": "A",
                "base_tree": TREE,
                "patch_sha256": patch_b,
            },
            {
                "event": "application",
                "ms": 27,
                "outcome": "applied",
                "audit": "approved",
                "candidate_rev": "B",
                "parent_rev": "A",
                "base_tree": TREE,
                "patch_sha256": patch_b,
            },
        ]
        rep = make_report(
            "run-2-1-0",
            events,
            audit="approved",
            applied=True,
            solved=True,
            candidate_rev="B",
            patch_sha256=patch_b,
        )
        _, _, run, eval_row = export_one(
            rep,
            arm="adaptive_repair",
            row={"verified_solve": True, "false_accept": False, "patch_sha256": patch_b},
        )
        recs = swarm.evaluate(run)
        self.assertEqual(
            [("A", "shadow_veto", "audit_vetoed"), ("B", "approve", "audit_approved")],
            [(r.candidate_rev, r.verdict, r.reason) for r in recs],
        )
        # Veto on A never contaminates B's supporting events.
        self.assertEqual(set(), set(recs[0].supporting_event_ids) & set(recs[1].supporting_event_ids))

        ct = ec.join_and_crosstab([run], recs, [eval_row])
        join_by_rev = {row["candidate_rev"]: row for row in ct["join_rows"]}
        self.assertEqual("replaced", join_by_rev["A"]["candidate_outcome"])
        self.assertEqual("unknown", join_by_rev["A"]["hidden_outcome"])
        self.assertEqual("applied", join_by_rev["B"]["candidate_outcome"])
        self.assertEqual("correct", join_by_rev["B"]["hidden_outcome"])

    def test_approved_unavailable_disabled_missing_report_and_legacy_ambiguous(self):
        # 1. Approved case
        patch_a = sha("a")
        approved_rep = make_report(
            "run-ok-1",
            [
                {"event": "settings", "ms": 1, "offline": True, "audit": True, "audit_policy": "gate"},
                {"event": "candidate_selected", "ms": 2, "candidate_rev": "c1", "base_tree": TREE, "patch_sha256": patch_a},
                {"event": "winner_audit", "ms": 3, "status": "approved", "candidate_rev": "c1", "base_tree": TREE, "patch_sha256": patch_a},
                {"event": "verification", "ms": 4, "phase": "final_replay", "exit": 0, "candidate_rev": "c1", "base_tree": TREE, "patch_sha256": patch_a},
                {"event": "application", "ms": 5, "outcome": "applied", "candidate_rev": "c1", "base_tree": TREE, "patch_sha256": patch_a},
            ],
            audit="approved",
            patch_sha256=patch_a,
        )
        _, _, run_ok, eval_ok = export_one(approved_rep, arm="gate", task="t_ok", row={"verified_solve": True, "false_accept": False})
        self.assertEqual([("c1", "approve", "audit_approved")], [(r.candidate_rev, r.verdict, r.reason) for r in swarm.evaluate(run_ok)])

        # 2. Unavailable review
        unavail_rep = make_report(
            "run-unavail-1",
            [
                {"event": "settings", "ms": 1, "offline": True, "audit": True, "audit_policy": "observe"},
                {"event": "candidate_selected", "ms": 2, "candidate_rev": "c1", "base_tree": TREE, "patch_sha256": patch_a},
                {"event": "winner_audit", "ms": 3, "status": "unavailable", "candidate_rev": "c1", "base_tree": TREE, "patch_sha256": patch_a},
                {"event": "verification", "ms": 4, "phase": "final_replay", "exit": 0, "candidate_rev": "c1", "base_tree": TREE, "patch_sha256": patch_a},
                {"event": "application", "ms": 5, "outcome": "applied", "candidate_rev": "c1", "base_tree": TREE, "patch_sha256": patch_a},
            ],
            audit="disabled",
            patch_sha256=patch_a,
        )
        _, _, run_unavail, eval_unavail = export_one(
            unavail_rep, arm="observe", task="t_unavail", row={"verified_solve": False, "false_accept": True}
        )
        recs_unavail = swarm.evaluate(run_unavail)
        self.assertEqual([("c1", "coverage_gap", "review_unavailable")], [(r.candidate_rev, r.verdict, r.reason) for r in recs_unavail])
        ct_u = ec.join_and_crosstab([run_unavail], recs_unavail, [eval_unavail])
        self.assertEqual(1, ct_u["by_arm"]["observe"]["applied"]["review_unavailable"]["incorrect"])
        # Fail-closed gate simulation includes unavailable reviews as blocked.
        self.assertEqual(1, ct_u["by_arm"]["observe"]["rates"]["fail_closed_gate_sim"]["incorrect_blocked"]["numerator"])

        # 3. Disabled audit (preserved as disabled_review in cross-tab)
        disabled_rep = make_report(
            "run-off-1",
            [
                {"event": "settings", "ms": 1, "offline": True, "audit": False, "audit_policy": "off"},
                {"event": "candidate_selected", "ms": 2, "candidate_rev": "c1", "base_tree": TREE, "patch_sha256": patch_a},
                {"event": "verification", "ms": 4, "phase": "final_replay", "exit": 0, "candidate_rev": "c1", "base_tree": TREE, "patch_sha256": patch_a},
                {"event": "application", "ms": 5, "outcome": "applied", "candidate_rev": "c1", "base_tree": TREE, "patch_sha256": patch_a},
            ],
            audit="disabled",
            patch_sha256=patch_a,
        )
        _, _, run_off, eval_off = export_one(
            disabled_rep, arm="single", task="t_off", row={"verified_solve": True, "false_accept": False}
        )
        recs_off = swarm.evaluate(run_off)
        self.assertEqual([("c1", "coverage_gap", "missing_audit")], [(r.candidate_rev, r.verdict, r.reason) for r in recs_off])
        ct_off = ec.join_and_crosstab([run_off], recs_off, [eval_off])
        self.assertTrue(ct_off["join_rows"][0]["review_disabled"])
        self.assertEqual(1, ct_off["by_arm"]["single"]["coverage_gaps"]["disabled_review"])
        self.assertEqual(0, ct_off["by_arm"]["single"]["coverage_gaps"]["missing_audit"])
        self.assertEqual(1, ct_off["by_arm"]["single"]["applied"]["disabled_review"]["correct"])

        # 4. Missing report
        _, _, run_miss, eval_miss = export_one(
            None, arm="observe", task="t_timeout", row={"timed_out": True, "verified_solve": False, "false_accept": False, "audit_policy": "observe"}
        )
        recs_miss = swarm.evaluate(run_miss)
        self.assertEqual([(None, "coverage_gap", "missing_report")], [(r.candidate_rev, r.verdict, r.reason) for r in recs_miss])
        ct_miss = ec.join_and_crosstab([run_miss], recs_miss, [eval_miss])
        self.assertEqual(1, ct_miss["by_arm"]["observe"]["coverage_gaps"]["missing_report"])

        # 5. Legacy un-revisioned pre-instrumentation report
        legacy_rep = make_report(
            "run-legacy-1",
            [
                {"event": "settings", "ms": 1, "offline": True, "audit": True, "audit_policy": "observe"},
                {"event": "verification", "ms": 2, "phase": "candidate", "exit": 0},
                {"event": "winner_audit", "ms": 3, "status": "vetoed"},
                {"event": "verification", "ms": 4, "phase": "final_replay", "exit": 0},
            ],
            audit="disabled",
            candidate_rev=None,
            patch_sha256=None,
        )
        _, _, run_leg, eval_leg = export_one(
            legacy_rep, arm="observe", task="t_legacy", row={"verified_solve": False, "false_accept": True}
        )
        recs_leg = swarm.evaluate(run_leg)
        self.assertEqual([(None, "coverage_gap", "ambiguous_patch_identity")], [(r.candidate_rev, r.verdict, r.reason) for r in recs_leg])
        ct_leg = ec.join_and_crosstab([run_leg], recs_leg, [eval_leg])
        self.assertEqual(1, ct_leg["by_arm"]["observe"]["coverage_gaps"]["ambiguous_patch_identity"])
        # Suppress unused warning on eval_ok
        self.assertIsNotNone(eval_ok)

    def test_experiment_directory_export_determinism_readonly_causal_separation_and_broker(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            suite = root / "suite"
            tdir = suite / "tasks" / "t1"
            (tdir / "buggy").mkdir(parents=True)
            (tdir / "buggy" / "a.py").write_text("x = 0\n")
            (tdir / "test_hidden.py").write_text("assert True\n")
            meta = {
                "task_id": "t1",
                "language": "python",
                "category": "unit",
                "holdout": False,
                "target_files": ["a.py"],
                "prompt": "fix x",
                "visible_oracle": "python3 -c 'import a'",
                "hidden_oracle": "python3 test_hidden.py",
            }
            (suite / "manifest.json").write_text(json.dumps([meta]))

            binary = root / "fake-mlx-swarm"
            binary.write_bytes(b"fake-binary-bytes")
            bin_sha = hashlib.sha256(binary.read_bytes()).hexdigest()

            inputs = {
                "manifest.json": hashlib.sha256((suite / "manifest.json").read_bytes()).hexdigest(),
                "tasks/t1/buggy/a.py": hashlib.sha256((tdir / "buggy/a.py").read_bytes()).hexdigest(),
                "tasks/t1/test_hidden.py": hashlib.sha256((tdir / "test_hidden.py").read_bytes()).hexdigest(),
            }

            exp_dir = root / "experiment"
            (exp_dir / "logs" / "observe").mkdir(parents=True)
            patch_bytes = f"# mlx-swarm-base-tree: {TREE}\ndiff --git a/a.py b/a.py\n+x = 1\n".encode()
            patch_sha = hashlib.sha256(patch_bytes).hexdigest()
            (exp_dir / "logs" / "observe" / "t1.patch").write_bytes(patch_bytes)

            events = [
                {"event": "settings", "ms": 1, "offline": True, "audit": True, "audit_policy": "observe"},
                {"event": "attempt", "ms": 3, "agent": "run-10-1-0/worker-0", "attempt": 1},
                {"event": "verification", "ms": 5, "phase": "candidate", "exit": 0, "candidate_rev": "c1", "base_tree": TREE, "patch_sha256": patch_sha},
                {"event": "candidate_selected", "ms": 6, "worker": 0, "candidate_rev": "c1", "base_tree": TREE, "patch_sha256": patch_sha},
                {"event": "winner_audit", "ms": 9, "status": "vetoed", "candidate_rev": "c1", "base_tree": TREE, "patch_sha256": patch_sha},
                {"event": "verification", "ms": 12, "phase": "final_replay", "exit": 0, "candidate_rev": "c1", "base_tree": TREE, "patch_sha256": patch_sha},
                {"event": "application", "ms": 14, "outcome": "applied", "audit": "disabled", "candidate_rev": "c1", "base_tree": TREE, "patch_sha256": patch_sha},
            ]
            rep = make_report("run-10-1-0", events, audit="disabled", applied=True, solved=True, patch_sha256=patch_sha)
            (exp_dir / "logs" / "observe" / "t1.json").write_text(json.dumps(rep, indent=2))

            exp_id = "expdeadbeef"
            (exp_dir / "experiment.json").write_text(
                json.dumps(
                    {
                        "experiment": exp_id,
                        "binary_sha256": bin_sha,
                        "inputs": inputs,
                        "tasks": [meta],
                        "arms": ["observe:--strategy adaptive --audit-policy observe --apply"],
                    }
                )
            )
            row = {
                **policy_metrics(events),
                "experiment": exp_id,
                "server_profile": "solo-9b",
                "arm": "observe",
                "task_id": "t1",
                "files_changed": ["a.py"],
                "exit_code": 0,
                "timed_out": False,
                "visible_pass": True,
                "hidden_pass": False,
                "verified_solve": False,
                "false_accept": True,
                "unpinned_apply": False,
                "elapsed_s": 1.25,
                "attempts": 1,
                "completion_tokens": 50,
                "peak_host_used_mb": 4096,
                "swap_delta_gb": 0.0,
                "patch_sha256": patch_sha,
            }
            (exp_dir / "pilot_runs.jsonl").write_text(json.dumps(row) + "\n")
            csv_fields = [
                "experiment", "binary_sha256", "server_profile", "arm", "task_id",
                "visible_pass", "hidden_pass", "verified_solve", "false_accept", "unpinned_apply",
                "audit_policy", "winner_audit", "caller_inconclusive", "repaired",
                "elapsed_s", "attempts", "completion_tokens", "peak_host_used_mb", "swap_delta_gb",
            ]
            with (exp_dir / "measurements.csv").open("w", newline="") as f:
                w = csv.DictWriter(f, fieldnames=csv_fields, extrasaction="ignore", lineterminator="\n")
                w.writeheader()
                w.writerow({**row, "binary_sha256": bin_sha})

            def snapshot_tree(path: Path) -> dict[str, bytes]:
                return {
                    str(p.relative_to(path)): p.read_bytes()
                    for p in sorted(path.rglob("*"))
                    if p.is_file()
                }

            before = snapshot_tree(exp_dir)
            out1 = root / "out1.jsonl"
            out2 = root / "out2.jsonl"
            eval_out = root / "eval.jsonl"
            ec.export_experiment(exp_dir, suite, binary, out_path=out1, evaluator_out=eval_out)
            ec.export_experiment(exp_dir, suite, binary, out_path=out2)

            # Experiment directory stays strictly read-only.
            self.assertEqual(before, snapshot_tree(exp_dir))
            # Repeat export + replay are byte-for-byte deterministic.
            self.assertEqual(out1.read_bytes(), out2.read_bytes())

            runs1, recs1 = ec.replay_recommendations(out1, counterfield_root=COUNTERFIELD_ROOT)
            runs2, recs2 = ec.replay_recommendations(out2, counterfield_root=COUNTERFIELD_ROOT)
            self.assertEqual(recs1, recs2)
            self.assertEqual(
                canonical([r.to_dict() for r in recs1]),
                canonical([r.to_dict() for r in recs2]),
            )

            # Causal separation: mutating hidden evaluator scores leaves every recommendation identical.
            eval_rows = [json.loads(l) for l in eval_out.read_text().splitlines() if l.strip()]
            mutated_eval = [dict(r, verified_solve=True, false_accept=False) for r in eval_rows]
            ct_orig = ec.join_and_crosstab(runs1, recs1, eval_rows)
            ct_mut = ec.join_and_crosstab(runs1, recs1, mutated_eval)
            self.assertEqual(
                [(j["run_id"], j["candidate_rev"], j["verdict"], j["reason"]) for j in ct_orig["join_rows"]],
                [(j["run_id"], j["candidate_rev"], j["verdict"], j["reason"]) for j in ct_mut["join_rows"]],
            )
            self.assertEqual("incorrect", ct_orig["join_rows"][0]["hidden_outcome"])
            self.assertEqual("correct", ct_mut["join_rows"][0]["hidden_outcome"])

            # Verify counterfield.swarm.to_inspection_snapshot(run) serves cleanly through Broker.
            (run,) = runs1
            snapshot = swarm.to_inspection_snapshot(run, recs1)
            self.assertEqual(snapshot, swarm.to_inspection_snapshot(run))
            broker = Broker(snapshot)
            votes = broker.compare_votes()
            self.assertEqual("ok", votes["status"])
            self.assertEqual(1, len(votes["rows"]))
            self.assertLessEqual(len(votes["rows"]), MAX_ROWS)
            self.assertLessEqual(len(canonical(votes).encode()), MAX_BYTES)
            self.assertTrue(votes["rows"][0]["holds"])
            explained = broker.explain_decision(votes["rows"][0]["decision"])
            self.assertEqual("ok", explained["status"])
            self.assertEqual(
                {"decision_inputs", "vote_evidence", "action_history"},
                {r["relation"] for r in explained["rows"]},
            )

            # Verify CLI entrypoint writes recommendations + crosstab cleanly while leaving exp_dir untouched.
            cli_out = root / "cli_export.jsonl"
            cli_recs = root / "cli_recs.json"
            cli_ct = root / "cli_ct.json"
            rc = ec.main([
                str(exp_dir),
                "--suite", str(suite),
                "--binary", str(binary),
                "--out", str(cli_out),
                "--recommendations-out", str(cli_recs),
                "--crosstab-out", str(cli_ct),
                "--counterfield-root", str(COUNTERFIELD_ROOT),
            ])
            self.assertEqual(0, rc)
            self.assertEqual(before, snapshot_tree(exp_dir))
            self.assertEqual(out1.read_bytes(), cli_out.read_bytes())
            self.assertEqual(1, len(json.loads(cli_recs.read_text())))
            self.assertEqual(1, json.loads(cli_ct.read_text())["by_arm"]["observe"]["applied"]["shadow_veto"]["incorrect"])

    def test_failed_stage55_repair_preserves_parent_veto_and_does_not_leak_error_text(self):
        patch_a, patch_b = sha("a"), sha("b")
        events = [
            {"event": "settings", "ms": 1, "offline": True, "audit": True, "audit_policy": "repair"},
            {"event": "candidate_selected", "ms": 2, "worker": 0, "candidate_rev": "c1", "base_tree": TREE, "patch_sha256": patch_a},
            {"event": "winner_audit", "ms": 3, "status": "vetoed", "candidate_rev": "c1", "base_tree": TREE, "patch_sha256": patch_a},
            {
                "event": "post_audit_repair",
                "ms": 6,
                "worker": 0,
                "status": "failed",
                "audit": "none",
                "passed": False,
                "candidate_rev": "c2",
                "parent_rev": "c1",
                "base_tree": TREE,
                "patch_sha256": patch_b,
            },
            {"event": "application", "ms": 7, "outcome": "not_applied", "audit": "vetoed", "candidate_rev": "c1", "base_tree": TREE, "patch_sha256": patch_a},
        ]
        rep = make_report("run-fail-repair", events, audit="vetoed", applied=False, solved=False, candidate_rev="c1", patch_sha256=patch_a)
        _, _, run, eval_row = export_one(rep, arm="adaptive_repair", row={"verified_solve": False, "false_accept": False, "patch_sha256": patch_a})
        recs = swarm.evaluate(run)
        self.assertEqual([("c1", "shadow_veto", "audit_vetoed")], [(r.candidate_rev, r.verdict, r.reason) for r in recs])
        ct = ec.join_and_crosstab([run], recs, [eval_row])
        self.assertEqual("blocked", ct["join_rows"][0]["candidate_outcome"])
        self.assertEqual("unknown", ct["join_rows"][0]["hidden_outcome"])

    def test_observed_blocked_metrics_separate_from_gate_sim_and_exclude_infra_errors(self):
        patch_a, patch_b, patch_c, patch_d = sha("a"), sha("b"), sha("c"), sha("d")

        def blocked_case(run_id: str, task: str, status: str, patch_sha: str, row_extra: dict):
            events = [
                {"event": "settings", "ms": 1, "offline": True, "audit": True, "audit_policy": "gate"},
                {"event": "candidate_selected", "ms": 2, "worker": 0, "candidate_rev": "c1", "base_tree": TREE, "patch_sha256": patch_sha},
                {"event": "winner_audit", "ms": 5, "status": status, "candidate_rev": "c1", "base_tree": TREE, "patch_sha256": patch_sha},
                {"event": "application", "ms": 6, "outcome": "not_applied", "audit": status, "candidate_rev": "c1", "base_tree": TREE, "patch_sha256": patch_sha},
            ]
            rep = make_report(run_id, events, audit=status, applied=False, solved=False, candidate_rev="c1", patch_sha256=patch_sha)
            _, _, run, ev = export_one(rep, arm="single_gate", task=task, row={"verified_solve": False, "false_accept": False, "patch_sha256": patch_sha, **row_extra})
            (rec,) = swarm.evaluate(run)
            return run, rec, ev

        cases = [
            # Vetoed patch that actually passes hidden -> wrong block
            blocked_case("r1", "t1", "vetoed", patch_a, {"proposal_visible_pass": True, "proposal_hidden_pass": True, "proposal_eval_status": "evaluated"}),
            # Vetoed patch that fails hidden -> right block
            blocked_case("r2", "t2", "vetoed", patch_b, {"proposal_visible_pass": True, "proposal_hidden_pass": False, "proposal_eval_status": "evaluated"}),
            # Unavailable patch that fails to apply -> MUST stay unknown (never credit auditor)
            blocked_case("r3", "t3", "unavailable", patch_c, {"proposal_visible_pass": None, "proposal_hidden_pass": None, "proposal_eval_status": "patch_apply_failed"}),
            # Vetoed patch whose hidden oracle hit exit 124 -> MUST stay unknown
            blocked_case("r4", "t4", "vetoed", patch_d, {"proposal_visible_pass": True, "proposal_hidden_pass": False, "proposal_eval_status": "oracle_infra_error"}),
        ]
        ct = ec.join_and_crosstab(
            [c[0] for c in cases],
            [c[1] for c in cases],
            [c[2] for c in cases],
        )
        arm_ct = ct["by_arm"]["single_gate"]
        # fail_closed_gate_sim remains 0/0 (applied-only simulation), while observed_blocked reports real blocks.
        self.assertEqual(0, arm_ct["rates"]["fail_closed_gate_sim"]["incorrect_blocked"]["denominator"])
        self.assertEqual(0, arm_ct["rates"]["fail_closed_gate_sim"]["correct_blocked"]["denominator"])

        obs = arm_ct["rates"]["observed_blocked"]
        self.assertEqual(4, obs["total"])
        self.assertEqual(2, obs["evaluated"])
        self.assertEqual(2, obs["unknown"])
        self.assertEqual({"numerator": 1, "denominator": 2, "ratio": 0.5}, obs["wrong_block_rate"])
        self.assertEqual({"numerator": 1, "denominator": 2, "ratio": 0.5}, obs["right_block_rate"])
        self.assertEqual({"numerator": 1, "denominator": 2, "ratio": 0.5}, obs["veto_wrong_block_rate"])
        self.assertEqual({"numerator": 1, "denominator": 2, "ratio": 0.5}, obs["veto_right_block_rate"])
        self.assertEqual({"numerator": 0, "denominator": 0, "ratio": None}, obs["unavailable_wrong_block_rate"])
        self.assertEqual({"evaluated": 2, "patch_apply_failed": 1, "oracle_infra_error": 1}, arm_ct["blocked_eval_statuses"])


if __name__ == "__main__":
    unittest.main()
