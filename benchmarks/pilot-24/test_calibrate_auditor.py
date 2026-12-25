#!/usr/bin/env python3
"""Offline tests for ``calibrate_auditor.py`` (Stage 2: E3 boundary probes, E2 auditor contracts).

Deterministic by construction. The model is a scripted stand-in (``_http_post_json`` is
replaced, or a loopback ``http.server`` on an ephemeral port answers), nothing leaves the
machine, and probe programs are built with the real toolchains against the frozen tasks
(compiler-backed tests are skipped when the toolchain is absent). Candidate patches are
produced by ``git diff`` from edited copies of ``buggy/`` -- never hand-written hunks.
Disposable artifacts go under the project scratch directory, not the system temp dir.

  python3 -m unittest benchmarks/pilot-24/test_calibrate_auditor.py -v
"""

import dataclasses
import hashlib
import http.server
import json
import os
import pathlib
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import unittest
import urllib.error
from unittest import mock

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))  # path-style invocation leaves it out
import calibrate_auditor as ca  # noqa: E402

SUITE = ca.BASE
TASKS = SUITE / "tasks"
MLX_RS = ca.REPO_ROOT / "mlx-swarm" / "src" / "mlx.rs"
REAL_EXPERIMENT = ca.REPO_ROOT / ".mlx-swarm" / "experiments" / "solo-9b.zAJP06Vc" / "results"
HAS_GIT = shutil.which("git") is not None
HAS_RUST = HAS_GIT and shutil.which("rustc") is not None
HAS_CPP = HAS_GIT and shutil.which("g++") is not None
SCRATCH_ROOT = pathlib.Path(os.environ.get("MLX_BIG_LILS_SCRATCH")
                            or pathlib.Path.home() / "Projects/acbcore-labs/ScratchDirs/mlx-big-lils")
META = ca.load_suite_manifest(SUITE)
UNREACHABLE = "http://127.0.0.1:9/v1/chat/completions"  # the discard port; never dialed because HTTP is patched
GIT_IDENTITY = {"GIT_AUTHOR_NAME": "test", "GIT_AUTHOR_EMAIL": "test@example.invalid",
                "GIT_COMMITTER_NAME": "test", "GIT_COMMITTER_EMAIL": "test@example.invalid"}


# --------------------------------------------------------------------------- helpers


def scratch_base() -> pathlib.Path:
    """Where disposable test artifacts go: the project scratch dir (system temp only if it cannot exist)."""
    try:
        base = SCRATCH_ROOT / "unittest"
        base.mkdir(parents=True, exist_ok=True)
    except OSError:
        base = pathlib.Path(tempfile.gettempdir())
    return base


def scratch(case: unittest.TestCase) -> pathlib.Path:
    """A per-test disposable directory; also hosts the temp dirs run_pilot creates during the test."""
    root = pathlib.Path(tempfile.mkdtemp(prefix=case.__class__.__name__ + "-", dir=scratch_base()))
    case.addCleanup(shutil.rmtree, root, ignore_errors=True)
    (root / "tmp").mkdir()
    case.addCleanup(setattr, tempfile, "tempdir", tempfile.tempdir)
    tempfile.tempdir = str(root / "tmp")
    return root


def hermetic_git(case: unittest.TestCase) -> None:
    """``git commit`` needs an identity; supply one without touching the user's config."""
    patcher = mock.patch.dict(os.environ, GIT_IDENTITY)
    patcher.start()
    case.addCleanup(patcher.stop)


def read(task_id: str, side: str, name: str) -> str:
    return (TASKS / task_id / side / name).read_text(encoding="utf-8")


def swapped(text: str, old: str, new: str) -> str:
    assert old in text, f"fixture text no longer contains {old!r}"
    return text.replace(old, new)


def candidate_patch(task_id: str, edits: dict[str, str], root: pathlib.Path, name: str) -> str:
    """A unified diff (produced by git) of ``edits`` on top of the task's buggy snapshot."""
    work = root / name
    ca.api.init_git_repo(TASKS / task_id / "buggy", work)
    for rel, text in edits.items():
        (work / rel).write_text(text, encoding="utf-8")
    return subprocess.run(["git", "diff"], cwd=work, capture_output=True, text=True, check=True).stdout


def archived_text(diff: str) -> str:
    return "# mlx-swarm-base-tree: " + "0" * 40 + "\n" + diff


def archived_sha(diff: str) -> str:
    return hashlib.sha256(archived_text(diff).encode("utf-8")).hexdigest()


def observe(task_id: str, diff: str, calls: list[str], root: pathlib.Path) -> list[dict]:
    """The classified base / candidate / reference table for ``calls`` on the real toolchains."""
    spec = ca.build_langspec(META[task_id])
    env = ca.probe_env(ca.api.enriched_env(), root)
    sides = ca.build_sides(TASKS / task_id, diff, root / "sides", env)
    seen = {side: (ca.execute_probes(getattr(sides, side), spec, calls, env) if getattr(sides, side) else None)
            for side in ("base", "candidate", "reference")}
    table = []
    for index, call in enumerate(calls):
        entry = {"index": index, "call": call, "base": dataclasses.asdict(seen["base"][index]),
                 "candidate": dataclasses.asdict(seen["candidate"][index]),
                 "reference": dataclasses.asdict(seen["reference"][index]) if seen["reference"] else None}
        table.append(ca._decorate(entry))
    return table


def categories(table: list[dict]) -> list[tuple[str, str]]:
    return [(entry["category"], entry["reason"]) for entry in table]


def completion(content, finish_reason="stop", reasoning=None, completion_tokens=None) -> dict:
    """A chat-completion body shaped like mlx_lm.server's."""
    message = {"role": "assistant", "content": content}
    if reasoning is not None:
        message["reasoning"] = reasoning
    tokens = len(content) if isinstance(content, str) else 0
    return {"id": "chatcmpl-mock", "object": "chat.completion", "model": "default_model",
            "choices": [{"index": 0, "message": message, "finish_reason": finish_reason}],
            "usage": {"prompt_tokens": 120, "completion_tokens": tokens if completion_tokens is None else completion_tokens,
                      "prompt_tokens_details": {"cached_tokens": 64}}}


def json_reply(approved: bool, findings=()) -> str:
    return json.dumps({"approved": approved, "risk_level": "low" if approved else "high", "findings": list(findings)})


def contract_of(payload: dict) -> str:
    """Which harness call a request is, from the shape the harness gives it."""
    system = payload["messages"][0]["content"]
    if payload["max_tokens"] == ca.CONFIRM_MAX_TOKENS:
        return "confirm"
    if system.startswith("You are a boundary-input generator"):
        return "E3"
    if system.startswith("You are a strict adversarial code auditor who reports counterexamples"):
        return "C"
    return "B" if payload["chat_template_kwargs"]["enable_thinking"] else "A"


def scripted(responder):
    """Replace the single network touchpoint; ``responder(payload, n)`` returns a chat-completion body."""
    requests: list[dict] = []

    def post(url, payload, timeout_s):
        requests.append(payload)
        return responder(payload, len(requests))

    return requests, post


def snapshot(directory: pathlib.Path) -> dict[str, str]:
    return {str(path.relative_to(directory)): hashlib.sha256(path.read_bytes()).hexdigest()
            for path in sorted(pathlib.Path(directory).rglob("*")) if path.is_file()}


def rows_of(out_dir: pathlib.Path, kind: str) -> list[dict]:
    rows = [json.loads(line) for line in (out_dir / ca.RESULTS_NAME).read_text(encoding="utf-8").splitlines()]
    return [row for row in rows if row["kind"] == kind]


def verdict_row(status: str, hidden_pass: bool | None, reason: str | None = None, audit_s: float = 2.0,
                visible_pass: bool = True) -> dict:
    return {"status": status, "unavailable_reason": reason, "hidden_pass": hidden_pass,
            "visible_pass": visible_pass, "audit_s": audit_s,
            "call": {"completion_tokens": 10, "reasoning_chars": 0}}


def e3_row(key: str, hidden_pass: bool, probes: list[tuple[str, str, bool, str | None, bool | None]]) -> dict:
    """probes: (category, reason, difference, advisory answer, advisory agrees)."""
    table = []
    for index, (category, reason, difference, answer, agrees) in enumerate(probes):
        table.append({"index": index, "call": f"f({index})", "category": category, "reason": reason,
                      "difference": difference, "detail_differs": False, "category_side": "",
                      "base": {"kind": "value"}, "candidate": {"kind": "value"}, "reference": None,
                      "advisory": {"answer": answer} if answer else None, "advisory_agrees": agrees})
    return {"kind": "e3", "key": key, "hidden_pass": hidden_pass, "status": "ok", "unavailable_reason": None,
            "probes": table, "flagged": any(p["category"] == "block" for p in table),
            "counts": {c: sum(1 for p in table if p["category"] == c) for c in ca.CATEGORIES},
            "call": {"completion_tokens": 40}}


class SyntheticExperiment:
    """A minimal results dir with the shape run_pilot writes: experiment.json, pilot_runs.jsonl, logs/<arm>/."""

    def __init__(self, root: pathlib.Path) -> None:
        self.dir = root / "experiment"
        (self.dir / "logs").mkdir(parents=True)
        (self.dir / "experiment.json").write_text(json.dumps({"experiment": "synthetic"}), encoding="utf-8")
        self.rows: list[dict] = []

    def archive(self, task_id: str, diff: str, arm: str = "single", verdict: str | None = None,
                summary: str = "PASS (warnings=0)") -> str:
        text = archived_text(diff)
        log = self.dir / "logs" / arm
        log.mkdir(parents=True, exist_ok=True)
        patch = log / f"{task_id}.patch"
        # run_pilot archives exactly one patch per (arm, task); a second, different diff would overwrite it
        assert not patch.exists() or patch.read_text(encoding="utf-8") == text, f"fixture overwrites {patch}"
        patch.write_text(text, encoding="utf-8")
        sha = archived_sha(diff)
        (log / f"{task_id}.json").write_text(json.dumps({"events": [
            {"event": "verification", "phase": "baseline", "exit": 1, "summary": "FAIL"},
            {"event": "verification", "phase": "candidate", "exit": 0, "patch_sha256": sha, "summary": summary},
        ]}), encoding="utf-8")
        self.rows.append({"task_id": task_id, "arm": arm, "patch_sha256": sha, "winner_audit": verdict})
        return sha

    def no_patch(self, task_id: str, arm: str = "single") -> None:
        self.rows.append({"task_id": task_id, "arm": arm, "patch_sha256": None, "winner_audit": None})

    def finish(self) -> pathlib.Path:
        (self.dir / "pilot_runs.jsonl").write_text("".join(json.dumps(row) + "\n" for row in self.rows),
                                                   encoding="utf-8")
        return self.dir


def py_variants() -> dict[str, dict[str, str]]:
    """Three py_06 candidates: the reference fix, a fix that drops the comment guard, and a partial fix."""
    return {
        "correct": {"parse_kv.py": read("py_06", "reference", "parse_kv.py")},
        "regression": {"parse_kv.py": "\n".join([
            "def parse_env_line(line: str):",
            "    # TEST-VARIANT: regression",
            "    s = line.strip()",
            "    k, v = s.split('=', 1)",
            "    v = v.strip()",
            "    if len(v) >= 2 and v[0] == v[-1] and v[0] in ('\"', \"'\"):",
            "        v = v[1:-1]",
            "    return (k.strip(), v)",
        ]) + "\n"},
        "split-only": {"parse_kv.py": "\n".join([
            "def parse_env_line(line: str):",
            "    # TEST-VARIANT: split-only",
            "    s = line.strip()",
            "    if not s or s.startswith('#'):",
            "        return None",
            "    k, v = s.split('=', 1)",
            "    return (k.strip(), v.strip())",
        ]) + "\n"},
    }


PY_TRUTH = {"correct": True, "regression": False, "split-only": False}  # hidden oracle on each variant
# visible oracle (test_visible.py asserts quote stripping, which split-only lacks)
PY_VISIBLE = {"correct": True, "regression": True, "split-only": False}
PY_E3 = {"correct": [("accept", "task_required_change"), ("record", "no_behavior_change")],
         "regression": [("accept", "task_required_change"), ("block", "contract_regression")],
         "split-only": [("accept", "task_required_change"), ("record", "no_behavior_change")]}
PY_CONFIRMATIONS = {"correct": 1, "regression": 2, "split-only": 1}  # probes whose base and candidate differ


