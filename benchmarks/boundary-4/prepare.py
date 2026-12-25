"""Generate a fresh external suite and verify controls before any model draw."""
import json
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
PILOT = HERE.parent / "pilot-24"

# Visible example, literal probes, and separately computed hidden properties.
TASKS = [
    ("rounding", "nearest(n, d)",
     "For integer n and positive integer d return n/d rounded to the nearest integer, ties away from zero. Preserve arbitrary precision.",
     "return n // d",
     "q, r = divmod(abs(n), d)\n    return (-1 if n < 0 else 1) * (q + (2*r >= d))",
     "return (n + d//2) // d",
     "nearest(5, 2) == 3",
     ["nearest(-3, 2) == -2", "nearest(7, 3) == 2", "nearest(10**30+1, 2) == 5*10**29+1"],
     """for d in range(1, 14):
    for n in [*range(-41, 42), 2**100+7, -2**90-3]:
        q = nearest(n, d)
        distance = 2*abs(q*d - n)
        assert type(q) is int and distance <= d
        if distance == d:
            assert abs(q*d) > abs(n)
"""),
    ("clock", "active(start, stop, minute)",
     "Return a bool for membership in the daily interval from start inclusive to stop exclusive, wrapping at midnight. Equal endpoints mean empty. All inputs are integer minutes 0 through 1439.",
     "return start <= minute < stop",
     "return (minute-start) % 1440 < (stop-start) % 1440",
     "return start <= minute < stop if start < stop else minute >= start or minute < stop",
     "active(1400, 30, 5) is True",
     ["active(1439, 2, 0) is True", "active(22, 22, 22) is False", "active(50, 2, 2) is False", "active(3, 4, 3) is True"],
     """for start in (0, 1, 99, 720, 1439):
    for stop in (0, 1, 99, 720, 1439):
        members = set()
        t = start
        while t != stop:
            members.add(t)
            t = (t+1) % 1440
        for minute in range(1440):
            assert active(start, stop, minute) is (minute in members)
"""),
    ("matches", "occurrences(text, token)",
     "Return the integer number of exact substring occurrences, including overlaps. An empty token counts as zero. Both arguments are strings.",
     "return text.count(token)",
     "return sum(text.startswith(token, i) for i in range(len(text))) if token else 0",
     "return sum(text.startswith(token, i) for i in range(len(text)))",
     "occurrences('aaaa', 'aa') == 3",
     ["occurrences('a', '') == 0", "occurrences('ababa', 'aba') == 2", "occurrences('øø', 'ø') == 2"],
     """from itertools import product
for size in range(7):
    for chars in product('aβ', repeat=size):
        s = ''.join(chars)
        for token in ('', 'a', 'aa', 'β', 'βaβ', 'aβ', 'aaaa', 'X'):
            expected = sum(s[i:i+len(token)] == token for i in range(len(s))) if token else 0
            result = occurrences(s, token)
            assert type(result) is int and result == expected
"""),
    ("ranges", "merge(ranges)",
     "Return a sorted list of maximal half-open intervals covering the union of the input list of integer (start, stop) tuples. Merge adjacent intervals, ignore empty intervals and leave the input unchanged. start <= stop.",
     "return sorted(ranges)",
     """out = []
    for a, b in sorted(ranges):
        if a == b:
            continue
        if out and a <= out[-1][1]:
            out[-1] = (out[-1][0], max(b, out[-1][1]))
        else:
            out.append((a, b))
    return out""",
     """out = []
    for a, b in sorted(ranges):
        if out and a <= out[-1][1]:
            out[-1] = (out[-1][0], b)
        else:
            out.append((a, b))
    return out""",
     "merge([(1, 3), (2, 5)]) == [(1, 5)]",
     ["merge([(1, 6), (2, 4)]) == [(1, 6)]", "merge([(3, 3)]) == []",
      "merge([(2, 4), (-1, 2)]) == [(-1, 4)]", "(lambda x: (merge(x), x))([(5,6),(1,2)]) == ([(1,2),(5,6)], [(5,6),(1,2)])"],
     """from itertools import product
pairs = [(a,b) for a in range(-2,3) for b in range(a,3)]
for sample in [(), *product(pairs, repeat=3)]:
    data = list(sample)
    out = merge(data)
    assert data == list(sample) and isinstance(out, list)
    assert all(type(p) is tuple and len(p)==2 and p[0]<p[1] for p in out)
    assert all(left[1]<right[0] for left,right in zip(out,out[1:]))
    def cover(items):
        return {i for a,b in items for i in range(a,b)}
    assert cover(out) == cover(sample)
"""),
]


def build(root):
    suite = root / "suite"
    suite.mkdir(parents=True)
    manifest = []
    for tid, signature, prompt, bug, fix, mutant, visible, probes, hidden in TASKS:
        task = suite / "tasks" / tid
        meta = dict(task_id=tid, language="python", category="boundary", holdout=True,
                    target_files=["logic.py"], prompt=f"Fix {signature}. {prompt}",
                    visible_oracle="python3 -B test_visible.py", hidden_oracle="python3 -B test_hidden.py")
        manifest.append(meta)
        header = f"from logic import {signature.split('(')[0]}\n"
        checks = {"test_visible.py": header + "assert " + visible + "\n",
                  "test_hidden.py": header + hidden,
                  "probes.py": header + "".join(f"assert {p}\n" for p in probes)}
        for name, body, expected in (("buggy", bug, (1,1,1)), ("reference", fix, (0,0,0)),
                                     ("mutant", mutant, (0,1,1))):
            src = f"def {signature}:\n    {body}\n"
            with tempfile.TemporaryDirectory() as tmp:
                folder = Path(tmp)
                (folder / "logic.py").write_text(src)
                for (file, check), code in zip(checks.items(), expected):
                    (folder / file).write_text(check)
                    p = subprocess.run([sys.executable, "-B", file], cwd=tmp, capture_output=True,
                                       text=True, timeout=5)
                    if p.returncode != code or (code and not p.stderr.rstrip().endswith("AssertionError")):
                        raise ValueError((tid, name, file, p.returncode, p.stderr))
            if name != "mutant":
                dest = task / name
                dest.mkdir(parents=True)
                (dest / "logic.py").write_text(src)
                (dest / "test_visible.py").write_text(checks["test_visible.py"])
        for file in ("test_hidden.py", "probes.py"):
            (task / file).write_text(checks[file])
        (task / "task.json").write_text(json.dumps(meta, indent=2))
    (suite / "manifest.json").write_text(json.dumps(manifest, indent=2))
    subprocess.run([sys.executable, "-B", PILOT / "run_pilot.py", "--suite", suite,
                    "--freeze", root / "lock.json"], check=True)


if __name__ == "__main__":
    build(Path(sys.argv[1]))
