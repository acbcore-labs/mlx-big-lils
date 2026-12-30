"""Observe a failed visible Python test in a disposable worktree."""
from collections import deque
import json
from pathlib import Path
import runpy
import sys


def describe(x):
    if x is None or type(x) is bool or (type(x) is int and x.bit_length() <= 64):
        return x
    if type(x) in (tuple, list, set, dict, str, bytes):
        return f"{type(x).__name__}[{len(x)}]"
    return "other"


files = {str(Path(p).resolve()) for p in json.loads(Path(".mlx_probe.json").read_text())}
recent = deque(maxlen=3)


def profile(frame, event, result):
    code = frame.f_code
    if event == "return" and code.co_filename in files and not code.co_name.startswith("<"):
        args = code.co_varnames[:min(code.co_argcount, 5)]
        recent.append(dict(function=code.co_name[:48], line=frame.f_lineno,
                           arguments=[describe(frame.f_locals.get(k)) for k in args],
                           result=describe(result)))


sys.path.insert(0, str(Path.cwd()))
sys.setprofile(profile)
try:
    runpy.run_path("test_visible.py", run_name="__main__")
except AssertionError:
    sys.setprofile(None)
    if recent:
        print("mlx_calls=" + json.dumps(list(recent), separators=(",", ":")))
finally:
    sys.setprofile(None)
