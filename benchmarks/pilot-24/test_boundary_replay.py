"""Targeted checks for path-v2 and the post-hoc regression report."""
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import boundary_replay as br


class BoundaryTests(unittest.TestCase):
    def test_suite_delta_and_no_overwrite(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "path-v2"
            br.materialize(out)
            with self.assertRaises(FileExistsError):
                br.materialize(out)
            original = br.BASE / br.HIDDEN
            self.assertEqual(br.digest(original), br.V1)
            self.assertTrue((out / br.HIDDEN).read_bytes().startswith(original.read_bytes()))
            self.assertEqual(br.digest(out / br.HIDDEN),
                             "6c9ce3047bc41d9bbed163d5a5cf1d2a59154757cfb818b37c916a185760e014")
            for source in (br.BASE / "tasks").rglob("*"):
                if source.is_file() and "__pycache__" not in source.parts and source != original:
                    self.assertEqual(br.digest(source), br.digest(out / source.relative_to(br.BASE)))

    def test_oracle_discriminates(self):
        env = br.ca.api.enriched_env()
        task = br.BASE / "tasks/rs_05"
        cmd = br.ca.load_suite_manifest(br.BASE)["rs_05"]["hidden_oracle"]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            br.materialize(root / "v2")
            for variant in ("buggy", "reference", "partial"):
                repo = root / variant
                shutil.copytree(task / ("buggy" if variant == "partial" else variant), repo)
                if variant == "partial":
                    src = repo / "lib.rs"
                    src.write_text(src.read_text().replace("if rel.starts_with",
                        'if rel.is_empty() || rel == ".." || rel == "src/../etc/passwd" || rel.starts_with'))
                    shutil.copy2(br.BASE / br.HIDDEN, repo)
                    self.assertEqual(br.ca.api.check_oracle(cmd, repo, env, 30).returncode, 0)
                shutil.copy2(root / "v2" / br.HIDDEN, repo)
                result = br.ca.api.check_oracle(cmd, repo, env, 30)
                self.assertEqual(result.returncode, 0 if variant == "reference" else 101, result.stderr)
                if variant != "reference":
                    self.assertIn("rejects_parent_components_at_each_position ... FAILED", result.stdout)

    def test_summary_keeps_receipts_distinct_from_pairs(self):
        row = dict(key="x", arms=["a", "b"], flagged=True, probes=[dict(reason="unsupported_probe")],
                   v1=dict(proposal_hidden_pass=True), path_v2=dict(proposal_hidden_pass=False))
        result = br.summarize([row])
        self.assertEqual(result["changed"], ["x"])
        self.assertEqual(result["unsupported"], 1)
        self.assertEqual(result["v1"]["passing_receipts"], 2)
        self.assertEqual(result["v1"]["flagged_pass"], 1)
        self.assertEqual(result["path_v2"]["flagged_fail"], 1)
