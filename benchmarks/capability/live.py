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
from qualification import PRIVATE, stage_private
from metrics import smoke_stop, stop_reason
from restrict import stage
from trials import freeze, options, perform, planned, read, report, restore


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
    if name in PRIVATE:
        stage_private(folder, name, report)
    for suite in sorted({c["suite"] for c in choices} if name not in PRIVATE else []):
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
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        sock.bind(("127.0.0.1", PORT))


@contextmanager
def server(folder, model, index, ready):
    no_server()
    require(ready(sample()), "resource stop before server launch")
    env = {k: v for k, v in os.environ.items() if k in ("HOME", "PATH", "TMPDIR", "LANG")}
    env.update(CAMPAIGN_DEADLINE_FILE=str(folder/"clock.json"), HF_HUB_OFFLINE="1", TRANSFORMERS_OFFLINE="1", HF_HUB_DISABLE_TELEMETRY="1")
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


def run(name=None, folder=None, *, wall_power=False):
    require(wall_power, "confirm wall power explicitly")
    receipt = read(STORE/"offline.json")
    require(receipt["outcome"] == "PASS" and receipt["sources"] == sha(encode(sources())),
            "run make capability-offline for these sources first")
    first = sample()

    def ready(s):
        return safe(dict(s, swap_gib=0)) if os.environ.get("SWAP_ADVISORY") == "yes" else safe(s)

    require(ready(first), f"power, swap or pressure stop {first}")
    with (STORE/"lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        no_server()
        folder = folder.resolve() if folder else create(name)
        require(folder.parent == STORE, "use a campaign run directory")
        spec, state, rows = restore(folder)
        require(spec["swap_advisory"] == (os.environ.get("SWAP_ADVISORY") == "yes"),
                "resume with the original swap policy")
        stop = stop_reason(rows)
        if spec["name"] in ("smoke", "public-gate"):
            stop = stop or smoke_stop(rows)
        if stop or len(rows) == len(planned(spec, rows)):
            return report(folder)
        start = time.monotonic()
        session_seconds = 600 if spec["name"] in ("smoke", "public-gate") else CONFIG["session_seconds"]
        session = dict(swap_advisory=os.environ.get("SWAP_ADVISORY") == "yes", start=time.time(), before=first, offset=len(rows))
        state["sessions"].append(session)
        save(folder/"checkpoint.json", state)
        stopping = []
        # Finish the current receipt on a cooperative stop. Never interrupt
        # checkout cleanup or let a new task start after a stop request.
        def stop(signum, frame):
            stopping.append(signum)
        handlers = {sig: signal.signal(sig, stop) for sig in (signal.SIGINT, signal.SIGTERM)}
        try:
            def next_model():
                trial = planned(spec, rows)[len(rows)]
                return spec["choices"][trial["arm"]]["model"]
            key = next_model()
            session["model"] = key
            with server(folder, spec["models"][key], len(state["sessions"]), ready) as proc:
                while len(rows) < len(planned(spec, rows)):
                    if key != next_model():
                        session["stop"] = "model boundary"
                        break
                    if stopping or time.monotonic()-start + 100 > session_seconds:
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
                    stop = stop_reason(rows)
                    if spec["name"] in ("smoke", "public-gate"):
                        stop = stop or smoke_stop(rows)
                    if stop or not ready(row["samples"][-1]):
                        session["stop"] = stop or "resource or trial limit"
                        break
        except (ValueError, OSError, KeyError, TypeError, StopIteration, IndexError) as e:
            session["stop"] = str(e)
            if not state["active"]:
                raise
        finally:
            for sig, handler in handlers.items():
                signal.signal(sig, handler)
            session.update(elapsed_s=time.monotonic()-start, completed=len(rows)-session["offset"])
            save(folder/"checkpoint.json", state)
            save(folder/"decision.json", report(folder))
        return report(folder)
