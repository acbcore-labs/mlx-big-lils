#!/usr/bin/env python3
"""Cross-repo contracts: what Counterfield's launcher, adapter and replay hold on this repo.

Counterfield (``~/Projects/Counterfield``) drives this checkout through three surfaces and
freezes all of them for a whole experiment series:

1. ``counterfield/worker.py::mlx`` runs the release binary with an exact argv, a minimal
   environment and a loopback model, then reads one field set from the run report.
2. ``research/pilot.py`` invokes ``scripts/pilot_e2e.sh <profile> <mode>`` and
   ``benchmarks/pilot-24/export_counterfield.py`` with an exact flag set, requiring
   byte-identical replays and an execution-count match.
3. Its reader rejects unknown export schemas and unknown record/field shapes, so the
   archived ``mlx-swarm-export/1`` bytes are a compatibility pin.

These tests re-state each contract from this side so drift fails here first. The adapter
test runs the real binary against a loopback mock (no Counterfield import); the replay
tests skip when the Counterfield checkout or the archived experiment is absent.
Disposable artifacts go under the project scratch directory.

  python3 -B -m unittest benchmarks/pilot-24/test_contracts.py -v
"""

import dataclasses
import hashlib
import http.server
import json
import os
import pathlib
import shlex
import shutil
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest import mock

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import calibrate_auditor as ca  # noqa: E402
import export_counterfield as ec  # noqa: E402

REPO_ROOT = ca.REPO_ROOT
BINARY = REPO_ROOT / "mlx-swarm/target/release/mlx-swarm"
MLX_RS = REPO_ROOT / "mlx-swarm" / "src" / "mlx.rs"
COUNTERFIELD = pathlib.Path.home() / "Projects" / "Counterfield"
ZAJ_RESULTS = REPO_ROOT / ".mlx-swarm" / "experiments" / "solo-9b.zAJP06Vc" / "results"
ZAJ_EXPORT = ZAJ_RESULTS / "counterfield" / "export.jsonl"
SCRATCH_ROOT = pathlib.Path(os.environ.get("MLX_BIG_LILS_SCRATCH")
                            or pathlib.Path.home() / "Projects/acbcore-labs/ScratchDirs/mlx-big-lils")

# research/pilot.py JOBS: (profile, mode) pairs in collection order.
CF_JOBS = [("solo-12b", "full"), ("solo-9b", "full"), ("solo-9b", "reverse"),
           ("solo-12b", "reverse"), ("solo-9b", "policy-smoke"), ("solo-9b", "observe"),
           ("solo-9b", "policies")]
# Arm names Counterfield's cross-tabs join on, per e2e mode.
CF_ARMS = {
    "full": ["single", "adaptive"],
    "reverse": ["adaptive", "single"],
    "policy-smoke": ["single", "adaptive", "observe"],
    "observe": ["single", "adaptive", "observe"],
    "policies": ["single", "adaptive", "single_gate", "adaptive_gate", "adaptive_repair", "adaptive_caller"],
}

# counterfield/worker.py::mlx pins for the single-task implement fixture.
TARGET = "def quote(x):\n    return x * 2 + 1"
TASK = ("Return x multiplied by 2 then add 1. Use exactly x * multiplier + offset, even for 0 or 1."
        " Preserve the signature. Only a single return statement. No other code.")
AUDITOR_TRIGGER = "adversarial code auditor"
# The binary pin of the archived golden export (the Dec 20 d940bea build); a fresh export
# necessarily carries the current build's hash, so the golden compare normalizes this field.
GOLDEN_BINARY = "bcbede1a69d8f6c19f4651d2f294bbaa01bf6bfc07cc3229bdc6a5aa72117183"


def scratch(case: unittest.TestCase) -> pathlib.Path:
    root = pathlib.Path(tempfile.mkdtemp(prefix=case.__class__.__name__ + "-", dir=SCRATCH_ROOT / "unittest"))
    case.addCleanup(shutil.rmtree, root, ignore_errors=True)
    return root


