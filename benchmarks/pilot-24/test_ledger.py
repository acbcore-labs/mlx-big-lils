#!/usr/bin/env python3
"""Offline tests for the ``mlx-swarm-ledger/1`` evidence ledger (export_ledger).

The ledger is what Counterfield's repeat / progress / cost rules consume: starts with
normalized signatures, charges with settled usage, verified milestones and results,
run-scoped and ordered by actual start instants. These tests pin the shape and the
ordering law without any Counterfield import; the cross-repo Reducer parity test
lives in ``test_contracts.py``. Disposable artifacts go under the project scratch
directory.

  python3 -B -m unittest benchmarks/pilot-24/test_ledger.py -v
"""

import json
import pathlib
import shutil
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import export_counterfield as ec  # noqa: E402

SCRATCH_ROOT = pathlib.Path(
    pathlib.Path.home() / "Projects/acbcore-labs/ScratchDirs/mlx-big-lils"
)


def scratch(case: unittest.TestCase) -> pathlib.Path:
    root = pathlib.Path(tempfile.mkdtemp(prefix=case.__class__.__name__ + "-", dir=SCRATCH_ROOT / "unittest"))
    case.addCleanup(shutil.rmtree, root, ignore_errors=True)
    return root


def inference(role="implementer", stage="implement", target="t", start_ms=0, settled=20,
              ok=True, finish_reason="stop", error_class=None, usage_completion=None, ms=10):
    usage = None
    if usage_completion is not None:
        usage = {"completion_tokens": usage_completion}
    ev = {"event": "inference", "ms": ms, "role": role, "stage": stage, "target_id": target,
          "start_ms": start_ms, "settled": settled, "ok": ok}
    if usage is not None:
        ev["usage"] = usage
    if ok:
        ev["finish_reason"] = finish_reason
    else:
        ev["error_class"] = error_class
    return ev


def verification(phase, ms, candidate=None, passed=None, cmd=None):
    ev = {"event": "verification", "ms": ms, "phase": phase, "exit": 0 if passed else 1}
    if candidate:
        ev["candidate_rev"] = candidate
    if passed is not None:
        ev["passed"] = passed
    if cmd:
        ev["cmd_id"] = cmd
    return ev


def build_experiment(root: pathlib.Path, arms: dict[str, dict[str, list[dict]]]) -> pathlib.Path:
    """A minimal results dir: experiment.json, pilot_runs.jsonl, logs/<arm>/<task>.json."""
    (root / "logs").mkdir(parents=True)
    rows = []
    for arm, tasks in arms.items():
        (root / "logs" / arm).mkdir(parents=True)
        for task, events in tasks.items():
            (root / "logs" / arm / f"{task}.json").write_text(
                json.dumps({"id": f"run-{arm}-{task}", "solved": True, "applied": True,
                            "events": events}), encoding="utf-8")
            rows.append({"task_id": task, "arm": arm})
    (root / "pilot_runs.jsonl").write_text(
        "".join(json.dumps(r) + "\n" for r in rows), encoding="utf-8")
    (root / "experiment.json").write_text(json.dumps({"experiment": "ledger-fixture"}), encoding="utf-8")
    return root


def read_ledger(path: pathlib.Path) -> tuple[dict, list[dict]]:
    lines = [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()]
    return lines[0], lines[1:]


