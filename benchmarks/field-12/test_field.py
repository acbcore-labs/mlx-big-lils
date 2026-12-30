"""Offline tests. No MLX, other source repositories or generated suites needed."""
import contextlib
import hashlib
import io
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

import audit
import prepare
import replay
import resume
import restrict


class Fixtures(unittest.TestCase):
    def test_every_case_has_unique_controls(self):
        functions = [case.function for case in prepare.CASES]
        self.assertEqual(len(functions), 12)
        self.assertEqual(len(set(functions)), len(functions))
        self.assertEqual(set(functions), prepare.MUTATIONS.keys())
        self.assertEqual(set(functions), prepare.PROBES.keys())

    def test_reference_and_bad_implementation_must_diverge_on_hidden_only(self):
        with tempfile.TemporaryDirectory() as tmp:
            task = Path(tmp)
            base = task / "buggy"
            base.mkdir()
            case = next(c for c in prepare.CASES if c.function == "vote")
            name = "supervision.py"
            prefix = "from supervision import vote\n"
            reference = """def vote(holds, observed, threshold, support, **details):
    return dict(holds=holds, observed=observed, threshold=threshold,
                supporting_seqs=sorted(set(support)), **details)"""
            stub = prepare.render(name, {"vote": reference}, "vote")
            (base / name).write_text(stub)
            (base / "test_visible.py").write_text(prefix + case.visible)
            (task / "test_hidden.py").write_text(prefix + case.hidden)
            prepare.check(task, name, reference, "vote")
            self.assertEqual((base / name).read_text(), stub)
            self.assertCountEqual([p.name for p in base.iterdir()], [name, "test_visible.py"])
            (task / "test_hidden.py").write_text(prefix + case.visible)
            with self.assertRaisesRegex(ValueError, "control=mutant"):
                prepare.check(task, name, reference, "vote")

    def test_v2_only_repairs_the_policy_contract_and_preserves_v1(self):
        original = prepare.cases_for(1)
        revised = prepare.cases_for(2)
        self.assertEqual(len(revised), 12)
        self.assertEqual([a.function for a,b in zip(original, revised) if a != b], ["policy_metrics"])
        new = next(c for c in revised if c.function == "policy_metrics")
        self.assertIn("KeyError", new.prompt)
        self.assertIn("KeyError", new.hidden)
        self.assertNotIn("KeyError", next(c for c in original if c.function == "policy_metrics").prompt)
        self.assertNotEqual(prepare.SUITE_SHA256, prepare.V2_SHA256)

    def test_drift_and_symlinks_rejected_before_staging(self):
        with tempfile.TemporaryDirectory() as tmp:
            suite = Path(tmp) / "source"
            suite.mkdir()
            (suite / "manifest.json").write_text("[]")
            path = suite / "test.py"
            path.write_text("pass")
            initial = prepare.fingerprint(suite)
            path.write_text("fail")
            self.assertNotEqual(prepare.fingerprint(suite), initial)
            with self.assertRaisesRegex(ValueError, "inputs changed"):
                restrict.stage(suite, Path(tmp) / "stage")
            (suite / "alias.py").symlink_to(path)
            with self.assertRaisesRegex(ValueError, "symlink"):
                prepare.fingerprint(suite)

    def test_history_controls_and_withheld_regression(self):
        if subprocess.run(["git", "cat-file", "-e", replay.FIX + "^"], cwd=replay.ROOT,
                          capture_output=True).returncode:
            self.skipTest("requires the historical parent commit")
        with tempfile.TemporaryDirectory() as tmp, contextlib.redirect_stdout(io.StringIO()):
            dest = Path(tmp) / "staged" if sys.platform == "darwin" else None
            replay.build(dest)
            if dest:
                task = dest / "tasks" / replay.TASK
                self.assertIn(replay.TEST, (task / "test_hidden.py").read_text())
                for file in (task / "buggy").iterdir():
                    self.assertNotIn(replay.TEST, file.read_text())
                self.assertEqual((task / "buggy/run_pilot.py").read_text(),
                                 replay.read(replay.FIX + "^", "run_pilot.py"))


