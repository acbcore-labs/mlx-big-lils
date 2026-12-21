import subprocess
import unittest

from run_pilot import summarize


class PilotFailures(unittest.TestCase):
    def setUp(self):
        self.ok = subprocess.CompletedProcess([], 0, "", "")
        self.failed = subprocess.CompletedProcess([], 1, "assertion failed", "warning\n" * 100)

    def test_last_attempt_and_pin_veto(self):
        output = "generation failed attempt 1: bad response\n"
        for message, stage in [
            ("generation failed attempt 2: parse error: missing block", "parse_fail"),
            ("patch apply failed attempt 3: ambiguous SEARCH", "patch_apply_fail"),
            ("FAIL on attempt 3/3", "oracle_fail"),
            ("Mechanical Pin Violations:\n  - scope", "pin_violation"),
        ]:
            output += message + "\n"
            result, error = summarize(output, "", self.failed, self.failed, False, [], 1)
            self.assertEqual(result, stage)
            self.assertTrue(error)

    def test_visible_pass_alone_cannot_solve(self):
        args = ("PASS on attempt 1/3", "", self.ok)
        self.assertEqual(summarize(*args, self.failed, False, [], 0),
                         ("oracle_fail", "hidden: assertion failed"))
        self.assertEqual(summarize(*args, self.ok, False, [], 0), ("solved", ""))
        self.assertEqual(summarize(*args, self.ok, False, ["extra"], 0)[0], "pin_violation")
        self.assertEqual(summarize(*args, self.ok, True, [], 124)[0], "timeout")
        self.assertNotEqual(summarize(*args, self.ok, False, [], 1)[0], "solved")


class ScorecardTests(unittest.TestCase):
    def test_overhead_pools_calls_and_handles_insufficient_data(self):
        from unittest.mock import Mock
        from run_pilot import per_call_overhead_s, write_scorecard
        rows = [dict(arm="single", task_id=str(i), experiment="trial", elapsed_s=50,
                     visible_pass=True, hidden_pass=True, verified_solve=True,
                     unpinned_apply=False, false_accept=False, inference_samples=samples)
                for i, samples in enumerate(([[10, 3], [20, 4]], [[40, 6]]))]
        out = Mock()
        write_scorecard(rows, out, {}, None)
        self.assertIn("per_call_overhead_s = 2.000", out.write_text.call_args.args[0])
        self.assertEqual(per_call_overhead_s(rows[:1]), "n/a")
        self.assertEqual(per_call_overhead_s([dict(inference_samples=[[1, 3], [1, 4], [1, 5]])]), "n/a")
        self.assertEqual(per_call_overhead_s([{}] * 3), "n/a")
        legacy = [dict(completion_tokens=n, elapsed_s=2 + n / 10) for n in (10, 20, 40)]
        self.assertEqual(per_call_overhead_s(legacy), "2.000")

    def test_decode_median_excludes_missing_or_failed_calls(self):
        from run_pilot import inference_metrics
        def call(tokens, ms):
            return dict(event="inference", elapsed_ms=ms, usage=dict(completion_tokens=tokens))
        missing = [call(None, 1000), call(20, 0), call(10, None), dict(call(40, 1000), ok=False),
                   dict(event="inference", usage=None), dict(event="verification", elapsed_ms=10)]
        self.assertIsNone(inference_metrics(missing)["decode_tok_per_s"])
        metrics = inference_metrics(missing + [call(10, 500), call(30, 3000), call(50, 1000)])
        self.assertEqual(metrics["decode_tok_per_s"], 20)
        self.assertEqual(metrics["inference_samples"], [[10, .5], [30, 3], [50, 1]])


    def test_equal_totals_show_paired_changes_even_with_reordered_tasks(self):
        from unittest.mock import Mock
        from run_pilot import write_scorecard
        def result(arm, task, solved):
            return dict(arm=arm, task_id=task, experiment="trial", elapsed_s=1,
                        visible_pass=True, hidden_pass=solved, verified_solve=solved,
                        unpinned_apply=False, false_accept=not solved, first_attempt_solve=solved)
        out = Mock()
        write_scorecard([result("adaptive", "b", True), result("adaptive", "a", False),
                         result("single", "a", True), result("single", "b", False)], out, {}, None)
        card = out.write_text.call_args.args[0]
        for change in ["Gained solves (1) `b`", "Lost solves (1) `a`",
                       "New false accepts (1) `a`", "Removed false accepts (1) `b`",
                       "1/2 reported first-attempt solves"]:
            self.assertIn(change, card)
        self.assertNotIn("0/0", card)

    def test_duplicate_mixed_or_incomplete_results_cannot_be_pooled(self):
        from run_pilot import write_scorecard
        row = dict(arm="single", task_id="x", experiment="original")
        for other in [row, dict(row, experiment="rerun", task_id="y"), dict(row, arm="other", task_id="y")]:
            with self.assertRaises(ValueError):
                write_scorecard([row, other], None, {}, None)

    def test_environment_does_not_inherit_task_or_model_overrides(self):
        from unittest.mock import patch
        from run_pilot import enriched_env
        with patch.dict("os.environ", {"SWARM_FILE": "leak", "MLX_MODEL": "other", "SWARM_DEEP": "1"}):
            env = enriched_env()
            self.assertNotIn("SWARM_FILE", env)
            self.assertNotIn("MLX_MODEL", env)
            self.assertNotIn("SWARM_DEEP", env)
            self.assertEqual(env["HF_HUB_OFFLINE"], "1")

