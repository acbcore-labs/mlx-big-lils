"""Fixed Python runner for 2–4 data-only examples. No model code is evaluated."""
import importlib.util
import inspect
import json
import math
from pathlib import Path
import sys


def unique_pairs(items):
    obj = dict(items)
    if len(obj) != len(items):
        raise ValueError("duplicate field")
    return obj


def value(x, depth=0):
    if depth > 12:
        raise ValueError("probe value too deeply nested")
    if isinstance(x, (list, tuple)):
        return [value(item, depth + 1) for item in x]
    if type(x) is dict and all(type(key) is str for key in x):
        return {key: value(item, depth + 1) for key, item in x.items()}
    if x is None or type(x) in (str, bool, int) or (type(x) is float and math.isfinite(x)):
        return x
    raise ValueError("expected finite JSON data")


def canonical(x):
    return json.dumps(value(x), sort_keys=True, allow_nan=False)


def parse(text):
    cases = json.loads(text, object_pairs_hook=unique_pairs)
    if type(cases) is not list or not 2 <= len(cases) <= 4:
        raise ValueError("expected two to four cases")
    seen = set()
    for c in cases:
        if type(c) is not dict or set(c) - {"args", "kwargs", "expected", "raises"}:
            raise ValueError("invalid fields")
        if type(c.get("args")) is not list or type(c.get("kwargs", {})) is not dict:
            raise ValueError("invalid arguments")
        if ("expected" in c) == ("raises" in c):
            raise ValueError("choose expected or raises")
        if "raises" in c and c["raises"] not in ("ValueError", "TypeError", "KeyError", "IndexError"):
            raise ValueError("unsupported exception")
        canonical(c)
        key = canonical([c["args"], c.get("kwargs", {})])
        if key in seen:
            raise ValueError("duplicate inputs")
        seen.add(key)
    return cases


def check(function, cases):
    for c in cases:
        try:
            actual = function(*c["args"], **c.get("kwargs", {}))
        except Exception as exc:
            if type(exc).__name__ != c.get("raises"):
                return False
        else:
            if "expected" not in c or canonical(actual) != canonical(c["expected"]):
                return False
    return True


if __name__ == "__main__":
    path, name, data = json.loads(Path(".mlx_probe.json").read_text())
    cases = parse(data)
    sys.path.insert(0, str(Path.cwd()))
    spec = importlib.util.spec_from_file_location("_subject", path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    target = getattr(module, name)
    for case in cases:
        inspect.signature(target).bind(*case["args"], **case.get("kwargs", {}))
    matched = check(target, cases)
    print("mlx_probe_match" if matched else "mlx_probe_mismatch")
