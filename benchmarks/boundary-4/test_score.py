import tempfile
import unittest
from pathlib import Path

from score import evaluate, outcome


class ScoreTests(unittest.TestCase):
    def test_guard_visible_test(self):
        with tempfile.TemporaryDirectory() as tmp:
            task = Path(tmp)
            buggy = task / "buggy"
            buggy.mkdir()
            (buggy / "logic.py").write_text("x = 1\n")
            (buggy / "test_visible.py").write_text("assert False\n")
            patch = task / "test.patch"
            patch.write_text("--- a/test_visible.py\n+++ b/test_visible.py\n"
                             "@@ -1 +1 @@\n-assert False\n+assert True\n")
            self.assertEqual(evaluate(task, patch)["status"], "scope_violation")

    def test_unavailable_is_separate(self):
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / "logic.py"
            source.write_text("x = 1\n")
            check = Path(tmp) / "check.py"
            for expr, expected in (("x == 1", "pass"), ("x == 2", "fail"), ("x / 0", "unavailable")):
                check.write_text("from logic import x\nassert " + expr + "\n")
                self.assertEqual(outcome(source, check), expected)