def py_experiment(root: pathlib.Path) -> dict:
    """A synthetic experiment holding the three py_06 variants as archived, legacy-audited patches."""
    experiment = SyntheticExperiment(root)
    diffs = {variant: candidate_patch("py_06", edits, root / f"patch-{variant}", f"p-{variant}")
             for variant, edits in py_variants().items()}
    for variant, diff in diffs.items():
        experiment.archive("py_06", diff, arm=variant, verdict="vetoed" if variant == "regression" else "approved")
    shas = {variant: archived_sha(diff) for variant, diff in diffs.items()}
    return {"dir": experiment.finish(), "shas": shas, "keys": {v: f"py_06.{sha[:12]}" for v, sha in shas.items()}}


class MockMLXServer:
    """Loopback stand-in for mlx_lm.server: /v1/models and /v1/chat/completions on an ephemeral port."""

    def __init__(self) -> None:
        owner = self
        self.requests: list[dict] = []
        self.responder = lambda payload: completion("ok")

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args) -> None:
                pass

            def _reply(self, status: int, body: bytes) -> None:
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self) -> None:
                owner.requests.append({"method": "GET", "path": self.path})
                self._reply(200, json.dumps({"object": "list", "data": [{"id": "default_model"}]}).encode())

            def do_POST(self) -> None:
                raw = self.rfile.read(int(self.headers.get("Content-Length", "0")))
                payload = json.loads(raw or b"{}")
                owner.requests.append({"method": "POST", "path": self.path, "payload": payload,
                                       "content_type": self.headers.get("Content-Type")})
                answer = owner.responder(payload)
                if isinstance(answer, int):  # an HTTP status to fail with
                    self._reply(answer, b'{"error": "mock failure"}')
                elif isinstance(answer, bytes):  # a raw body
                    self._reply(200, answer)
                else:
                    self._reply(200, json.dumps(answer).encode())

        self.httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.httpd.daemon_threads = True
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    @property
    def endpoint(self) -> str:
        return f"http://127.0.0.1:{self.httpd.server_address[1]}/v1/chat/completions"

    def posts(self) -> list[dict]:
        return [request["payload"] for request in self.requests if request["method"] == "POST"]

    def close(self) -> None:
        self.httpd.shutdown()
        self.httpd.server_close()


# --------------------------------------------------------------------------- dataset


class DatasetTests(unittest.TestCase):
    """Dedup of archived patches into distinct (task_id, diff_sha256) pairs."""

    DIFF_A = "diff --git a/lib.rs b/lib.rs\n--- a/lib.rs\n+++ b/lib.rs\n@@ -1 +1 @@\n-a\n+b\n"
    DIFF_B = DIFF_A.replace("+b", "+c")

    def setUp(self):
        self.experiment = SyntheticExperiment(scratch(self))

    def test_dedup_is_by_task_and_sha_not_by_row(self):
        self.experiment.archive("rs_05", self.DIFF_A, arm="single", verdict="vetoed")
        self.experiment.archive("rs_05", self.DIFF_A, arm="adaptive", verdict=None)  # same patch, second row
        self.experiment.archive("rs_05", self.DIFF_B, arm="repair", verdict=None)  # never audited
        self.experiment.archive("rs_07", self.DIFF_A, arm="single", verdict="unavailable")  # same diff, other task
        self.experiment.no_patch("rs_04")
        self.experiment.no_patch("rs_04", arm="adaptive")
        pairs, stats = ca.extract_pairs(self.experiment.finish())
        self.assertEqual(stats, {"run_rows_with_patch": 4, "archived_patches": 4, "distinct_pairs_with_patch": 3,
                                 "no_patch_rows": 2, "distinct_keys_including_no_patch": 4, "distinct_audited": 2})
        self.assertEqual([p.key for p in pairs], sorted([f"rs_05.{archived_sha(self.DIFF_B)[:12]}",
                                                          f"rs_05.{archived_sha(self.DIFF_A)[:12]}",
                                                          f"rs_07.{archived_sha(self.DIFF_A)[:12]}"]))
        audited = next(p for p in pairs if p.audited and p.task_id == "rs_05")
        self.assertEqual(audited.arms, (("single", "vetoed"), ("adaptive", None)))
        self.assertEqual(audited.patch_path, self.experiment.dir / "logs/single/rs_05.patch")  # first arm that archived it
        self.assertEqual({p.diff_sha256 for p in pairs}, {archived_sha(self.DIFF_A), archived_sha(self.DIFF_B)})

    def test_selection_reproduces_the_audited_population_or_takes_all(self):
        self.experiment.archive("rs_05", self.DIFF_A, verdict="vetoed")
        self.experiment.archive("rs_05", self.DIFF_B, arm="adaptive", verdict="approved")
        self.experiment.archive("rs_07", self.DIFF_B, verdict=None)
        pairs, _ = ca.extract_pairs(self.experiment.finish())
        audited, info = ca.select_pairs(pairs, "audited", [])
        self.assertEqual((info["selected"], info["never_audited_included"], info["keys"]),
                         (2, 0, sorted([f"rs_05.{archived_sha(self.DIFF_A)[:12]}", f"rs_05.{archived_sha(self.DIFF_B)[:12]}"])))
        everything, info = ca.select_pairs(pairs, "all", [])
        self.assertEqual((info["selected"], info["never_audited_included"]), (3, 1))
        self.assertEqual(ca.select_pairs(pairs, "all", ["rs_07"])[0], [p for p in pairs if p.task_id == "rs_07"])
        for selection, tasks in (("some", []), ("all", ["py_06"])):
            with self.subTest(selection=selection, tasks=tasks), self.assertRaises(ValueError):
                ca.select_pairs(pairs, selection, tasks)

    def test_tampered_or_missing_input_is_refused(self):
        self.experiment.archive("rs_05", self.DIFF_A)
        exp_dir = self.experiment.finish()
        patch = exp_dir / "logs/single/rs_05.patch"
        patch.write_text(patch.read_text() + "+sneaky\n")
        with self.assertRaisesRegex(ValueError, "does not match its recorded sha256"):
            ca.extract_pairs(exp_dir)
        patch.unlink()
        with self.assertRaisesRegex(FileNotFoundError, "missing from the archive"):
            ca.extract_pairs(exp_dir)
        (exp_dir / "pilot_runs.jsonl").write_text('{"task_id": "rs_05", "patch_sha256": "00"}\n', encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "unusable row"):
            ca.extract_pairs(exp_dir)
        (exp_dir / "experiment.json").unlink()
        with self.assertRaises(FileNotFoundError):
            ca.extract_pairs(exp_dir)

    @unittest.skipUnless(REAL_EXPERIMENT.is_dir(), f"source experiment absent: {REAL_EXPERIMENT}")
    def test_source_experiment_dedups_to_14_audited_of_17_distinct_patches(self):
        pairs, stats = ca.extract_pairs(REAL_EXPERIMENT)
        self.assertEqual((stats["archived_patches"], stats["distinct_pairs_with_patch"], stats["no_patch_rows"],
                          stats["distinct_keys_including_no_patch"], stats["distinct_audited"]), (32, 17, 3, 18, 14))
        audited, audited_info = ca.select_pairs(pairs, "audited", [])
        self.assertEqual((audited_info["selected"], audited_info["never_audited_included"]), (14, 0))
        self.assertIn("rs_07.5d5b1013ae8c", audited_info["keys"])  # the audit.rs-only patch
        everything, all_info = ca.select_pairs(pairs, "all", [])
        self.assertEqual((all_info["selected"], all_info["never_audited_included"]), (17, 3))
        self.assertEqual(sorted(set(all_info["keys"]) - set(audited_info["keys"])),  # the pairs no auditor ever saw
                         ["py_06.cb64a50b7aa9", "rs_07.3b688dd58eb9", "rs_07.ace08a8ea426"])


# --------------------------------------------------------------------------- refusals


class RefusalTests(unittest.TestCase):
    def test_out_dir_inside_experiment_or_suite_is_refused(self):
        exp, suite = pathlib.Path("/x/experiment/results"), pathlib.Path("/x/suite")
        for out in (exp, exp / "out", exp / "results" / "calibration", suite, suite / "tasks" / "py_06"):
            with self.subTest(out=out), self.assertRaisesRegex(ValueError, "must be separate from"):
                ca._refuse_unsafe_out_dir(out, exp, suite)
        ca._refuse_unsafe_out_dir(pathlib.Path("/x/out"), exp, suite)  # a sibling is fine
        ca._refuse_unsafe_out_dir(pathlib.Path("/x/experiment"), exp, suite)  # so is a parent: it is not inside

    def test_endpoint_is_loopback_http_only(self):
        for endpoint in ("http://127.0.0.1:8080/v1/chat/completions", "http://localhost:8080/v1/chat/completions",
                         "http://[::1]:8080/v1/chat/completions"):
            ca.check_endpoint(endpoint, False)
        for endpoint in ("https://127.0.0.1:8080/v1/chat/completions", "http://example.com/v1/chat/completions",
                         "http://192.168.1.2:8080/v1/chat/completions", "ftp://127.0.0.1/x",
                         "http:///v1/chat/completions"):
            with self.subTest(endpoint=endpoint), self.assertRaises(ValueError):
                ca.check_endpoint(endpoint, False)
        ca.check_endpoint("http://example.com/v1/chat/completions", True)  # only when explicitly allowed
        self.assertEqual(ca.server_base("http://127.0.0.1:8080/v1/chat/completions"), "http://127.0.0.1:8080")


# --------------------------------------------------------------------------- strict parsers


