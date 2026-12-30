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
import sys,pathlib
root = pathlib.Path(sys.argv[sys.argv.index("--repo")+1])
assert "--file" not in sys.argv and "--offline" in sys.argv
assert not (root / "test_hidden.py").exists()
(root / "module.py").write_text("value = 1\\n")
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
            for deep, suffix in [(False, ".patch"), (True, "-deep.patch"),
                                 (False, ".abstained.patch"), (True, "-deep.abstained.patch")]:
                report["verdict"] = "abstained" if "abstained" in suffix else "rejected"
                report["events"] = [dict(event="settings", deep=deep)]
                data = f"# mlx-swarm-base-tree: abc\n{suffix}".encode()
                (patches / (report["id"] + suffix)).write_bytes(data)
                self.assertEqual(archive_patch(root, log, report), hashlib.sha256(data).hexdigest())
                self.assertEqual(log.with_suffix(".patch").read_bytes(), data)
                with self.assertRaises(ValueError):
                    archive_patch(root, log, dict(report, base_tree="wrong"))

    def test_mutation_gate_needs_the_same_diff_and_sufficient_assertions(self):
        from check_results import check_mutation
        check = dict(event="mutation", floor_pct=50, diff_id="abc", static_passed=True,
                     attempted=5, killed=2, survived=2, inconclusive=1, reason="passed")
        final = dict(event="decision", verdict="approved", approved=True, applied=True,
                     diff_id="abc", reason="passed")
        events = [dict(event="verification", phase="final_replay", exit=0, diff_id="abc"), check, final]
        report = dict(solved=True, applied=True, verdict="approved", events=events)
        flags = ["--mutation-floor-pct", "50"]
        settings = dict(mutation_floor_pct=50)
        check_mutation(report, settings, flags)
        for change in [dict(killed=1, survived=3), dict(inconclusive=2), dict(static_passed=False),
                       dict(diff_id="stale"), dict(killed=2, survived=0, inconclusive=3)]:
            with self.assertRaises(ValueError):
                check_mutation(dict(report, events=[events[0], dict(check, **change), final]), settings, flags)
        with self.assertRaises(ValueError):
            check_mutation(report, {}, flags)
        final.update(verdict="abstained", approved=False, applied=False, reason="weak_oracle")
        check.update(reason="weak_oracle", killed=1, survived=3)
        report.update(verdict="abstained", solved=False, applied=False)
        check_mutation(report, settings, flags)
        with self.assertRaises(ValueError):
            check_mutation(dict(report, applied=True), settings, flags)

        for forged in (dict(events=[dict(events[0], diff_id="stale"), check, final]),
                       dict(events=[events[0], dict(check, killed=3, survived=1), final]),
                       dict(events=[events[0], dict(check, static_passed="false"), final]),
                       dict(events=[events[0], check, dict(final, reason="passed")])):
            with self.assertRaises(ValueError):
                check_mutation(dict(report, **forged), settings, flags)

    def test_spec_only_probe_follows_the_matching_mutation_and_never_requests_repair(self):
        from check_results import check_mutation
        replay = dict(event="verification", phase="final_replay", exit=0, diff_id="winner")
        mutation = dict(event="mutation", floor_pct=50, diff_id="winner", static_passed=True,
                        attempted=3, killed=2, survived=1, inconclusive=0, reason="passed")
        call = dict(event="inference", role="spec_probe", ok=True)
        probe = dict(event="spec_probe", diff_id="winner", examples_id="examples", reason="probe_mismatch")
        final = dict(event="decision", verdict="abstained", approved=False, applied=False,
                     diff_id="winner", reason="probe_mismatch")
        settings = dict(spec_probe=True, mutation_floor_pct=50)
        flags = ["--spec-probe", "--mutation-floor-pct", "50"]

        def check(*events):
            report = dict(solved=False, applied=False, verdict="abstained", events=[*events, final])
            check_mutation(report, settings, flags)

        check(replay, mutation, call, probe)
        for bad in [(replay, call, mutation, probe), (replay, mutation, probe),
                    (replay, mutation, call, dict(probe, diff_id="other")),
                    (replay, mutation, call, probe, dict(event="repair_started")),
                    (replay, mutation, call, probe, call),
                    (replay, mutation, call, dict(probe, peer_diff_id="unverified"))]:
            with self.assertRaises(ValueError):
                check(*bad)
