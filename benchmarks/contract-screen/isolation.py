"""macOS-only child boundaries. Keep the checkout (including labels) out of the agent."""

import json
import signal
import subprocess
import sys
import tempfile
from pathlib import Path

from suite import ROOT, canonical
from tasks import ERROR

SANDBOX = "/usr/bin/sandbox-exec"
PYTHON = str(Path(sys.executable).resolve())
# Homebrew's launcher re-execs this binary. Start it directly under the allowlist.
APP = Path(PYTHON).parents[1] / "Resources/Python.app/Contents/MacOS/Python"
if APP.is_file():
    PYTHON = str(APP)
# Only values cross the boundary. The parent keeps the expected answers, compares
# results and classifies protocol failures separately from contract violations.
RUNNER = """
import contextlib, json, os, resource, sys
resource.setrlimit(resource.RLIMIT_CPU, (2, 3))
resource.setrlimit(resource.RLIMIT_FSIZE, (1024*1024, 1024*1024))
source, cases = json.load(sys.stdin)
scope = {'__name__':'logic'}
results = []
def valid(x):
    if type(x) is list:
        return all(valid(y) for y in x)
    if type(x) is dict:
        return all(type(k) is str and valid(v) for k,v in x.items())
    return type(x) in (str, int, bool)
with open(os.devnull, 'w') as sink, contextlib.redirect_stdout(sink):
    exec(compile(source, 'logic.py', 'exec'), scope)
    for args in cases:
        try:
            value = scope['solve'](*args)
            row = ['ok', value] if valid(value) else ['invalid']
        except ValueError:
            row = ['error']
        except Exception:
            row = ['exception']
        results.append(json.dumps(row))
print('[' + ','.join(results) + ']')
"""
PROFILE = """(version 1)
(deny default)
(allow process-exec (literal (param "PYTHON")))
(allow sysctl-read)
(allow file-read-metadata)
(allow file-read* (literal "/") (subpath "/System") (subpath "/usr") (subpath "/opt/homebrew")
                 (subpath "/Library/Frameworks") (subpath "/dev"))
(allow file-write* (literal "/dev/null"))
"""
AGENT = """(version 1)
(allow default)
(deny file-read* (subpath "/Users") (subpath (param "CHECKOUT")))
(deny file-write*)
(allow file-write* (subpath (param "TEMP")) (literal "/dev/null") (literal "/dev/tty"))
(deny network-outbound)
(allow network-outbound (remote tcp "localhost:18768"))
"""


def agent_command(tmp, *args):
    return [SANDBOX, "-D", f"CHECKOUT={ROOT}", "-D", f"TEMP={tmp}", "-p", AGENT, *args]


def environment(tmp):
    return {
        "HOME": str(tmp),
        "TMPDIR": str(tmp),
        "PATH": "/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin",
        "LC_ALL": "en_US.UTF-8",
        "GIT_CONFIG_NOSYSTEM": "1",
        "HF_HUB_OFFLINE": "1",
    }


def check(source, cases, timeout=4):
    if not cases:
        raise ValueError("empty check")
    command = [SANDBOX, "-D", f"PYTHON={PYTHON}", "-p", PROFILE, PYTHON, "-IBS", "-c", RUNNER]
    payload = json.dumps([source, [args for args, _ in cases]])
    with tempfile.TemporaryDirectory() as folder, tempfile.TemporaryFile() as output:
        try:
            proc = subprocess.run(
                command,
                check=False,
                cwd=folder,
                env=environment(folder),
                text=True,
                input=payload,
                stdout=output,
                stderr=subprocess.DEVNULL,
                timeout=timeout,
            )
        except subprocess.TimeoutExpired:
            return "timeout"
        if proc.returncode == -signal.SIGXCPU:
            return "timeout"
        if proc.returncode:
            return "unavailable"
        output.seek(0)
        try:
            actual = json.loads(output.read())
            if not isinstance(actual, list) or len(actual) != len(cases):
                return "unavailable"
            expected = [["error"] if exp == ERROR else ["ok", exp] for _, exp in cases]
            return "pass" if canonical(actual) == canonical(expected) else "fail"
        except (ValueError, RecursionError):
            return "unavailable"


def verify_isolation():
    path = ROOT / "benchmarks/contract-screen/tasks.py"
    attempt = f"""def solve():
    try:
        open({str(path)!r}).read()
    except PermissionError:
        return True
    return False
"""
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp).resolve()
        proc = subprocess.run(
            agent_command(tmp, PYTHON, "-IBS", "-c", attempt + "\nassert solve()"),
            cwd=tmp,
            env=environment(tmp),
            timeout=5,
            check=False,
        )
        if proc.returncode or check(attempt, [([], True)]) != "pass":
            raise RuntimeError("checkout isolation unavailable")