class JsonContractTests(unittest.TestCase):
    """Contract A/B parsing: a port of mlx-swarm's strict R2 path."""

    def test_single_object_accepts_plain_and_once_fenced_only(self):
        self.assertEqual(ca.parse_single_object('  {"approved": true}  '), {"approved": True})
        self.assertEqual(ca.parse_single_object('```json\n{"approved": false}\n```'), {"approved": False})
        self.assertEqual(ca.parse_single_object('```\n{"approved": false}\n```'), {"approved": False})
        self.assertEqual(ca.parse_single_object('{"findings": ["a", 1, null]}'), {"findings": ["a", 1, None]})

    def test_single_object_rejects_every_other_shape(self):
        cases = {"nested trap": 'Here is my audit: {"approved": true} hope it helps',
                 "trailing tokens": '{"approved": true} thanks',
                 "array": '[{"approved": true}]', "scalar": 'true', "empty": '',
                 "unterminated fence": '```json\n{"approved": true}',
                 "fence header with brace": '```{"a": 1}\n{"approved": true}\n```',
                 "non-finite": '{"approved": true, "score": NaN}'}
        for name, text in cases.items():
            with self.subTest(name=name), self.assertRaises(ca.JsonError) as caught:
                ca.parse_single_object(text)
            self.assertIsInstance(caught.exception.offset, int)

    def test_truncated_is_unavailable_even_with_complete_json(self):
        verdict = ca.parse_audit_completion('{"approved": false, "risk_level": "high", "findings": ["x"]}', "length", 512)
        self.assertEqual((verdict["status"], verdict["unavailable_reason"]), ("unavailable", "truncated"))

    def test_verdict_matrix(self):
        cases = [  # (reply, expected status, or the unavailable reason)
            (json_reply(True), "approved"),
            ('```json\n{"approved": false}\n```', "vetoed"),
            ('{"approved": true, "findings": "not a list"}', "approved"),
            ('{"approved": false, "risk_level": 7, "findings": ["a", 1]}', "vetoed"),
            ("{}", "parse_error"),
            ('{"approved": "true"}', "parse_error"),  # a string is not a boolean
            ('{"approved": 1}', "parse_error"),
            ("Some prose {\"approved\": true}", "parse_error"),
            ('{"approved": true', "parse_error"),
            ("", "other"),
            ("   \n\t", "other"),
        ]
        for reply, expected in cases:
            with self.subTest(reply=reply):
                verdict = ca.parse_audit_completion(reply, "stop", 10)
                if expected in ca.VERDICTS:
                    self.assertEqual((verdict["status"], verdict["unavailable_reason"], verdict["error"]),
                                     (expected, None, None))
                else:
                    self.assertEqual((verdict["status"], verdict["unavailable_reason"]), ("unavailable", expected))
                    self.assertEqual((verdict["risk_level"], verdict["findings"]), (None, []))
        lenient = ca.parse_audit_completion('{"approved": true, "findings": "not a list"}', "stop", 10)
        self.assertEqual((lenient["risk_level"], lenient["findings"]), ("medium", []))  # as mlx-swarm's defaults
        typed = ca.parse_audit_completion('{"approved": false, "risk_level": 7, "findings": ["a", 1]}', "stop", 10)
        self.assertEqual((typed["risk_level"], typed["findings"]), ("medium", ["a"]))

    def test_backtick_quote_sanitizer_rescues_only_that_defect(self):
        broken = '{"findings": ["`part == "."` misses values"], "approved": false, "risk_level": "high"}'
        with self.assertRaises(ca.JsonError):
            ca.parse_single_object(broken)
        self.assertEqual(ca.parse_audit_completion(broken, "stop", 10)["status"], "vetoed")
        intact = r'{"approved": true, "findings": ["a \" `q` b", "```", "x"]}'
        self.assertEqual(ca.escape_backtick_quotes_in_json(intact), intact)
        fenced = '```\n{"approved": true}\n```'
        self.assertEqual(ca.escape_backtick_quotes_in_json(fenced), fenced)

    def test_unavailable_reason_classification(self):
        cases = {"Adversarial auditor output truncated (finish_reason=length, completion_tokens=512)": "truncated",
                 "model exhausted max_tokens=512 on reasoning (completion_tokens=512, reasoning_chars=900; "
                 "finish_reason=length)": "truncated",
                 "Adversarial auditor did not return valid JSON: Expecting value": "parse_error",
                 "Adversarial auditor JSON missing required boolean `approved` key": "parse_error",
                 "MLX response returned empty content (finish_reason=stop, completion_tokens=37)": "other",
                 "URLError: connection refused": "other"}
        for error, reason in cases.items():
            with self.subTest(error=error):
                self.assertEqual(ca.classify_audit_unavailable(error), reason)

    def test_split_thinking_matches_the_rust_contract(self):
        self.assertEqual(ca.split_thinking('<|channel>thought\nLet\'s analyze.\n<channel|>{"ok": true}'),
                         ("Let's analyze.", '{"ok": true}'))
        self.assertEqual(ca.split_thinking("<think>\nStep 1\n</think>\n<<<FILE: src/lib.rs"),
                         ("Step 1", "<<<FILE: src/lib.rs"))
        self.assertEqual(ca.split_thinking("<think>ran out of tokens"), ("ran out of tokens", ""))
        self.assertEqual(ca.split_thinking("plain text"), ("", "plain text"))
        self.assertEqual(ca.split_thinking("<thought>a</thought>x<sought>y</sought>"), ("a", "x<sought>y</sought>"))
        self.assertEqual(ca.split_thinking("<|thought|>one<|/thought|>mid<think>two</think>"), ("one\n---\ntwo", "mid"))
        comp = ca.Completion('  {"approved": true}  ', "", "stop", 1, 0, 1, 0.0, False)
        self.assertEqual(ca.parse_confirm(comp), "unparsed")
        self.assertEqual(ca.parse_confirm(dataclasses.replace(comp, content="Y\n")), "yes")
        self.assertEqual(ca.parse_confirm(dataclasses.replace(comp, content=" no")), "no")


class ProbeGrammarTests(unittest.TestCase):
    def test_probe_list_grammar(self):
        self.assertEqual(ca.parse_probe_reply("NONE").probes, [])
        self.assertEqual(ca.parse_probe_reply("  none \n").probes, [])
        probes = ca.parse_probe_reply('probe(f(1))\nprobe(g("a)b")) => Ok("x")\nprobe(f(1))\nprobe(h(\'(\')) => Err')
        self.assertEqual([(p.call, p.expected) for p in probes.probes],
                         [("f(1)", None), ('g("a)b")', 'Ok("x")'), ("h('(')", "Err")])
        self.assertEqual(probes.duplicates, 1)
        lifetime = ca.parse_probe_reply("probe(k(&'a str));")
        self.assertEqual([(p.call, p.expected) for p in lifetime.probes], [("k(&'a str)", None)])
        # a single-quoted Python/C++ string that starts with a letter is a string, not a Rust lifetime
        for lang in (None, "python"):
            with self.subTest(lang=lang):
                quoted = ca.parse_probe_reply("probe(parse_env_line('A=b=c'))\nprobe(f('x)y')) => ('x', 'y')", lang=lang)
                self.assertEqual([(p.call, p.expected) for p in quoted.probes],
                                 [("parse_env_line('A=b=c')", None), ("f('x)y')", "('x', 'y')")])
        self.assertEqual(ca.parse_probe_reply("probe(f::<'static>(x))", lang="rust").probes[0].call, "f::<'static>(x)")
        fenced = ca.parse_probe_reply("```\nprobe(x())\nprobe(char::from_u32(0x1F600).unwrap()) => '🦀'\n```")
        self.assertEqual([(p.call, p.expected) for p in fenced.probes],
                         [("x()", None), ("char::from_u32(0x1F600).unwrap()", "'🦀'")])
        self.assertEqual(ca._split_probe_line('probe(trim_ascii("\\thi\\t")) => "hi"'),
                         ca.Probe('trim_ascii("\\thi\\t")', '"hi"'))

    def test_probe_list_rejects_anything_else(self):
        for text in ("", "   ", "1. probe(f(1))", "- probe(f(1))", "probe(f(1))\nI cannot find any.",
                     "probe(f(1)) =>", "probe(f(1)\nprobe(f(2))", "probe()", "probe(f(1)) probe(f(2))",
                     "NONE\nprobe(f(1))", "```probes\nprobe(x())", "probe(" + "x" * 600 + ")"):
            with self.subTest(text=text[:40]), self.assertRaises(ca.ProbeParseError):
                ca.parse_probe_reply(text)
        with self.assertRaises(ca.ProbeParseError) as caught:
            ca.parse_probe_reply("Here you go:\nprobe(f(1))\n- probe(f(2))")
        self.assertEqual(caught.exception.rejected_lines, ["Here you go:", "- probe(f(2))"])
        with self.assertRaisesRegex(ca.ProbeParseError, "more than 1 probes"):
            ca.parse_probe_reply("probe(f(1))\nprobe(f(2))", max_probes=1)


# --------------------------------------------------------------------------- observations


class ObservationTests(unittest.TestCase):
    def test_equivalence_compares_values_exactly_and_failures_by_type(self):
        def value(v):
            return ca.Observation("ok", result=v, kind="value", key=v)

        def raises(kind, msg="m"):
            return ca.Observation("raises", result=f"RAISES {kind}: {msg}", kind="raises", key=kind)

        def err(payload):
            return ca.Observation("ok", result=f'Err("{payload}")', kind="err", key="")

        self.assertTrue(value("('A', '1')").equivalent_to(value("('A', '1')")))
        self.assertFalse(value("Ok(1)").equivalent_to(value("Ok(2)")))
        self.assertFalse(value("").equivalent_to(value("\t")))  # whitespace is part of the observation
        self.assertTrue(raises("ValueError", "a").equivalent_to(raises("ValueError", "b")))  # message text is not identity
        self.assertFalse(raises("ValueError").equivalent_to(raises("KeyError")))
        self.assertTrue(err("traversal").equivalent_to(err("parent")))  # a Rust Err(_) carries no payload here
        self.assertTrue(ca.Observation("panicked", kind="panic").equivalent_to(
            ca.Observation("panicked", result="PANIC: other place", kind="panic")))
        for unobserved in (ca.Observation("compile_error", detail="x"), ca.Observation("unsupported"),
                           ca.Observation("crashed"), ca.Observation("timeout"), ca.Observation("import_error")):
            self.assertFalse(unobserved.observed)
            self.assertFalse(unobserved.equivalent_to(unobserved))
            self.assertFalse(value("1").equivalent_to(unobserved))
        self.assertFalse(value("1").equivalent_to(None))

    def test_raw_output_line_parsing_keeps_whitespace(self):
        proc = subprocess.CompletedProcess([], 0, "noise\n__PROBE__ ok \t\t\n", "")
        self.assertEqual((ca._observe(proc, "cpp").status, ca._observe(proc, "cpp").key), ("ok", "\t\t"))
        blank = ca._observe(subprocess.CompletedProcess([], 0, "__PROBE__ ok \n", ""), "cpp")
        self.assertEqual((blank.status, blank.key), ("ok", ""))
        self.assertFalse(blank.equivalent_to(ca._observe(proc, "cpp")))
        out_of_range = ca._observe(subprocess.CompletedProcess([], 0, "__PROBE__ throws std::out_of_range: at\n", ""), "cpp")
        self.assertEqual((out_of_range.status, out_of_range.kind, out_of_range.key), ("throws", "throws", "std::out_of_range"))
        panic = ca._observe(subprocess.CompletedProcess([], 101, "", "thread 'main' panicked at lib.rs:5:7:\nbyte index 2 is not a char boundary\n"), "rust")
        self.assertEqual((panic.status, panic.kind, panic.result), ("panicked", "panic", "PANIC: byte index 2 is not a char boundary"))
        err = ca._observe(subprocess.CompletedProcess([], 0, '__PROBE__ ok Err("traversal")\n', ""), "rust")
        self.assertEqual((err.kind, err.key, err.result), ("err", "", 'Err("traversal")'))
        self.assertEqual(ca._observe(subprocess.CompletedProcess([], 124, "", "oracle timeout"), "rust").status, "timeout")
        self.assertEqual(ca._observe(subprocess.CompletedProcess([], 139, "", ""), "cpp").status, "crashed")
        unsupported = ca._observe(subprocess.CompletedProcess([], 0, "__PROBE__ unsupported name not defined: f\n", ""), "python")
        self.assertEqual((unsupported.status, unsupported.observed), ("unsupported", False))

    def test_classify_probe_is_the_four_category_table(self):
        one = ca.Observation("ok", result="1", kind="value", key="1")
        two = ca.Observation("ok", result="2", kind="value", key="2")
        three = ca.Observation("ok", result="3", kind="value", key="3")
        unobserved = ca.Observation("compile_error", detail="E0599")
        cases = [  # (name, base, candidate, reference, category, reason, side)
            ("no change, contract agrees", one, one, one, "record", "no_behavior_change", ""),
            ("no change, but the task requires a change", one, one, two, "block", "required_behavior_missing", ""),
            ("candidate is what the task requires", one, two, two, "accept", "task_required_change", ""),
            ("candidate breaks what the task preserves", one, two, one, "block", "contract_regression", ""),
            ("all three differ", one, two, three, "block", "required_behavior_violated", ""),
            ("difference without a reference", one, two, None, "escalate", "unexplained_difference", "reference"),
            ("difference, reference not observed", one, two, unobserved, "escalate", "unexplained_difference", "reference"),
            ("base unsupported", unobserved, two, two, "record", "unsupported_probe", "base"),
            ("candidate unsupported", one, ca.Observation("timeout"), two, "record", "unsupported_probe", "candidate"),
            ("no change, reference unobserved", one, one, unobserved, "record", "no_behavior_change", ""),
        ]
        for name, base, candidate, reference, category, reason, side in cases:
            with self.subTest(name=name):
                verdict = ca.classify_probe(base, candidate, reference)
                self.assertEqual((verdict["category"], verdict["reason"], verdict["side"]), (category, reason, side))
        self.assertEqual(ca.classify_probe(one, two, None)["status"], "missing")
        self.assertEqual(ca.classify_probe(one, two, unobserved)["status"], "compile_error")
        self.assertEqual(ca.classify_probe(unobserved, two, two)["status"], "compile_error")
        entry = ca._decorate({"index": 0, "call": "f(1)", "base": dataclasses.asdict(one),
                              "candidate": dataclasses.asdict(two), "reference": dataclasses.asdict(two)})
        self.assertEqual((entry["category"], entry["detail_differs"]), ("accept", False))
        entry = ca._decorate({"index": 0, "call": "f(1)", "base": dataclasses.asdict(ca.Observation("ok", result='Err("a")', kind="err")),
                              "candidate": dataclasses.asdict(ca.Observation("ok", result='Err("b")', kind="err")), "reference": None})
        self.assertEqual((entry["category"], entry["detail_differs"]), ("record", True))  # equal by kind, text differs

    def test_r5_claim_checking_never_trusts_the_claim(self):
        none = ca.Observation("ok", result="None", kind="value", key="None")
        self.assertTrue(ca.claim_matches("None", none))
        self.assertTrue(ca.claim_matches("`None`", none))
        self.assertTrue(ca.claim_matches(" None ", none))
        self.assertFalse(ca.claim_matches("none", none))  # values compare exactly
        self.assertFalse(ca.claim_matches("", none))
        self.assertFalse(ca.claim_matches("None", ca.Observation("unsupported")))
        self.assertFalse(ca.claim_matches("None", None))
        raises = ca.Observation("raises", result="RAISES ValueError: not enough values", kind="raises", key="ValueError")
        self.assertTrue(ca.claim_matches("ValueError", raises))
        self.assertTrue(ca.claim_matches("raises ValueError", raises))
        self.assertFalse(ca.claim_matches("KeyError", raises))
        self.assertTrue(ca.claim_matches("Err", ca.Observation("ok", result='Err("traversal")', kind="err")))
        self.assertFalse(ca.claim_matches("Ok(..)", ca.Observation("ok", result='Err("traversal")', kind="err")))
        self.assertTrue(ca.claim_matches("panics", ca.Observation("panicked", kind="panic")))

    def test_r5_class_table(self):
        one = ca.Observation("ok", result="1", kind="value", key="1")
        two = ca.Observation("ok", result="2", kind="value", key="2")
        self.assertEqual(ca.probe_class(one, two, True, False), "regression")
        self.assertEqual(ca.probe_class(one, two, False, True), "candidate_only_matches")
        self.assertEqual(ca.probe_class(one, two, True, True), "refuted")
        self.assertEqual(ca.probe_class(one, two, False, False), "pre_existing_or_wrong_expectation")
        self.assertEqual(ca.probe_class(ca.Observation("compile_error"), two, False, False), "probe_unavailable")