class Comparison(unittest.TestCase):
    def test_restart_only_accepts_an_unchanged_prefix_of_one_trial(self):
        exp = dict(experiment="one", tasks=[dict(task_id=t) for t in ("a", "b")])
        rows = [dict(experiment="one", arm="single", task_id=t) for t in ("a", "b")]
        self.assertEqual(resume.remaining(exp, rows), [("adaptive", "a"), ("adaptive", "b")])
        for bad in ([], rows[::-1], [rows[0], rows[0]], [dict(rows[0], experiment="other")]):
            with self.assertRaises(ValueError):
                resume.remaining(exp, bad)
        exp["restarts"] = [dict(after_rows=2, prefix_sha256=hashlib.sha256(b"a\nb\n").hexdigest())]
        audit.check_restarts(exp, b"a\nb\nc\nd\n")
        for bad_prefix in (b"b\na\nc\nd\n", b"a\nb\n"):
            with self.assertRaises(ValueError):
                audit.check_restarts(exp, bad_prefix)

    def dry_run(self, mode):
        script = replay.ROOT / "scripts/pilot_e2e.sh"
        result = subprocess.check_output([script, "solo-9b", mode, "--dry-run"], text=True)
        return result.splitlines()

    def test_discovery_keeps_planner_and_matches_budgets(self):
        for mode in ("field", "field-replay"):
            profile, discover, opt1, a, opt2, b = self.dry_run(mode)
            self.assertEqual((profile, discover, opt1, opt2), ("solo-9b", "--discover", "--arm", "--arm"))
            port = int(a.split("127.0.0.1:")[1].split()[0])
            exp = dict(arms=[a, b], servers=dict(port=port), discover=True, locked=False, timeout=100)
            audit.check_arms(exp)
            with self.assertRaises(ValueError):
                audit.check_arms(dict(exp, arms=[a, b + " --no-planner"]))
        self.assertIn("--no-planner", self.dry_run("full")[-1])

    def test_no_model_without_manual_acknowledgement(self):
        for mode in ("field", "field-replay"):
            result = subprocess.run([replay.ROOT / "scripts/pilot_e2e.sh", "solo-9b", mode],
                                    env=dict(os.environ, PATH="/usr/bin:/bin"),
                                    capture_output=True, text=True, timeout=5)
            self.assertEqual(result.returncode, 2)
            self.assertIn("Manual wall power required", result.stderr)

    @unittest.skipUnless(sys.platform == "darwin", "macOS oracle profile")
    def test_replay_separates_sibling_regressions_from_task_score(self):
        def metadata(tid):
            return dict(task_id=tid, project="counterfield", target_files=["impl.py"],
                        visible_oracle=restrict.PREFIX + "python3 -ESB test_visible.py",
                        hidden_oracle=restrict.PREFIX + "python3 -ESB test_hidden.py")
        tasks = [metadata("counterfield_vote"), metadata("counterfield_other")]
        with tempfile.TemporaryDirectory() as tmp:
            suite = Path(tmp)
            for task, check in zip(tasks, ["assert value == 1", "assert value == 0"]):
                folder = suite / "tasks" / task["task_id"]
                (folder / "buggy").mkdir(parents=True)
                (folder / "buggy/impl.py").write_text("value = 0\n")
                (folder / "buggy/test_visible.py").write_text("from impl import value\nassert value >= 0\n")
                (folder / "test_hidden.py").write_text("from impl import value\n" + check)
            patch = suite / "result.patch"
            patch.write_text("--- a/impl.py\n+++ b/impl.py\n@@ -1 +1 @@\n-value = 0\n+value = 1\n")
            row = dict(visible_pass=True, hidden_pass=True, arm="single", files_changed=["impl.py"])
            checks = audit.replay_patch(suite, tasks, tasks[0], patch, row)
            self.assertEqual(checks["sibling_failures"], "counterfield_other/hidden")
            self.assertFalse(checks["probe_pass"])
            with self.assertRaisesRegex(ValueError, "result changed"):
                audit.replay_patch(suite, tasks, tasks[0], patch, dict(row, hidden_pass=False))
            patch.write_text(patch.read_text() + """--- a/test_visible.py
+++ b/test_visible.py
@@ -1,2 +1,2 @@
 from impl import value
-assert value >= 0
+assert False
""")
            row["files_changed"].append("test_visible.py")
            checks = audit.replay_patch(suite, tasks, tasks[0], patch, row)
            self.assertEqual(checks["extra_files"], 1)
            self.assertFalse(checks["extra_newlines_only"])


class GateReplay(unittest.TestCase):
    def test_threshold_sweep_uses_approved_denominator_and_counts_abstentions(self):
        from gate_replay import summarize

        def row(verified, killed, survived):
            passed = killed >= survived
            return ("pilot", "single", "x", verified, "approved" if passed else "abstained",
                    "passed" if passed else "weak_oracle", "true", killed + survived, killed, survived)

        with contextlib.redirect_stdout(io.StringIO()):
            rows = [row(True, 3, 1), row(False, 1, 3)]
            self.assertEqual(summarize(rows), list(range(26, 76)))
            self.assertEqual(summarize([*rows, row(False, 4, 0)]), [])
            self.assertEqual(summarize([*rows, row(True, 0, 4)]), [])

    def test_logged_pilot_diff_must_match_recorded_files(self):
        from gate_replay import pilot_diff
        with tempfile.TemporaryDirectory() as tmp:
            log = Path(tmp) / "result.log"
            diff = "diff --git a/lib.rs b/lib.rs\nindex 1234567..abcdef0 100644\n"
            log.write_text("=== WINNING DIFF ===\n" + diff)
            self.assertEqual(pilot_diff(log, {"lib.rs"})[0], diff)
            with self.assertRaises(ValueError):
                pilot_diff(log, {"other.rs"})

    def test_saved_development_scores_do_not_qualify(self):
        from gate_replay import score_file
        for name, counts in [("gate-initial.csv", "5/29, verified lost 21/45"),
                             ("gate-expanded.csv", "6/40, verified lost 11/45")]:
            with contextlib.redirect_stdout(io.StringIO()) as log:
                self.assertEqual(score_file(prepare.HERE / name), [])
            self.assertIn(counts, log.getvalue())