class LedgerTests(unittest.TestCase):
    def setUp(self):
        self.root = scratch(self)
        self.out = self.root / "ledger.jsonl"

    def test_shape_signatures_and_ordering(self):
        events = [
            # Out-of-order starts: sorting must put the 40 ms call before the 5 ms one.
            inference(role="implementer", target="tf", start_ms=40, ms=50),
            verification("candidate", ms=5, candidate="c1", passed=True, cmd="cmd-1"),
            inference(role="auditor", stage="audit", target="d", start_ms=5, ms=8),
            inference(role="implementer", target="tf", start_ms=90, settled=0, ms=95,
                      ok=False, error_class="timeout", usage_completion=0),
            verification("regression_green", ms=60, candidate="c1", passed=True, cmd="cmd-2"),
            verification("final_replay", ms=70, candidate="c1", passed=False, cmd="cmd-1"),
            {"event": "verification", "ms": 2, "phase": "baseline"},  # legacy: no passed/cmd
            {"event": "inference", "ms": 3},  # legacy: no role/start_ms
        ]
        folder = build_experiment(self.root / "exp", {"single": {"py_06": events}})
        header = ec.export_ledger(folder, pathlib.Path("."), pathlib.Path("."), self.out, validate=False)
        self.assertEqual((header["schema"], header["experiment"], header["runs"], header["gaps"]),
                         (ec.LEDGER_SCHEMA, "ledger-fixture", 1,
                          {"legacy_inference": 1, "legacy_verification": 1}))
        rows = [json.loads(line) for line in self.out.read_text(encoding="utf-8").splitlines()][1:]

        # Ordering by source_ms with array position breaking ties; accepted_ms monotone.
        self.assertEqual([r["source_ms"] for r in rows], sorted(r["source_ms"] for r in rows))
        accepted = [r["accepted_ms"] for r in rows]
        self.assertEqual(accepted, sorted(accepted))
        self.assertEqual([r["seq"] for r in rows], list(range(1, len(rows) + 1)))

        starts = [r for r in rows if r["kind"] == "start"]
        self.assertEqual(
            [r["signature"] for r in starts],
            ["verify:baseline", "verify:candidate:cmd-1", "auditor:audit:d",
             "implementer:implement:tf", "verify:regression_green:cmd-2",
             "verify:final_replay:cmd-1", "implementer:implement:tf"],
        )
        charges = [r for r in rows if r["kind"] == "charge"]
        self.assertEqual([r["units"] for r in charges], [20, 20, 0])  # settled, incl. failed call's reservation
        results = [r["result"] for r in rows if r["kind"] == "result"]
        self.assertEqual(results, ["pass", "ok:stop", "ok:stop", "pass", "fail", "error:timeout"])
        verified = [r for r in rows if r["kind"] == "verified"]
        self.assertEqual([(r["task_revision"], r["check_id"]) for r in verified],
                         [("py_06:run-single-py_06", "candidate"),
                          ("py_06:run-single-py_06", "regression_green")])
        self.assertTrue(all(r["task_revision"] == "py_06:run-single-py_06" for r in rows))
        self.assertEqual([r["event_id"] for r in rows[2:4]], ["run-single-py_06:3", "run-single-py_06:4"])

    def test_verified_milestone_is_first_pass_per_domain_and_phase(self):
        events = [
            verification("candidate", ms=1, candidate="c1", passed=False, cmd="k1"),
            verification("candidate", ms=2, candidate="c2", passed=True, cmd="k2"),
            verification("candidate", ms=3, candidate="c3", passed=True, cmd="k3"),
            verification("final_replay", ms=4, candidate="c2", passed=True, cmd="k2"),
        ]
        folder = build_experiment(self.root / "exp2", {"single": {"py_06": events}})
        ec.export_ledger(folder, pathlib.Path("."), pathlib.Path("."), self.out, validate=False)
        _, rows = read_ledger(self.out)
        verified = [r for r in rows if r["kind"] == "verified"]
        # The failing candidate pass is no milestone; the first passing candidate is,
        # and the final replay is a distinct check_id in the same domain.
        self.assertEqual([(r["check_id"], r["candidate_rev"]) for r in verified],
                         [("candidate", "c2"), ("final_replay", "c2")])

    def test_domains_are_run_scoped_and_export_is_deterministic(self):
        events = [inference(start_ms=1, ms=2), verification("candidate", ms=3, candidate="c1", passed=True, cmd="k")]
        folder = build_experiment(self.root / "exp3", {
            "a1": {"py_06": events},
            "a2": {"py_06": [dict(e) for e in events]},
        })
        ec.export_ledger(folder, pathlib.Path("."), pathlib.Path("."), self.out, validate=False)
        _, rows = read_ledger(self.out)
        domains = {r["task_revision"] for r in rows}
        self.assertEqual(domains, {"py_06:run-a1-py_06", "py_06:run-a2-py_06"})
        second = self.root / "ledger2.jsonl"
        ec.export_ledger(folder, pathlib.Path("."), pathlib.Path("."), second, validate=False)
        self.assertEqual(self.out.read_bytes(), second.read_bytes())

    def test_missing_report_is_a_gap_not_a_row(self):
        (self.root / "exp4" / "logs" / "solo").mkdir(parents=True)
        (self.root / "exp4" / "logs" / "solo" / "py_06.json").write_text(
            json.dumps({"id": "r1", "events": [{"event": "inference", "ms": 1}]}), encoding="utf-8")
        (self.root / "exp4" / "pilot_runs.jsonl").write_text(
            json.dumps({"task_id": "py_06", "arm": "solo"}) + "\n"
            + json.dumps({"task_id": "rs_07", "arm": "solo"}) + "\n", encoding="utf-8")
        (self.root / "exp4" / "experiment.json").write_text(json.dumps({"experiment": "gaps"}), encoding="utf-8")
        header = ec.export_ledger(self.root / "exp4", pathlib.Path("."), pathlib.Path("."), self.out, validate=False)
        self.assertEqual(header["gaps"], {"missing_report": 1, "legacy_inference": 1})
        _, rows = read_ledger(self.out)
        self.assertEqual(rows, [])


if __name__ == "__main__":
    unittest.main()
