import hashlib
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import jev_replay


class Replay(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)
        manifest = jev_replay.BASE / "manifest.json"
        task = json.loads(manifest.read_text())[0]
        tid, path = task["task_id"], task["target_files"][0]
        self.diff = f"diff --git a/{path} b/{path}\n+change\n".encode()
        stem = self.folder / "logs" / "single" / tid
        stem.parent.mkdir(parents=True)
        self.patch = stem.with_suffix(".patch")
        data = b"# mlx-swarm-base-tree: abc\n" + self.diff
        self.patch.write_bytes(data)
        stem.with_suffix(".json").write_text(json.dumps(dict(
            events=[dict(event="settings", offline=True)], base_tree="abc", solved=True,
            applied=True, pins=[])))
        self.exp = self.folder / "experiment.json"
        self.exp.write_text(json.dumps(dict(
            experiment="example", arms=["single:--offline"], suite="pilot-24", locked=False,
            tasks=[task], inputs={"manifest.json": hashlib.sha256(manifest.read_bytes()).hexdigest()})))
        row = dict(experiment="example", arm="single", task_id=tid, files_changed=[path],
                   unpinned_apply=False, exit_code=0, visible_pass=True, hidden_pass=False,
                   verified_solve=False, false_accept=True, patch_sha256=hashlib.sha256(data).hexdigest())
        (self.folder / "pilot_runs.jsonl").write_text(json.dumps(row))

    def test_no_requests_without_live_and_sufficient_budget(self):
        for flags in [[], ["--live", "--output", str(self.folder / "out")]]:
            with patch("sys.argv", ["replay", str(self.folder), *flags]), \
                    patch("subprocess.run") as client, patch("sys.stderr"), patch("builtins.print"):
                if flags:
                    with self.assertRaises(SystemExit):
                        jev_replay.main()
                else:
                    jev_replay.main()
                client.assert_not_called()

    def test_tampering_and_blind_suites_rejected(self):
        self.assertEqual(jev_replay.prepare(self.folder, "single")[1][0][2], self.diff)
        exp = json.loads(self.exp.read_text())
        self.exp.write_text(json.dumps(dict(exp, locked=True)))
        with self.assertRaises(ValueError):
            jev_replay.prepare(self.folder, "single")
        self.exp.write_text(json.dumps(exp))
        self.patch.write_bytes(b"changed")
        with self.assertRaises(ValueError):
            jev_replay.prepare(self.folder, "single")

    def test_rejections_and_uncertainty_are_distinct(self):
        rows = [dict(task=str(ms), correct=good, decision=decision, cost_usd=0.001, elapsed_ms=ms)
                for good, decision, ms in [(True, "Accept", 50), (False, "Reject", 110),
                                            (False, "Accept", 100), (True, "Undecided", 20)]]
        result = jev_replay.summarize(rows, 24)
        self.assertEqual(result["screen"], "keep_local")
        self.assertEqual(result["correct_at_risk"], ["20"])
        self.assertEqual(jev_replay.summarize(rows[:2], 24)["screen"], "promising")
        self.assertEqual(jev_replay.summarize(rows[:2], 6)["screen"], "inconclusive")
        self.assertEqual(result["false_accepts_rejected"], 1)
        self.assertEqual(result["false_accepts"], 2)
        self.assertEqual(result["correct_rejected"], 0)
        self.assertEqual(result["correct_undecided"], 1)
        self.assertEqual(result["p95_ms"], 110)
