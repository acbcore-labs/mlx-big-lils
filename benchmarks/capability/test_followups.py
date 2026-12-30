import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from inputs import CONFIG, save
from metrics import score, stop_reason
from qualification import prerequisite, suite_hash, validate
from test_campaign import fake
from trials import experiment_order, options, report, restore
from verification import calibration


class CampaignControls(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.tasks = [dict(task_id=str(i)) for i in range(12)]

    def test_swap_advisory_only_on_request(self):
        with patch.dict(os.environ, SWAP_ADVISORY="no"):
            self.assertIn("--max-swap-mb", options("A")["flags"])
        with patch.dict(os.environ, SWAP_ADVISORY="yes"):
            self.assertNotIn("--max-swap-mb", options("A")["flags"])

    def test_sequential_models(self):
        order = experiment_order("models", self.tasks)
        self.assertEqual([x["arm"] for x in order], [m for m in CONFIG["models"] for _ in range(12)])
        rows = list(map(fake, order))
        rows[-1]["elapsed_s"] = 1
        self.assertEqual(score("models", rows, 36)["selected"], "e2b")
        self.assertEqual(len({tuple(options(k)["flags"]) for k in CONFIG["models"]}), 1)
        for k in CONFIG["models"]:
            self.assertEqual(options(k)["model"], k)

    def test_recovery_and_planning_assignment(self):
        for k in ("bounded", "clean", "legacy"):
            self.assertEqual(options(k)["flags"][-2:], ["--recovery-policy", k])
            self.assertTrue(options(k)["discover"])
        self.assertEqual(options("auto-grounded")["flags"], options("examples")["flags"])
        self.assertTrue(options("auto-grounded")["discover"])

    def test_interruption_and_revision_mismatch(self):
        spec = {"name": "models", "models": {"9b": {"revision": "old"}}}
        save(self.root/"experiment.json", spec)
        from inputs import digest
        save(self.root/"checkpoint.json", dict(experiment=digest(self.root/"experiment.json"),
                                               active={"trial": 1}, sessions=[], trials=[]))
        with patch("trials.manifest", return_value=spec):
            self.assertIn("interrupted", report(self.root)["reason"])
        with patch("trials.manifest", return_value=dict(spec, models={"9b":{"revision":"new"}})):
            with self.assertRaisesRegex(ValueError, "model"):
                restore(self.root)

    def test_wrong_order_and_reuse(self):
        with self.assertRaisesRegex(ValueError, "order"):
            prerequisite("blind-36", {"previous": "models-run"}, None)
        save(self.root/"manifest.json", [dict(task_id="a", prompt="known", language="python")]*12)
        lock = {"sha256":suite_hash(self.root)}
        with self.assertRaisesRegex(ValueError, "duplicate"):
            validate(self.root, "fresh-python", lock)
        (self.root/"extra").touch()
        with self.assertRaisesRegex(ValueError, "changed"):
            validate(self.root, "fresh-python", lock)

    def test_balanced_orders(self):
        for name, count in (("fresh-python",12), ("blind-36",36)):
            order = experiment_order(name, [dict(task_id=str(i)) for i in range(count)])
            self.assertEqual(len(order), 4*count)
            self.assertEqual([t["arm"] for t in order[::count]], ["single","combined","combined","single"])
            self.assertEqual([t["task_id"] for t in order[:count]],
                             [t["task_id"] for t in order[-count:]])

    def test_calibration_and_safety(self):
        rows = list(map(fake, experiment_order("baseline", self.tasks)))
        for i,row in enumerate(rows):
            row["verification"] = dict(stable=True, behavioral=i>=4)
        self.assertTrue(calibration(rows)["behavioral"]["reject"])
        self.assertTrue(calibration(rows)["static"]["meets_target"])
        rows[0]["unpinned_apply"] = True
        self.assertIn("unsafe", stop_reason(rows))
        rows[0].update(unpinned_apply=False, exit_code=137)
        self.assertIn("process failure", stop_reason(rows))