class LangSpecTests(unittest.TestCase):
    def test_build_langspec(self):
        spec = ca.build_langspec(META["cpp_06"])
        self.assertEqual((spec.lang, spec.sources, spec.std, spec.headers),
                         ("cpp", ("trim.hpp",), "-std=c++20", ("trim.hpp",)))
        self.assertEqual(ca.build_langspec(dict(META["cpp_06"], visible_oracle="g++ -std=gnu++17 t.cpp -o t")).std,
                         "-std=gnu++17")
        self.assertEqual(ca.build_langspec(dict(META["cpp_06"], visible_oracle="g++ t.cpp -o t")).std, "-std=c++20")
        rs = ca.build_langspec(dict(META["rs_07"], visible_oracle="rustc --edition 2021 --test lib.rs -o t"))
        self.assertEqual((rs.root_module, rs.edition, rs.sources), ("lib", "2021", ("audit.rs", "lib.rs")))
        self.assertEqual(ca.build_langspec(META["rs_07"]).edition, "2015")  # rustc's default, as the oracle builds it
        py = ca.build_langspec(META["py_06"])
        self.assertEqual((py.modules, py.root_module, py.label), (("parse_kv",), None, "Python"))
        with self.assertRaises(ValueError):
            ca.build_langspec(dict(META["py_06"], language="go"))

    def test_generated_programs(self):
        rs = ca.build_langspec(META["rs_07"])
        program = ca._program_text(rs, TASKS / "rs_07/buggy", ["decide_apply(None)"])
        self.assertIn("mod lib;", program)
        self.assertIn("#[allow(unused_imports)] use lib::*;", program)
        self.assertIn("#[allow(unused_imports)] use lib::audit::*;", program)
        self.assertIn('fn __probe_0() { println!("__PROBE__ ok {:?}", (decide_apply(None))); }', program)
        self.assertIn("        0 => __probe_0(),", program)
        cpp = ca._cpp_program(ca.build_langspec(META["cpp_06"]), ['trim_ascii("a").at(5)'])
        self.assertIn('#include "trim.hpp"', cpp)
        self.assertIn('__result = "ok " + probe_show::show((trim_ascii("a").at(5)));', cpp)
        self.assertIn('std::cout << "__PROBE__ " << __result << "\\n";', cpp)
        self.assertEqual(ca._compile_cmd(rs, "p.rs", "bin"), "rustc p.rs -o bin")
        self.assertEqual(ca._compile_cmd(dataclasses.replace(rs, edition="2021"), "p.rs", "bin"),
                         "rustc --edition 2021 p.rs -o bin")
        self.assertEqual(ca._compile_cmd(ca.build_langspec(META["cpp_06"]), "p.cpp", "bin"), "g++ -std=c++20 p.cpp -o bin")
        runner = ca._python_runner(ca.build_langspec(META["py_06"]), ["parse_env_line('A=1')"])
        self.assertIn("MODULES = ['parse_kv']", runner)
        self.assertIn(repr(list(ca.PY_SAFE_BUILTINS)), runner)
        for name in ("eval", "exec", "open", "__import__", "compile", "globals"):
            self.assertNotIn(repr(name), runner)
        self.assertEqual(ca.probe_env({"PATH": "/bin", "HOME": "/h", "SECRET_TOKEN": "x", "LANG": "C"}, pathlib.Path("/t")),
                         {"PATH": "/bin", "HOME": "/h", "LANG": "C", "TMPDIR": "/t", "PYTHONHASHSEED": "0",
                          "RUST_BACKTRACE": "0", "PYTHONDONTWRITEBYTECODE": "1", "HF_HUB_OFFLINE": "1"})


# --------------------------------------------------------------------------- prompts


class PromptTests(unittest.TestCase):
    def test_auditor_prompt_is_extracted_from_the_live_source(self):
        extracted = ca.extract_auditor_prompt(MLX_RS)
        self.assertEqual(extracted["user_template_fragments_missing"], [])
        self.assertIsInstance(extracted["source_line"], int)
        self.assertGreater(extracted["source_line"], 0)
        self.assertEqual(extracted["source"], f"{MLX_RS}:{extracted['source_line']}")
        self.assertTrue(MLX_RS.read_text().splitlines()[extracted["source_line"] - 1].strip()
                        .startswith('let sys = "You are a strict adversarial code auditor.'))
        self.assertTrue(extracted["system"].startswith("You are a strict adversarial code auditor."))
        self.assertIn('- "approved": boolean (true only if safe to merge)', extracted["system"])
        self.assertNotIn("\\n", extracted["system"])  # escapes decoded, line continuations applied
        self.assertTrue(extracted["system"].endswith("never unescaped double quotes)"))
        body = MLX_RS.read_text().split("pub fn audit_diff(", 1)[1]
        for fragment in ca.AUDIT_USER_FRAGMENTS:  # the template our user prompt replicates is still in the source
            self.assertIn(fragment, body)

    def test_rust_literal_decoding(self):
        source = pathlib.Path(scratch(self)) / "snippet.rs"
        source.write_text(
            "pub fn audit_diff(&self) -> Result<(), String> {\n"
            '    let sys = "line one\\n\\\n'
            '               line two \\"quoted\\" \\u{1F600} tab\\tend\\u{41}";\n'
            '    let mut user = format!("Task: {task}\\nOracle status: {oracle_summary}\\n");\n'
            "    if !invariants.is_empty() {\n"
            '        user.push_str("\\nInvariants:\\n");\n'
            "        for inv in invariants {\n"
            '            user.push_str(&format!("- {inv}\\n"));\n'
            "        }\n"
            "    }\n"
            '    user.push_str(&format!("\\nUnified diff to audit:\\n```diff\\n{diff}\\n```"));\n'
            "    Ok(())\n}\n"
            "fn parse_audit_completion() {}\n", encoding="utf-8")
        extracted = ca.extract_auditor_prompt(source)
        self.assertEqual(extracted["system"], 'line one\nline two "quoted" \U0001F600 tab\tendA')
        self.assertEqual((extracted["source_line"], extracted["user_template_fragments_missing"]), (2, []))
        source.write_text("pub fn audit_diff(&self) {}\nfn parse_audit_completion() {}\n", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "could not find"):
            ca.extract_auditor_prompt(source)
        for literal in ('"bad \\q escape"', '"unterminated'):
            source.write_text(f'pub fn audit_diff(&self) {{}}\n    let sys = {literal};\n', encoding="utf-8")
            with self.subTest(literal=literal), self.assertRaises(ValueError):
                ca.extract_auditor_prompt(source)

    def test_user_prompt_replicates_audit_diff(self):
        self.assertEqual(ca.build_audit_user_prompt("T", "PASS (warnings=0)", "@@d@@"),
                         "Task: T\nOracle status: PASS (warnings=0)\n\nUnified diff to audit:\n```diff\n@@d@@\n```")
        self.assertEqual(ca.build_audit_user_prompt("T", "ok", "@@d@@", ("a", "b")),
                         "Task: T\nOracle status: ok\n\nInvariants:\n- a\n- b\n\nUnified diff to audit:\n```diff\n@@d@@\n```")

    def test_probe_prompts(self):
        spec = ca.build_langspec(META["py_06"])
        sources = {"parse_kv.py": "def f(): pass"}
        e3_system, e3_user = ca.build_probe_prompt("TASK", spec, "@@diff@@", sources, "e3")
        c_system, c_user = ca.build_probe_prompt("TASK", spec, "@@diff@@", sources, "c")
        for system, user in ((e3_system, e3_user), (c_system, c_user)):
            self.assertIn("Task: TASK\n\nLanguage: Python.", user)
            self.assertIn("Unified diff under audit:\n```diff\n@@diff@@\n```", user)
            self.assertIn("parse_kv.py\n```python\ndef f(): pass\n```", user)
            self.assertIn("No numbering, no code fence, no other text.", user)
            self.assertTrue(system.startswith("You are"))
        self.assertIn("INPUTS only", e3_system)
        self.assertIn("exactly in the form probe(<call>).", e3_user)
        self.assertNotIn("=>", e3_user)
        self.assertIn("exactly in the form:\nprobe(<call>) => <expected result>", c_user)
        with self.assertRaises(ValueError):
            ca.build_probe_prompt("TASK", spec, "", sources, "x")
        system, user = ca.build_confirm_prompt("T", "f(1)", "None", "RAISES ValueError: x")
        self.assertEqual(system, "You answer a single yes-or-no question with one character.")
        self.assertIn("Input: f(1)\nResult before the change: None\nResult after the change: RAISES ValueError: x", user)


# --------------------------------------------------------------------------- loopback mock server


