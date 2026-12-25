"""Local integration through the release CLI with scripted replies. No model loaded."""

import json
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from unittest.mock import patch

import screen
from isolation import check, verify_isolation
from screen import decision, score_row, summarize
from suite import hidden
from tasks import TASKS
from trial import BINARY, draw, review, validate, verdict


class Mock(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def send_json(self, body):
        content = json.dumps(body).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(content)))
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(content)

    def do_GET(self):
        self.send_json({"data": [{"id": "mock"}]})

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        system = req["messages"][0]["content"]
        if "principal systems architect" in system:
            text = json.dumps(
                {
                    "target_files": ["logic.py"],
                    "invariants": ["Find the index"],
                    "test_strategy": "test_visible.py",
                    "complexity": "low",
                }
            )
        elif "adversarial code auditor" in system:
            text = '{"approved":true}'
        else:
            text = """```python
def solve(array, value):
    if not array:
        raise ValueError
    if value not in array:
        raise ValueError
    return array.index(value)
```"""
        self.send_json(
            {
                "choices": [{"message": {"content": text}, "finish_reason": "stop"}],
                "usage": {"completion_tokens": 50, "prompt_tokens": 100, "total_tokens": 150},
            }
        )


@unittest.skipUnless(sys.platform == "darwin", "requires macOS isolation")
class Isolated(unittest.TestCase):
    def test_scoring(self):
        verify_isolation()
        self.assertEqual(check("def solve(x): return x", [([1], True)]), "fail")
        self.assertEqual(check("def solve(): raise SystemExit", [([], True)]), "unavailable")

    @unittest.skipUnless(BINARY.exists(), "requires local release binary")
    def test_mock(self):
        with HTTPServer(("127.0.0.1", 18768), Mock) as server, tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp) / "draw" / "binary-search"
            folder.parent.mkdir()
            thread = threading.Thread(target=server.serve_forever)
            thread.start()
            try:
                row = draw("binary-search", folder)
                self.assertEqual(row["status"], "applied")
                self.assertEqual(row["probes"], "pass")
                self.assertEqual(verdict(row["audit"]), "approved")
                label = score_row(row, folder, [([[1, 2, 3], 3], 2)])
                self.assertEqual(label["hidden"], "pass")
                self.assertEqual(
                    summarize([label], "selective")["completion_tokens"], row["completion_tokens"] + 50
                )
                with self.assertRaises(ValueError):
                    score_row(dict(row, probes="fail"), folder, [])
                with (
                    patch.object(screen, "OUT", folder.parent),
                    patch.object(screen, "LOCK", Path(tmp) / "freeze.json"),
                    patch.object(screen, "TASKS", {"binary-search": TASKS["binary-search"]}),
                ):
                    screen.save(screen.LOCK, {})
                    screen.save(folder / "decision.json", row)
                    screen.save(
                        screen.OUT / "complete.json",
                        {"lock": screen.sha(screen.LOCK), "files": screen.receipts(screen.OUT)},
                    )
                    data = {"binary-search": [([[1, 2, 3], 3], 2)]}
                    self.assertEqual(screen.score(data)["arms"]["single"]["solved"], 1)
                    (folder / "applied.py").write_text("changed")
                    with self.assertRaises(ValueError):
                        screen.score(data)
                with self.assertRaises(ValueError):
                    validate(row, folder)
            except Exception:
                print((folder / "run.log").read_text()[-2400:])
                raise
            finally:
                server.shutdown()
                thread.join()


class ContractTests(unittest.TestCase):
    def test_public_overlap_and_superseded_cases_removed(self):
        task = TASKS["binary-search"]

        def case(i):
            return {"uuid": str(i), "input": {"array": [i], "value": i}, "expected": 0}

        visible = {
            "uuid": "v",
            "input": dict(zip(task.fields.split(), task.visible[0])),
            "expected": task.visible[1],
        }
        rows = [case(1), dict(case(2), reimplements="1"), case(3), case(4), visible]
        self.assertEqual([args[1] for args, _ in hidden(task, rows)], [2, 3, 4])
        with self.assertRaises(ValueError):
            hidden(task, [*rows, dict(case(2), expected=1)])

    def test_freeze_drift(self):
        with (
            tempfile.TemporaryDirectory() as tmp,
            patch.object(screen, "freeze", return_value={"test": 1}),
            patch.object(screen, "LOCK", Path(tmp) / "freeze.json"),
        ):
            screen.save(screen.LOCK, {"test": 1})
            screen.verify_lock({})
            with self.assertRaises(FileExistsError):
                screen.save(screen.LOCK, {})
            screen.LOCK.write_text("{}")
            with self.assertRaises(ValueError):
                screen.verify_lock({})

    def test_no_budget_or_invalid_response(self):
        self.assertEqual(review(None, None, 0, 60), {"status": "budget"})
        self.assertEqual(review(None, None, 512, 0), {"status": "budget"})
        for finish, tokens in [("length", 10), ("stop", 0), ("stop", 11)]:
            response = {"content": '{"approved":true}', "finish_reason": finish, "completion_tokens": tokens}
            self.assertEqual(verdict({"cap": 10, "response": response}), "unavailable")

    def test_paired_decisions(self):
        base = {
            "status": "applied",
            "seconds": 10,
            "completion_tokens": 100,
            "probe_s": 1,
            "extra_s": 1,
            "hidden": "pass",
            "probes": "pass",
            "review": "skipped",
        }
        rows = [
            base,
            dict(base, hidden="fail", probes="fail"),
            dict(
                base, hidden="fail", review="vetoed", extra_s=3, audit={"response": {"completion_tokens": 20}}
            ),
            dict(base, probes="fail"),
            dict(base, status="no_patch"),
        ]
        a, b, c = [summarize(rows, arm) for arm in ("single", "probes", "selective")]
        self.assertEqual([a["false_accepts"], b["false_accepts"], c["false_accepts"]], [2, 1, 0])
        self.assertEqual([a["solved"], b["solved"], c["solved"]], [2, 1, 1])
        self.assertEqual(c["correct_blocked"], 1)
        self.assertEqual(c["detected"], 2)
        self.assertEqual(c["completion_tokens"], 520)
        self.assertEqual(c["decisions"]["no_patch"], 1)
        self.assertEqual(c["wrong_block_rate"], 0.3333)
        self.assertEqual(decision(dict(base, seconds=89.5), "probes"), "budget")

    def test_unknowns_are_not_detections(self):
        row = {
            "status": "applied",
            "seconds": 10,
            "completion_tokens": 100,
            "probe_s": 1,
            "extra_s": 3,
            "hidden": "fail",
            "probes": "pass",
            "review": "unavailable",
            "audit": {},
        }
        result = summarize([row, dict(row, hidden="timeout")], "selective")
        self.assertEqual(result["detected"], 0)
        self.assertEqual(result["unknown_hidden"], 1)
        self.assertEqual(result["unavailable_rate"], 1)
        for name in ("detection_rate", "precision", "wrong_block_rate", "completion_tokens"):
            self.assertIsNone(result[name])
