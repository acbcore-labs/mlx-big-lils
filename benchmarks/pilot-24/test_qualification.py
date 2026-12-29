import subprocess
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

from check_results import ROOT, check_report
from qualify import assess, preflight
from run_pilot import context_metrics


class ContextEvidence(unittest.TestCase):
    def setUp(self):
        policy = dict(context_policy="bounded", deep_context_tokens=8192)
        self.call = dict(event="inference", role="region", tier="deep", attempt=1, requested=512,
                         reserved=512, window=8192, safety_reserve=820, estimated_tokens=120,
                         ok=True, overflow=False, usage=dict(prompt_tokens=38, completion_tokens=10),
                         sections=[dict(name="source", estimated_tokens=120, reduction="none")])
        self.events = [dict(event="settings", policies=policy, offline=True), self.call]
        self.report = dict(schema=2, events=self.events, limits={"tokens": 512}, solved=False,
                           prompt_tokens=38, completion_tokens=10, cached_tokens=0, charged_tokens=10,
                           applied=False, prompt_complete=True, cache_complete=False, completion_complete=True)
        self.row = dict(arm="single", task_id="a", files_changed=[], completion_tokens=10,
                        **context_metrics(self.report))

    def check(self):
        check_report(self.row, self.report, ["--context-policy", "bounded"])

    def test_unknown_cache_and_missing_evidence(self):
        self.check()
        self.assertIsNone(self.row["cached_tokens"])
        self.events.pop()
        with self.assertRaises(ValueError):
            self.check()

    def test_incorrect_admission_and_usage(self):
        for key, value in [("requested", 8100), ("estimated_tokens", 100), ("safety_reserve", 1)]:
            before = self.call[key]
            self.call[key] = value
            with self.assertRaises(ValueError):
                self.check()
            self.call[key] = before
        self.report["charged_tokens"] = 512
        with self.assertRaises(ValueError):
            self.check()

    def test_unchanged_and_out_of_order_repairs(self):
        self.events.append(dict(event="post_audit_repair", worker=0, diff_id="same", audit="approved"))
        with self.assertRaises(ValueError):
            self.check()
        self.events.insert(2, dict(event="repair_started", prior_diff_id="same", worker=0))
        self.row.update(context_metrics(self.report))
        with self.assertRaisesRegex(ValueError, "unchanged"):
            self.check()


class ReleaseGate(unittest.TestCase):
    @staticmethod
    def rows():
        return [dict(task_id=str(i), arm=arm, verified_solve=True, false_accept=False,
                     unpinned_apply=False, exit_code=0, timed_out=False, completion_complete=True,
                     prompt_tokens=100, completion_tokens=60, elapsed_s=5, peak_host_used_mb=9000,
                     swap_delta_gb=0) for arm in ("single", "combined") for i in range(24)]

    def test_no_benefit_is_a_terminal_result(self):
        runs = [self.rows(), self.rows()]
        self.assertFalse(assess(runs)["passed"])
        for trial in runs:
            for r in trial:
                if r["arm"] == "combined":
                    r["prompt_tokens"] = 70
        self.assertTrue(assess(runs)["passed"])
        runs[0][-1]["false_accept"] = True
        self.assertFalse(assess(runs)["passed"])

    def test_missing_evidence_cannot_qualify(self):
        rows = self.rows()
        rows[0]["swap_delta_gb"] = None
        with self.assertRaises(ValueError):
            assess([rows])
        with TemporaryDirectory() as tmp:
            with self.assertRaisesRegex(ValueError, "external"):
                preflight(ROOT, Path(tmp) / "lock")

    def test_screen_and_single_run_regression(self):
        rows = self.rows()
        rows[-1]["verified_solve"] = False
        self.assertTrue(assess([rows], screen=True)["passed"])
        rows[-2]["verified_solve"] = False
        self.assertFalse(assess([rows], screen=True)["passed"])

    def test_manual_campaign_sizes(self):
        for phase, total in [("v06", 144), ("v06-blind", 96)]:
            lines = subprocess.check_output([ROOT / "scripts/pilot_wall_power.sh", "--dry-run", phase],
                                            text=True, cwd=ROOT).splitlines()
            n, size = 0, 24
            for i, line in enumerate(lines):
                if line == "--slice":
                    size = int(lines[i+1])
                if line == "--arm":
                    n += size
            self.assertEqual(n, total)