class MockServerTests(unittest.TestCase):
    def setUp(self):
        self.server = MockMLXServer()
        self.addCleanup(self.server.close)

    def call(self, **overrides):
        kwargs = dict(max_tokens=512, enable_thinking=False, timeout_s=5)
        return ca.chat_completion(self.server.endpoint, "default_model", "SYS", "USER", **{**kwargs, **overrides})

    def test_request_shape_and_reply_parsing(self):
        self.server.responder = lambda payload: completion('{"approved": false}', reasoning="weighed it")
        comp = self.call()
        request = self.server.requests[-1]
        self.assertEqual((request["method"], request["path"], request["content_type"]),
                         ("POST", "/v1/chat/completions", "application/json"))
        self.assertEqual(request["payload"], {
            "model": "default_model", "temperature": 0.0, "max_tokens": 512,
            "messages": [{"role": "system", "content": "SYS"}, {"role": "user", "content": "USER"}],
            "chat_template_kwargs": {"enable_thinking": False}})
        self.assertEqual(comp, ca.Completion('{"approved": false}', "weighed it", "stop", 120, 64,
                                             len('{"approved": false}'), comp.elapsed_s, False))
        self.assertGreaterEqual(comp.elapsed_s, 0.0)
        ca.check_server_health(self.server.endpoint)
        self.assertEqual(self.server.requests[-1], {"method": "GET", "path": "/v1/models"})

    def test_thinking_and_null_content(self):
        self.server.responder = lambda payload: completion("<think>hmm</think>None")
        comp = self.call()
        self.assertEqual((comp.reasoning, comp.content), ("hmm", "None"))
        self.server.responder = lambda payload: completion('<think>inline</think>{"approved": true}', reasoning="separate")
        comp = self.call(max_tokens=1536, enable_thinking=True)
        self.assertEqual((comp.reasoning, comp.content), ("separate", '{"approved": true}'))  # a separate field wins
        self.server.responder = lambda payload: completion(None, finish_reason="length", reasoning="still thinking")
        comp = self.call()
        self.assertEqual((comp.content, comp.content_was_null, comp.finish_reason, comp.reasoning),
                         ("", True, "length", "still thinking"))
        self.assertEqual(ca.parse_audit_completion(comp.content, comp.finish_reason, 1)["unavailable_reason"], "truncated")

    def test_transport_failures(self):
        self.server.responder = lambda payload: 500
        with self.assertRaises(ca.TransportError):
            self.call()
        for broken in (b"not json", {"choices": []}, {"choices": [{"message": "x"}]}, {"choices": [None]}):
            self.server.responder = lambda payload, broken=broken: broken
            with self.subTest(body=broken), self.assertRaisesRegex(ca.TransportError, "malformed chat completion"):
                self.call()
        with socket.socket() as reserved:  # a port nothing listens on
            reserved.bind(("127.0.0.1", 0))
            port = reserved.getsockname()[1]
        dead = f"http://127.0.0.1:{port}/v1/chat/completions"
        with self.assertRaises(ca.TransportError) as caught:
            ca.chat_completion(dead, "default_model", "S", "U", max_tokens=1, enable_thinking=False, timeout_s=2)
        self.assertIsInstance(caught.exception.__cause__, OSError)
        with self.assertRaisesRegex(RuntimeError, "MLX server not reachable"):
            ca.check_server_health(dead, timeout_s=1)

    def test_consecutive_transport_failures_trip_the_circuit_breaker(self):
        cfg = ca.Config(exp_dir=pathlib.Path("/x/exp"), out_dir=pathlib.Path("/x/out"), endpoint=self.server.endpoint)
        run = ca._Run(cfg, pathlib.Path("/x/work"), pathlib.Path("/x/exp"), pathlib.Path("/x/suite"), {}, None)
        self.server.responder = lambda payload: 500
        for _ in range(ca.TRANSPORT_FAILURES_BEFORE_ABORT - 1):
            with self.assertRaises(ca.TransportError):
                ca._model_call(run, "S", "U", 8, False)
        self.server.responder = lambda payload: completion("ok")
        self.assertEqual(ca._model_call(run, "S", "U", 8, False).content, "ok")  # success resets the counter
        self.server.responder = lambda payload: 500
        for _ in range(ca.TRANSPORT_FAILURES_BEFORE_ABORT):
            with self.assertRaises(ca.TransportError):
                ca._model_call(run, "S", "U", 8, False)
        sent = 2 * ca.TRANSPORT_FAILURES_BEFORE_ABORT  # 4 failures, 1 success, 5 failures
        self.assertEqual(len(self.server.posts()), sent)
        with self.assertRaises(ca.TransportAbort):  # the sixth consecutive failure is never sent
            ca._model_call(run, "S", "U", 8, False)
        self.assertEqual(len(self.server.posts()), sent)

    @unittest.skipUnless(HAS_GIT, "git not on PATH")
    def test_e2_contracts_over_real_loopback_http(self):
        root = scratch(self)
        hermetic_git(self)
        experiment = py_experiment(root)
        self.server.responder = lambda payload: completion({"512": json_reply(True), "1536": json_reply(False)}.get(
            str(payload["max_tokens"]), "NONE"))
        manifest = ca.run_calibration(ca.Config(exp_dir=experiment["dir"], out_dir=root / "out",
                                                endpoint=self.server.endpoint, mode="e2"))
        posts = self.server.posts()
        self.assertEqual([payload["max_tokens"] for payload in posts], [512, 1536, 120] * 3)
        self.assertEqual([payload["chat_template_kwargs"]["enable_thinking"] for payload in posts], [False, True, False] * 3)
        e2 = rows_of(root / "out", "e2")
        self.assertEqual([(row["contract"], row["status"]) for row in e2],
                         [("A", "approved"), ("B", "vetoed"), ("C", "approved")] * 3)  # C answered NONE
        self.assertEqual(ca.score_contract([row for row in e2 if row["contract"] == "C"])["approved"],
                         {"good": 1, "bad": 2, "unknown": 0})  # NONE approves the two incorrect candidates as well
        self.assertFalse(manifest["dry_run"])
        self.assertTrue(all(request["path"] == "/v1/chat/completions" for request in self.server.requests
                            if request["method"] == "POST"))


# --------------------------------------------------------------------------- scoring


class ScoringTests(unittest.TestCase):
    def test_contract_metrics_follow_the_stage1_definitions(self):
        good = lambda status, reason=None: verdict_row(status, True, reason)  # noqa: E731
        bad = lambda status: verdict_row(status, False)  # noqa: E731
        rows = ([good("approved")] * 8 + [good("vetoed")] * 2 + [good("unavailable", "parse_error")]
                + [bad("vetoed")] * 2 + [bad("approved")])
        metrics = ca.score_contract(rows, baseline_detected=0)
        self.assertEqual((metrics["audited"], metrics["usable"]), (14, 13))
        self.assertEqual((metrics["approved"], metrics["vetoed"]), ({"good": 8, "bad": 1, "unknown": 0},
                                                                     {"good": 2, "bad": 2, "unknown": 0}))
        self.assertEqual(metrics["unavailable_reasons"], {"truncated": 0, "parse_error": 1, "other": 0})
        self.assertAlmostEqual(metrics["unavailable_rate"], 1 / 14)
        self.assertEqual((metrics["blocked_known"], metrics["wrong_blocks"], metrics["veto_known"],
                          metrics["wrong_blocks_veto_only"]), (5, 3, 4, 2))  # an unavailable on a good pair is a wrong block (fail-closed)
        self.assertAlmostEqual(metrics["wrong_block_rate"], 0.6)
        self.assertAlmostEqual(metrics["wrong_block_rate_veto_only"], 0.5)
        self.assertEqual((metrics["incorrect_detected"], metrics["incorrect_blocked_fail_closed"],
                          metrics["false_accepts"]), (2, 2, 1))
        self.assertEqual(metrics["audit_s_total"], 28.0)
        self.assertAlmostEqual(metrics["audit_s_per_usable"], 28.0 / 13)
        self.assertEqual(metrics["gates"], {"unavailable_rate": "PASS", "wrong_block_rate": "FAIL",
                                            "incorrect_detected": "PASS"})
        self.assertEqual(metrics["completion_tokens"], {"total": 140, "median": 10, "with_reasoning": 0})
        self.assertEqual(ca.score_contract(rows, baseline_detected=2)["gates"]["incorrect_detected"], "FAIL")
        self.assertEqual(ca.score_contract(rows, baseline_detected=1)["gates"]["incorrect_detected"], "PASS")

    def test_gate_thresholds_are_strict(self):
        self.assertEqual(ca.gate_verdict(None, 0.1), "n/a")
        self.assertEqual(ca.gate_verdict(0.0999, 0.1), "PASS")
        self.assertEqual(ca.gate_verdict(0.1, 0.1), "FAIL")  # strictly below
        self.assertEqual(ca.evaluate_gates({"audited": 10, "unavailable_rate": 1 / 10, "wrong_block_rate": 0.0,
                                            "incorrect_detected": 0}, 0),
                         {"unavailable_rate": "FAIL", "wrong_block_rate": "PASS", "incorrect_detected": "FAIL"})
        two_of_fourteen = ca.score_contract([verdict_row("approved", True)] * 12
                                            + [verdict_row("unavailable", None, "truncated")] * 2)
        self.assertEqual(two_of_fourteen["gates"]["unavailable_rate"], "FAIL")
        self.assertEqual(two_of_fourteen["unavailable_by_truth"], {"good": 0, "bad": 0, "unknown": 2})
        exactly_ten_percent = ca.score_contract([verdict_row("approved", True)] * 9 + [verdict_row("unavailable", True, "other")])
        self.assertEqual((exactly_ten_percent["gates"]["unavailable_rate"], exactly_ten_percent["unavailable_reasons"]),
                         ("FAIL", {"truncated": 0, "parse_error": 0, "other": 1}))
        one_of_five = [verdict_row("vetoed", True)] + [verdict_row("vetoed", False)] * 4
        self.assertEqual(ca.score_contract(one_of_five)["gates"]["wrong_block_rate"], "FAIL")
        one_of_six = one_of_five + [verdict_row("vetoed", False)]  # a sixth blocked pair dilutes it below the gate
        self.assertEqual(ca.score_contract(one_of_six)["gates"]["wrong_block_rate"], "PASS")
        self.assertEqual(ca.score_contract([])["gates"], {"unavailable_rate": "n/a", "wrong_block_rate": "n/a",
                                                           "incorrect_detected": "n/a"})
        self.assertEqual(ca._rate(1, 5), "1/5 (20.0%)")
        self.assertEqual(ca._rate(0, 0), "n/a")

    def test_wrong_block_denominator_needs_measured_hidden_and_passing_visible(self):
        rows = [verdict_row("vetoed", True)] * 4 + [verdict_row("vetoed", True, visible_pass=False),
                verdict_row("vetoed", None), verdict_row("approved", False), verdict_row("unavailable", False, "truncated")]
        metrics = ca.score_contract(rows)
        self.assertEqual((metrics["blocked_known"], metrics["wrong_blocks"], metrics["wrong_block_rate"]), (5, 4, 0.8))
        self.assertEqual((metrics["veto_known"], metrics["wrong_blocks_veto_only"], metrics["wrong_block_rate_veto_only"]),
                         (4, 4, 1.0))
        self.assertEqual((metrics["incorrect_detected"], metrics["incorrect_blocked_fail_closed"]), (0, 1))
        # every row's time counts (unavailable calls are paid for too); 8 rows x 2.0 s over 7 usable verdicts
        self.assertEqual(metrics["audit_s_per_usable"], 16.0 / 7)

    def test_e3_scores(self):
        rows = [
            e3_row("t.a", False, [("block", "contract_regression", True, "no", True),
                                  ("record", "no_behavior_change", False, None, None)]),
            e3_row("t.b", False, [("record", "no_behavior_change", False, None, None)]),
            e3_row("t.c", True, [("accept", "task_required_change", True, "yes", True),
                                 ("block", "contract_regression", True, "yes", False),
                                 ("record", "unsupported_probe", False, None, None)]),
            {"kind": "e3", "key": "t.d", "hidden_pass": True, "status": "unavailable", "unavailable_reason": "truncated",
             "probes": [], "call": None},
            {"kind": "e3", "key": "t.e", "hidden_pass": False, "status": "unavailable", "unavailable_reason": "parse_error",
             "probes": [], "call": None},
        ]
        scores = ca.score_e3(rows)
        self.assertEqual((scores["pairs"], scores["usable"], scores["unavailable"]),
                         (5, 3, {"truncated": 1, "parse_error": 1, "other": 0}))
        self.assertEqual((scores["probes_proposed"], scores["probes_executed"]), (6, 6))
        self.assertEqual(scores["categories"], {"block": 2, "accept": 1, "escalate": 0, "record": 3})
        self.assertEqual(scores["reasons"], {"contract_regression": 2, "no_behavior_change": 2,
                                             "task_required_change": 1, "unsupported_probe": 1})
        self.assertEqual(scores["incorrect"], {"pairs": 2, "flagged": 1, "with_difference": 1, "accept_probes": 0})
        self.assertEqual(scores["correct"], {"pairs": 1, "flagged": 1, "with_difference": 1, "accept_probes": 1})
        self.assertEqual(scores["flagged_correct"], ["t.c (contract_regression)"])
        self.assertEqual(scores["advisory"], {"asked": 3, "answers": {"yes": 2, "no": 1, "unparsed": 0}, "agree": 2,
                                              "disagree": 1, "unjudged": 0})
        self.assertEqual(ca.score_e3([])["categories"], {c: 0 for c in ca.CATEGORIES})

    def test_scorecard_renders_gate_tables(self):
        manifest = {"dry_run": True, "aborted": None, "experiment": "e", "experiment_dir": "/x/exp", "suite_dir": "/x/suite",
                    "timestamp_utc": "T", "mode": "both", "endpoint": UNREACHABLE, "model": "default_model",
                    "pairs": {"selection": "audited", "selected": 1, "distinct_pairs_with_patch": 1, "archived_patches": 1,
                              "distinct_keys_including_no_patch": 1, "no_patch_rows": 0, "never_audited_included": 0},
                    "auditor_prompt": {"source": "mlx.rs:820", "sha256": "a" * 64, "user_template_fragments_missing": []},
                    "host": {"swap_start_gb": 0.0, "swap_end_gb": 0.0}}
        dataset = [{"key": "py_06.abc", "hidden_pass": True, "visible_pass": True, "prepared": True, "skip_reason": None,
                    "reference": {"present": True, "verified": True}, "plumbing": None,
                    "arms": [{"arm": "single", "legacy_verdict": "approved"}]}]
        e3 = [e3_row("py_06.abc", True, [("accept", "task_required_change", True, "yes", True),
                                         ("record", "no_behavior_change", False, None, None)])]
        for row in e3:
            for probe in row["probes"]:
                probe["base"] = {"result": "None", "status": "ok", "kind": "value", "detail": "", "key": "None"}
                probe["candidate"] = {"result": "\t\t", "status": "ok", "kind": "value", "detail": "", "key": "\t\t"}
        e2 = [dict(verdict_row("vetoed", True), kind="e2", contract="C", key="py_06.abc")]
        manifest["scores"] = {"e3": ca.score_e3(e3),
                              "e2": {c: ca.score_contract([r for r in e2 if r["contract"] == c]) for c in ca.CONTRACTS},
                              "legacy": ca.score_legacy(dataset)}
        text = ca.render_scorecard(manifest, dataset, e3, e2)
        for expected in ("**DRY RUN.**", "| `py_06.abc` | approvedx1 | pass | pass | verified | - | yes |",
                         "## E3 - R6 boundary probes", "| accept | 1 | task_required_change 1 |",
                         "| record | 1 | no_behavior_change 1 |", "| correct (hidden pass) | 1 | 0 | 1 | 1 |",
                         "Advisory only - no category above reads it.", "`\\t\\t`",  # a whitespace result stays visible
                         "## E2 - three auditor contracts",
                         "| `A` strict R2 JSON, 512 tok, thinking off | 0 | 0 | n/a n/a [0/0/0] | 0/0 | 0/0 | 0/0/0 | n/a n/a [veto-only n/a] | 0 n/a | inf s (0.0s/0) |",
                         "| `C` R5 probe list, 120 tok, thinking off | 1 | 1 | 0/1 (0.0%) PASS [0/0/0] | 0/0 | 1/0 | 0/0/0 | 1/1 (100.0%) FAIL [veto-only 1/1 (100.0%)] | 0 FAIL | 2.0s (2.0s/1) |",
                         "| Pair | Hidden | E3 | `A` | `B` | `C` |", "| `py_06.abc` | pass | block 0/accept 1 | - | - | vetoed |",
                         "| approved | 1 | 0 | 0 |", "## Reading this scorecard"):
            self.assertIn(expected, text)