class FrozenEvaluation(unittest.TestCase):
    def test_blind_suite_omits_file_hints_and_detects_drift(self):
        import json
        import pathlib
        import sys
        import tempfile
        from run_pilot import BASE
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            suite = root / "private"
            task = suite / "tasks" / "repo_01"
            base = task / "buggy"
            base.mkdir(parents=True)
            (base / "module.py").write_text("value = 0\n")
            (base / "test_visible.py").write_text("import module\nassert module.value == 1\n")
            (task / "test_hidden.py").write_text("import module\nassert module.value == 1\n")
            meta = dict(task_id="repo_01", language="python", category="repo", holdout=True,
                        target_files=["module.py"], prompt="Correct value",
                        visible_oracle="python3 test_visible.py", hidden_oracle="python3 test_hidden.py")
            (suite / "manifest.json").write_text(json.dumps([meta]))
            fake = root / "fake"
            fake.write_text("""#!/usr/bin/env python3
import sys,pathlib,json
root = pathlib.Path(sys.argv[sys.argv.index("--repo")+1])
assert "--file" not in sys.argv and "--offline" in sys.argv
assert not (root / "test_hidden.py").exists()
(root / "module.py").write_text("value = 1\\n")
reports = root / ".mlx-swarm/reports"
reports.mkdir(parents=True)
patches = root / ".mlx-swarm/patches"
patches.mkdir()
(patches / "run-1-2-3.patch").write_bytes(b"# mlx-swarm-base-tree: abc\\n")
events = [dict(event="settings", offline=True, caller_check=True, caller_check_mode="advisory"),
          dict(event="caller_skipped", reason="no_non_test_caller"),
          dict(event="inference", elapsed_ms=2000, usage=dict(completion_tokens=40)),
          dict(event="verification", phase="candidate", exit=0),
          dict(event="verification", phase="final_replay", exit=0)]
(reports / "run.json").write_text(json.dumps(dict(id="run-1-2-3", base_tree="abc",
    events=events, solved=True, applied=True, completion_tokens=40, limits=dict(tokens=0))))
""")
            fake.chmod(0o700)
            common = [sys.executable, str(BASE / "run_pilot.py"), "--suite", str(suite),
                      "--out-dir", str(root / "results"), "--swarm-bin", str(fake)]
            lock = str(root / "lock.json")
            subprocess.run(common + ["--freeze", lock], check=True, capture_output=True)
            cmd = common + ["--blind-lock", lock, "--arm", "probe:--apply"]
            subprocess.run(cmd, check=True, capture_output=True)
            row = json.loads((root / "results/pilot_runs.jsonl").read_text())
            self.assertTrue(row["verified_solve"])
            import csv
            with (root / "results/measurements.csv").open() as stream:
                metrics, = csv.DictReader(stream)
            self.assertEqual(metrics["task_id"], row["task_id"])
            self.assertEqual(metrics["verified_solve"], "True")
            self.assertEqual(len(metrics["binary_sha256"]), 64)
            self.assertEqual(row["decode_tok_per_s"], 20)
            for field in ("decode_tok_per_s", "swap_start_gb", "swap_end_gb"):
                self.assertEqual(metrics[field], "" if row[field] is None else str(row[field]))
            from check_results import check_results
            self.assertEqual(check_results(root / "results", suite, fake), (1, 0))
            self.assertNotIn("last_error", metrics)
            self.assertNotIn("files_changed", metrics)
            (base / "module.py").write_text("value = 3\n")
            failed = subprocess.run(cmd, capture_output=True, text=True)
            self.assertNotEqual(failed.returncode, 0)
            self.assertIn("changed since freeze", failed.stderr)


