import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from inputs import encode, safe, save, sha
from metrics import classify, score, stop_reason, summarize
from trials import (audit, check_public, complete, options, read, report, schedule, validate_row)


def fake(trial):
    row = dict(**trial, elapsed_s=3.5, prompt_tokens=42, completion_tokens=100, charged_tokens=100,
               peak_host_used_mb=4096, attempts=1, inference_ms=21, swap_delta_gb=0,
               completion_complete=True, verdict="approved", verified_solve=True, visible_pass=True,
               hidden_pass=True, hidden_exposed=False, first_attempt_solve=True, false_accept=False,
               wall_exhausted=False, unpinned_apply=False, samples=[dict(pressure=1, swap_gib=0, ac=True)]*2,
               failure=None)
    return row


def synthetic(path, trial, choice):
    row = read(path/"row.json")
    validate_row(row, trial)
    return row


class Campaign(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)
        self.tasks = [dict(task_id=str(i)) for i in range(12)]
        self.order = schedule(self.tasks, ["baseline"])
        self.spec = dict(name="baseline", order=self.order, choices={"baseline": options("baseline")})
        self.state = dict(experiment=sha(encode(self.spec)), active=None, trials=[], sessions=[])
        save(self.folder/"experiment.json", self.spec)

    def fill(self, count):
        for i in range(len(self.state["trials"]), count):
            path = self.folder/f"trial-{i:03d}"
            path.mkdir()
            save(path/"row.json", fake(self.order[i]))
            complete(self.folder, self.spec, self.state, synthetic)

    def test_resume_matches_uninterrupted(self):
        self.fill(4)
        self.state = read(self.folder/"checkpoint.json")
        rows = audit(self.folder, self.spec, self.state, synthetic)
        self.assertEqual(score("baseline", rows, 12)["outcome"], "INCONCLUSIVE")
        self.fill(12)
        self.assertEqual(audit(self.folder, self.spec, self.state, synthetic), list(map(fake, self.order)))

    def test_schedule_reverses(self):
        arms = ["one", "two"]
        a = schedule(self.tasks, arms)
        b = schedule(self.tasks[::-1], arms, 1)
        self.assertEqual([t["arm"] for t in a[:4]], arms + arms[::-1])
        self.assertEqual([t["task_id"] for t in a], [t["task_id"] for t in b])
        self.assertEqual([t["arm"] for t in a[::2]], [t["arm"] for t in b[1::2]])

    def test_tampering_invalid(self):
        self.fill(2)
        self.state["trials"][1] = self.state["trials"][0]
        with self.assertRaisesRegex(ValueError, "duplicate"):
            audit(self.folder, self.spec, self.state, synthetic)
        with patch("trials.manifest", return_value={}):
            self.assertEqual(report(self.folder)["outcome"], "INVALID")
        save(self.folder/"trial-000/row.json", {})
        with self.assertRaisesRegex(ValueError, "evidence"):
            audit(self.folder, self.spec, self.state, synthetic)

    def test_missing_telemetry_and_exposure(self):
        trial = self.order[0]
        for key, value in (("hidden_exposed", True), ("attempts", None), ("completion_tokens", None),
                           ("inference_ms", None), ("samples", []), ("peak_host_used_mb", None),
                           ("swap_delta_gb", None), ("elapsed_s", float("nan")), ("hidden_pass", False)):
            with self.subTest(key=key), self.assertRaises(ValueError):
                validate_row(dict(fake(trial), **{key:value}), trial)
        (self.folder/"test_hidden.py").touch()
        with self.assertRaisesRegex(ValueError, "hidden-test exposure"):
            check_public(self.folder, [], True, self.folder)

    def test_recovery_denominator_and_wrong_approval(self):
        rows = list(map(fake, self.order))
        rows[0].update(attempts=2, first_attempt_solve=False)
        rows[1].update(attempts=3, first_attempt_solve=False, verified_solve=False, hidden_pass=False,
                       false_accept=True, last_error="failed", located_all=True,
                       failure_stage="oracle_fail", context_rejections=0, exit_code=0)
        rows[1]["failure"] = classify(rows[1], [])
        self.assertEqual(rows[1]["failure"]["primary"], "incorrect_approval")
        self.assertEqual(summarize(rows)["recovery_rate"], .5)
        self.assertEqual(score("baseline", rows, 12)["outcome"], "PASS")
        for r in rows:
            r.update(verdict="abstained", verified_solve=False, false_accept=False)
        self.assertEqual(score("baseline", rows, 12)["outcome"], "FAIL")

    def test_stops(self):
        rows = list(map(fake, self.order[:4]))
        rows[1]["wall_exhausted"] = True
        self.assertFalse(stop_reason(rows))
        rows[2]["wall_exhausted"] = True
        self.assertFalse(stop_reason(rows[:3]))
        self.assertTrue(stop_reason(rows))
        for ac, swap, pressure in [(False,0,1), (True,4,1), (True,0,2)]:
            self.assertFalse(safe(dict(ac=ac, swap_gib=swap, pressure=pressure)))

    def test_guard_before_startup(self):
        from live import run
        with patch("live.server") as server, self.assertRaises(ValueError):
            run("baseline")
        server.assert_not_called()