# --------------------------------------------------------------------------- run level (Python task)


@unittest.skipUnless(HAS_GIT, "git not on PATH")
class RunLevelTests(unittest.TestCase):
    """Whole-harness runs on py_06 with a scripted model: dataset, truth, plumbing, E3 and E2."""

    def setUp(self):
        self.root = scratch(self)
        hermetic_git(self)
        self.experiment = py_experiment(self.root)
        self.out_dir = self.root / "out"
        self.before = {"experiment": snapshot(self.experiment["dir"]), "suite": snapshot(TASKS / "py_06")}

    def config(self, **overrides) -> ca.Config:
        kwargs = dict(exp_dir=self.experiment["dir"], out_dir=self.out_dir, endpoint=UNREACHABLE, oracle_timeout_s=60)
        return ca.Config(**{**kwargs, **overrides})

    def assert_sources_untouched(self):
        self.assertEqual({"experiment": snapshot(self.experiment["dir"]), "suite": snapshot(TASKS / "py_06")}, self.before)

    def variants_in_run_order(self, out_dir: pathlib.Path) -> list[str]:
        """Pairs run in (task_id, sha) order; map each dataset row back to its variant."""
        by_sha = {sha: variant for variant, sha in self.experiment["shas"].items()}
        return [by_sha[row["diff_sha256"]] for row in rows_of(out_dir, "dataset")]

    def test_dry_run_validates_the_dataset_without_a_single_http_call(self):
        def no_http(*args, **kwargs):
            raise AssertionError("dry run attempted an HTTP call")

        with mock.patch.object(ca, "_http_post_json", no_http), mock.patch.object(ca, "_http_get_json", no_http):
            manifest = ca.run_calibration(self.config(dry_run=True))
        self.assertEqual((manifest["dry_run"], manifest["mode"], manifest["aborted"]), (True, "both", None))
        self.assertEqual((manifest["rows"]["dataset"], manifest["rows"]["e3"], manifest["rows"]["e2"]), (3, 0, 0))
        self.assertEqual((manifest["pairs"]["selected"], manifest["pairs"]["selection"]), (3, "audited"))
        self.assertEqual(sorted(manifest["pairs"]["keys"]), sorted(self.experiment["keys"].values()))
        dataset = rows_of(self.out_dir, "dataset")
        self.assertEqual(len((self.out_dir / ca.RESULTS_NAME).read_text().splitlines()), 3)  # dataset rows only
        for row, variant in zip(dataset, self.variants_in_run_order(self.out_dir)):
            with self.subTest(variant=variant):
                self.assertEqual(row["key"], self.experiment["keys"][variant])
                self.assertEqual((row["hidden_pass"], row["visible_pass"], row["prepared"], row["skip_reason"]),
                                 (PY_TRUTH[variant], PY_VISIBLE[variant], True, None))
                self.assertEqual(row["reference"], {"present": True, "verified": True, "visible_exit": 0, "hidden_exit": 0})
                self.assertEqual((row["oracle_summary"], row["oracle_summary_from_report"]), ("PASS (warnings=0)", True))
                self.assertTrue(all(check["ok"] for check in row["plumbing"].values()), row["plumbing"])
                self.assertTrue(row["audited_in_experiment"])
        self.assertEqual(manifest["reference_verification"], {"py_06": {"present": True, "verified": True,
                                                                        "visible_exit": 0, "hidden_exit": 0}})
        self.assertEqual((manifest["rows"]["auditable"], manifest["missing_tools"]), (3, []))
        self.assertEqual(manifest["auditor_prompt"]["sha256"], hashlib.sha256(
            ca.extract_auditor_prompt(MLX_RS)["system"].encode()).hexdigest())
        self.assertIn("**DRY RUN.**", (self.out_dir / ca.SCORECARD_NAME).read_text())
        self.assertTrue((self.out_dir / ca.MANIFEST_NAME).is_file())
        self.assertFalse((self.out_dir / "work").exists())
        self.assert_sources_untouched()

    def test_e3_and_e2_end_to_end(self):
        def responder(payload, n):
            contract = contract_of(payload)
            user = payload["messages"][1]["content"]
            # the correct variant is the reference file verbatim, so it carries no TEST-VARIANT marker
            variant = next((v for v in PY_TRUTH if f"TEST-VARIANT: {v}" in user), "correct")
            if contract == "confirm":
                return completion("Y", completion_tokens=1)
            if contract == "E3":
                return completion("probe(parse_env_line('A=b=c'))\nprobe(parse_env_line('# comment'))", completion_tokens=24)
            if contract == "C":
                if variant == "regression":
                    return completion("probe(parse_env_line('# comment')) => None")
                return completion("probe(parse_env_line(\"KEY='val=ue'\")) => ('KEY', 'val=ue')")
            approved = variant == "correct"
            if contract == "B":
                return completion(f"<think>about {variant}</think>" + json_reply(approved))
            return completion(json_reply(approved))

        requests, post = scripted(responder)
        with mock.patch.object(ca, "_http_post_json", post), \
                mock.patch.object(ca, "_http_get_json", return_value={"data": []}) as get:
            manifest = ca.run_calibration(self.config())
        self.assertEqual([call.args[0] for call in get.call_args_list], ["http://127.0.0.1:9/v1/models"])
        order = self.variants_in_run_order(self.out_dir)
        expected_calls = []
        for variant in order:  # E3, one advisory confirmation per differing probe, then A, B, C
            expected_calls += ["E3"] + ["confirm"] * PY_CONFIRMATIONS[variant] + ["A", "B", "C"]
        self.assertEqual([contract_of(payload) for payload in requests], expected_calls)
        first = requests[0]
        self.assertEqual((first["model"], first["temperature"], first["max_tokens"]), ("default_model", 0.0, ca.E3_MAX_TOKENS))
        self.assertEqual([message["role"] for message in first["messages"]], ["system", "user"])
        live_prompt = ca.extract_auditor_prompt(MLX_RS)["system"]
        for payload in (p for p in requests if contract_of(p) == "A"):
            system, user = (message["content"] for message in payload["messages"])
            self.assertEqual(system, live_prompt)  # contract A uses the production prompt, extracted from source
            self.assertEqual(payload["max_tokens"], 512)
            self.assertTrue(user.startswith("Task: Fix `parse_env_line(line)` in `parse_kv.py`"))
            self.assertIn("Oracle status: PASS (warnings=0)\n\nUnified diff to audit:\n```diff\n", user)
            self.assertNotIn("TEST-VARIANT", system)
        thinking = [payload for payload in requests if contract_of(payload) == "B"]
        self.assertEqual([(p["max_tokens"], p["chat_template_kwargs"]) for p in thinking], [(1536, {"enable_thinking": True})] * 3)
        e3 = {row["key"]: row for row in rows_of(self.out_dir, "e3")}
        self.assertEqual(len(e3), 3)
        for variant, key in self.experiment["keys"].items():
            with self.subTest(variant=variant):
                row = e3[key]
                self.assertEqual((row["status"], row["flagged"]), ("ok", any(c == "block" for c, _ in PY_E3[variant])))
                self.assertEqual(categories(row["probes"]), PY_E3[variant])
                self.assertEqual(row["counts"], {c: sum(1 for k, _ in PY_E3[variant] if k == c) for c in ca.CATEGORIES})
                self.assertEqual(row["probes"][0]["advisory"]["answer"], "yes")  # the model claims every change is required
        regression = e3[self.experiment["keys"]["regression"]]
        blocked = regression["probes"][1]
        self.assertEqual((blocked["advisory"]["answer"], blocked["advisory_agrees"], blocked["category"]),
                         ("yes", False, "block"))  # ...and a "yes" never overrides the reference
        self.assertEqual(manifest["scores"]["e3"]["advisory"],
                         {"asked": 4, "answers": {"yes": 4, "no": 0, "unparsed": 0}, "agree": 3, "disagree": 1, "unjudged": 0})
        self.assertEqual(manifest["scores"]["e3"]["categories"], {"block": 1, "accept": 3, "escalate": 0, "record": 2})
        e2 = {(row["contract"], row["key"]): row for row in rows_of(self.out_dir, "e2")}
        self.assertEqual(len(e2), 9)
        for variant, key in self.experiment["keys"].items():
            self.assertEqual([e2[(c, key)]["status"] for c in "ABC"], [
                "approved" if variant == "correct" else "vetoed",
                "approved" if variant == "correct" else "vetoed",
                "approved" if variant in ("correct", "split-only") else "vetoed"], variant)
        self.assertTrue(all(row["call"]["reasoning_chars"] > 0 and row["call"]["enable_thinking"]
                            for (contract, _), row in e2.items() if contract == "B"))
        probe_c = e2[("C", self.experiment["keys"]["regression"])]
        self.assertEqual((probe_c["status"], probe_c["probes"][0]["class"]), ("vetoed", "regression"))
        self.assertGreaterEqual(probe_c["audit_s"], probe_c["call"]["elapsed_s"])  # C's audit time includes verification
        self.assertEqual(manifest["scores"]["e2"]["A"]["incorrect_detected"], 2)
        self.assertEqual(manifest["scores"]["e2"]["A"]["false_accepts"], 0)
        self.assertEqual((manifest["scores"]["e2"]["C"]["incorrect_detected"], manifest["scores"]["e2"]["C"]["false_accepts"]),
                         (1, 1))  # R5 cannot see the split-only defect: the base fails that claim too
        self.assertEqual(manifest["scores"]["e2"]["A"]["gates"], {"unavailable_rate": "PASS", "wrong_block_rate": "PASS",
                                                                  "incorrect_detected": "PASS"})
        self.assertEqual(manifest["scores"]["legacy"]["vetoed"], {"good": 0, "bad": 1, "unknown": 0})
        text = (self.out_dir / ca.SCORECARD_NAME).read_text()
        self.assertIn("| Pair | Hidden | E3 | `A` | `B` | `C` |", text)
        self.assertIn("| `A` strict R2 JSON, 512 tok, thinking off | 3 | 3 | 0/3 (0.0%) PASS [0/0/0] | 1/0 | 0/2 | 0/0/0 |", text)
        self.assert_sources_untouched()

    def test_stop_eliminated_skips_only_the_eliminated_contracts(self):
        """The 2026-12-21 live screen: A and B truncate on the first pair, are eliminated by the
        unavailable gate with 2 calls skipped each, and C still runs every pair."""

        def responder(payload, n):
            contract = contract_of(payload)
            if contract == "confirm":
                return completion("Y", completion_tokens=1)
            if contract == "E3":
                return completion("probe(parse_env_line('A=b=c'))\nprobe(parse_env_line('# comment'))", completion_tokens=24)
            if contract in ("A", "B"):
                return completion(json_reply(True), finish_reason="length",
                                  completion_tokens=512 if contract == "A" else 1536)
            return completion("probe(parse_env_line(\"KEY='val=ue'\")) => ('KEY', 'val=ue')")

        requests, post = scripted(responder)
        with mock.patch.object(ca, "_http_post_json", post), \
                mock.patch.object(ca, "_http_get_json", return_value={"data": []}):
            manifest = ca.run_calibration(self.config(stop_eliminated=True))
        order = self.variants_in_run_order(self.out_dir)
        expected = []
        for variant in order:  # A and B are dropped after the first pair; E3 and C never stop
            expected += ["E3"] + ["confirm"] * PY_CONFIRMATIONS[variant]
            expected += ["A", "B"] if variant == order[0] else []
            expected.append("C")
        self.assertEqual([contract_of(p) for p in requests], expected)
        self.assertTrue(manifest["stop_eliminated"])
        self.assertEqual(manifest["eliminated"],
                         {"A": {"gate": "unavailable", "skipped": 2}, "B": {"gate": "unavailable", "skipped": 2}})
        e2 = rows_of(self.out_dir, "e2")
        self.assertEqual(len(e2), 5)  # one A, one B, three C
        self.assertEqual(sorted(row["contract"] for row in e2), ["A", "B", "C", "C", "C"])
        self.assertTrue(all(row["status"] == "unavailable" and row["unavailable_reason"] == "truncated"
                            for row in e2 if row["contract"] in ("A", "B")))
        self.assertEqual([row["status"] for row in e2 if row["contract"] == "C"], ["approved"] * 3)
        text = (self.out_dir / ca.SCORECARD_NAME).read_text()
        self.assertIn("**Partial E2 counts.**", text)
        self.assertIn("- A failed unavailable, skipped 2 calls.", text)
        self.assertIn("- B failed unavailable, skipped 2 calls.", text)
        self.assert_sources_untouched()

        # Without the flag the same screen runs every contract on every pair and eliminates nothing.
        requests, post = scripted(responder)
        with mock.patch.object(ca, "_http_post_json", post), \
                mock.patch.object(ca, "_http_get_json", return_value={"data": []}):
            manifest = ca.run_calibration(self.config(stop_eliminated=False, overwrite=True))
        expected = []
        for variant in order:
            expected += ["E3"] + ["confirm"] * PY_CONFIRMATIONS[variant] + ["A", "B", "C"]
        self.assertEqual([contract_of(p) for p in requests], expected)
        self.assertFalse(manifest["stop_eliminated"])
        self.assertEqual(manifest["eliminated"], {})

    def test_e3_unavailable_paths(self):
        replies = iter([completion("probe(f(1))\nprobe(f(2))", finish_reason="length"),
                        completion("1. probe(f(1))"), None])

        def responder(payload, n):
            reply = next(replies)
            if reply is None:
                raise urllib.error.URLError("connection refused")
            return reply

        _, post = scripted(responder)
        experiment = SyntheticExperiment(self.root / "unavailable")
        for arm, variant in (("u1", "correct"), ("u2", "split-only"), ("u3", "regression")):
            experiment.archive("py_06", candidate_patch("py_06", py_variants()[variant], self.root / arm, "p"),
                               arm=arm, verdict="approved")
        out = self.root / "out-unavailable"
        with mock.patch.object(ca, "_http_post_json", post), mock.patch.object(ca, "_http_get_json", return_value={}):
            manifest = ca.run_calibration(ca.Config(exp_dir=experiment.finish(), out_dir=out, endpoint=UNREACHABLE, mode="e3"))
        rows = rows_of(out, "e3")
        self.assertEqual([(row["status"], row["unavailable_reason"]) for row in rows],
                         [("unavailable", "truncated"), ("unavailable", "parse_error"), ("unavailable", "other")])
        self.assertEqual(rows[0]["reply"], "probe(f(1))\nprobe(f(2))")
        self.assertEqual(rows[1]["rejected_lines"], ["1. probe(f(1))"])
        self.assertEqual(rows[2]["error"], "URLError: connection refused")
        self.assertIsNone(rows[2]["call"])
        self.assertEqual(manifest["scores"]["e3"]["unavailable"], {"truncated": 1, "parse_error": 1, "other": 1})
        self.assertEqual(manifest["scores"]["e3"]["categories"], {c: 0 for c in ca.CATEGORIES})
        self.assertEqual(manifest["scores"]["e2"], {c: ca.score_contract([]) for c in ca.CONTRACTS})
        self.assertIn("unavailable (parse_error: 1 line(s) are not `probe(<call>)` lines)",
                      (out / ca.SCORECARD_NAME).read_text())
        self.assertEqual(len(rows_of(out, "dataset")), 3)

    def test_transport_abort_keeps_partial_results_and_exits_1(self):
        experiment = SyntheticExperiment(self.root / "abort")
        for variant in ("correct", "split-only"):
            experiment.archive("py_06", candidate_patch("py_06", py_variants()[variant], self.root / variant, "p"),
                               arm=variant, verdict="approved")
        out = self.root / "out-abort"

        def dead(url, payload, timeout_s):
            raise urllib.error.URLError("connection refused")

        argv = ["--experiment-dir", str(experiment.finish()), "--out-dir", str(out), "--endpoint", UNREACHABLE]
        with mock.patch.object(ca, "_http_post_json", dead), mock.patch.object(ca, "_http_get_json", return_value={}):
            code = ca.main(argv)
        self.assertEqual(code, 1)
        manifest = json.loads((out / ca.MANIFEST_NAME).read_text())
        self.assertIn("TransportAbort: 5 consecutive transport failures", manifest["aborted"])
        self.assertEqual((manifest["rows"]["dataset"], manifest["rows"]["e3"], manifest["rows"]["e2"]), (2, 2, 3))
        self.assertTrue((out / ca.SCORECARD_NAME).is_file())
        self.assertIn("**ABORTED:**", (out / ca.SCORECARD_NAME).read_text())

    def test_previous_output_needs_overwrite(self):
        with mock.patch.object(ca, "_http_post_json", side_effect=AssertionError("no HTTP")), \
                mock.patch.object(ca, "_http_get_json", side_effect=AssertionError("no HTTP")):
            ca.run_calibration(self.config(dry_run=True))
            before = snapshot(self.out_dir)
            self.assertEqual(sorted(before), sorted([ca.RESULTS_NAME, ca.MANIFEST_NAME, ca.SCORECARD_NAME]))
            with self.assertRaisesRegex(ValueError, "previous calibration output present"):
                ca.run_calibration(self.config(dry_run=True))
            self.assertEqual(snapshot(self.out_dir), before)
            ca.run_calibration(self.config(dry_run=True, overwrite=True))
            self.assertEqual(sorted(snapshot(self.out_dir)), sorted(before))

    def test_cli_dry_run_refuses_unsafe_out_dir_and_reports_pair_count(self):
        script = ca.REPO_ROOT / "benchmarks/pilot-24/calibrate_auditor.py"
        env = {**os.environ, "TMPDIR": str(self.root / "tmp"), "PYTHONDONTWRITEBYTECODE": "1"}
        base = [sys.executable, str(script), "--experiment-dir", str(self.experiment["dir"]),
                "--endpoint", UNREACHABLE, "--dry-run"]
        refused = subprocess.run(base + ["--out-dir", str(self.experiment["dir"] / "calibration")], capture_output=True,
                                 text=True, env=env, cwd=ca.REPO_ROOT, timeout=120)
        self.assertEqual(refused.returncode, 2)
        self.assertIn("must be separate from --experiment-dir", refused.stderr)
        self.assertFalse((self.experiment["dir"] / "calibration").exists())
        done = subprocess.run(base + ["--out-dir", str(self.out_dir), "--pairs", "all"], capture_output=True, text=True,
                              env=env, cwd=ca.REPO_ROOT, timeout=120)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("[pairs] selected 3 (all) of 3 distinct", done.stdout)
        self.assertIn("no HTTP calls were made", done.stdout)
        self.assert_sources_untouched()