class OfflineReceipts(unittest.TestCase):
    def test_caller_application_requires_ordered_checks_and_respected_budget(self):
        from check_results import check_report
        row = dict(arm="caller", task_id="x", files_changed=["lib.rs"], completion_tokens=100)
        settings = dict(event="settings", offline=True, caller_check=True)
        events = [settings] + [dict(event="verification", phase=phase, exit=code) for phase, code in [
            ("regression_red", 0), ("regression_red", 101), ("candidate", 0),
            ("regression_green", 0), ("final_replay", 0)]]
        report = dict(events=events, solved=True, applied=True, completion_tokens=100,
                      limits=dict(tokens=120), charged_tokens=100, strategy="Single")
        flags = ["--caller-check", "--budget-tokens", "120", "--strategy", "single"]
        check_report(row, report, flags)
        for change in [dict(charged_tokens=121), dict(strategy="Adaptive"), dict(solved=False),
                       dict(events=events[:2] + events[3:]), dict(events=events[:-1]),
                       dict(events=events[:-2] + events[-2:][::-1])]:
            with self.assertRaises(ValueError):
                check_report(row, {**report, **change}, flags)

    def test_observed_veto_is_never_gate_approval(self):
        from check_results import check_report
        from run_pilot import policy_metrics
        settings = dict(event="settings", offline=True, audit_policy="observe", audit=True)
        events = [settings, dict(event="verification", phase="candidate", exit=0),
                  dict(event="winner_audit", status="vetoed"),
                  dict(event="verification", phase="final_replay", exit=0)]
        row = dict(arm="trial", task_id="t", files_changed=["a.py"], completion_tokens=1)
        report = dict(events=events, applied=True, solved=True, audit="disabled",
                      completion_tokens=1, limits=dict(tokens=2), charged_tokens=1)
        check_report({**row, **policy_metrics(events)}, report, ["--audit-policy", "observe"])
        with self.assertRaises(ValueError):
            check_report(dict(row, winner_audit="approved"), report, [])
        settings["audit_policy"] = "gate"
        report["audit"] = "approved"
        with self.assertRaises(ValueError):
            check_report(row, report, ["--audit-policy", "gate"])
        events[2]["status"] = "approved"
        check_report(row, report, ["--audit-policy", "gate"])
        with self.assertRaises(ValueError):
            check_report(row, dict(report, events=[settings, events[2], events[1], events[3]]), [])
        events.append(dict(event="post_audit_repair", audit="approved"))
        with self.assertRaises(ValueError):
            check_report(row, report, ["--audit-policy", "gate"])

    def test_advisory_waiver_requires_base_attempt_before_candidate(self):
        from check_results import check_report
        settings = dict(event="settings", offline=True, caller_check=True, caller_check_mode="advisory")
        events = [settings, dict(event="verification", phase="regression_red", exit=0),
                  dict(event="caller_inconclusive"), dict(event="verification", phase="candidate", exit=0),
                  dict(event="verification", phase="final_replay", exit=0)]
        row = dict(arm="trial", task_id="t", files_changed=["a.py"], completion_tokens=1)
        report = dict(events=events, applied=True, solved=True, completion_tokens=1,
                      limits=dict(tokens=2), charged_tokens=1)
        check_report(row, report, ["--caller-check-mode", "advisory"])
        for index in (1, 2, 3, 4):
            with self.assertRaises(ValueError):
                check_report(row, dict(report, events=events[:index] + events[index+1:]), [])
        for code in (-1, 124, 127, 137):
            events[1]["exit"] = code
            with self.assertRaises(ValueError):
                check_report(row, report, [])
        events[1]["exit"] = 0
        settings["caller_check_mode"] = "required"
        with self.assertRaises(ValueError):
            check_report(row, report, [])

    def test_caller_skip_is_only_valid_before_advisory_candidates(self):
        from check_results import check_report
        settings = dict(event="settings", offline=True, caller_check=True, caller_check_mode="advisory")
        skip = dict(event="caller_skipped", reason="no_non_test_caller")
        candidate = dict(event="verification", phase="candidate", exit=0)
        replay = dict(event="verification", phase="final_replay", exit=0)
        row = dict(arm="trial", task_id="t", files_changed=["a.py"], completion_tokens=1)
        report = dict(applied=True, solved=True, completion_tokens=1, limits=dict(tokens=0))
        valid = dict(report, events=[settings, skip, candidate, replay])
        check_report(row, valid, ["--caller-check-mode", "advisory"])
        with self.assertRaises(ValueError):
            check_report(row, valid, ["--caller-check"])
        for events in ([settings, candidate, skip, replay],
                       [settings, skip, skip, candidate, replay], [settings, skip, replay],
                       [settings, dict(skip, reason="timeout"), candidate, replay],
                       [settings, dict(candidate, phase="regression_red"), skip, candidate, replay],
                       [dict(settings, caller_check_mode="required"), skip, candidate, replay]):
            with self.assertRaises(ValueError):
                check_report(row, dict(report, events=events), [])

    def test_selected_patch_is_pinned_to_report_and_archived_even_on_veto(self):
        import hashlib
        from pathlib import Path
        import tempfile
        from run_pilot import archive_patch
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            patches = root / ".mlx-swarm" / "patches"
            patches.mkdir(parents=True)
            log = root / "task.log"
            report = dict(id="run-1-2-3", base_tree="abc", applied=False)
            for deep, suffix in [(False, ".patch"), (True, "-deep.patch")]:
                report["events"] = [dict(event="settings", deep=deep)]
                data = f"# mlx-swarm-base-tree: abc\n{suffix}".encode()
                (patches / (report["id"] + suffix)).write_bytes(data)
                self.assertEqual(archive_patch(root, log, report), hashlib.sha256(data).hexdigest())
                self.assertEqual(log.with_suffix(".patch").read_bytes(), data)
                with self.assertRaises(ValueError):
                    archive_patch(root, log, dict(report, base_tree="wrong"))

    def test_evaluate_archived_patch_scores_blocked_proposal_against_hidden_oracle(self):
        import os
        from pathlib import Path
        import tempfile
        from run_pilot import evaluate_archived_patch
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            buggy = root / "buggy"
            buggy.mkdir()
            (buggy / "mod.py").write_text("def add(a, b):\n    return a - b\n")
            (buggy / "test_vis.py").write_text("from mod import add\nassert add(2, 0) == 2\n")
            hidden = root / "test_hidden.py"
            hidden.write_text("from mod import add\nassert add(2, 3) == 5\n")
            patch = root / "task.patch"
            patch.write_text(
                "# mlx-swarm-base-tree: deadbeef\n"
                "diff --git a/mod.py b/mod.py\n"
                "--- a/mod.py\n"
                "+++ b/mod.py\n"
                "@@ -1,2 +1,2 @@\n"
                " def add(a, b):\n"
                "-    return a - b\n"
                "+    return a + b\n"
            )
            res = evaluate_archived_patch(
                buggy,
                patch,
                hidden,
                "python3 test_vis.py",
                "python3 test_hidden.py",
                dict(os.environ),
                30,
            )
            self.assertEqual(res["proposal_eval_status"], "evaluated")
            self.assertEqual((res["proposal_visible_pass"], res["proposal_hidden_pass"]), (True, True))

            # Unapplicable patch -> patch_apply_failed with None pass/fail (never False, False)
            bad_patch = root / "bad.patch"
            bad_patch.write_text(
                "# mlx-swarm-base-tree: deadbeef\n"
                "diff --git a/mod.py b/mod.py\n"
                "--- a/mod.py\n"
                "+++ b/mod.py\n"
                "@@ -1,2 +1,2 @@\n"
                " def nonexistent():\n"
                "-    pass\n"
                "+    return 1\n"
            )
            bad_res = evaluate_archived_patch(
                buggy,
                bad_patch,
                hidden,
                "python3 test_vis.py",
                "python3 test_hidden.py",
                dict(os.environ),
                30,
            )
            self.assertEqual(bad_res["proposal_eval_status"], "patch_apply_failed")
            self.assertIsNone(bad_res["proposal_visible_pass"])
            self.assertIsNone(bad_res["proposal_hidden_pass"])

            # Oracle infra error exit codes (124/126/127) -> oracle_infra_error with None hidden outcome
            for code in (124, 126, 127):
                infra_res = evaluate_archived_patch(
                    buggy,
                    patch,
                    hidden,
                    "python3 test_vis.py",
                    f"exit {code}",
                    dict(os.environ),
                    30,
                )
                self.assertEqual(infra_res["proposal_eval_status"], "oracle_infra_error")
                self.assertTrue(infra_res["proposal_visible_pass"])
                self.assertIsNone(infra_res["proposal_hidden_pass"])
                self.assertEqual(infra_res["proposal_hidden_exit"], code)

            vis_infra = evaluate_archived_patch(
                buggy,
                patch,
                hidden,
                "exit 127",
                "python3 test_hidden.py",
                dict(os.environ),
                30,
            )
            self.assertEqual(vis_infra["proposal_eval_status"], "oracle_infra_error")
            self.assertIsNone(vis_infra["proposal_visible_pass"])
            self.assertIsNone(vis_infra["proposal_hidden_pass"])

    def test_scorecard_emits_stage1_calibration_metrics_and_rescore_ignores_binary_mismatch(self):
        import json
        from pathlib import Path
        import tempfile
        from unittest.mock import Mock
        import hashlib
        from run_pilot import audit_metrics, write_scorecard
        import rescore_pilot

        # Audit metric extraction: structured fields + legacy log fallback
        ev_trunc = [
            {"event": "candidate_selected", "ms": 1000},
            {"event": "winner_audit", "ms": 11000, "status": "unavailable", "audit_ms": 10000, "unavailable_reason": "truncated"},
        ]
        self.assertEqual(
            audit_metrics(ev_trunc),
            {"audit_unavailable_reason": "truncated", "audit_elapsed_s": 10.0, "audit_log_truncated_salvage": False},
        )
        ev_legacy_parse = [
            {"event": "candidate_selected", "ms": 2000},
            {"event": "winner_audit", "ms": 7000, "status": "unavailable"},
        ]
        legacy_log = (
            "=== stdout ===\n"
            "[swarm run-1-1-0] Auditor unavailable (Adversarial auditor did not return valid JSON: err), policy=gate\n"
            "=== stderr ===\n"
            "[mlx port=8080] finish=stop tokens=200/512 cached=0 reasoning_bytes=0 content=\"{\\\"approved\\\": false}\"\n"
        )
        self.assertEqual(
            audit_metrics(ev_legacy_parse, legacy_log),
            {"audit_unavailable_reason": "parse_error", "audit_elapsed_s": 5.0, "audit_log_truncated_salvage": False},
        )
        ev_legacy_salvage = [
            {"event": "candidate_selected", "ms": 2000},
            {"event": "winner_audit", "ms": 7000, "status": "vetoed"},
        ]
        legacy_salvage_log = (
            "=== stdout ===\n"
            "[swarm run-1-1-0] Stage 5: Adversarial Auditor reviewing worker 0 diff...\n"
            "=== SWARM SUMMARY ===\n"
            "=== stderr ===\n"
            "[mlx port=8080] finish=length tokens=512/512 cached=0 reasoning_bytes=0 content=\"{\\\"approved\\\": false, \\\"findings\\\": [\\\"{}\\\""
        )
        self.assertEqual(
            audit_metrics(ev_legacy_salvage, legacy_salvage_log),
            {"audit_unavailable_reason": None, "audit_elapsed_s": 5.0, "audit_log_truncated_salvage": True},
        )

        # Scorecard renders all 4 Stage 1 metrics cleanly
        rows = [
            dict(
                arm="gate", task_id="t1", experiment="e1", elapsed_s=12.0,
                visible_pass=True, hidden_pass=True, verified_solve=True,
                false_accept=False, unpinned_apply=False, applied=True,
                winner_audit="approved", audit_elapsed_s=4.0,
                audit_unavailable_reason=None,
                proposal_visible_pass=True, proposal_hidden_pass=True, proposal_eval_status="evaluated",
            ),
            dict(
                arm="gate", task_id="t2", experiment="e1", elapsed_s=20.0,
                visible_pass=False, hidden_pass=False, verified_solve=False,
                false_accept=False, unpinned_apply=False, applied=False,
                winner_audit="vetoed", audit_elapsed_s=6.0,
                audit_unavailable_reason=None,
                proposal_visible_pass=True, proposal_hidden_pass=True, proposal_eval_status="evaluated",
            ),
            dict(
                arm="gate", task_id="t3", experiment="e1", elapsed_s=30.0,
                visible_pass=False, hidden_pass=False, verified_solve=False,
                false_accept=False, unpinned_apply=False, applied=False,
                winner_audit="unavailable", audit_elapsed_s=10.0,
                audit_unavailable_reason="truncated",
                proposal_visible_pass=None, proposal_hidden_pass=None, proposal_eval_status="patch_apply_failed",
            ),
        ]
        out = Mock()
        write_scorecard(rows, out, {}, None)
        card = out.write_text.call_args.args[0]
        self.assertIn("## Verification and audit calibration", card)
        self.assertIn("1/1 (100.0%)", card)       # applied_precision
        self.assertIn("1/1 (100.0%) (+1 unk)", card)  # wrong_blocks excludes patch_apply_failed
        self.assertIn("1/3 (33.3%) [1/0/0]", card)    # unavailable_rate split [trunc/parse/other]
        self.assertIn("10.00s (20.0s/2)", card)       # audit_s_per_verdict

        # Re-score works on historical binary SHA mismatch without mutating source directory
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            suite = root / "suite"
            tdir = suite / "tasks" / "t1"
            (tdir / "buggy").mkdir(parents=True)
            (tdir / "buggy" / "mod.py").write_text("def add(a, b):\n    return a - b\n")
            (tdir / "buggy" / "test_vis.py").write_text("from mod import add\nassert add(2, 0) == 2\n")
            (tdir / "test_hidden.py").write_text("from mod import add\nassert add(2, 3) == 5\n")
            meta = dict(
                task_id="t1", language="python", category="unit", holdout=False,
                target_files=["mod.py"], prompt="fix add",
                visible_oracle="python3 test_vis.py", hidden_oracle="python3 test_hidden.py",
            )
            (suite / "manifest.json").write_text(json.dumps([meta]))
            inputs = {
                "manifest.json": hashlib.sha256((suite / "manifest.json").read_bytes()).hexdigest(),
                "tasks/t1/buggy/mod.py": hashlib.sha256((tdir / "buggy/mod.py").read_bytes()).hexdigest(),
                "tasks/t1/buggy/test_vis.py": hashlib.sha256((tdir / "buggy/test_vis.py").read_bytes()).hexdigest(),
                "tasks/t1/test_hidden.py": hashlib.sha256((tdir / "test_hidden.py").read_bytes()).hexdigest(),
            }
            exp_dir = root / "hist_exp"
            (exp_dir / "logs" / "gate").mkdir(parents=True)
            patch_text = (
                "# mlx-swarm-base-tree: " + "1" * 40 + "\n"
                "diff --git a/mod.py b/mod.py\n"
                "--- a/mod.py\n"
                "+++ b/mod.py\n"
                "@@ -1,2 +1,2 @@\n"
                " def add(a, b):\n"
                "-    return a - b\n"
                "+    return a + b\n"
            )
            patch_sha = hashlib.sha256(patch_text.encode()).hexdigest()
            (exp_dir / "logs" / "gate" / "t1.patch").write_text(patch_text)
            (exp_dir / "logs" / "gate" / "t1.json").write_text(json.dumps({
                "id": "run-1-1-0",
                "events": [
                    {"event": "settings", "audit": True, "audit_policy": "gate"},
                    {"event": "candidate_selected", "ms": 100, "candidate_rev": "c1", "base_tree": "1" * 40, "patch_sha256": patch_sha},
                    {"event": "winner_audit", "ms": 2100, "status": "vetoed", "candidate_rev": "c1", "base_tree": "1" * 40, "patch_sha256": patch_sha},
                    {"event": "application", "ms": 2110, "outcome": "not_applied", "candidate_rev": "c1", "base_tree": "1" * 40, "patch_sha256": patch_sha},
                ],
                "applied": False,
                "solved": False,
                "audit": "vetoed",
                "completion_tokens": 50,
            }))
            (exp_dir / "experiment.json").write_text(json.dumps({
                "experiment": "hist123",
                "binary_sha256": "0" * 64,  # deliberately nonexistent historical binary hash
                "inputs": inputs,
                "tasks": [meta],
                "arms": ["gate:--strategy adaptive --audit-policy gate --apply"],
            }))
            (exp_dir / "pilot_runs.jsonl").write_text(json.dumps({
                "experiment": "hist123", "arm": "gate", "task_id": "t1",
                "files_changed": [], "exit_code": 1, "timed_out": False, "elapsed_s": 2.2,
                "visible_pass": False, "hidden_pass": False, "verified_solve": False,
                "false_accept": False, "unpinned_apply": False,
                "audit_policy": "gate", "winner_audit": "vetoed", "patch_sha256": patch_sha,
            }) + "\n")

            before = {str(p.relative_to(exp_dir)): p.read_bytes() for p in sorted(exp_dir.rglob("*")) if p.is_file()}
            derived = root / "derived"
            manifest = rescore_pilot.rescore_experiment(
                exp_dir, derived, suite=suite, skip_counterfield=True
            )
            after = {str(p.relative_to(exp_dir)): p.read_bytes() for p in sorted(exp_dir.rglob("*")) if p.is_file()}
            self.assertEqual(before, after)
            self.assertEqual(manifest["proposal_eval_status_counts"], {"evaluated": 1})
            replay_row = json.loads((derived / "replay.jsonl").read_text())
            self.assertTrue(replay_row["proposal_hidden_pass"])
            self.assertIn("1/1 (100.0%)", (derived / "SCORECARD.md").read_text())
            with self.assertRaises(ValueError):
                rescore_pilot.rescore_experiment(exp_dir, exp_dir / "sub", suite=suite, skip_counterfield=True)