class MockModel(http.server.BaseHTTPRequestHandler):
    """Loopback stand-in for mlx_lm.server with Counterfield's scripted fixture replies."""

    def log_message(self, *args):
        pass

    def reply(self, payload):
        raw = json.dumps(payload).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self):
        self.reply({"object": "list", "data": [{"id": "default_model"}]})

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        system = request["messages"][0]["content"]
        text = "```python\n" + TARGET + "\n```"
        if AUDITOR_TRIGGER in system:
            text = '{"approved":true,"risk_level":"low","findings":[]}'
        self.reply({
            "choices": [{"message": {"content": text}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 30, "completion_tokens": 20},
        })


def serve(case: unittest.TestCase, handler):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    thread = threading.Thread(target=server.serve_forever, args=(0.05,), daemon=True)
    thread.start()
    # Cleanups run LIFO: register join first so shutdown and close happen before the join.
    case.addCleanup(thread.join)
    case.addCleanup(server.server_close)
    case.addCleanup(server.shutdown)
    return server.server_address[1]


class PromptAnchorTests(unittest.TestCase):
    """calibrate_auditor.py extracts the live auditor prompt from mlx.rs by string anchors."""

    def test_extraction_anchors_survive_in_mlx_rs(self):
        text = MLX_RS.read_text(encoding="utf-8")
        self.assertIn("pub fn audit_diff(", text)
        self.assertIn('let sys = "', text)  # the literal must stay a plain double-quoted string
        self.assertIn("fn parse_audit_completion", text)

    def test_extracted_prompt_carries_the_mock_trigger_and_contract(self):
        system = ca.extract_auditor_prompt(MLX_RS)["system"]
        self.assertTrue(system.startswith("You are a strict adversarial code auditor"), system[:80])
        self.assertIn(AUDITOR_TRIGGER, system)
        self.assertIn('"approved"', system)

    def test_user_fragments_still_match_the_source(self):
        text = MLX_RS.read_text(encoding="utf-8")
        for fragment in ca.AUDIT_USER_FRAGMENTS:
            self.assertIn(fragment, text, fragment)


class LauncherContractTests(unittest.TestCase):
    """research/pilot.py starts exactly these jobs; the dry-runs pin their argv shape."""

    def test_every_counterfield_job_dry_runs_with_its_arms(self):
        for profile, mode in CF_JOBS:
            with self.subTest(job=f"{profile} {mode}"):
                proc = subprocess.run(
                    ["scripts/pilot_e2e.sh", profile, mode, "--dry-run"],
                    cwd=REPO_ROOT, capture_output=True, text=True, timeout=60)
                self.assertEqual(proc.returncode, 0, proc.stderr)
                lines = proc.stdout.splitlines()
                self.assertEqual(lines[0], profile)
                for arm in CF_ARMS[mode]:
                    self.assertTrue(any(line.startswith(f"{arm}:") for line in lines),
                                    f"arm {arm} missing from dry-run output:\n{proc.stdout}")

    def test_e4_launcher_only_dry_runs_when_requested(self):
        root = scratch(self)
        scripts = root / "scripts"
        scripts.mkdir()
        launcher = scripts / "pilot_calibrate.sh"
        shutil.copy(REPO_ROOT / "scripts" / launcher.name, launcher)
        (root / "pilot_runs.jsonl").touch()
        stub = root / "python3"
        stub.write_text("""#!/bin/bash
echo "$@"
while [[ $1 != --out-dir ]]; do shift || exit 1; done
mkdir -p "$2"
touch "$2/CALIBRATION_SCORECARD.md"
""")
        stub.chmod(0o700)
        env = dict(os.environ, PATH=f"{root}:{os.environ['PATH']}",
                   CALIBRATION_EXPERIMENT=str(root))
        for flags in ([], ["--dry-run"]):
            proc = subprocess.run(["bash", launcher, "solo-9b", "e4", *flags],
                                  env=env, capture_output=True, text=True, timeout=10)
            self.assertEqual(proc.returncode, 0, proc.stderr)
            self.assertIn("--mode e4", proc.stdout)
            self.assertEqual(proc.stdout.split().count("--dry-run"), len(flags))

    def test_calibration_launcher_passes_the_stop_eliminated_flag_through(self):
        """Counterfield's roadmap step 2 runs `pilot_calibrate.sh solo-9b both --stop-eliminated`;
        the dry-run validates the same flag set offline on one task's pairs."""
        if not ZAJ_RESULTS.is_dir():
            self.skipTest("archived solo-9b.zAJP06Vc results absent")
        out = scratch(self) / "calibration"
        proc = subprocess.run(
            [sys.executable, "-u", "benchmarks/pilot-24/calibrate_auditor.py",
             "--experiment-dir", str(ZAJ_RESULTS), "--out-dir", str(out), "--mode", "both",
             "--dry-run", "--tasks", "py_06", "--stop-eliminated"],
            cwd=REPO_ROOT, capture_output=True, text=True, timeout=300)
        self.assertEqual(proc.returncode, 0, proc.stderr[-2000:])
        manifest = json.loads((out / "calibration_manifest.json").read_text(encoding="utf-8"))
        self.assertTrue(manifest["dry_run"])
        self.assertTrue(manifest["stop_eliminated"])
        self.assertEqual(manifest["eliminated"], {})


@unittest.skipUnless(BINARY.is_file(), "release binary not built; run make build")
class AdapterContractTests(unittest.TestCase):
    """The exact process Counterfield's worker adapter runs, asserted from this side."""

    def test_single_observe_run_matches_the_worker_adapter_fixture(self):
        root = scratch(self)
        repo = root / "repo"
        repo.mkdir()
        port = serve(self, MockModel)
        env = {
            "PATH": os.environ["PATH"],
            "HOME": str(root),
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_AUTHOR_NAME": "test", "GIT_AUTHOR_EMAIL": "test@example.invalid",
            "GIT_COMMITTER_NAME": "test", "GIT_COMMITTER_EMAIL": "test@example.invalid",
        }

        def run(*args):
            subprocess.run(args, cwd=repo, env=env, check=True, stdout=subprocess.DEVNULL)

        source = repo / "solution.py"
        source.write_text(TARGET.splitlines()[0] + "\n    raise NotImplementedError\n")
        run("git", "init", "-q")
        run("git", "add", "solution.py")
        run("git", "commit", "-qm", "Seed local exercise")
        oracle = root / "check.py"
        oracle.write_text(
            "import ast, pathlib, sys\np = pathlib.Path('solution.py')\n"
            "if p.is_symlink() or p.stat().st_size > 4096: sys.exit(1)\n"
            f"sys.exit(ast.dump(ast.parse(p.read_text())) != ast.dump(ast.parse({TARGET!r})))\n"
        )
        argv = [
            str(BINARY), "run",
            "--repo", str(repo),
            "--file", "solution.py",
            "--task", TASK,
            "--oracle", shlex.join([sys.executable, "-I", str(oracle)]),
            "--offline",
            "--strategy", "single",
            "--no-planner",
            "--no-auto-tier",
            "--audit-policy", "observe",
            "--workers", "1",
            "--max-repairs", "1",
            "--budget-seconds", "90",
            "--budget-tokens", "2048",
            "--apply",
            "--deep-url", f"127.0.0.1:{port}",
            "--fast-url", f"127.0.0.1:{port}",
        ]
        proc = subprocess.run(argv, cwd=repo, env=env, capture_output=True, text=True, timeout=180)
        self.assertEqual(proc.returncode, 0,
                         f"exit={proc.returncode}\nstdout tail: {proc.stdout[-1500:]}\nstderr tail: {proc.stderr[-1500:]}")
        reports = list((repo / ".mlx-swarm/reports").glob("*.json"))
        self.assertEqual(len(reports), 1)
        info = json.loads(reports[0].read_text(encoding="utf-8"))

        # worker.py raises unless solved and applied, then reads exactly this field set.
        self.assertTrue(info["solved"], proc.stdout[-800:])
        self.assertTrue(info["applied"])
        identity = ("candidate_rev", "patch_sha256", "base_tree")
        evidence = {key: info.get(key) for key in (*identity, "completion_tokens")}
        self.assertEqual(evidence["candidate_rev"], "c1")
        self.assertEqual(len(evidence["patch_sha256"]), 64)
        self.assertRegex(evidence["base_tree"], r"^[0-9a-f]{40}$")
        self.assertIsInstance(evidence["completion_tokens"], int)
        self.assertGreater(evidence["completion_tokens"], 0)
        self.assertEqual(source.read_text(encoding="utf-8").strip(), TARGET)

        # Observe records the revision-bound vote, then reports enforcement disabled.
        self.assertEqual(info["audit"], "disabled")
        audits = [event for event in info["events"] if event["event"] == "winner_audit"
                  and all(event.get(key) == evidence[key] for key in identity)]
        self.assertEqual(len(audits), 1)
        self.assertEqual(audits[0]["status"], "approved")


def sha256_file(path: pathlib.Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


class ExportGoldenTests(unittest.TestCase):
    """The archived v1 export is the compatibility pin; the replay path is Counterfield's own."""

    def setUp(self):
        if not (ZAJ_RESULTS.is_dir() and ZAJ_EXPORT.is_file() and BINARY.is_file()):
            self.skipTest("archived solo-9b.zAJP06Vc export or release binary absent")
        self.out = scratch(self)
        self.pinned = self.pinned_binary()

    def pinned_binary(self) -> pathlib.Path:
        """The binary the archived receipts pin: the current build if it matches, else a
        scratch git worktree rebuilt offline at the recorded revision."""
        meta = json.loads((ZAJ_RESULTS / "experiment.json").read_text(encoding="utf-8"))
        pin = meta["binary_sha256"]
        if sha256_file(BINARY) == pin:
            return BINARY
        work = self.out / "pinned-src"
        subprocess.run(["git", "worktree", "add", "--detach", str(work), meta["revision"]],
                       cwd=REPO_ROOT, check=True, capture_output=True, timeout=60)
        self.addCleanup(subprocess.run, ["git", "worktree", "remove", "--force", str(work)],
                        cwd=REPO_ROOT, capture_output=True, timeout=60)
        build = subprocess.run(["cargo", "build", "--release", "--offline"],
                               cwd=work / "mlx-swarm", capture_output=True, text=True, timeout=300)
        built = work / "mlx-swarm/target/release/mlx-swarm"
        if build.returncode != 0 or not built.is_file() or sha256_file(built) != pin:
            self.skipTest(f"pinned binary {pin[:12]} not reproducible at {meta['revision'][:12]} "
                          f"(toolchain changed?); build rc={build.returncode}")
        return built

    def export(self, dest: pathlib.Path, extra: list[str]) -> None:
        proc = subprocess.run(
            [sys.executable, "benchmarks/pilot-24/export_counterfield.py", str(ZAJ_RESULTS),
             "--binary", str(self.pinned), "--out", str(dest), *extra],
            cwd=REPO_ROOT, capture_output=True, text=True, timeout=300)
        self.assertEqual(proc.returncode, 0, proc.stderr[-2000:])

    def test_fresh_export_equals_stored_bytes_exactly(self):
        """Same exporter schema, same archived receipts, rebuilt pinned binary: byte equality."""
        fresh = self.out / "export.jsonl"
        self.export(fresh, [])
        fresh_bytes = fresh.read_bytes()
        headers = [json.loads(line) for line in fresh_bytes.decode().splitlines()
                   if json.loads(line)["record"] == "run"]
        self.assertEqual({header["binary_sha256"] for header in headers}, {GOLDEN_BINARY})
        self.assertEqual(fresh_bytes, ZAJ_EXPORT.read_bytes())

    @unittest.skipUnless(COUNTERFIELD.is_dir(), "Counterfield checkout absent")
    def test_counterfield_replay_is_deterministic_and_counts_35_runs(self):
        """research/pilot.py::replay with its exact flags: byte-identical repeat, count match."""
        votes_rule = None
        sums = []
        for name in ("first", "repeat"):
            dest = self.out / name
            dest.mkdir()
            self.export(dest / "export.jsonl", [
                "--counterfield-root", str(COUNTERFIELD),
                "--recommendations-out", str(dest / "votes.json"),
                "--crosstab-out", str(dest / "crosstab.json"),
            ])
            votes = json.loads((dest / "votes.json").read_text(encoding="utf-8"))
            votes_rule = votes_rule or votes[0]["rule"]
            arms = json.loads((dest / "crosstab.json").read_text(encoding="utf-8"))["by_arm"]
            sums.append(sum(arm["runs"] for arm in arms.values()))
            if name == "first":
                first = {file: (dest / file).read_bytes() for file in ("export.jsonl", "votes.json", "crosstab.json")}
        for file, payload in first.items():
            self.assertEqual((self.out / "repeat" / file).read_bytes(), payload, file)
        self.assertEqual(votes_rule, "winner-review-v1")
        self.assertEqual(sums, [35, 35])

    @unittest.skipUnless(COUNTERFIELD.is_dir(), "Counterfield checkout absent")
    def test_ledger_replays_through_counterfields_reference_reducer(self):
        """The ledger must satisfy Counterfield's own input law: kinds, monotone clock,
        prefix-invariant votes, unique milestones — proven with their Reducer."""
        sys.path.insert(0, str(COUNTERFIELD / "research"))
        try:
            import replay as cf_replay  # noqa: PLC0415
        finally:
            sys.path.pop(0)
        ledger = self.out / "ledger.jsonl"
        header = ec.export_ledger(ZAJ_RESULTS, REPO_ROOT / "benchmarks/pilot-24", self.pinned, ledger)
        rows = [json.loads(line) for line in ledger.read_text(encoding="utf-8").splitlines()][1:]
        self.assertEqual(header["rows"], len(rows))
        value_field = {"start": "signature", "charge": "units", "verified": "check_id", "result": "result"}
        deliveries = [
            (row["seq"], row["accepted_ms"], row["task_revision"], row["kind"], row[value_field[row["kind"]]])
            for row in rows
        ]
        votes = cf_replay.replay(deliveries)
        start_seqs = {row["seq"] for row in rows if row["kind"] == "start"}
        self.assertTrue(all(vote.seq in start_seqs for vote in votes))
        for n in (0, 1, 7, len(deliveries)):
            with self.subTest(prefix=n):
                self.assertEqual(cf_replay.replay(deliveries[:n]), votes[: len(cf_replay.replay(deliveries[:n]))])
        seen = set()
        for row in rows:
            if row["kind"] == "verified":
                key = (row["task_revision"], row["check_id"])
                self.assertNotIn(key, seen, "milestone repeated in one domain")
                seen.add(key)
        self.assertGreater(len(votes), 0, "archived screens still vote from verification starts")