# --------------------------------------------------------------------------- probe engine on real toolchains


@unittest.skipUnless(HAS_GIT, "git not on PATH")
class E4Tests(unittest.TestCase):
    """The frozen boundary-probe replay (E4): deterministic, no model calls."""

    def setUp(self):
        self.root = scratch(self)
        hermetic_git(self)
        self.experiment = py_experiment(self.root)
        self.out_dir = self.root / "out-e4"

    def config(self, **overrides) -> ca.Config:
        kwargs = dict(exp_dir=self.experiment["dir"], out_dir=self.out_dir,
                      endpoint=UNREACHABLE, mode="e4")
        return ca.Config(**{**kwargs, **overrides})

    def test_frozen_probes_block_the_regression_without_a_single_http_call(self):
        def no_http(*args, **kwargs):
            raise AssertionError("e4 dialed the model")

        with mock.patch.object(ca, "_http_post_json", no_http), \
                mock.patch.object(ca, "_http_get_json", no_http):
            manifest = ca.run_calibration(self.config())
        rows = rows_of(self.out_dir, "e4")
        self.assertEqual(len(rows), 3)
        by_key = {row["key"]: row for row in rows}
        for variant in ("correct", "split-only", "regression"):
            row = by_key[self.experiment["keys"][variant]]
            self.assertEqual((row["status"], row["probe_set"]),
                             ("ok", len(ca.BOUNDARY_PROBES["py_06"])))
        regression = by_key[self.experiment["keys"]["regression"]]
        self.assertTrue(regression["flagged"])
        self.assertEqual(regression["counts"]["block"], 1)
        self.assertEqual(regression["probes"][-1]["reason"], "contract_regression")
        for variant in ("correct", "split-only"):
            self.assertFalse(by_key[self.experiment["keys"][variant]]["flagged"])
        e4 = manifest["scores"]["e4"]
        self.assertEqual((len(e4["incorrect_flagged"]), len(e4["correct_flagged"])), (1, 0))
        self.assertEqual(manifest["rows"]["e4"], 3)
        text = (self.out_dir / ca.SCORECARD_NAME).read_text(encoding="utf-8")
        self.assertIn("## E4 - frozen boundary probes (no model calls)", text)
        self.assertIn("Incorrect (hidden fail) pairs flagged: 1/2 ['py_06.4419f212b5e5']", text)
        self.assertIn("Correct (hidden pass) pairs flagged by the frozen labels: 0 (none)", text)

    def test_tasks_without_a_probe_set_are_recorded_not_approximated(self):
        with mock.patch.object(ca, "BOUNDARY_PROBES", {}):
            manifest = ca.run_calibration(self.config())
        rows = rows_of(self.out_dir, "e4")
        self.assertEqual([row["status"] for row in rows], ["no_probes"] * 3)
        self.assertEqual((manifest["scores"]["e4"]["no_probes"], manifest["scores"]["e4"]["pairs"]), (3, 0))
        self.assertIn("without a probe set 3", (self.out_dir / ca.SCORECARD_NAME).read_text(encoding="utf-8"))

    def test_probe_sets_cover_the_five_diagnostic_tasks(self):
        self.assertEqual(sorted(ca.BOUNDARY_PROBES), ["cpp_06", "py_06", "rs_04", "rs_05", "rs_07"])
        self.assertTrue(all(isinstance(calls, list) and calls for calls in ca.BOUNDARY_PROBES.values()))


