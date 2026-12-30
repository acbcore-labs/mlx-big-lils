"""Run a release CLI against a loopback reference server. No model scores."""
import argparse
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
from pathlib import Path
import tempfile
from threading import Thread

from audit import ROOT, require
from check_results import check_report
from prepare import HERE, PINS, SUITE_SHA256, V2_SHA256, extract
from restrict import stage
from run_pilot import run_task


class Reference(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    @staticmethod
    def check_worker(s, system, req):
        require(s.task["prompt"] in system and "test_visible.py" in system
                and "Traceback" in system and "EDITABLE REGION" in system
                and "Mandatory invariants:" not in system and req["max_tokens"] == 1536,
                "incorrect worker context")

    def do_POST(self):
        s = self.server
        req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        system, user = (m["content"] for m in req["messages"])
        if "independent behavioral examples" in system:
            s.calls.append("probe")
            require(user == f"Task:\n{s.task['prompt']}\nSignature:\n{s.answer.splitlines()[0]}",
                    "extra information in independent query")
            require("test_visible" not in system and "READ-ONLY" not in system, "leaked test or source")
            answer = json.dumps(s.examples)
        else:
            s.calls.append("worker")
            if s.repair and len(s.calls) == 2:
                require("AssertionError" in system + user and "active.clear()" not in system + user,
                        "missing assertion or stale draft in retry")
            else:
                self.check_worker(s, system, req)
            body = s.answer
            if s.repair and len(s.calls) == 1:
                body = body.replace("active.pop(ref, None)", "active.clear()")
                require(body != s.answer, "missing negative control")
            answer = "<think>control</think>\n" + chr(96)*3 + "python\n" + body + "\n" + chr(96)*3
        # Synthetic usage checks the receipt plumbing only.
        data = json.dumps(dict(choices=[dict(message=dict(content=answer), finish_reason="stop")],
                               usage=dict(prompt_tokens=200, completion_tokens=100))).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def run(server, suite, roots, task, mismatch=False, repair=False):
    server.repair = repair
    binary = ROOT / "mlx-swarm/target/release/mlx-swarm"
    url = f"127.0.0.1:{server.server_port}"
    project = task["project"]
    name = task["task_id"].split("_", 1)[1]
    server.task = task
    server.answer = extract(roots[project], PINS[project], task["source"], name)[name]
    server.calls = []
    flags = ["--strategy", "single", "--apply", "--no-auditor", "--no-auto-tier",
             "--deep-url", url, "--fast-url", url, "--budget-tokens", "4096" if repair else "2048",
             "--max-repairs", "2" if repair else "1", "--edit-mode", "function", "--recovery-policy", "clean"]
    if name == "vote":
        flags.append("--spec-probe")
        server.examples = [
            dict(args=[True, 7, 6, [5, 3, 3]],
                 expected=dict(holds=True, observed=7, threshold=6,
                               supporting_seqs=[5, 3] if mismatch else [3, 5])),
            dict(args=[False, 1, 3, []],
                 expected=dict(holds=False, observed=1, threshold=3, supporting_seqs=[])),
        ]
    log = suite.parent / ("negative" if mismatch else "positive") / (task["task_id"] + ".log")
    row = run_task(str(binary), "control", flags, task, 25, log, suite, True)
    report = json.loads(log.with_suffix(".json").read_text())
    check_report(row, report, flags)
    expected = ["worker", "probe"] if name == "vote" else ["worker"]
    require(server.calls == (["worker", "worker"] if repair else expected),
            f"unexpected calls {server.calls} for {task['task_id']}")
    require(row["located_all"] and row["verified_solve"] != mismatch, f"control failed: {task['task_id']}")
    if mismatch:
        require(row["verdict"] == "abstained" and row["last_error"] == "probe_mismatch"
                and not row["files_changed"] and row["patch_sha256"], "probe did not abstain safely")
    print(task["task_id"], row["verdict"], flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--contracts", action="store_true")
    parser.add_argument("--v2", action="store_true")
    parser.add_argument("--counterfield", type=Path, default=Path.home() / "Projects/Counterfield")
    parser.add_argument("--sopher", type=Path, default=Path.home() / "Projects/sopher")
    args = parser.parse_args()
    roots = dict(counterfield=args.counterfield, sopher=args.sopher, mlx=ROOT)
    with tempfile.TemporaryDirectory() as tmp, HTTPServer(("127.0.0.1", 0), Reference) as server:
        suite = Path(tmp) / "control"
        stage(HERE / ("local/field-12-v2" if args.v2 else "local/suite"), suite,
              expected=V2_SHA256 if args.v2 else SUITE_SHA256, contracts=args.contracts)
        tasks = json.loads((suite / "manifest.json").read_text())
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            for task in tasks:
                name = task["task_id"]
                run(server, suite, roots, task, repair=args.contracts and name == "sopher_state")
            vote = next(t for t in tasks if t["task_id"] == "counterfield_vote")
            run(server, suite, roots, vote, mismatch=True)
        finally:
            server.shutdown()
            thread.join()


if __name__ == "__main__":
    main()
