"""Explicit foreground sessions only. The offline entry points never import this module."""
from contextlib import contextmanager
import fcntl
import os
from pathlib import Path
import re
import shutil
import signal
import socket
import subprocess
import tempfile
import time

from inputs import (BASE, CONFIG, PORT, PYTHON, ROOT, STORE, SUITE, V2_SHA256, encode, output,
                    require, safe, sample, save, sha, sources)
from metrics import stop_reason
from restrict import stage
from trials import freeze, options, perform, read, report, restore


def build(folder, binary):
    with tempfile.TemporaryDirectory() as tmp:
        tree = Path(tmp)
        if binary == "baseline":
            archive = subprocess.check_output(["git", "archive", BASE, "mlx-swarm"], cwd=ROOT)
            subprocess.run(["tar", "-xf", "-"], cwd=tree, input=archive, check=True)
        else:
            shutil.copytree(ROOT/"mlx-swarm", tree/"mlx-swarm", ignore=shutil.ignore_patterns("target", ".git"))
        subprocess.run(["cargo", "build", "--offline", "--locked", "--release", "-j", "2",
                        "--target-dir", tree/"target"], cwd=tree/"mlx-swarm", check=True)
        shutil.copy2(tree/"target/release/mlx-swarm", folder/binary)


def create(name):
    choices = [options(arm) for arm in CONFIG["experiments"][name]]
    folder = Path(tempfile.mkdtemp(dir=STORE, prefix=name+"-"))
    print("Run", folder, flush=True)
    for suite in sorted({c["suite"] for c in choices}):
        stage(SUITE, folder/suite, expected=V2_SHA256, contracts=suite == "examples")
    for binary in sorted({c["binary"] for c in choices}):
        build(folder, binary)
    freeze(folder, name)
    return folder


def no_server():
    running = output("ps", "-ax", "-o", "comm=", "-o", "args=")
    require(not any(re.search(r"(?:^|\s|/)(?:swarm_server\.py|mlx_lm\.server|mlx_lm server)(?:\s|$)", line)
                    for line in running.splitlines() if "python" in line.lower() or "mlx_lm" in line.split()[0]),
            "another model server is already active")
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", PORT))


@contextmanager
def server(folder, model, index, ready):
    no_server()
    require(ready(sample()), "resource stop before server launch")
    env = {k: v for k, v in os.environ.items() if k in ("HOME", "PATH", "TMPDIR", "LANG")}
    env.update(HF_HUB_OFFLINE="1", TRANSFORMERS_OFFLINE="1", HF_HUB_DISABLE_TELEMETRY="1")
    cmd = [PYTHON, "-B", ROOT/"scripts/swarm_server.py", "--host", "127.0.0.1", "--port", str(PORT),
           "--model", model["path"], "--prompt-cache-size", "2"]
    with (folder/f"server-{index}.log").open("x") as log:
        proc = subprocess.Popen(cmd, cwd=folder, env=env, stdout=log, stderr=log, start_new_session=True)
        try:
            for _ in range(90):
                require(proc.poll() is None, "model server exited during startup")
                require(ready(sample()), "resource stop during server startup")
                try:
                    with socket.create_connection(("127.0.0.1", PORT), timeout=.5):
                        break
                except OSError:
                    time.sleep(1)
            else:
                raise TimeoutError("model server startup timeout")
            yield proc
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=8)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()


def run(name=None, folder=None, *, wall_power=False, battery_four=False):
    require(wall_power != battery_four, "confirm wall power explicitly")
    require(not battery_four or (name == "baseline" and folder is None),
            "battery exception limited to a new four-trial baseline")
    receipt = read(STORE/"offline.json")
    require(receipt["outcome"] == "PASS" and receipt["sources"] == sha(encode(sources())),
            "run make capability-offline for these sources first")
    first = sample()

    def ready(s):
        return s["ac"] == first["ac"] and safe(dict(s, ac=s["ac"] or battery_four))

    require(ready(first), f"power, swap or pressure stop {first}")
    with (STORE/"lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        no_server()
        folder = folder.resolve() if folder else create(name)
        require(folder.parent == STORE, "use a campaign run directory")
        spec, state, rows = restore(folder)
        if stop_reason(rows) or len(rows) == len(spec["order"]):
            return report(folder)
        start = time.monotonic()
        session = dict(start=time.time(), before=first, offset=len(rows), battery_exception=battery_four)
        state["sessions"].append(session)
        save(folder/"checkpoint.json", state)
        stopping = []
        # Finish the current receipt on a cooperative stop. Never interrupt
        # checkout cleanup or let a new task start after a stop request.
        def stop(signum, frame):
            stopping.append(signum)
        handlers = {sig: signal.signal(sig, stop) for sig in (signal.SIGINT, signal.SIGTERM)}
        try:
            with server(folder, spec["model"], len(state["sessions"]), ready) as proc:
                while len(rows) < len(spec["order"]):
                    if stopping or time.monotonic()-start + 100 > CONFIG["session_seconds"]:
                        session["stop"] = "manual or session limit"
                        break
                    before = sample()
                    if not ready(before):
                        session["stop"] = "resource limit"
                        break
                    require(proc.poll() is None, "model server stopped")
                    row = perform(folder, spec, state, before, sample)
                    rows.append(row)
                    print(row["task_id"], row["arm"], row["failure_stage"], row["elapsed_s"],
                          row["samples"][-1], flush=True)
                    if stop_reason(rows) or not ready(row["samples"][-1]) or (battery_four and len(rows) >= 4):
                        session["stop"] = stop_reason(rows) or "resource or trial limit"
                        break
        finally:
            for sig, handler in handlers.items():
                signal.signal(sig, handler)
            session.update(elapsed_s=time.monotonic()-start, completed=len(rows)-session["offset"])
            save(folder/"checkpoint.json", state)
            save(folder/"decision.json", report(folder))
        return report(folder)
