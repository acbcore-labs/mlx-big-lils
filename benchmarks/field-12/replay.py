"""Check a historical Pilot scorecard bug and optionally stage a separate local trial."""
import argparse
import ast
import json
from pathlib import Path
import subprocess
import tempfile

from restrict import PREFIX

ROOT = Path(__file__).resolve().parents[2]
FIX = "ce997070642a7382e833a5ac5dd5cf1ea9ac671c"
TEST = "test_equal_totals_show_paired_changes_even_with_reordered_tasks"
TASK = "paired_scorecard"
PROMPT = (
    "Equal totals in write_scorecard can hide task regressions. Compare each other arm "
    "to single (or the first input arm if absent) by task ID regardless of row order. "
    "List Gained solves, Lost solves, New false accepts and Removed false accepts "
    "with counts in parentheses and sorted backtick-quoted IDs separated by comma and space. Base first-attempt "
    "and location fractions on reported observations only and omit empty fractions. "
    "Preserve existing validation and other output."
)
EXISTING = "test_run_pilot.PilotFailures test_run_pilot.ScorecardTests"
VISIBLE = '''from unittest import TestCase
from unittest.mock import Mock
from run_pilot import write_scorecard


class Reproduction(TestCase):
    def test_gain(self):
        shared = dict(experiment="trial", task_id="sample", elapsed_s=1, visible_pass=True,
                      unpinned_apply=False, false_accept=False)
        out = Mock()
        write_scorecard([dict(shared, arm="single", hidden_pass=False, verified_solve=False),
                         dict(shared, arm="other", hidden_pass=True, verified_solve=True)],
                        out, {}, None)
        self.assertIn("Gained solves (1) `sample`", out.write_text.call_args.args[0])
'''
EXTRA = '''
    def test_nonstandard_baseline_and_partial_observations(self):
        from unittest.mock import Mock
        from run_pilot import write_scorecard
        def row(arm, task):
            won = arm == "alternative"
            return dict(arm=arm, task_id=task, experiment="test", elapsed_s=1,
                        visible_pass=won, hidden_pass=won, verified_solve=won, unpinned_apply=False,
                        false_accept=False, first_attempt_solve=won if task == "z" else None,
                        located_all=True if task == "x" else None)
        out = Mock()
        write_scorecard([row(arm, task) for arm in ("original", "alternative")
                        for task in ("z", "x")], out, {}, None)
        card = out.write_text.call_args.args[0]
        for text in ["Gained solves (2) `x`, `z`", "Lost solves (0)", "New false accepts (0)",
                     "Removed false accepts (0)", "1/1 reported first-attempt solves",
                     "1/1 reported all-target hits without hints"]:
            self.assertIn(text, card)
'''


def read(rev, filename):
    return subprocess.check_output(
        ["git", "show", f"{rev}:benchmarks/pilot-24/{filename}"], cwd=ROOT, text=True)


def build(dest=None):
    parent = subprocess.check_output(["git", "rev-parse", FIX + "^"], cwd=ROOT, text=True).strip()
    tests = read(FIX, "test_run_pilot.py")
    method, = [n for n in ast.walk(ast.parse(tests))
               if isinstance(n, ast.FunctionDef) and n.name == TEST]
    hidden = ("import unittest\nclass Regression(unittest.TestCase):\n    "
              + ast.get_source_segment(tests, method) + "\n" + EXTRA)
    base = {"test_run_pilot.py": read(parent, "test_run_pilot.py"),
            "run_pilot.py": read(parent, "run_pilot.py"), "test_visible.py": VISIBLE}
    # Keep the fixed implementation and the hidden checks outside the agent checkout.
    command = "python3 -ESB -m unittest "
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp)
        for filename, content in base.items():
            (work / filename).write_text(content)
        (work / "test_hidden.py").write_text(hidden)
        for rev in (parent, FIX):
            (work / "run_pilot.py").write_text(read(rev, "run_pilot.py"))
            for target in (EXISTING, "test_visible", "test_hidden.Regression." + TEST,
                           "test_hidden.Regression.test_nonstandard_baseline_and_partial_observations"):
                cmd = (PREFIX if dest else "") + command + target
                result = subprocess.run(cmd, shell=True, cwd=work, capture_output=True,
                                        text=True, timeout=10)
                red = rev == parent and target != EXISTING
                if red:
                    if result.returncode != 1 or "AssertionError: 'Gained solves (" not in result.stderr:
                        raise RuntimeError(result.stderr)
                elif result.returncode or "Ran 0 tests" in result.stderr:
                    raise RuntimeError(result.stderr)
                print(rev[:7], target, "expected failure" if red else "passed")
    if dest:
        task = dest / "tasks" / TASK
        dest.mkdir()
        (task / "buggy").mkdir(parents=True)
        for filename, content in base.items():
            (task / "buggy" / filename).write_text(content)
        (task / "test_hidden.py").write_text(hidden)
        metadata = dict(task_id=TASK, language="python", category="historical", project="mlx",
                        revision=parent, source="benchmarks/pilot-24/run_pilot.py", holdout=False,
                        target_files=["run_pilot.py"], prompt=PROMPT,
                        visible_oracle=PREFIX + command + EXISTING + " test_visible",
                        hidden_oracle=PREFIX + command + "test_hidden")
        (dest / "manifest.json").write_text(json.dumps([metadata], indent=2) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--stage", type=Path, help="stage for a sandboxed macOS comparison")
    build(parser.parse_args().stage)