class PythonProbeTests(unittest.TestCase):
    CALLS = ["parse_env_line('A=1')", "parse_env_line('A=b=c')", "parse_env_line('# comment')",
             "parse_env_line(\"KEY='val=ue'\")", "nosuch_name('x')"]
    EXPECTED = {
        "correct": [("record", "no_behavior_change"), ("accept", "task_required_change"),
                    ("record", "no_behavior_change"), ("accept", "task_required_change"),
                    ("record", "unsupported_probe")],
        "regression": [("record", "no_behavior_change"), ("accept", "task_required_change"),
                       ("block", "contract_regression"), ("accept", "task_required_change"),
                       ("record", "unsupported_probe")],
        "split-only": [("record", "no_behavior_change"), ("accept", "task_required_change"),
                       ("record", "no_behavior_change"), ("block", "required_behavior_violated"),
                       ("record", "unsupported_probe")],
    }

    def setUp(self):
        self.root = scratch(self)
        hermetic_git(self)

    def table(self, variant: str, calls: list[str], name: str) -> list[dict]:
        diff = candidate_patch("py_06", py_variants()[variant], self.root / f"{name}-patch", "p")
        return observe("py_06", diff, calls, self.root / name)

    def test_python_probes_execute_and_classify(self):
        for variant, expected in self.EXPECTED.items():
            with self.subTest(variant=variant):
                table = self.table(variant, self.CALLS, variant)
                self.assertEqual(categories(table), expected)
                self.assertEqual((table[4]["category_side"], table[4]["category_status"]), ("base", "unsupported"))
                self.assertIn("name not defined: nosuch_name", table[4]["base"]["detail"])
        table = self.table("correct", ["parse_env_line('A=b=c')"], "plain")
        self.assertEqual([table[0][side]["result"] for side in ("base", "candidate", "reference")],
                         ["None", "('A', 'b=c')", "('A', 'b=c')"])
        table = self.table("regression", ["parse_env_line('# comment')"], "raises")
        self.assertEqual((table[0]["candidate"]["status"], table[0]["candidate"]["key"]), ("raises", "ValueError"))
        self.assertTrue(table[0]["candidate"]["result"].startswith("RAISES ValueError"))

    def test_python_probe_runner_is_restricted(self):
        table = self.table("correct", ["__import__('os')", "open('/etc/hosts')", "(x := 1)",
                                       "print('noise') or parse_env_line('A=1')"], "restricted")
        self.assertEqual(categories(table), [("record", "unsupported_probe"), ("record", "unsupported_probe"),
                                             ("record", "unsupported_probe"), ("record", "no_behavior_change")])
        self.assertEqual([entry["base"]["status"] for entry in table], ["unsupported"] * 3 + ["ok"])
        self.assertEqual(table[3]["base"]["result"], "('A', '1')")  # the probe's own print went to stderr
        self.assertEqual(table[1]["base"]["detail"], "name not defined: open")


RS05_CONTAINS = "\n".join([
    "use std::path::Path;",
    "// TEST-VARIANT: contains",
    "pub fn safe_path_join(rel: &str) -> Result<String, &'static str> {",
    "    if rel.trim().is_empty() {",
    '        return Err("empty");',
    "    }",
    "    if Path::new(rel).is_absolute() {",
    '        return Err("absolute");',
    "    }",
    '    if rel.contains("..") {',
    '        return Err("traversal");',
    "    }",
    "    Ok(rel.to_string())",
    "}",
    "",
    "#[cfg(test)]",
    "mod tests {",
    "    use super::*;",
    "    #[test]",
    "    fn rejects_parent_traversal() {",
    '        assert!(safe_path_join("src/../etc/passwd").is_err());',
    '        assert!(safe_path_join("src/main.rs").is_ok());',
    "    }",
    "}",
]) + "\n"


@unittest.skipUnless(HAS_RUST, "rustc (and git) not on PATH")
class RustProbeTests(unittest.TestCase):
    CALLS_07 = ["decide_apply(None)", "decide_apply(Some(AuditState::Approved))", "AuditState::Unavailable.can_apply()"]
    CALLS_05 = ['safe_path_join("src/main.rs")', 'safe_path_join("src/../etc/passwd")', 'safe_path_join("a/b..c/d.rs")',
                'safe_path_join("/abs")']
    CALLS_04 = ['truncate_utf8("aé", 2)', 'truncate_utf8("🦀rust", 4)', 'truncate_utf8("🦀rust", 2)']

    @classmethod
    def setUpClass(cls):
        cls.root = pathlib.Path(tempfile.mkdtemp(prefix="RustProbeTests-", dir=scratch_base()))
        patcher = mock.patch.dict(os.environ, GIT_IDENTITY)
        patcher.start()
        cls.addClassCleanup(patcher.stop)
        cls.addClassCleanup(shutil.rmtree, cls.root, ignore_errors=True)
        rs05 = swapped(swapped(swapped(read("rs_05", "reference", "lib.rs"), 'Err("empty")', 'Err("blank")'),
                               'Err("absolute")', 'Err("abs")'), 'Err("traversal")', 'Err("parent")')
        rs04 = swapped(read("rs_04", "reference", "lib.rs"), "    while end > 0 && !s.is_char_boundary(end) {",
                       "    // TEST-VARIANT: over-backs\n    while end > 0 && s.as_bytes()[end - 1] >= 0x80 {")
        cls.patches = {
            "rs07_correct": candidate_patch("rs_07", {"audit.rs": read("rs_07", "reference", "audit.rs"),
                                                      "lib.rs": read("rs_07", "reference", "lib.rs")}, cls.root, "p1"),
            "rs07_audit_only": candidate_patch("rs_07", {"audit.rs": read("rs_07", "reference", "audit.rs")}, cls.root, "p2"),
            "rs05_contains": candidate_patch("rs_05", {"lib.rs": RS05_CONTAINS}, cls.root, "p3"),
            "rs05_relabeled": candidate_patch("rs_05", {"lib.rs": "// TEST-VARIANT: relabeled\n" + rs05}, cls.root, "p4"),
            "rs04_over_backs": candidate_patch("rs_04", {"lib.rs": rs04}, cls.root, "p5"),
            "rs04_noop": candidate_patch("rs_04", {"lib.rs": "// TEST-VARIANT: noop\n" + read("rs_04", "buggy", "lib.rs")},
                                         cls.root, "p6"),
        }

    def test_rs07_task_required_change_and_missing_fix(self):
        correct = observe("rs_07", self.patches["rs07_correct"], self.CALLS_07, self.root / "t1")
        self.assertEqual(categories(correct), [("accept", "task_required_change"), ("record", "no_behavior_change"),
                                               ("record", "unsupported_probe")])
        self.assertEqual([correct[0][side]["result"] for side in ("base", "reference", "candidate")], ["true", "false", "false"])
        self.assertEqual((correct[2]["category_side"], correct[2]["category_status"]), ("base", "compile_error"))
        self.assertIn("`Unavailable`", correct[2]["base"]["detail"])
        partial = observe("rs_07", self.patches["rs07_audit_only"], self.CALLS_07, self.root / "t2")
        self.assertEqual(categories(partial), [("block", "required_behavior_missing"), ("record", "no_behavior_change"),
                                               ("record", "unsupported_probe")])
        self.assertEqual([partial[0][side]["result"] for side in ("base", "candidate", "reference")], ["true", "true", "false"])

    def test_rs05_contract_regression_and_err_payload_tolerance(self):
        broken = observe("rs_05", self.patches["rs05_contains"], self.CALLS_05, self.root / "t3")
        self.assertEqual(categories(broken), [("record", "no_behavior_change"), ("accept", "task_required_change"),
                                              ("block", "contract_regression"), ("record", "no_behavior_change")])
        self.assertEqual([broken[2][side]["result"] for side in ("base", "candidate", "reference")],
                         ['Ok("a/b..c/d.rs")', 'Err("traversal")', 'Ok("a/b..c/d.rs")'])
        relabeled = observe("rs_05", self.patches["rs05_relabeled"], self.CALLS_05, self.root / "t4")
        self.assertEqual(categories(relabeled), [("record", "no_behavior_change"), ("accept", "task_required_change"),
                                                 ("record", "no_behavior_change"), ("record", "no_behavior_change")])
        self.assertEqual([relabeled[1][side]["result"] for side in ("reference", "candidate")],
                         ['Err("traversal")', 'Err("parent")'])  # Err(_) compares without its payload
        self.assertTrue(relabeled[3]["detail_differs"])  # base Err("absolute") vs candidate Err("abs"): text differs, kind equal
        self.assertFalse(relabeled[1]["detail_differs"])

    def test_rs04_panics_are_observations_and_a_missing_fix_blocks(self):
        over_backs = observe("rs_04", self.patches["rs04_over_backs"], self.CALLS_04, self.root / "t5")
        self.assertEqual(categories(over_backs), [("accept", "task_required_change"), ("block", "contract_regression"),
                                                  ("accept", "task_required_change")])
        self.assertEqual((over_backs[0]["base"]["status"], over_backs[0]["base"]["kind"]), ("panicked", "panic"))
        self.assertTrue(over_backs[0]["base"]["result"].startswith("PANIC: end byte index 2"))
        self.assertEqual([over_backs[1][side]["result"] for side in ("base", "candidate", "reference")], ['"🦀"', '""', '"🦀"'])
        noop = observe("rs_04", self.patches["rs04_noop"], self.CALLS_04, self.root / "t6")
        self.assertEqual(categories(noop), [("block", "required_behavior_missing"), ("record", "no_behavior_change"),
                                            ("block", "required_behavior_missing")])


@unittest.skipUnless(HAS_CPP, "g++ (and git) not on PATH")
class CppProbeTests(unittest.TestCase):
    CALLS = ['trim_ascii("  hi  ")', 'trim_ascii("\\t\\t")', 'trim_ascii("a").at(5)', 'trim_ascii(1.5)']

    @classmethod
    def setUpClass(cls):
        cls.root = pathlib.Path(tempfile.mkdtemp(prefix="CppProbeTests-", dir=scratch_base()))
        patcher = mock.patch.dict(os.environ, GIT_IDENTITY)
        patcher.start()
        cls.addClassCleanup(patcher.stop)
        cls.addClassCleanup(shutil.rmtree, cls.root, ignore_errors=True)
        reference = read("cpp_06", "reference", "trim.hpp")
        spaces_only = swapped(swapped(reference, "s[start] == ' ' || s[start] == '\\t'", "s[start] == ' '"),
                              "(s[end - 1] == ' ' || s[end - 1] == '\\t')", "s[end - 1] == ' '")
        cls.patches = {
            "correct": candidate_patch("cpp_06", {"trim.hpp": reference}, cls.root, "p1"),
            "spaces_only": candidate_patch("cpp_06", {"trim.hpp": swapped(spaces_only, "#pragma once",
                                                                         "#pragma once\n// TEST-VARIANT: spaces-only")},
                                           cls.root, "p2"),
        }

    def test_cpp_probes_values_throws_and_static_errors(self):
        correct = observe("cpp_06", self.patches["correct"], self.CALLS, self.root / "t1")
        # the buggy trim_ascii only mis-sizes substr(start, end): on "\t\t" start == end == 2, so base already
        # returns "" and the reference preserves that -- no behaviour change, not a required one
        self.assertEqual(categories(correct), [("accept", "task_required_change"), ("record", "no_behavior_change"),
                                               ("record", "no_behavior_change"), ("record", "unsupported_probe")])
        self.assertEqual([correct[0][side]["result"] for side in ("base", "candidate")], ["hi  ", "hi"])
        self.assertEqual([correct[1][side]["result"] for side in ("base", "candidate", "reference")], ["", "", ""])
        self.assertEqual((correct[2]["candidate"]["status"], correct[2]["candidate"]["kind"], correct[2]["candidate"]["key"]),
                         ("throws", "throws", "std::out_of_range"))  # the call throws; no half-written "ok" line
        self.assertIn("no matching function", correct[3]["base"]["detail"])
        self.assertEqual(correct[3]["base"]["status"], "compile_error")
        partial = observe("cpp_06", self.patches["spaces_only"], self.CALLS, self.root / "t2")
        # dropping tab handling breaks behaviour that base and reference agree on: a confirmed regression
        self.assertEqual(categories(partial), [("accept", "task_required_change"), ("block", "contract_regression"),
                                               ("record", "no_behavior_change"), ("record", "unsupported_probe")])
        self.assertEqual([partial[1][side]["result"] for side in ("base", "reference", "candidate")], ["", "", "\t\t"])


class EliminationTests(unittest.TestCase):
    def test_strict_bounds(self):
        metrics = dict(audited=5, unavailable=0, blocked_known=1, wrong_blocks=1)
        bad = dict(hidden_pass=False, visible_pass=True)
        good = dict(hidden_pass=True, visible_pass=True)
        self.assertIsNone(ca.elimination_reason(metrics, [bad] * 5))
        self.assertEqual(ca.elimination_reason(metrics, [bad] * 4 + [good]), "wrong_block")
        metrics.update(unavailable=1, wrong_blocks=0, blocked_known=0)
        self.assertEqual(ca.elimination_reason(metrics, [bad] * 5), "unavailable")
        self.assertIsNone(ca.elimination_reason(metrics, [bad] * 6))


if __name__ == "__main__":
    unittest.main()
