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
