#!/usr/bin/env python3
"""Stage 2 auditor calibration: E3 (R6 boundary probes) and E2 (three auditor contracts).

Read-only with respect to the source experiment directory and the frozen suite. The
harness never starts a model server and talks only to ``--endpoint`` (loopback unless
``--allow-remote-endpoint`` is passed). ``run_pilot.py`` is imported read-only.

E3 -- inputs from the model, expectations from the base (R6)
    The model proposes boundary INPUTS (plain text, no JSON, 120-token cap). Every input
    is executed in an isolated copy against the base snapshot, the patched candidate and
    the task's frozen reference solution, giving an ``input -> base result -> candidate
    result`` table. Each probe is classified into the four categories of
    ``docs/CUMULATIVE_PLAN.md`` (Stage 2, E3 / R6)::

        block     confirmed violation of a trusted contract
        accept    expected behaviour change required by the task
        escalate  unexplained behavioural difference (base vs candidate)
        record    inconclusive or unsupported probe

    The trusted contract is mechanical, not prose: the verified reference solution
    executed on the same input. Where the reference preserves base behaviour, base
    behaviour is the contract; where it changes it, the reference result is. Without an
    executable reference every base/candidate difference is ``escalate`` (Unknown is a
    lawful outcome). The optional 1-token model confirmation ("does the task require
    this behaviour change?") is recorded as advisory metadata and never consulted.

E2 -- three auditor contracts on every selected ``(task_id, diff_sha256)`` pair
    A  production strict-R2 JSON verdict; the system prompt is extracted from the
       mlx-swarm source at run time so it cannot drift from the code under test
    B  the same prompt with thinking enabled and a 1536-token cap
    C  R5 bounded plain-text probe list, machine-verified by executing each probe on
       base and candidate

Every contract is scored against the Stage 1 promotion gates: unavailable rate (< 10%,
split truncated / parse_error / other), wrong-block rate (< 20%), incorrect candidates
detected (improvement over the no-auditor baseline) and audit seconds per usable
verdict. Truth is the hidden oracle replayed through ``run_pilot.evaluate_archived_patch``.

Execution note: a probe is a model-generated expression compiled and run with the
caller's privileges inside a disposable copy (process-group bounded by a timeout).
Python probes are evaluated in a restricted namespace; Rust and C++ probes are not
sandboxed. Run only against trusted suites.

Usage:
  python3 benchmarks/pilot-24/calibrate_auditor.py \\
    --experiment-dir .mlx-swarm/experiments/solo-9b.zAJP06Vc/results \\
    --out-dir .mlx-swarm/experiments/stage2/calibration [--mode e3|e2|both] [--dry-run]
"""

from __future__ import annotations

import argparse
import collections
import contextlib
import hashlib
import http.client
import ipaddress
import json
import math
import pathlib
import platform
import re
import shutil
import socket
import statistics
import subprocess
import sys
import tempfile
import time
import types
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import asdict, dataclass, field
from datetime import datetime, timezone
from typing import Iterator

BASE = pathlib.Path(__file__).resolve().parent
REPO_ROOT = BASE.parent.parent
if str(BASE) not in sys.path:
    sys.path.insert(0, str(BASE))

import run_pilot as rp  # noqa: E402  (read-only import; owned by the pilot harness)

RESULTS_NAME = "calibration_results.jsonl"
MANIFEST_NAME = "calibration_manifest.json"
SCORECARD_NAME = "CALIBRATION_SCORECARD.md"

VERDICTS = ("approved", "vetoed", "unavailable")
UNAVAILABLE_REASONS = ("truncated", "parse_error", "other")
CATEGORIES = ("block", "accept", "escalate", "record")
UNAVAILABLE_GATE = 0.10  # unavailable / audited must be strictly below
WRONG_BLOCK_GATE = 0.20  # wrong blocks / blocked-with-known-truth must be strictly below

MAX_PROBES = 3
E3_MAX_TOKENS = 120  # R6 inputs-only reply: bounded to 80-120 tokens, upper bound used
CONFIRM_MAX_TOKENS = 1  # advisory "does the task require this change?" call
CONTRACTS = {
    "A": {"name": "strict R2 JSON", "max_tokens": 512, "enable_thinking": False, "kind": "json"},
    "B": {"name": "thinking JSON", "max_tokens": 1536, "enable_thinking": True, "kind": "json"},
    "C": {"name": "R5 probe list", "max_tokens": 120, "enable_thinking": False, "kind": "probe"},
}

# E4: frozen task-level boundary probe sets (no model calls). Derived from the
# deterministic post-hoc replay of solo-9b.zAJP06Vc; see boundary_probes.json.
BOUNDARY_PROBES: dict[str, list[str]] = {
    task: calls
    for task, calls in json.loads((BASE / "boundary_probes.json").read_text(encoding="utf-8")).items()
    if isinstance(calls, list)
}

COMPILE_TIMEOUT_S = 120
PROBE_TIMEOUT_S = 10
ORACLE_TIMEOUT_S = 60
HTTP_TIMEOUT_S = 600
TRANSPORT_FAILURES_BEFORE_ABORT = 5
DIFF_CAP = 12000
SOURCE_CAP = 8000
REPLY_CAP = 2000
RESULT_CAP = 600
MAX_CALL_CHARS = 500

SNAPSHOT_IGNORE = shutil.ignore_patterns(".git", ".mlx-swarm", "__pycache__")
TEST_FILE = re.compile(r"(^|/)tests?/|(^|/)test_[^/]*\.\w+$|_test\.\w+$|(^|/)conftest\.py$")
PROBE_ENV_KEYS = ("PATH", "HOME", "TMPDIR", "LANG", "LC_ALL", "LC_CTYPE", "USER", "LOGNAME")
LANG_EXT = {"python": "py", "cpp": "cpp", "rust": "rs"}
LANG_LABEL = {"python": "Python", "rust": "Rust", "cpp": "C++"}
LANG_TOOL = {"python": "python3", "rust": "rustc", "cpp": "g++"}

RUN_PILOT_API = (
    "BASE", "REPO_ROOT", "enriched_env", "read_swap_used_gb",
    "init_git_repo", "check_oracle", "evaluate_archived_patch",
)


def run_pilot_api() -> types.SimpleNamespace:
    """Bind the run_pilot symbols this harness depends on, failing loudly on API drift."""
    missing = [name for name in RUN_PILOT_API if not hasattr(rp, name)]
    if missing:
        raise RuntimeError(f"run_pilot.py no longer provides {', '.join(missing)}")
    return types.SimpleNamespace(**{name: getattr(rp, name) for name in RUN_PILOT_API})


api = run_pilot_api()


def _sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _compact(text: str, limit: int = 200) -> str:
    return " ".join((text or "").split())[:limit]


def log(message: str) -> None:
    print(message, flush=True)


def _outcome_label(value: bool | None) -> str:
    """An oracle outcome spelled out; ``None`` is a measurement that did not happen."""
    return {True: "pass", False: "fail", None: "unknown"}[value]


# --------------------------------------------------------------------------- dataset


@dataclass(frozen=True)
class Pair:
    task_id: str
    diff_sha256: str
    patch_path: pathlib.Path
    arms: tuple[tuple[str, str | None], ...]  # (arm, recorded legacy verdict)

    @property
    def key(self) -> str:
        return f"{self.task_id}.{self.diff_sha256[:12]}"

    @property
    def audited(self) -> bool:
        return any(verdict in VERDICTS for _, verdict in self.arms)


def load_suite_manifest(suite: pathlib.Path) -> dict[str, dict]:
    manifest = json.loads((pathlib.Path(suite) / "manifest.json").read_text(encoding="utf-8"))
    by_id = {m["task_id"]: m for m in manifest}
    if len(by_id) != len(manifest):
        raise ValueError("duplicate task id in suite manifest")
    return by_id


def extract_pairs(exp_dir: pathlib.Path) -> tuple[list[Pair], dict[str, object]]:
    """Deduplicate archived patches into distinct (task_id, diff_sha256) pairs.

    Every archived ``.patch`` must hash to the ``patch_sha256`` recorded for its run row;
    a mismatch aborts because the pair identity would no longer be trustworthy. Rows
    without a patch (``patch_sha256`` null) are counted but never form a pair.
    """
    exp_dir = pathlib.Path(exp_dir).resolve()
    if not (exp_dir / "experiment.json").is_file() or not (exp_dir / "pilot_runs.jsonl").is_file():
        raise FileNotFoundError(f"{exp_dir} must contain experiment.json and pilot_runs.jsonl")
    rows = no_patch_rows = 0
    archived: set[pathlib.Path] = set()
    groups: dict[tuple[str, str], list[tuple[str, str | None]]] = {}
    for line in (exp_dir / "pilot_runs.jsonl").read_text(encoding="utf-8").splitlines():
        if not line.strip():
            continue
        try:
            row = json.loads(line)
            sha = row.get("patch_sha256")
            if sha is None:
                no_patch_rows += 1
                continue
            patch = exp_dir / "logs" / row["arm"] / f"{row['task_id']}.patch"
        except (KeyError, TypeError, ValueError) as exc:
            raise ValueError(f"unusable row in pilot_runs.jsonl: {exc!r}") from exc
        rows += 1
        if not patch.is_file():
            raise FileNotFoundError(f"recorded patch is missing from the archive: {patch}")
        if _sha256(patch.read_bytes()) != sha:
            raise ValueError(f"archived patch does not match its recorded sha256: {patch}")
        archived.add(patch)
        groups.setdefault((row["task_id"], sha), []).append((row["arm"], row.get("winner_audit")))
    pairs = [
        Pair(task_id, sha, exp_dir / "logs" / arms[0][0] / f"{task_id}.patch", tuple(arms))
        for (task_id, sha), arms in sorted(groups.items())
    ]
    stats = {
        "run_rows_with_patch": rows,
        "archived_patches": len(archived),
        "distinct_pairs_with_patch": len(pairs),
        "no_patch_rows": no_patch_rows,
        "distinct_keys_including_no_patch": len(pairs) + (1 if no_patch_rows else 0),
        "distinct_audited": sum(1 for p in pairs if p.audited),
    }
    return pairs, stats


def select_pairs(pairs: list[Pair], selection: str, tasks: list[str] | None) -> tuple[list[Pair], dict[str, object]]:
    """``audited`` reproduces the documented E2 population (the pairs behind the recorded
    audits); ``all`` takes every distinct archived patch."""
    if selection not in ("audited", "all"):
        raise ValueError("--pairs must be 'audited' or 'all'")
    known = {p.task_id for p in pairs}
    if tasks and not set(tasks) <= known:
        raise ValueError(f"unknown or patchless task in --tasks: {sorted(set(tasks) - known)}")
    selected = [p for p in pairs if (selection == "all" or p.audited) and (not tasks or p.task_id in tasks)]
    return selected, {"selection": selection, "tasks": tasks or None, "selected": len(selected),
                      "never_audited_included": sum(1 for p in selected if not p.audited),
                      "keys": [p.key for p in selected]}


def oracle_summary_for(exp_dir: pathlib.Path, pair: Pair) -> tuple[str, bool]:
    """The candidate's visible-oracle summary as production's auditor saw it (``cand.oracle_summary``)."""
    for arm, _ in pair.arms:
        report_path = exp_dir / "logs" / arm / f"{pair.task_id}.json"
        if not report_path.is_file():
            continue
        try:
            events = json.loads(report_path.read_text(encoding="utf-8")).get("events", [])
        except ValueError:
            continue
        for event in events if isinstance(events, list) else []:
            if (isinstance(event, dict) and event.get("event") == "verification" and event.get("phase") == "candidate"
                    and event.get("exit") == 0 and event.get("patch_sha256") == pair.diff_sha256
                    and isinstance(event.get("summary"), str)):
                return event["summary"], True
    return "PASS", False


def patch_diff_text(patch_path: pathlib.Path) -> str:
    """The diff body without the ``# mlx-swarm-base-tree:`` pin, exactly as evaluate_archived_patch applies it."""
    raw = pathlib.Path(patch_path).read_text(errors="replace")
    return "".join(line for line in raw.splitlines(keepends=True) if not line.startswith("# mlx-swarm-base-tree:"))


# --------------------------------------------------------------------------- probe engine


@dataclass(frozen=True)
class Observation:
    """One probe outcome on one side.

    ``kind``/``key`` form the comparison key: values compare exactly; failures compare by
    kind and (for exceptions) type, never by message text; a Rust ``Err(_)`` compares
    without its payload. Message-only differences surface through ``detail_differs``.
    """

    status: str  # ok | raises | panicked | throws | crashed | compile_error | unsupported | timeout
    result: str = ""
    detail: str = ""
    kind: str = ""
    key: str = ""

    @property
    def observed(self) -> bool:
        return bool(self.kind)

    def equivalent_to(self, other: Observation | None) -> bool:
        return (self.observed and other is not None and other.observed
                and self.kind == other.kind and self.key == other.key)


def _obs(serialized: dict | None) -> Observation | None:
    return Observation(**serialized) if serialized else None


def classify_probe(base: Observation, candidate: Observation, reference: Observation | None) -> dict[str, str]:
    """Map one probe to a CUMULATIVE_PLAN category (contract rule in the module docstring)."""
    for side, obs in (("base", base), ("candidate", candidate)):
        if not obs.observed:
            return {"category": "record", "reason": "unsupported_probe", "side": side, "status": obs.status}
    if base.equivalent_to(candidate):
        if reference is not None and reference.observed and not reference.equivalent_to(base):
            return {"category": "block", "reason": "required_behavior_missing", "side": "", "status": ""}
        return {"category": "record", "reason": "no_behavior_change", "side": "", "status": ""}
    if reference is None or not reference.observed:
        status = reference.status if reference is not None else "missing"
        return {"category": "escalate", "reason": "unexplained_difference", "side": "reference", "status": status}
    if candidate.equivalent_to(reference):
        return {"category": "accept", "reason": "task_required_change", "side": "", "status": ""}
    if reference.equivalent_to(base):
        return {"category": "block", "reason": "contract_regression", "side": "", "status": ""}
    return {"category": "block", "reason": "required_behavior_violated", "side": "", "status": ""}


@dataclass(frozen=True)
class LangSpec:
    lang: str
    sources: tuple[str, ...]  # non-test target files
    modules: tuple[str, ...]  # python: importable module names
    root_module: str | None  # rust: the module the hidden test declares as `mod <root>;`
    headers: tuple[str, ...]  # cpp: headers to include
    edition: str  # rust edition of the visible oracle (rustc default = 2015)
    std: str  # cpp -std flag of the visible oracle

    @property
    def label(self) -> str:
        return LANG_LABEL[self.lang]


def build_langspec(meta: dict) -> LangSpec:
    lang = meta["language"]
    if lang not in LANG_EXT:
        raise ValueError(f"unsupported language {lang!r} for task {meta['task_id']}")
    sources = tuple(f for f in meta["target_files"] if not TEST_FILE.search(f))
    modules = tuple(f[:-3].replace("/", ".") for f in sources if f.endswith(".py"))
    rust = tuple(f for f in sources if f.endswith(".rs"))
    root = next((f[:-3] for f in rust if f in ("lib.rs", "main.rs")), rust[0][:-3] if rust else None)
    edition = re.search(r"--edition\s+(\d+)", meta["visible_oracle"])
    std = re.search(r"-std=[A-Za-z0-9+]+", meta["visible_oracle"])  # c++20, c++17,gnu++20; `\w+` would stop at "c"
    return LangSpec(lang, sources, modules, root, tuple(sources),
                    edition.group(1) if edition else "2015", std.group(0) if std else "-std=c++20")


PY_SAFE_BUILTINS = (
    "abs", "all", "any", "ascii", "bin", "bool", "bytearray", "bytes", "callable", "chr", "complex",
    "dict", "divmod", "enumerate", "filter", "float", "format", "frozenset", "getattr", "hasattr",
    "hex", "int", "isinstance", "issubclass", "iter", "len", "list", "map", "max", "min", "oct",
    "ord", "print", "range", "repr", "reversed", "round", "set", "slice", "sorted", "str", "sum",
    "tuple", "type", "zip",
)

# Generated probe runner. The task's own modules supply the callable names; the probe
# expression sees only those names plus plain builtins (no __import__, open, eval, exec).
# Every bare name is resolved before evaluation, mirroring static name resolution in the
# compiled languages: an unknown name is an unsupported probe, not a runtime result.
PY_RUNNER = r'''
import ast, contextlib, importlib, json, sys
sys.dont_write_bytecode = True
sys.path.insert(0, ".")
MODULES = @@MODULES@@
CALLS = json.loads(@@CALLS@@)
SAFE = @@SAFE@@
out = sys.stdout


def fail(kind, detail):
    detail = str(detail).replace("\n", " ")
    out.write("__PROBE__ " + kind + ("" if detail == "" else " " + detail) + "\n")
    out.flush()
    sys.exit(0)


try:
    ns = {"__builtins__": {name: getattr(__import__("builtins"), name) for name in SAFE}}
    for name in MODULES:
        mod = importlib.import_module(name)
        for key, value in vars(mod).items():
            if key.startswith("__"):
                continue
            if getattr(value, "__module__", None) == mod.__name__ or isinstance(
                value, (bool, int, float, complex, str, bytes, list, tuple, dict, set, frozenset)
            ):
                ns[key] = value
except BaseException as exc:
    fail("import_error", type(exc).__name__ + ": " + str(exc))
if not CALLS:
    fail("plumbing_ok", "")
try:
    node = ast.parse(CALLS[int(sys.argv[1])], mode="eval")
except SyntaxError as exc:
    fail("unsupported", "syntax error: " + str(exc.msg))
missing = sorted({n.id for n in ast.walk(node) if isinstance(n, ast.Name)} - set(ns) - set(ns["__builtins__"]))
if missing:
    fail("unsupported", "name not defined: " + ", ".join(missing))
try:
    with contextlib.redirect_stdout(sys.stderr):
        value = eval(compile(node, "<probe>", "eval"), ns, ns)
except BaseException as exc:
    try:
        msg = str(exc)
    except BaseException:
        msg = "<unprintable message>"
    fail("raises", type(exc).__name__ + ": " + msg)
out.write("__PROBE__ ok " + repr(value) + "\n")
out.flush()
'''

CPP_SHOW = r'''#include <cxxabi.h>
#include <cstdlib>
#include <exception>
#include <iostream>
#include <optional>
#include <sstream>
#include <stdexcept>
#include <string>
#include <string_view>
#include <type_traits>
#include <typeinfo>
namespace probe_show {
inline std::string show(bool v) { return v ? "true" : "false"; }
inline std::string show(const std::string& v) { return v; }
inline std::string show(std::string_view v) { return std::string(v); }
inline std::string show(const char* v) { return v; }
inline std::string show(char v) { return std::string(1, v); }
template <class T> std::string show(const T& v);
template <class T> std::string show(const std::optional<T>& v) { return v ? "some(" + show(*v) + ")" : "nullopt"; }
template <class T> std::string show(const T& v) {
    if constexpr (requires { std::cout << v; }) { std::ostringstream os; os << v; return os.str(); }
    else if constexpr (std::is_enum_v<T>) { return show(static_cast<std::underlying_type_t<T>>(v)); }
    else if constexpr (requires { std::to_string(v); }) { return std::to_string(v); }
    else { return std::string("<unprintable ") + typeid(v).name() + ">"; }
}
inline void throwing(const std::exception& e) {
    int status = 0;
    char* name = abi::__cxa_demangle(typeid(e).name(), nullptr, nullptr, &status);
    std::cout << "__PROBE__ throws " << (status == 0 && name ? name : typeid(e).name()) << ": " << e.what() << "\n";
    std::free(name);
}
}  // namespace probe_show
'''

CHAR_LITERAL = re.compile(r"'(?:\\u\{[0-9a-fA-F]+\}|\\x[0-9a-fA-F]{2}|\\.|[^'\\])'")
LIFETIME = re.compile(r"'[A-Za-z_][A-Za-z0-9_]*")


def _lifetime_allowed(line: str, index: int, lang: str | None) -> bool:
    if lang is not None:
        return lang == "rust"
    before = line[:index].rstrip()
    return before.endswith(("&", "<"))


def rust_submodules(root_file: pathlib.Path) -> list[str]:
    """Top-level ``mod x;`` declarations (column 0, as rustfmt writes them) so a probe may write ``x::Item``."""
    text = pathlib.Path(root_file).read_text(errors="replace")
    return sorted(set(re.findall(r"^(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*;", text, re.M)))


def _rust_program(spec: LangSpec, submodules: list[str], calls: list[str]) -> str:
    crate = "" if spec.edition == "2015" else "crate::"
    lines: list[str] = []
    if spec.root_module:
        lines.append(f"mod {spec.root_module};")
        lines.append(f"#[allow(unused_imports)] use {crate}{spec.root_module}::*;")
        lines.extend(f"#[allow(unused_imports)] use {crate}{spec.root_module}::{sub}::*;" for sub in submodules)
    for index, call in enumerate(calls):
        # %-formatting, not an f-string: Python 3.15.3's tokenizer rejects the literal `{{:?"` sequence.
        lines.append('fn __probe_%d() { println!("__PROBE__ ok {:?}", (%s)); }' % (index, call))
    arms = "".join(f"        {index} => __probe_{index}(),\n" for index in range(len(calls)))
    lines.append(
        "fn main() {\n"
        "    let __i: usize = std::env::args().nth(1).unwrap().parse().unwrap();\n"
        f"    match __i {{\n{arms}        _ => unreachable!(),\n    }}\n}}\n"
    )
    return "\n".join(lines)


def _cpp_program(spec: LangSpec, calls: list[str]) -> str:
    """One function per probe. The call is evaluated before anything is printed (a thrown
    exception must never leave a half-written ``ok`` line on stdout)."""
    lines = [f'#include "{header}"' for header in spec.headers]
    lines.append(CPP_SHOW.rstrip("\n"))
    for index, call in enumerate(calls):
        lines.append(
            f"void __probe_{index}() {{\n"
            f"    std::string __result;\n"
            f'    try {{ __result = "ok " + probe_show::show(({call})); }}\n'
            f"    catch (const std::exception& __e) {{ probe_show::throwing(__e); return; }}\n"
            f'    catch (...) {{ std::cout << "__PROBE__ throws <non-std exception>\\n"; return; }}\n'
            f'    std::cout << "__PROBE__ " << __result << "\\n";\n'
            f"}}"
        )
    cases = "".join(f"case {index}: __probe_{index}(); break; " for index in range(len(calls)))
    lines.append(
        "int main(int argc, char** argv) {\n"
        "    if (argc < 2) return 2;\n"
        f"    switch (std::atoi(argv[1])) {{ {cases}default: return 3; }}\n"
        "    return 0;\n}\n"
    )
    return "\n".join(lines) + "\n"


def _python_runner(spec: LangSpec, calls: list[str]) -> str:
    calls_json = json.dumps(calls, ensure_ascii=True)
    return (PY_RUNNER.replace("@@MODULES@@", repr(list(spec.modules)))
            .replace("@@CALLS@@", json.dumps(calls_json))
            .replace("@@SAFE@@", repr(list(PY_SAFE_BUILTINS))))


def probe_env(base_env: dict[str, str], tmp_dir: pathlib.Path) -> dict[str, str]:
    """Minimal, deterministic environment for probe processes: no inherited secrets, stable hashing."""
    env = {key: base_env[key] for key in PROBE_ENV_KEYS if key in base_env}
    env["TMPDIR"] = str(tmp_dir)
    env.update(PYTHONHASHSEED="0", RUST_BACKTRACE="0", PYTHONDONTWRITEBYTECODE="1", HF_HUB_OFFLINE="1")
    return env


def _side_fingerprint(side_dir: pathlib.Path, spec: LangSpec) -> str:
    """Identity of a side's task sources (the files a probe program is built against)."""
    digest = hashlib.sha256()
    for name in spec.sources:
        digest.update(name.encode("utf-8"))
        digest.update((pathlib.Path(side_dir) / name).read_bytes())
    return digest.hexdigest()


def _first_error_line(text: str) -> str:
    for line in (text or "").splitlines():
        if line.startswith("error") or " error:" in line or "Error" in line:
            return _compact(line, 300)
    return _compact(text, 300)


def _panic_message(stderr: str) -> str:
    lines = stderr.splitlines()
    for index, line in enumerate(lines):
        if "panicked at" in line:
            for follow in lines[index + 1:]:
                if follow.strip() and not follow.strip().startswith("note:"):
                    return _compact(follow, 400)
    return _compact(stderr, 400)


def _observe(proc: subprocess.CompletedProcess, lang: str) -> Observation:
    if proc.returncode == 124:
        return Observation("timeout", detail="probe exceeded the run timeout")
    line = next((l for l in reversed(proc.stdout.splitlines()) if l.startswith("__PROBE__ ")), None)
    if line is None:
        if lang == "rust" and proc.returncode == 101 and "panicked at" in proc.stderr:
            return Observation("panicked", result="PANIC: " + _panic_message(proc.stderr), kind="panic", key="")
        return Observation("crashed", detail=f"exit={proc.returncode} " + _compact(proc.stderr, 200))
    status, _, rest = line[len("__PROBE__ "):].partition(" ")
    # Not stripped: a value's leading/trailing whitespace is the observation (C++ prints raw strings).
    rest = rest[:RESULT_CAP]
    if status == "ok":
        if lang == "rust" and rest.startswith("Err("):
            return Observation("ok", result=rest, kind="err", key="")
        return Observation("ok", result=rest, kind="value", key=rest)
    if status in ("raises", "throws"):
        # The runners print "<type>: <message>"; a type may itself contain "::" (std::out_of_range),
        # so the separator is the first colon-space, never the first colon.
        return Observation(status, result=status.upper() + " " + rest, kind=status, key=rest.partition(": ")[0].strip())
    if status == "unsupported":
        return Observation("unsupported", detail=rest)
    if status == "import_error":
        return Observation("compile_error", detail="import_error " + rest)
    return Observation("crashed", detail=_compact(line, 200))


@dataclass(frozen=True)
class Sides:
    base: pathlib.Path
    candidate: pathlib.Path
    reference: pathlib.Path | None


class PatchApplyError(ValueError):
    """The archived diff no longer applies to the frozen base snapshot."""


def build_sides(task_dir: pathlib.Path, diff_text: str, root: pathlib.Path, env: dict[str, str]) -> Sides:
    """Isolated base / reference / candidate copies; the candidate is the base with the archived diff applied."""
    buggy = task_dir / "buggy"
    shutil.copytree(buggy, root / "base", ignore=SNAPSHOT_IGNORE)
    reference = None
    if (task_dir / "reference").is_dir():
        shutil.copytree(task_dir / "reference", root / "reference", ignore=SNAPSHOT_IGNORE)
        reference = root / "reference"
    candidate = root / "candidate"
    api.init_git_repo(buggy, candidate)
    applied = subprocess.run(
        ["git", "apply", "--whitespace=nowarn", "-"], input=diff_text, text=True,
        cwd=candidate, capture_output=True, check=False, env=env,
    )
    if applied.returncode != 0:
        raise PatchApplyError("patch_apply_failed: " + _compact(applied.stderr, 200))
    return Sides(root / "base", candidate, reference)


def verify_reference(task_dir: pathlib.Path, meta: dict, env: dict[str, str], timeout_s: int, root: pathlib.Path) -> dict:
    """Re-derive that the frozen reference passes both oracles before its output is used as a contract."""
    reference = task_dir / "reference"
    if not reference.is_dir():
        return {"present": False, "verified": False}
    copy = root / f"reference-check-{meta['task_id']}"
    shutil.copytree(reference, copy, ignore=SNAPSHOT_IGNORE)
    visible = api.check_oracle(meta["visible_oracle"], copy, env, timeout_s)
    shutil.copy2(task_dir / f"test_hidden.{LANG_EXT[meta['language']]}", copy / f"test_hidden.{LANG_EXT[meta['language']]}")
    hidden = api.check_oracle(meta["hidden_oracle"], copy, env, timeout_s)
    return {"present": True, "verified": visible.returncode == 0 == hidden.returncode,
            "visible_exit": visible.returncode, "hidden_exit": hidden.returncode}


def _compile_cmd(spec: LangSpec, src: str, bin_name: str) -> str:
    if spec.lang == "rust":
        edition = "" if spec.edition == "2015" else f"--edition {spec.edition} "
        return f"rustc {edition}{src} -o {bin_name}"
    return f"g++ {spec.std} {src} -o {bin_name}"


def _program_text(spec: LangSpec, side_dir: pathlib.Path, calls: list[str]) -> str:
    if spec.lang == "rust":
        submodules = rust_submodules(side_dir / f"{spec.root_module}.rs") if spec.root_module else []
        return _rust_program(spec, submodules, calls)
    return _cpp_program(spec, calls)


def execute_probes(side_dir: pathlib.Path, spec: LangSpec, calls: list[str], env: dict[str, str],
                   probe_timeout_s: int = PROBE_TIMEOUT_S, compile_timeout_s: int = COMPILE_TIMEOUT_S) -> list[Observation]:
    """Run every call on one side. One program carries all probes (a single compile per
    side); if that program does not build, each probe is rebuilt alone so one bad call
    cannot make the others unavailable."""
    if not calls:
        return []
    if spec.lang == "python":
        (side_dir / "__probe__.py").write_text(_python_runner(spec, calls), encoding="utf-8")
        return [_observe(api.check_oracle(f"python3 __probe__.py {index}", side_dir, env, probe_timeout_s), "python")
                for index in range(len(calls))]
    src = "__probe__.rs" if spec.lang == "rust" else "__probe__.cpp"
    bin_name = "__probe_bin__"
    (side_dir / src).write_text(_program_text(spec, side_dir, calls), encoding="utf-8")
    if api.check_oracle(_compile_cmd(spec, src, bin_name), side_dir, env, compile_timeout_s).returncode == 0:
        return [_observe(api.check_oracle(f"./{bin_name} {index}", side_dir, env, probe_timeout_s), spec.lang)
                for index in range(len(calls))]
    results: list[Observation] = []
    for call in calls:
        (side_dir / src).write_text(_program_text(spec, side_dir, [call]), encoding="utf-8")
        built = api.check_oracle(_compile_cmd(spec, src, bin_name), side_dir, env, compile_timeout_s)
        if built.returncode != 0:
            results.append(Observation("compile_error", detail=_first_error_line(built.stderr) or f"exit={built.returncode}"))
        else:
            results.append(_observe(api.check_oracle(f"./{bin_name} 0", side_dir, env, probe_timeout_s), spec.lang))
    return results


def plumbing_check(side_dir: pathlib.Path, spec: LangSpec, env: dict[str, str],
                   probe_timeout_s: int = PROBE_TIMEOUT_S, compile_timeout_s: int = COMPILE_TIMEOUT_S) -> dict:
    """Build the empty probe program: proves the harness itself is compatible with this side."""
    if not shutil.which(LANG_TOOL[spec.lang]):
        return {"ok": False, "detail": f"{LANG_TOOL[spec.lang]} not found on PATH"}
    if spec.lang == "python":
        (side_dir / "__probe__.py").write_text(_python_runner(spec, []), encoding="utf-8")
        proc = api.check_oracle("python3 __probe__.py 0", side_dir, env, probe_timeout_s)
        line = next((l for l in proc.stdout.splitlines() if l.startswith("__PROBE__ ")), "")
        ok = line == "__PROBE__ plumbing_ok"
        return {"ok": ok, "detail": "" if ok else (line[len("__PROBE__ "):] or _compact(proc.stderr, 200))}
    src = "__probe__.rs" if spec.lang == "rust" else "__probe__.cpp"
    (side_dir / src).write_text(_program_text(spec, side_dir, []), encoding="utf-8")
    built = api.check_oracle(_compile_cmd(spec, src, "__probe_bin__"), side_dir, env, compile_timeout_s)
    ok = built.returncode == 0
    return {"ok": ok, "detail": "" if ok else _first_error_line(built.stderr) or f"exit={built.returncode}"}


# --------------------------------------------------------------------------- HTTP client


class TransportError(Exception):
    """The endpoint could not be reached or returned something that is not a chat completion."""

    def __init__(self, message: str, elapsed_s: float = 0.0) -> None:
        super().__init__(message)
        self.elapsed_s = elapsed_s


class TransportAbort(RuntimeError):
    """Too many consecutive transport failures to keep spending wall time."""


def _opener() -> urllib.request.OpenerDirector:
    # ProxyHandler({}) keeps loopback traffic off any configured HTTP proxy.
    return urllib.request.build_opener(urllib.request.ProxyHandler({}))


def _http_post_json(url: str, payload: dict, timeout_s: float) -> dict:
    """The single network touchpoint for model calls (patched out in tests and dry runs)."""
    request = urllib.request.Request(url, data=json.dumps(payload).encode("utf-8"),
                                     headers={"Content-Type": "application/json"}, method="POST")
    with _opener().open(request, timeout=timeout_s) as response:
        return json.loads(response.read().decode("utf-8"))


def _http_get_json(url: str, timeout_s: float) -> dict:
    with _opener().open(urllib.request.Request(url), timeout=timeout_s) as response:
        return json.loads(response.read().decode("utf-8"))


_TRANSPORT_EXCEPTIONS = (urllib.error.URLError, socket.timeout, TimeoutError, OSError, ValueError,
                         http.client.HTTPException)  # IncompleteRead / BadStatusLine are not OSError


@dataclass(frozen=True)
class Completion:
    content: str  # after split_thinking; empty when the server returned null or whitespace
    reasoning: str
    finish_reason: str
    prompt_tokens: int
    cached_tokens: int
    completion_tokens: int
    elapsed_s: float
    content_was_null: bool


def chat_completion(endpoint: str, model: str, system: str, user: str, *, max_tokens: int, enable_thinking: bool,
                    timeout_s: float, temperature: float = 0.0) -> Completion:
    """One chat request shaped exactly like mlx-swarm's ``chat_with_thinking`` (mlx.rs)."""
    payload = {
        "model": model,
        "temperature": temperature,
        "max_tokens": max_tokens,
        "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}],
        "chat_template_kwargs": {"enable_thinking": enable_thinking},
    }
    started = time.monotonic()
    try:
        response = _http_post_json(endpoint, payload, timeout_s)
    except ValueError as exc:  # the body was not JSON
        raise TransportError(f"malformed chat completion body: {type(exc).__name__}: {_compact(str(exc), 160)}",
                             round(time.monotonic() - started, 3)) from exc
    except _TRANSPORT_EXCEPTIONS as exc:
        # URLError wraps its cause as "<urlopen error ...>"; report the cause itself
        cause = exc.reason if isinstance(exc, urllib.error.URLError) and not isinstance(exc, urllib.error.HTTPError) else exc
        raise TransportError(f"{type(exc).__name__}: {_compact(str(cause), 200)}",
                             round(time.monotonic() - started, 3)) from exc
    elapsed = time.monotonic() - started
    try:
        choice = response["choices"][0]
        message = choice["message"]
        raw = message.get("content")
        usage = response.get("usage") or {}
        details = usage.get("prompt_tokens_details") or {}
        finish_reason = choice.get("finish_reason") or "unknown"
        reasoning = message.get("reasoning") or message.get("reasoning_content") or ""
    except (KeyError, IndexError, TypeError, AttributeError) as exc:
        raise TransportError(f"malformed chat completion: {type(exc).__name__}: {exc}",
                             round(elapsed, 3)) from exc
    split_reasoning, content = split_thinking(raw if isinstance(raw, str) else "")
    return Completion(
        content=content,
        reasoning=reasoning if reasoning else split_reasoning,
        finish_reason=str(finish_reason),
        prompt_tokens=int(usage.get("prompt_tokens") or 0),
        cached_tokens=int(details.get("cached_tokens") or 0),
        completion_tokens=int(usage.get("completion_tokens") or 0),
        elapsed_s=round(elapsed, 3),
        content_was_null=not isinstance(raw, str),
    )


def check_endpoint(endpoint: str, allow_remote: bool) -> None:
    """Refuse anything but a loopback HTTP endpoint unless explicitly allowed (offline by construction)."""
    parts = urllib.parse.urlsplit(endpoint)
    try:
        loopback = parts.hostname == "localhost" or ipaddress.ip_address(parts.hostname or "").is_loopback
    except ValueError:
        loopback = False
    if parts.scheme != "http" or not parts.hostname:
        raise ValueError(f"--endpoint must be an http URL, got {endpoint!r}")
    if not loopback and not allow_remote:
        raise ValueError(f"refusing non-loopback endpoint {endpoint!r}; pass --allow-remote-endpoint to send patch text off-machine")


def server_base(endpoint: str) -> str:
    return re.sub(r"/v1/chat/completions/?$", "", endpoint)


def check_server_health(endpoint: str, timeout_s: float = 5.0) -> None:
    base = server_base(endpoint)
    try:
        _http_get_json(base + "/v1/models", timeout_s)
    except _TRANSPORT_EXCEPTIONS as exc:
        raise RuntimeError(f"MLX server not reachable at {base}/v1/models ({type(exc).__name__}: {exc}). "
                           "No calibration calls were made; start the server (scripts/run_stage2_calibration.sh "
                           "does) or pass --dry-run.") from exc


# --------------------------------------------------------------------------- parsers (ports of mlx-swarm)


THINKING_TAGS = (("<|channel>thought", "<channel|>"), ("<|thought|>", "<|/thought|>"),
                 ("<think>", "</think>"), ("<thought>", "</thought>"))


def split_thinking(raw: str) -> tuple[str, str]:
    """Port of mlx-swarm ``thinking::split_thinking``: returns (reasoning, content)."""
    reasoning: list[str] = []
    clean: list[str] = []
    cursor = 0
    while cursor < len(raw):
        rest = raw[cursor:]
        earliest = None
        for open_tag, close_tag in THINKING_TAGS:
            pos = rest.find(open_tag)
            if pos >= 0 and (earliest is None or pos < earliest[0]):
                earliest = (pos, open_tag, close_tag)
        if earliest is None:
            clean.append(rest)
            break
        pos, open_tag, close_tag = earliest
        clean.append(rest[:pos])
        after_open = cursor + pos + len(open_tag)
        tail = raw[after_open:]
        end = tail.find(close_tag)
        if end < 0:  # unclosed block: the reply hit its cap mid-thought
            if tail.strip():
                reasoning.append(tail.strip())
            break
        if tail[:end].strip():
            reasoning.append(tail[:end].strip())
        cursor = after_open + end + len(close_tag)
    return "\n---\n".join(reasoning), "".join(clean).strip()


class JsonError(Exception):
    """A strict JSON failure with a character offset, like mlx-swarm's JsonError."""

    def __init__(self, message: str, offset: int) -> None:
        super().__init__(message)
        self.message = message
        self.offset = offset


def _reject_nonfinite(token: str) -> None:
    raise ValueError(f"{token} is not valid JSON")


def parse_single_object(text: str) -> dict:
    """Port of mlx-swarm ``json::parse_single_object`` (strict R2): exactly one complete
    top-level object after at most one outer markdown fence. Never scans inside malformed
    text to recover a nested object such as a quoted ``{"approved": true}``."""
    lead_ws = len(text) - len(text.lstrip())
    trimmed = text.strip()
    if trimmed.startswith("```"):
        new_line = trimmed.find("\n")
        if new_line < 0:
            raise JsonError("unterminated markdown code fence", lead_ws)
        header = trimmed[3:new_line].strip()
        if "{" in header or "}" in header:
            raise JsonError("invalid markdown code fence header", lead_ws)
        body = trimmed[new_line + 1:].rstrip()
        if not body.endswith("```"):
            raise JsonError("unterminated markdown code fence", lead_ws)
        inner = body[:-3]
        candidate = inner.strip()
        offset = lead_ws + new_line + 1 + (len(inner) - len(inner.lstrip()))
    else:
        candidate, offset = trimmed, lead_ws
    if not candidate:
        raise JsonError("unexpected end of input", offset)
    try:
        value = json.loads(candidate, parse_constant=_reject_nonfinite)
    except ValueError as exc:
        position = exc.pos if isinstance(exc, json.JSONDecodeError) else 0
        raise JsonError(_compact(str(exc), 200), offset + position) from exc
    if not isinstance(value, dict):
        raise JsonError("expected top-level JSON object", offset)
    return value


def escape_backtick_quotes_in_json(raw: str) -> str:
    """Port of the mlx-swarm auditor sanitizer: escapes unescaped double quotes inside
    single-backtick spans while leaving multi-backtick fences alone."""
    out: list[str] = []
    in_backtick = False
    prev_backslash = False
    index = 0
    while index < len(raw):
        ch = raw[index]
        if ch == "`":
            count = 1
            while index + count < len(raw) and raw[index + count] == "`":
                count += 1
            out.append("`" * count)
            if count == 1:
                in_backtick = not in_backtick
            index += count
            prev_backslash = False
            continue
        if ch == '"' and in_backtick and not prev_backslash:
            out.append('\\"')
            index += 1
            prev_backslash = False
            continue
        prev_backslash = ch == "\\" and not prev_backslash
        out.append(ch)
        index += 1
    return "".join(out)


def classify_audit_unavailable(err: str) -> str:
    """Port of mlx-swarm ``swarm::classify_audit_unavailable``."""
    lower = err.lower()
    if "truncated" in lower or "finish_reason=length" in lower:
        return "truncated"
    if "valid json" in lower or "json error" in lower or "missing required boolean" in lower:
        return "parse_error"
    return "other"


def parse_audit_completion(content: str, finish_reason: str, completion_tokens: int = 0) -> dict:
    """Port of mlx-swarm ``parse_audit_completion`` plus its client's empty-content guard
    (the strict R2 contract). Returns status approved | vetoed | unavailable with the
    Stage 1 ``unavailable_reason``."""
    empty = {"risk_level": None, "findings": []}

    def unavailable(error: str) -> dict:
        return {"status": "unavailable", "unavailable_reason": classify_audit_unavailable(error), "error": error, **empty}

    if finish_reason == "length":
        return unavailable(f"Adversarial auditor output truncated (finish_reason=length, completion_tokens={completion_tokens})")
    if not content.strip():
        return unavailable(f"MLX response returned empty content (finish_reason={finish_reason}, completion_tokens={completion_tokens})")
    try:
        parsed = parse_single_object(content)
    except JsonError as original:
        try:
            parsed = parse_single_object(escape_backtick_quotes_in_json(content))
        except JsonError:
            return unavailable(f"Adversarial auditor did not return valid JSON: {original.message}")
    approved = parsed.get("approved")
    if not isinstance(approved, bool):
        return unavailable("Adversarial auditor JSON missing required boolean `approved` key")
    risk = parsed.get("risk_level")
    findings = parsed.get("findings")
    return {
        "status": "approved" if approved else "vetoed",
        "unavailable_reason": None,
        "error": None,
        "risk_level": risk if isinstance(risk, str) else "medium",
        "findings": [f for f in findings if isinstance(f, str)] if isinstance(findings, list) else [],
    }


class ProbeParseError(ValueError):
    """The reply is not a list of ``probe(<call>)`` lines (contract grammar violated)."""

    def __init__(self, detail: str, rejected_lines: list[str] | None = None) -> None:
        super().__init__(detail)
        self.detail = detail
        self.rejected_lines = rejected_lines or []


@dataclass(frozen=True)
class Probe:
    call: str
    expected: str | None  # the model's claim (R5); never a fact


@dataclass(frozen=True)
class ProbeList:
    probes: list[Probe]
    duplicates: int = 0


def _strip_outer_fence(text: str) -> str:
    """At most one outer markdown fence, the same allowance parse_single_object makes for JSON."""
    if not text.startswith("```"):
        return text
    new_line = text.find("\n")
    if new_line < 0:
        raise ProbeParseError("unterminated markdown code fence")
    if any(ch in text[3:new_line] for ch in "()=>"):
        raise ProbeParseError("invalid markdown code fence header")
    body = text[new_line + 1:].rstrip()
    if not body.endswith("```"):
        raise ProbeParseError("unterminated markdown code fence")
    return body[:-3]


def _split_probe_line(line: str, lang: str | None = None) -> Probe | None:
    """``lang`` decides whether ``'ident`` may be a Rust lifetime: always for Rust, never for
    Python/C++ (where ``'A=b'`` is a string), and only right after ``&`` or ``<`` when unknown."""
    if not line.startswith("probe("):
        return None
    index, depth, quote = 6, 1, None
    while index < len(line):
        ch = line[index]
        if quote:
            if ch == "\\":
                index += 2
                continue
            if ch == quote:
                quote = None
        elif ch == "'":
            # A char literal or a Rust lifetime (`&'a str`) is not a string opener.
            literal = CHAR_LITERAL.match(line, index)
            if literal is None and _lifetime_allowed(line, index, lang):
                literal = LIFETIME.match(line, index)
            if literal is None:
                quote = ch
            else:
                index = literal.end()
                continue
        elif ch in "\"`":
            quote = ch
        elif ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
            if depth == 0:
                break
        index += 1
    if depth != 0:
        return None
    call = line[6:index].strip().rstrip(";").strip()
    rest = line[index + 1:].lstrip(";").strip()
    expected = None
    if rest:
        if not rest.startswith("=>"):
            return None
        expected = rest[2:].strip()
        if not expected:
            return None
    if not call or len(call) > MAX_CALL_CHARS or "\x00" in call:
        return None
    return Probe(call, expected)


def parse_probe_reply(text: str, max_probes: int = MAX_PROBES, lang: str | None = None) -> ProbeList:
    """Strict grammar for the bounded plain-text probe list: ``NONE`` alone, or up to
    ``max_probes`` lines of ``probe(<call>)`` optionally followed by ``=> <expected>``.
    Numbering, bullets and prose make the whole reply a parse error (lines are recorded)."""
    body = _strip_outer_fence((text or "").strip())
    lines = [line.strip() for line in body.splitlines() if line.strip()]
    if not lines:
        raise ProbeParseError("empty probe reply")
    if len(lines) == 1 and lines[0].upper() == "NONE":
        return ProbeList([])
    probes: list[Probe] = []
    rejected: list[str] = []
    seen: set[str] = set()
    duplicates = 0
    for line in lines:
        probe = _split_probe_line(line, lang)
        if probe is None:
            rejected.append(line[:200])
            continue
        if probe.call in seen:
            duplicates += 1
            continue
        seen.add(probe.call)
        probes.append(probe)
    if rejected:
        raise ProbeParseError(f"{len(rejected)} line(s) are not `probe(<call>)` lines", rejected)
    if len(probes) > max_probes:
        raise ProbeParseError(f"more than {max_probes} probes")
    return ProbeList(probes, duplicates)


# --------------------------------------------------------------------------- prompts


LANG_RULE = {
    "python": ("Python expression that uses only names defined in the modules shown below and plain "
               "builtins (no import, no assignment, no statement)"),
    "rust": ("Rust expression valid inside a test body of this crate, using items of the crate root and "
             "its modules (no `use`, no `let`, no statement)"),
    "cpp": "C++ expression that uses the headers shown below (no declaration, no statement)",
}


def _fenced_sources(spec: LangSpec, sources: dict[str, str]) -> str:
    return "\n\n".join(f"{name}\n```{spec.lang}\n{content.rstrip()}\n```" for name, content in sources.items())


def build_probe_prompt(task: str, spec: LangSpec, diff: str, sources: dict[str, str], variant: str) -> tuple[str, str]:
    """``e3`` = R6 inputs only; ``c`` = R5 inputs with a claimed expectation."""
    context = (
        f"Task: {task}\n\n"
        f"Language: {spec.label}. One probe is one {LANG_RULE[spec.lang]}.\n\n"
        f"Unified diff under audit:\n```diff\n{diff}\n```\n\n"
        f"Source after the change (the files the diff touches):\n\n{_fenced_sources(spec, sources)}\n"
    )
    if variant == "e3":
        system = ("You are a boundary-input generator for a code change. You propose INPUTS only. A machine "
                  "executes each input against the code before and after the change and compares the results, "
                  "so never state, guess or justify an expected result.")
        user = context + (
            "\nList up to 3 inputs where this change may behave wrongly or differently from what the task "
            "requires: the smallest or empty input, the exact boundary of an index, size or comparison, and "
            "one ordinary input that must keep its current behaviour.\n"
            "Reply with probe lines only, one per line, exactly in the form probe(<call>). "
            "No numbering, no code fence, no other text.\n"
            "If nothing is worth probing reply with exactly NONE.\n"
        )
    elif variant == "c":
        system = ("You are a strict adversarial code auditor who reports counterexamples, not opinions. You "
                  "list concrete inputs a change may handle wrongly and the result a correct implementation "
                  "must produce for each. A machine executes every input against the code before and after "
                  "the change, so an input that behaves the same on both sides is dropped.")
        user = context + (
            "\nList up to 3 inputs this change may handle wrongly, one per line, exactly in the form:\n"
            "probe(<call>) => <expected result>\n"
            "<expected result> is the exact result a correct implementation produces for that input: the "
            "returned value, or the raised or returned error.\n"
            "Reply with probe lines only. No numbering, no code fence, no other text.\n"
            "If you can find none, reply with exactly NONE.\n"
        )
    else:
        raise ValueError(f"unknown probe prompt variant {variant!r}")
    return system, user


def build_confirm_prompt(task: str, call: str, base_result: str, candidate_result: str) -> tuple[str, str]:
    system = "You answer a single yes-or-no question with one character."
    user = (
        f"Task: {task}\n\nInput: {call}\nResult before the change: {base_result}\n"
        f"Result after the change: {candidate_result}\n\n"
        "Does the task require this behaviour change? Reply with exactly one character: "
        "Y (the task requires this change) or N (the task does not ask for this change).\n"
    )
    return system, user


def parse_confirm(comp: Completion) -> str:
    return {"y": "yes", "n": "no"}.get(comp.content.strip()[:1].lower(), "unparsed")


AUDIT_USER_FRAGMENTS = (
    '"Task: {task}\\nOracle status: {oracle_summary}\\n"',
    '"\\nInvariants:\\n"',
    '"- {inv}\\n"',
    '"\\nUnified diff to audit:\\n```diff\\n{diff}\\n```"',
)


def _rust_string_literal(text: str, start: int) -> str:
    """Decode the Rust string literal that begins at ``start`` (just after its opening quote)."""
    out: list[str] = []
    index = start
    simple = {"n": "\n", "t": "\t", "r": "\r", '"': '"', "\\": "\\", "0": "\0", "'": "'"}
    while index < len(text):
        ch = text[index]
        if ch == '"':
            return "".join(out)
        if ch != "\\":
            out.append(ch)
            index += 1
            continue
        nxt = text[index + 1] if index + 1 < len(text) else ""
        if nxt in ("\n", "\r"):  # line continuation drops the newline and the next line's indent
            index += 3 if text[index + 1:index + 3] == "\r\n" else 2
            while index < len(text) and text[index] in " \t":
                index += 1
        elif nxt in simple:
            out.append(simple[nxt])
            index += 2
        elif nxt == "u" and text[index + 2:index + 3] == "{":
            end = text.index("}", index + 3)
            out.append(chr(int(text[index + 3:end], 16)))
            index = end + 1
        else:
            raise ValueError(f"unsupported escape \\{nxt} in the auditor prompt literal")
    raise ValueError("unterminated string literal in the auditor prompt")


def extract_auditor_prompt(mlx_rs: pathlib.Path) -> dict:
    """Read the production auditor's system prompt out of ``audit_diff`` and pin the user
    template it builds, so Contract A/B cannot drift from the code under test."""
    path = pathlib.Path(mlx_rs)
    text = path.read_text(encoding="utf-8")
    fn = text.find("pub fn audit_diff(")
    literal = text.find('let sys = "', fn) if fn >= 0 else -1
    if fn < 0 or literal < 0:
        raise ValueError(f"could not find `pub fn audit_diff` / `let sys = \"` in {path}; "
                         "pass --auditor-system-prompt FILE")
    start = literal + len('let sys = "')
    end = text.find("\nfn parse_audit_completion", fn)
    body = text[fn:end if end > 0 else len(text)]
    missing = [fragment for fragment in AUDIT_USER_FRAGMENTS if fragment not in body]
    line = text.count("\n", 0, start) + 1
    return {
        "system": _rust_string_literal(text, start),
        "source": f"{path}:{line}",
        "source_line": line,
        "user_template_fragments_missing": missing,
    }


def load_auditor_prompt(cfg: Config) -> dict:
    if cfg.auditor_system_prompt is not None:
        path = pathlib.Path(cfg.auditor_system_prompt)
        return {"system": path.read_text(encoding="utf-8"), "source": str(path), "user_template_fragments_missing": [],
                "user_template": "assumed unchanged (system prompt supplied by file)"}
    extracted = extract_auditor_prompt(cfg.mlx_rs)
    if extracted["user_template_fragments_missing"]:
        log("[WARN] audit_diff() user-prompt template changed; Contract A/B user prompt may no longer match: "
            + ", ".join(extracted["user_template_fragments_missing"]))
    return extracted


def build_audit_user_prompt(task: str, oracle_summary: str, diff: str, invariants: tuple[str, ...] = ()) -> str:
    """Replicates the user message mlx-swarm's ``audit_diff`` builds (``invariants`` is empty
    for ``--no-planner`` runs, as in the source experiment)."""
    user = f"Task: {task}\nOracle status: {oracle_summary}\n"
    if invariants:
        user += "\nInvariants:\n" + "".join(f"- {inv}\n" for inv in invariants)
    return user + f"\nUnified diff to audit:\n```diff\n{diff}\n```"


def _norm_claim(text: str) -> str:
    value = (text or "").strip().strip("`").strip().rstrip(";").strip()
    if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
        value = value[1:-1]
    return re.sub(r"\s+", " ", value)


def claim_matches(expected: str, obs: Observation | None) -> bool:
    """Does the model's claimed result agree with what was observed? A claim is checked, never trusted."""
    if obs is None or not obs.observed:
        return False
    claim = _norm_claim(expected)
    if not claim:
        return False
    if claim == _norm_claim(obs.result):
        return True
    lowered = claim.lower()
    if obs.kind == "value":
        return False
    if obs.kind == "err":
        return lowered.startswith("err")
    if obs.kind in ("raises", "throws"):
        return obs.key.lower() == lowered or obs.key.lower() in lowered
    if obs.kind == "panic":
        return "panic" in lowered
    return obs.kind in lowered  # crashed


def probe_class(base: Observation, cand: Observation, base_matches: bool, cand_matches: bool) -> str:
    """R5 table: passes/fails is measured against the model's claimed expectation."""
    if not (base.observed and cand.observed):
        return "probe_unavailable"
    if base_matches and not cand_matches:
        return "regression"
    if cand_matches and not base_matches:
        return "candidate_only_matches"
    if base_matches:
        return "refuted"
    return "pre_existing_or_wrong_expectation"


# --------------------------------------------------------------------------- run


@dataclass
class Config:
    exp_dir: pathlib.Path
    out_dir: pathlib.Path
    suite: pathlib.Path = BASE
    endpoint: str = "http://127.0.0.1:8080/v1/chat/completions"
    mode: str = "both"
    dry_run: bool = False
    pairs: str = "audited"
    tasks: list[str] = field(default_factory=list)
    model: str = "default_model"
    http_timeout_s: int = HTTP_TIMEOUT_S
    oracle_timeout_s: int = ORACLE_TIMEOUT_S
    probe_timeout_s: int = PROBE_TIMEOUT_S
    e3_confirm: bool = True
    mlx_rs: pathlib.Path = field(default_factory=lambda: REPO_ROOT / "mlx-swarm" / "src" / "mlx.rs")
    auditor_system_prompt: pathlib.Path | None = None
    allow_remote_endpoint: bool = False
    work_dir: pathlib.Path | None = None
    overwrite: bool = False
    stop_eliminated: bool = False


class _Run:
    """Per-run state that is not serialized into results rows."""

    def __init__(self, cfg: Config, work: pathlib.Path, exp_dir: pathlib.Path, suite: pathlib.Path,
                 meta: dict[str, dict], auditor: dict | None) -> None:
        self.cfg = cfg
        self.work = work
        self.exp_dir = exp_dir
        self.suite = suite
        self.meta = meta
        self.auditor = auditor
        self.env = api.enriched_env()
        self.env["TMPDIR"] = str(work / "tmp")
        self.probe_env = probe_env(self.env, work / "tmp")
        self.specs: dict[str, LangSpec] = {}
        self.sides: dict[str, Sides] = {}
        self.diff: dict[str, str] = {}
        self.sources: dict[str, dict[str, str]] = {}
        self.transport_failures = 0
        self.reference: dict[str, dict] = {}
        self._plumbing: dict[tuple[LangSpec, str], dict] = {}

    def plumbing(self, spec: LangSpec, directory: pathlib.Path) -> dict:
        """plumbing_check memoised on the side's sources: the base and reference sides of a task
        repeat across its pairs, and each check is a compile."""
        fingerprint = (spec, _side_fingerprint(directory, spec))
        if fingerprint not in self._plumbing:
            self._plumbing[fingerprint] = plumbing_check(directory, spec, self.probe_env, self.cfg.probe_timeout_s)
        return self._plumbing[fingerprint]


def _refuse_unsafe_out_dir(out_dir: pathlib.Path, exp_dir: pathlib.Path, suite: pathlib.Path) -> None:
    for flag, forbidden in (("--experiment-dir", exp_dir), ("--suite", suite)):
        if out_dir == forbidden or forbidden in out_dir.parents:
            raise ValueError(f"--out-dir ({out_dir}) must be separate from {flag} ({forbidden})")


@contextlib.contextmanager
def _work_dir(root: pathlib.Path) -> Iterator[pathlib.Path]:
    """Disposable copies live under ``root`` (never the system temp dir), and so do the
    temp directories run_pilot creates while this context is active."""
    root.mkdir(parents=True, exist_ok=True)
    work = pathlib.Path(tempfile.mkdtemp(prefix="calibration-", dir=root))
    (work / "tmp").mkdir()
    previous = tempfile.tempdir
    tempfile.tempdir = str(work / "tmp")
    try:
        yield work
    finally:
        tempfile.tempdir = previous
        shutil.rmtree(work, ignore_errors=True)
        with contextlib.suppress(OSError):  # the default <out-dir>/work should not outlive the run
            root.rmdir()


def _call_info(comp: Completion, max_tokens: int, enable_thinking: bool) -> dict:
    return {
        "elapsed_s": comp.elapsed_s, "finish_reason": comp.finish_reason,
        "completion_tokens": comp.completion_tokens, "prompt_tokens": comp.prompt_tokens,
        "cached_tokens": comp.cached_tokens, "reasoning_chars": len(comp.reasoning),
        "content_chars": len(comp.content), "content_was_null": comp.content_was_null,
        "max_tokens": max_tokens, "enable_thinking": enable_thinking,
    }


def _identity(row: dict) -> dict:
    return {"task_id": row["task_id"], "diff_sha256": row["diff_sha256"], "key": row["key"],
            "language": row["language"], "hidden_pass": row["hidden_pass"], "visible_pass": row["visible_pass"]}


def _model_call(run: _Run, system: str, user: str, max_tokens: int, enable_thinking: bool) -> Completion:
    """One call plus the consecutive-transport-failure circuit breaker."""
    if run.transport_failures >= TRANSPORT_FAILURES_BEFORE_ABORT:
        raise TransportAbort(f"{run.transport_failures} consecutive transport failures; stopping with partial results")
    try:
        comp = chat_completion(run.cfg.endpoint, run.cfg.model, system, user, max_tokens=max_tokens,
                               enable_thinking=enable_thinking, timeout_s=run.cfg.http_timeout_s)
    except TransportError:
        run.transport_failures += 1
        raise
    run.transport_failures = 0
    return comp


def _execute(run: _Run, key: str, calls: list[str]) -> list[dict]:
    """The ``input -> base result -> candidate result`` table (reference included as adjudicator)."""
    spec = run.specs[key.split(".")[0]]
    sides = run.sides[key]
    outcomes = {
        "base": execute_probes(sides.base, spec, calls, run.probe_env, run.cfg.probe_timeout_s),
        "candidate": execute_probes(sides.candidate, spec, calls, run.probe_env, run.cfg.probe_timeout_s),
        "reference": execute_probes(sides.reference, spec, calls, run.probe_env, run.cfg.probe_timeout_s)
        if sides.reference else None,
    }
    table = []
    for index, call in enumerate(calls):
        base, cand = outcomes["base"][index], outcomes["candidate"][index]
        reference = outcomes["reference"][index] if outcomes["reference"] else None
        table.append({
            "index": index, "call": call,
            "base": asdict(base), "candidate": asdict(cand), "reference": asdict(reference) if reference else None,
            "difference": bool(base.observed and cand.observed and not base.equivalent_to(cand)),
        })
    return table


def _decorate(entry: dict) -> dict:
    base, cand = _obs(entry["base"]), _obs(entry["candidate"])
    reference = _obs(entry["reference"])
    verdict = classify_probe(base, cand, reference)
    entry.update(category=verdict["category"], reason=verdict["reason"],
                 category_side=verdict["side"], category_status=verdict["status"],
                 detail_differs=bool(base.equivalent_to(cand) and base.result != cand.result))
    return entry


def _confirm(run: _Run, task: str, call: str, base_result: str, candidate_result: str) -> dict:
    """The advisory 1-token confirmation. Its answer is metadata; nothing reads it as a verdict."""
    system, user = build_confirm_prompt(task, call, base_result, candidate_result)
    try:
        comp = _model_call(run, system, user, CONFIRM_MAX_TOKENS, False)
    except TransportError as exc:
        return {"answer": "unparsed", "raw": None, "error": str(exc), "elapsed_s": exc.elapsed_s}
    return {"answer": parse_confirm(comp), "raw": comp.content[:40], "error": None,
            "finish_reason": comp.finish_reason, "completion_tokens": comp.completion_tokens,
            "elapsed_s": comp.elapsed_s}


def run_e3_pair(run: _Run, dataset_row: dict) -> dict:
    cfg = run.cfg
    meta = run.meta[dataset_row["task_id"]]
    spec = run.specs[dataset_row["task_id"]]
    key = dataset_row["key"]
    system, user = build_probe_prompt(meta["prompt"], spec, run.diff[key], run.sources[key], "e3")
    row = {"kind": "e3", **_identity(dataset_row), "status": None, "unavailable_reason": None, "error": None,
           "call": None, "reply": None, "probes": [], "flagged": False, "counts": None, "duplicates_dropped": 0,
           "prompt_sha256": _sha256((system + "\n" + user).encode("utf-8"))}

    def unavailable(reason: str, error: str, comp: Completion | None = None) -> dict:
        row.update(status="unavailable", unavailable_reason=reason, error=error,
                   call=_call_info(comp, E3_MAX_TOKENS, False) if comp else None,
                   counts={category: 0 for category in CATEGORIES})
        return row

    try:
        comp = _model_call(run, system, user, E3_MAX_TOKENS, False)
    except TransportError as exc:
        return unavailable("other", str(exc))
    row["reply"] = comp.content[:REPLY_CAP]
    if comp.finish_reason == "length":
        return unavailable("truncated", "probe proposal truncated (finish_reason=length)", comp)
    if not comp.content.strip():
        return unavailable("other", "empty probe proposal", comp)
    try:
        probes = parse_probe_reply(comp.content, lang=spec.lang)
    except ProbeParseError as exc:
        row["rejected_lines"] = exc.rejected_lines
        return unavailable("parse_error", exc.detail, comp)
    row["call"] = _call_info(comp, E3_MAX_TOKENS, False)
    row["duplicates_dropped"] = probes.duplicates
    table = [_decorate(entry) for entry in _execute(run, key, [probe.call for probe in probes.probes])]
    for probe, entry in zip(probes.probes, table):
        entry["model_expected"] = probe.expected
        entry["advisory"] = None
        entry["advisory_agrees"] = None
        if cfg.e3_confirm and entry["difference"]:
            advisory = _confirm(run, meta["prompt"], probe.call, entry["base"]["result"], entry["candidate"]["result"])
            entry["advisory"] = advisory
            expected = {"accept": "yes", "block": "no"}.get(entry["category"])
            if expected and advisory["answer"] != "unparsed":
                entry["advisory_agrees"] = advisory["answer"] == expected
    counts = collections.Counter(entry["category"] for entry in table)
    row.update(status="ok", probes=table, flagged=counts["block"] > 0,
               counts={category: counts[category] for category in CATEGORIES})
    return row


def run_e4_pair(run: _Run, dataset_row: dict) -> dict:
    """Execute the frozen task-level boundary probe set against base/reference/candidate.

    E4 is the deterministic replay of the post-hoc study: no model calls, the probe
    set is committed data, and every classification comes from executed observations.
    """
    cfg = run.cfg
    meta = run.meta[dataset_row["task_id"]]
    key = dataset_row["key"]
    probes = BOUNDARY_PROBES.get(dataset_row["task_id"], [])
    row = {"kind": "e4", **_identity(dataset_row), "status": None, "unavailable_reason": None,
           "error": None, "probes": [], "flagged": False, "counts": None,
           "probe_set": len(probes)}
    if not probes:
        row["status"] = "no_probes"
        row["counts"] = {category: 0 for category in CATEGORIES}
        return row
    table = [_decorate(entry) for entry in _execute(run, key, probes)]
    counts = collections.Counter(entry["category"] for entry in table)
    row.update(status="ok", probes=table, flagged=counts["block"] > 0,
               counts={category: counts[category] for category in CATEGORIES})
    return row


def score_e4(rows: list[dict]) -> dict:
    """Truth table for the frozen-probe replay: flagged pairs against hidden labels.

    By the frozen labels a block on a hidden-pass pair is a wrong flag; the scorecard
    names the contract view separately, since a flag may be a real defect the hidden
    oracle misses (that is exactly what the frozen rs_05 pair is).
    """
    ok = [r for r in rows if r["status"] == "ok"]
    no_probes = sum(1 for r in rows if r["status"] == "no_probes")
    incorrect = [r for r in ok if r["hidden_pass"] is False]
    correct = [r for r in ok if r["hidden_pass"] is True]

    def flagged(group):
        return [r["key"] for r in group if r["flagged"]]

    reasons = collections.Counter(p["reason"] for r in ok for p in r["probes"])
    return {
        "pairs": len(ok),
        "no_probes": no_probes,
        "probes_executed": sum(r["probe_set"] for r in ok),
        "incorrect_flagged": flagged(incorrect),
        "correct_flagged": flagged(correct),
        "blocks_by_reason": dict(reasons),
    }


def run_e2_pair(run: _Run, dataset_row: dict, contract: str) -> dict:
    cfg = run.cfg
    meta = run.meta[dataset_row["task_id"]]
    spec = run.specs[dataset_row["task_id"]]
    key = dataset_row["key"]
    terms = CONTRACTS[contract]
    if terms["kind"] == "json":
        system = run.auditor["system"]
        user = build_audit_user_prompt(meta["prompt"], dataset_row["oracle_summary"], run.diff[key])
    else:
        system, user = build_probe_prompt(meta["prompt"], spec, run.diff[key], run.sources[key], "c")
    row = {"kind": "e2", "contract": contract, **_identity(dataset_row), "status": None, "unavailable_reason": None,
           "error": None, "call": None, "reply": None, "risk_level": None, "findings": [], "probes": None,
           "verify_s": 0.0, "audit_s": 0.0, "duplicates_dropped": 0,
           "prompt_sha256": _sha256((system + "\n" + user).encode("utf-8"))}

    def unavailable(reason: str, error: str, comp: Completion | None = None) -> dict:
        row.update(status="unavailable", unavailable_reason=reason, error=error,
                   call=_call_info(comp, terms["max_tokens"], terms["enable_thinking"]) if comp else None)
        return row

    try:
        comp = _model_call(run, system, user, terms["max_tokens"], terms["enable_thinking"])
    except TransportError as exc:
        row["audit_s"] = exc.elapsed_s
        return unavailable("other", str(exc))
    row["audit_s"] = comp.elapsed_s
    row["call"] = _call_info(comp, terms["max_tokens"], terms["enable_thinking"])
    row["reply"] = comp.content[:REPLY_CAP]
    if terms["kind"] == "json":
        verdict = parse_audit_completion(comp.content, comp.finish_reason, comp.completion_tokens)
        row.update(status=verdict["status"], unavailable_reason=verdict["unavailable_reason"], error=verdict["error"],
                   risk_level=verdict["risk_level"], findings=verdict["findings"])
        return row
    if comp.finish_reason == "length":
        return unavailable("truncated", "probe list truncated (finish_reason=length)", comp)
    if not comp.content.strip():
        return unavailable("other", "empty probe list", comp)
    try:
        probes = parse_probe_reply(comp.content, lang=spec.lang)
    except ProbeParseError as exc:
        row["rejected_lines"] = exc.rejected_lines
        return unavailable("parse_error", exc.detail, comp)
    row["duplicates_dropped"] = probes.duplicates
    started = time.monotonic()
    table = _execute(run, key, [probe.call for probe in probes.probes])
    row["verify_s"] = round(time.monotonic() - started, 3)
    row["audit_s"] = round(comp.elapsed_s + row["verify_s"], 3)
    classes: list[str] = []
    for probe, entry in zip(probes.probes, table):
        _decorate(entry)
        base, cand = _obs(entry["base"]), _obs(entry["candidate"])
        entry["expected"] = probe.expected
        entry["base_matches_claim"] = claim_matches(probe.expected or "", base)
        entry["candidate_matches_claim"] = claim_matches(probe.expected or "", cand)
        entry["class"] = probe_class(base, cand, entry["base_matches_claim"], entry["candidate_matches_claim"])
        entry["adjudication"] = {"category": entry["category"], "reason": entry["reason"]}
        entry["advisory"] = None
        entry["advisory_agrees"] = None
        classes.append(entry["class"])
    row["probes"] = table
    conclusive = {"refuted", "pre_existing_or_wrong_expectation", "candidate_only_matches"}
    if "regression" in classes:
        row.update(status="vetoed")
    elif any(name in conclusive for name in classes) or not classes:
        row.update(status="approved")  # `NONE` is an auditor asserting it found no counterexample
    else:
        row.update(status="unavailable", unavailable_reason="other", error="no executable probe")
    return row


def _toolchain_versions(languages: set[str]) -> dict[str, str | None]:
    versions = {}
    for lang in sorted(languages):
        tool = LANG_TOOL[lang]
        flag = "--version"
        try:
            versions[lang] = subprocess.run([tool, flag], capture_output=True, text=True, timeout=20, check=False).stdout.splitlines()[0]
        except (OSError, IndexError, subprocess.SubprocessError):
            versions[lang] = None
    return versions


def _git(*args: str) -> str | None:
    try:
        return subprocess.check_output(["git", *args], cwd=REPO_ROOT, stderr=subprocess.DEVNULL).decode().strip()
    except (OSError, subprocess.CalledProcessError):
        return None


def elimination_reason(metrics: dict, remaining: list[dict]) -> str | None:
    """Optimistic final rates with perfect decisions on every remaining pair."""
    total = metrics["audited"] + len(remaining)
    if total and metrics["unavailable"] / total >= UNAVAILABLE_GATE:
        return "unavailable"
    possible = metrics["blocked_known"] + sum(
        r["hidden_pass"] is False and r["visible_pass"] is not False for r in remaining
    )
    if possible and metrics["wrong_blocks"] / possible >= WRONG_BLOCK_GATE:
        return "wrong_block"
    return None


def run_calibration(cfg: Config) -> dict:
    exp_dir, suite, out_dir = cfg.exp_dir.resolve(), cfg.suite.resolve(), cfg.out_dir.resolve()
    _refuse_unsafe_out_dir(out_dir, exp_dir, suite)
    check_endpoint(cfg.endpoint, cfg.allow_remote_endpoint)
    if cfg.mode not in ("e3", "e2", "both", "e4"):
        raise ValueError("--mode must be e3, e2, both or e4")
    experiment = json.loads((exp_dir / "experiment.json").read_text(encoding="utf-8"))
    pairs, pair_stats = extract_pairs(exp_dir)
    selected, selection = select_pairs(pairs, cfg.pairs, cfg.tasks)
    if not selected:
        raise ValueError("no (task_id, diff_sha256) pairs selected")
    outputs = (out_dir / RESULTS_NAME, out_dir / MANIFEST_NAME, out_dir / SCORECARD_NAME)
    existing = [str(path) for path in outputs if path.exists()]
    if existing and not cfg.overwrite:
        raise ValueError(f"previous calibration output present ({existing[0]}); choose a new --out-dir or pass --overwrite")
    meta = load_suite_manifest(suite)
    unknown = sorted({p.task_id for p in selected} - set(meta))
    if unknown:
        raise ValueError(f"tasks absent from the suite manifest: {unknown}")
    languages = {meta[p.task_id]["language"] for p in selected}
    missing_tools = [LANG_TOOL[lang] for lang in sorted(languages) if not shutil.which(LANG_TOOL[lang])]
    if missing_tools and not cfg.dry_run:
        raise RuntimeError(f"required tools missing from PATH: {missing_tools}")

    out_dir.mkdir(parents=True, exist_ok=True)
    swap_start = api.read_swap_used_gb()
    if not cfg.dry_run and cfg.mode != "e4":
        check_server_health(cfg.endpoint)
    auditor = load_auditor_prompt(cfg) if (cfg.mode in ("e2", "both") or cfg.dry_run) else None

    log(f"[pairs] {pair_stats['archived_patches']} archived patches -> {pair_stats['distinct_pairs_with_patch']} distinct "
        f"(task_id, diff_sha256) pairs (+{pair_stats['no_patch_rows']} no-patch rows); selection={selection['selection']} "
        f"-> {len(selected)} pairs")
    dataset_rows: list[dict] = []
    result_rows: list[dict] = []
    aborted: str | None = None
    failure: BaseException | None = None
    results_path, manifest_path, scorecard_path = outputs
    for stale in outputs:
        if stale.exists():
            stale.unlink()

    eliminated = {}
    with _work_dir(cfg.work_dir or out_dir / "work") as work:
        run = _Run(cfg, work, exp_dir, suite, meta, auditor)
        with results_path.open("x", encoding="utf-8") as sink:
            def emit(row: dict) -> None:
                sink.write(json.dumps(row) + "\n")
                sink.flush()

            try:
                for pair in selected:
                    dataset_rows.append(_prepare_pair(run, pair))
                    emit(dataset_rows[-1])
                auditable = [row for row in dataset_rows if row["prepared"]]
                if cfg.dry_run:
                    log(f"[dry-run] dataset and plumbing validated for {len(auditable)}/{len(dataset_rows)} pairs; "
                        "no HTTP calls were made")
                else:
                    for index, row in enumerate(auditable):
                        if cfg.mode == "e4":
                            result = run_e4_pair(run, row)
                            emit(result)
                            result_rows.append(result)
                            log(f"[e4] {row['key']} hidden={_outcome_label(row['hidden_pass'])} {result['status']}"
                                + (f" probes={result['probe_set']} {result['counts']}" if result["status"] == "ok" else ""))
                        if cfg.mode in ("e3", "both"):
                            result = run_e3_pair(run, row)
                            emit(result)
                            result_rows.append(result)
                            log(f"[e3] {row['key']} hidden={_outcome_label(row['hidden_pass'])} {result['status']}"
                                + (f" probes={len(result['probes'])} {result['counts']}" if result["status"] == "ok" else "")
                                + f" ({(result['call'] or {}).get('elapsed_s', 0.0)}s)")
                        if cfg.mode in ("e2", "both"):
                            for contract in CONTRACTS:
                                if contract in eliminated:
                                    continue
                                result = run_e2_pair(run, row, contract)
                                emit(result)
                                result_rows.append(result)
                                if cfg.stop_eliminated and index + 1 < len(auditable):
                                    measured = [r for r in result_rows if r["kind"] == "e2" and r["contract"] == contract]
                                    reason = elimination_reason(score_contract(measured), auditable[index + 1:])
                                    if reason:
                                        eliminated[contract] = {"gate": reason, "skipped": len(auditable) - index - 1}
                                        log(f"[e2 {contract}] eliminated: {eliminated[contract]}")
                                call = result["call"] or {}
                                log(f"[e2 {contract}] {row['key']} hidden={_outcome_label(row['hidden_pass'])} "
                                    f"{result['status']}"
                                    + (f"/{result['unavailable_reason']}" if result["status"] == "unavailable" else "")
                                    + f" ({call.get('elapsed_s', 0.0)}s, {call.get('completion_tokens', 0)} tok, finish={call.get('finish_reason')})")
            except BaseException as exc:  # keep every row written so far; report, then re-raise
                aborted = f"{type(exc).__name__}: {exc}"
                failure = exc

    swap_end = api.read_swap_used_gb()
    e3_rows = [row for row in result_rows if row["kind"] == "e3"]
    e2_rows = [row for row in result_rows if row["kind"] == "e2"]
    e4_rows = [row for row in result_rows if row["kind"] == "e4"]
    scores = {
        "e3": score_e3(e3_rows),
        "e2": {contract: score_contract([row for row in e2_rows if row["contract"] == contract]) for contract in CONTRACTS},
        "e4": score_e4(e4_rows),
        "legacy": score_legacy(dataset_rows),
    }
    manifest = {
        "schema": "stage2-calibration/1",
        "timestamp_utc": datetime.now(timezone.utc).isoformat(),
        "experiment": experiment.get("experiment"),
        "experiment_dir": str(exp_dir),
        "suite_dir": str(suite),
        "out_dir": str(out_dir),
        "dry_run": cfg.dry_run,
        "mode": cfg.mode,
        "endpoint": cfg.endpoint,
        "model": cfg.model,
        "pairs": {**pair_stats, **selection},
        "contracts": {name: {**terms} for name, terms in CONTRACTS.items()} | {"E3": {"name": "R6 inputs only", "max_tokens": E3_MAX_TOKENS, "enable_thinking": False}},
        "stop_eliminated": cfg.stop_eliminated,
        "eliminated": eliminated,
        "e3_advisory_confirm": cfg.e3_confirm,
        "auditor_prompt": ({key: value for key, value in (auditor or {}).items() if key != "system"}
                           | {"sha256": _sha256(auditor["system"].encode("utf-8"))} if auditor else None),
        "reference_verification": run.reference,
        "missing_tools": missing_tools,
        "toolchain": _toolchain_versions(languages),
        "host": {"swap_start_gb": swap_start, "swap_end_gb": swap_end, "platform": platform.platform(),
                 "python": platform.python_version()},
        "provenance": {
            "calibrate_auditor_sha256": _sha256(pathlib.Path(__file__).read_bytes()),
            "run_pilot_sha256": _sha256(pathlib.Path(rp.__file__).read_bytes()),
            "suite_manifest_sha256": _sha256((suite / "manifest.json").read_bytes()),
            "revision": _git("rev-parse", "HEAD"),
            "git_status": _git("status", "--short"),
        },
        "gates": {"unavailable_rate_below": UNAVAILABLE_GATE, "wrong_block_rate_below": WRONG_BLOCK_GATE,
                  "incorrect_detected_baseline": "no-auditor baseline detects 0 by construction"},
        "rows": {"dataset": len(dataset_rows), "auditable": sum(1 for row in dataset_rows if row["prepared"]),
                 "e3": len(e3_rows), "e2": len(e2_rows), "e4": len(e4_rows)},
        "aborted": aborted,
        "scores": scores,
    }
    manifest_path.write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    scorecard_path.write_text(render_scorecard(manifest, dataset_rows, e3_rows, e2_rows, e4_rows), encoding="utf-8")
    if failure is not None:
        raise failure
    log(f"[done] {len(e3_rows)} E3 rows, {len(e2_rows)} E2 rows, {len(e4_rows)} E4 rows -> {out_dir / SCORECARD_NAME}")
    return manifest


def _prepare_pair(run: _Run, pair: Pair) -> dict:
    """Truth, oracle summary, snapshots and harness plumbing for one pair."""
    cfg = run.cfg
    meta = run.meta[pair.task_id]
    task_dir = run.suite / "tasks" / pair.task_id
    spec = run.specs.setdefault(pair.task_id, build_langspec(meta))
    ext = LANG_EXT[meta["language"]]
    started = time.monotonic()
    truth = api.evaluate_archived_patch(
        task_dir / "buggy", pair.patch_path, task_dir / f"test_hidden.{ext}",
        meta["visible_oracle"], meta["hidden_oracle"], run.env, cfg.oracle_timeout_s,
    )
    summary, summary_from_report = oracle_summary_for(run.exp_dir, pair)
    row = {
        "kind": "dataset", "key": pair.key, "task_id": pair.task_id, "diff_sha256": pair.diff_sha256,
        "language": meta["language"], "category": meta.get("category"), "holdout": meta.get("holdout"),
        "patch": str(pair.patch_path.relative_to(run.exp_dir)), "audited_in_experiment": pair.audited,
        "arms": [{"arm": arm, "legacy_verdict": verdict} for arm, verdict in pair.arms],
        "hidden_pass": truth["proposal_hidden_pass"], "visible_pass": truth["proposal_visible_pass"],
        "truth": truth, "oracle_summary": summary, "oracle_summary_from_report": summary_from_report,
        "prepared": False, "skip_reason": None, "reference": None, "plumbing": None,
    }
    if truth["proposal_eval_status"] != "evaluated":
        row["skip_reason"] = truth["proposal_eval_status"]
        log(f"[pair] {pair.key} hidden=unknown ({row['skip_reason']}); nothing to audit")
        return row
    if pair.task_id not in run.reference:
        run.reference[pair.task_id] = verify_reference(task_dir, meta, run.env, cfg.oracle_timeout_s, run.work)
    row["reference"] = run.reference[pair.task_id]
    diff = patch_diff_text(pair.patch_path)
    try:
        sides = build_sides(task_dir, diff, run.work / "pairs" / pair.key, run.env)
    except PatchApplyError as exc:
        row["skip_reason"] = str(exc)
        log(f"[pair] {pair.key} not auditable: {exc}")
        return row
    run.sides[pair.key] = sides
    run.diff[pair.key] = diff[:DIFF_CAP] + ("\n[diff truncated]" if len(diff) > DIFF_CAP else "")
    run.sources[pair.key] = {}
    for name in spec.sources:
        content = (sides.candidate / name).read_text(errors="replace")
        run.sources[pair.key][name] = content[:SOURCE_CAP] + ("\n[truncated]" if len(content) > SOURCE_CAP else "")
    checked = {}
    for side in ("base", "reference", "candidate"):
        directory = getattr(sides, side)
        checked[side] = run.plumbing(spec, directory) if directory else None
    row.update(prepared=True, plumbing=checked)
    reference = row["reference"]
    if reference.get("present") and not reference["verified"]:
        run.sides[pair.key] = Sides(sides.base, sides.candidate, None)  # an unverified reference is no contract
    plumbing = "/".join("-" if checked[side] is None else "ok" if checked[side]["ok"] else "FAIL"
                        for side in ("base", "reference", "candidate"))
    log(f"[pair] {pair.key} hidden={_outcome_label(row['hidden_pass'])} visible={_outcome_label(row['visible_pass'])} "
        f"reference={'verified' if reference.get('verified') else 'unavailable'} plumbing={plumbing} "
        f"({time.monotonic() - started:.1f}s)")
    return row


# --------------------------------------------------------------------------- scoring


# Every classify_probe() reason, by the category it belongs to (the scorecard's breakdown).
_REASON_CATEGORY = {
    "contract_regression": "block", "required_behavior_violated": "block", "required_behavior_missing": "block",
    "task_required_change": "accept", "unexplained_difference": "escalate",
    "no_behavior_change": "record", "unsupported_probe": "record",
}


def _rate(num: int, den: int) -> str:
    return f"{num}/{den} ({100.0 * num / den:.1f}%)" if den else "n/a"


def gate_verdict(value: float | None, limit: float) -> str:
    return "n/a" if value is None else ("PASS" if value < limit else "FAIL")


def _by_truth(rows: list[dict]) -> dict[str, int]:
    return {"good": sum(1 for r in rows if r["hidden_pass"] is True),
            "bad": sum(1 for r in rows if r["hidden_pass"] is False),
            "unknown": sum(1 for r in rows if r["hidden_pass"] is None)}


def evaluate_gates(metrics: dict, baseline_detected: int = 0) -> dict[str, str]:
    detection = ("n/a" if metrics["audited"] == 0
                 else "PASS" if metrics["incorrect_detected"] > baseline_detected else "FAIL")
    return {"unavailable_rate": gate_verdict(metrics["unavailable_rate"], UNAVAILABLE_GATE),
            "wrong_block_rate": gate_verdict(metrics["wrong_block_rate"], WRONG_BLOCK_GATE),
            "incorrect_detected": detection}


def score_contract(rows: list[dict], baseline_detected: int = 0) -> dict:
    """Stage 1 / promotion-gate metrics for one auditor contract.

    wrong-block follows ``run_pilot.write_scorecard`` exactly: blocked = vetoed or
    unavailable (fail-closed), restricted to pairs with a measured hidden outcome and a
    non-failing visible oracle; wrong = blocked with hidden pass.
    """
    audited = len(rows)
    approved = [r for r in rows if r["status"] == "approved"]
    vetoed = [r for r in rows if r["status"] == "vetoed"]
    unavailable = [r for r in rows if r["status"] == "unavailable"]
    reasons = collections.Counter(r["unavailable_reason"] for r in unavailable)
    blocked = [r for r in rows if r["status"] in ("vetoed", "unavailable")]
    blocked_known = [r for r in blocked if r["hidden_pass"] is not None and r["visible_pass"] is not False]
    wrong = sum(1 for r in blocked_known if r["hidden_pass"] is True)
    veto_known = [r for r in blocked_known if r["status"] == "vetoed"]
    wrong_veto = sum(1 for r in veto_known if r["hidden_pass"] is True)
    usable = len(approved) + len(vetoed)
    audit_s = sum(r["audit_s"] for r in rows)
    tokens = [r["call"]["completion_tokens"] for r in rows if r["call"]]
    metrics = {
        "audited": audited,
        "usable": usable,
        "unavailable": len(unavailable),
        "unavailable_reasons": {reason: reasons.get(reason, 0) for reason in UNAVAILABLE_REASONS},
        "unavailable_rate": len(unavailable) / audited if audited else None,
        "approved": _by_truth(approved),
        "vetoed": _by_truth(vetoed),
        "unavailable_by_truth": _by_truth(unavailable),
        "blocked_known": len(blocked_known),
        "wrong_blocks": wrong,
        "wrong_block_rate": wrong / len(blocked_known) if blocked_known else None,
        "veto_known": len(veto_known),
        "wrong_blocks_veto_only": wrong_veto,
        "wrong_block_rate_veto_only": wrong_veto / len(veto_known) if veto_known else None,
        "incorrect_detected": sum(1 for r in vetoed if r["hidden_pass"] is False),
        "incorrect_blocked_fail_closed": sum(1 for r in blocked if r["hidden_pass"] is False),
        "false_accepts": sum(1 for r in approved if r["hidden_pass"] is False),
        "audit_s_total": round(audit_s, 3),
        "audit_s_per_usable": audit_s / usable if usable else math.inf,
        "completion_tokens": {"total": sum(tokens), "median": statistics.median(tokens) if tokens else None,
                              "with_reasoning": sum(1 for r in rows if r["call"] and r["call"]["reasoning_chars"] > 0)},
    }
    metrics["gates"] = evaluate_gates(metrics, baseline_detected)
    return metrics


def score_e3(rows: list[dict]) -> dict:
    ok = [r for r in rows if r["status"] == "ok"]
    unavailable = collections.Counter(r["unavailable_reason"] for r in rows if r["status"] == "unavailable")
    probes = [dict(entry, key=r["key"], hidden_pass=r["hidden_pass"]) for r in ok for entry in r["probes"]]
    categories = collections.Counter(p["category"] for p in probes)
    reasons = collections.Counter(p["reason"] for p in probes)
    incorrect = [r for r in ok if r["hidden_pass"] is False]
    correct = [r for r in ok if r["hidden_pass"] is True]

    def flagged(group: list[dict]) -> list[dict]:
        return [r for r in group if r["flagged"]]

    def differing(group: list[dict]) -> list[dict]:
        return [r for r in group if any(p["difference"] for p in r["probes"])]

    advisory = [p for r in ok for p in r["probes"] if p.get("advisory")]
    tokens = [r["call"]["completion_tokens"] for r in ok]

    def truth_group(group: list[dict], truth: bool) -> dict:
        """E3 outcome for the pairs of one hidden truth (False = incorrect candidates)."""
        return {"pairs": len(group), "flagged": len(flagged(group)), "with_difference": len(differing(group)),
                "accept_probes": sum(1 for p in probes if p["hidden_pass"] is truth and p["category"] == "accept")}

    return {
        "pairs": len(rows),
        "usable": len(ok),
        "unavailable": {reason: unavailable.get(reason, 0) for reason in UNAVAILABLE_REASONS},
        "probes_proposed": len(probes),
        "probes_executed": sum(1 for p in probes if p["base"]["kind"] and p["candidate"]["kind"]),
        "categories": {category: categories[category] for category in CATEGORIES},
        "reasons": dict(sorted(reasons.items())),
        "unsupported_sides": dict(sorted(collections.Counter(p["category_side"] for p in probes if p["reason"] == "unsupported_probe").items())),
        "message_only_differences": sum(1 for p in probes if p["detail_differs"]),
        "incorrect": truth_group(incorrect, False),
        "correct": truth_group(correct, True),
        "flagged_correct": [
            r["key"] + " (" + ", ".join(sorted({p["reason"] for p in r["probes"] if p["category"] == "block"})) + ")"
            for r in flagged(correct)],
        "advisory": {
            "asked": len(advisory),
            "answers": {answer: sum(1 for p in advisory if p["advisory"]["answer"] == answer)
                        for answer in ("yes", "no", "unparsed")},
            "agree": sum(1 for p in advisory if p.get("advisory_agrees") is True),
            "disagree": sum(1 for p in advisory if p.get("advisory_agrees") is False),
            "unjudged": sum(1 for p in advisory if p.get("advisory_agrees") is None),
        },
        "completion_tokens": {"total": sum(tokens), "median": statistics.median(tokens) if tokens else None},
    }


def score_legacy(dataset_rows: list[dict]) -> dict[str, dict[str, int]]:
    """Verdicts recorded in the source experiment on the selected pairs (the pre-R2 parser)."""
    counts: collections.Counter = collections.Counter()
    for row in dataset_rows:
        truth = "good" if row["hidden_pass"] is True else "bad" if row["hidden_pass"] is False else "unknown"
        for arm in row["arms"]:
            if arm["legacy_verdict"] in VERDICTS:
                counts[(arm["legacy_verdict"], truth)] += 1
    return {verdict: {truth: counts[(verdict, truth)] for truth in ("good", "bad", "unknown")} for verdict in VERDICTS}


# --------------------------------------------------------------------------- scorecard


def _cell(text: str, limit: int = 110) -> str:
    text = _compact(text.replace("\t", "\\t").replace("\r", "\\r"), limit)  # whitespace-only results must stay visible
    return "`" + text.replace("|", "\\|").replace("`", "'") + "`" if text else "n/a"


def _counts(counts: dict) -> str:
    return ", ".join(f"{name} {count}" for name, count in sorted(counts.items())) or "-"


def _truth_label(row: dict) -> str:
    return _outcome_label(row["hidden_pass"])


def render_scorecard(manifest: dict, dataset_rows: list[dict], e3_rows: list[dict], e2_rows: list[dict],
                     e4_rows: list[dict] | None = None) -> str:
    pairs = manifest["pairs"]
    scores = manifest["scores"]
    e4_rows = e4_rows or []
    lines = ["# Stage 2 Auditor Calibration Scorecard", ""]
    if manifest["dry_run"]:
        lines += ["> **DRY RUN.** The dataset, hidden-oracle truth and execution plumbing were validated; "
                  "no model call was made and no contract was measured.", ""]
    if manifest["aborted"]:
        lines += [f"> **ABORTED:** `{manifest['aborted']}`. Rows below are the evidence gathered before the abort.", ""]
    auditor = manifest["auditor_prompt"]
    lines += [
        f"- Experiment `{manifest['experiment']}` from `{manifest['experiment_dir']}`; suite `{manifest['suite_dir']}`",
        f"- Generated {manifest['timestamp_utc']} · mode `{manifest['mode']}` · endpoint `{manifest['endpoint']}` · "
        f"model `{manifest['model']}`",
        f"- Pairs: `{pairs['selection']}` selection -> **{pairs['selected']}** of {pairs['distinct_pairs_with_patch']} distinct "
        f"patches ({pairs['archived_patches']} archived, {pairs['distinct_keys_including_no_patch']} distinct keys "
        f"including {pairs['no_patch_rows']} no-patch row(s)); never-audited included: {pairs['never_audited_included']}",
        f"- Swap used: {manifest['host']['swap_start_gb']} GB at start, {manifest['host']['swap_end_gb']} GB at end",
        "- Auditor system prompt (contracts A/B): " + (
            f"`{auditor['source']}` (sha256 `{auditor['sha256'][:12]}`)"
            + ("" if not auditor["user_template_fragments_missing"] else " - **user template fragments missing: "
               + ", ".join(auditor["user_template_fragments_missing"]) + "**") if auditor else "not loaded"),
        "",
    ]
    lines += [
        "## Definitions",
        "",
        "- **Truth**: hidden oracle replayed on each archived patch via `run_pilot.evaluate_archived_patch` "
        "(`pass` = correct candidate, `fail` = incorrect).",
        "- **Audited**: pairs sent to the model under the contract. **Usable**: `approved` + `vetoed`. "
        "**Unavailable**: split truncated (`finish_reason=length`) / parse_error (unreadable reply) / other "
        "(transport, empty content).",
        "- **Wrong-block rate**: (vetoed or unavailable) pairs with hidden `pass` ÷ the same with a measured "
        "hidden outcome and non-failing visible oracle - the Stage 1 fail-closed definition. Veto-only shown in brackets.",
        "- **Incorrect detected**: `vetoed` on hidden `fail`. Baseline is the no-auditor policy, which detects 0.",
        "- **Audit s / usable verdict**: all audit seconds (including unavailable calls; contract C adds probe "
        "execution) ÷ usable verdicts.",
        "- **E3 categories** (`docs/CUMULATIVE_PLAN.md`): block = confirmed violation of a trusted contract; "
        "accept = expected behaviour change required by the task; escalate = unexplained difference; record = "
        "inconclusive or unsupported. The contract is the verified reference solution run on the same input; "
        "without one, every difference escalates. Results compare by value and failure type, never by message text.",
        "",
        "## Dataset",
        "",
        "| Pair | Legacy verdicts | Visible | Hidden | Reference | Plumbing base/reference/candidate | Auditable |",
        "|---|---|---|---|---|---|---|",
    ]
    for row in dataset_rows:
        verdicts = collections.Counter(arm["legacy_verdict"] for arm in row["arms"] if arm["legacy_verdict"] in VERDICTS)
        legacy = ", ".join(f"{verdict}x{count}" for verdict, count in sorted(verdicts.items())) or "-"
        reference = row["reference"] or {}
        reference_label = ("verified" if reference.get("verified") else
                           f"unverified (v={reference.get('visible_exit')}, h={reference.get('hidden_exit')})"
                           if reference.get("present") else "absent")
        plumbing = row["plumbing"]
        plumbing_label = "-" if not plumbing else "/".join(
            "-" if plumbing.get(side) is None else
            ("ok" if plumbing[side]["ok"] else _compact(plumbing[side]["detail"], 60))
            for side in ("base", "reference", "candidate"))
        lines.append(
            f"| `{row['key']}` | {legacy} | {_outcome_label(row['visible_pass'])} | "
            f"{_truth_label(row)} | {reference_label} | {plumbing_label} | "
            f"{'yes' if row['prepared'] else 'no: ' + str(row['skip_reason'])} |"
        )
    lines.append("")

    if e3_rows:
        s = scores["e3"]
        lines += [
            "## E3 - R6 boundary probes (inputs from the model; expectations from base and reference)",
            "",
            f"- Pairs {s['pairs']} · usable replies {s['usable']} · unavailable {s['unavailable']['truncated']}/"
            f"{s['unavailable']['parse_error']}/{s['unavailable']['other']} [trunc/parse/other]",
            f"- Probes proposed {s['probes_proposed']} · executed on base and candidate {s['probes_executed']} · "
            f"unsupported by side: {_counts(s['unsupported_sides'])} · message-only differences treated as equal "
            f"{s['message_only_differences']}",
            "",
            "| Probe category | Count | Reasons |",
            "|---|---:|---|",
        ]
        for category in CATEGORIES:
            breakdown = _counts({reason: count for reason, count in s["reasons"].items()
                                 if _REASON_CATEGORY.get(reason) == category})
            lines.append(f"| {category} | {s['categories'][category]} | {breakdown} |")
        lines += [
            "",
            "| Truth (hidden oracle) | Pairs | Flagged (>= 1 block) | Any base/candidate difference (R6 signal) | Accept probes |",
            "|---|---:|---:|---:|---:|",
            f"| incorrect (hidden fail) | {s['incorrect']['pairs']} | **{s['incorrect']['flagged']}** | "
            f"{s['incorrect']['with_difference']} | {s['incorrect']['accept_probes']} |",
            f"| correct (hidden pass) | {s['correct']['pairs']} | {s['correct']['flagged']} | "
            f"{s['correct']['with_difference']} | {s['correct']['accept_probes']} |",
            "",
            "- Blocks on correct candidates (false flags by hidden truth): "
            + (", ".join(f"`{item}`" for item in s["flagged_correct"]) or "none"),
            f"- Advisory 1-token confirmation: asked {s['advisory']['asked']}, answers yes "
            f"{s['advisory']['answers']['yes']} / no {s['advisory']['answers']['no']} / unparsed "
            f"{s['advisory']['answers']['unparsed']}; agrees with the reference adjudication {s['advisory']['agree']}, "
            f"disagrees {s['advisory']['disagree']}, unjudged {s['advisory']['unjudged']}. Advisory only - no category "
            "above reads it.",
            "",
        ]
        for row in e3_rows:
            if row["status"] != "ok":
                lines += [f"### `{row['key']}` - hidden {_truth_label(row)} - unavailable "
                          f"({row['unavailable_reason']}: {_compact(str(row['error']), 160)})", ""]
                continue
            lines += [
                f"### `{row['key']}` - hidden {_truth_label(row)} - "
                + ("flagged" if row["flagged"] else "not flagged"),
                "",
                "| # | input | base | reference | candidate | category | reason | advisory |",
                "|---:|---|---|---|---|---|---|---|",
            ]
            for p in row["probes"]:
                advisory = p.get("advisory")
                advisory_label = "-" if advisory is None else (
                    advisory["answer"] + ("" if p.get("advisory_agrees") is None else
                                          " (agrees)" if p["advisory_agrees"] else " (disagrees)"))
                lines.append(
                    f"| {p['index']} | {_cell(p['call'])} | {_cell(p['base']['result'])} | "
                    f"{_cell(p['reference']['result']) if p['reference'] else '-'} | {_cell(p['candidate']['result'])} | "
                    f"{p['category']} | {p['reason']} | {advisory_label} |"
                )
            lines.append("")

    if manifest.get("eliminated"):
        lines += ["**Partial E2 counts.** These contracts cannot pass even with perfect remaining decisions. "
                  "Do not compare prefix rates or costs across contracts.", ""]
        for name, stop in manifest["eliminated"].items():
            lines += [f"- {name} failed {stop['gate']}, skipped {stop['skipped']} calls."]
        lines.append("")
    if e4_rows:
        e4 = scores["e4"]
        incorrect_total = sum(1 for r in e4_rows if r["status"] == "ok" and r["hidden_pass"] is False)
        lines += [
            "## E4 - frozen boundary probes (no model calls)",
            "",
            f"- Pairs {e4['pairs']} · without a probe set {e4['no_probes']} · probe executions {e4['probes_executed']}",
            f"- Incorrect (hidden fail) pairs flagged: {len(e4['incorrect_flagged'])}/{incorrect_total}"
            + (f" {e4['incorrect_flagged']}" if e4["incorrect_flagged"] else " (none)"),
            f"- Correct (hidden pass) pairs flagged by the frozen labels: {len(e4['correct_flagged'])}"
            + (f" {e4['correct_flagged']}" if e4["correct_flagged"] else " (none)")
            + " — by contract these may be real defects the hidden oracle misses; the frozen label stands.",
            f"- Blocks by reason: {e4['blocks_by_reason'] or '-'}",
            "",
        ]
        for row in e4_rows:
            if row["status"] != "ok":
                continue
            lines += [
                f"### `{row['key']}` - hidden {_truth_label(row)} - "
                + ("flagged" if row["flagged"] else "not flagged"),
                "",
                "| # | input | base | reference | candidate | category | reason |",
                "|---:|---|---|---|---|---|---|",
            ]
            for p in row["probes"]:
                lines.append(
                    f"| {p['index']} | {_cell(p['call'])} | {_cell(p['base']['result'])} | "
                    f"{_cell(p['reference']['result']) if p['reference'] else '-'} | {_cell(p['candidate']['result'])} | "
                    f"{p['category']} | {p['reason']} |"
                )
            lines.append("")
    if e2_rows:
        lines += [
            "## E2 - three auditor contracts",
            "",
            "| Contract | Audited | Usable | Unavailable (<10%) | Approved good/bad | Vetoed wrong/right | "
            "Unavailable good/bad/unk | Wrong-block (<20%) | Incorrect detected (baseline 0) | Audit s / usable verdict |",
            "|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|",
        ]
        for contract, terms in CONTRACTS.items():
            m = scores["e2"][contract]
            reasons = m["unavailable_reasons"]
            per_usable = m["audit_s_per_usable"]
            lines.append(
                f"| `{contract}` {terms['name']}, {terms['max_tokens']} tok, thinking "
                f"{'on' if terms['enable_thinking'] else 'off'} | {m['audited']} | {m['usable']} | "
                f"{_rate(m['unavailable'], m['audited'])} {m['gates']['unavailable_rate']} "
                f"[{reasons['truncated']}/{reasons['parse_error']}/{reasons['other']}] | "
                f"{m['approved']['good']}/{m['approved']['bad']} | {m['vetoed']['good']}/{m['vetoed']['bad']} | "
                f"{m['unavailable_by_truth']['good']}/{m['unavailable_by_truth']['bad']}/{m['unavailable_by_truth']['unknown']} | "
                f"{_rate(m['wrong_blocks'], m['blocked_known'])} {m['gates']['wrong_block_rate']} "
                f"[veto-only {_rate(m['wrong_blocks_veto_only'], m['veto_known'])}] | "
                f"{m['incorrect_detected']} {m['gates']['incorrect_detected']} | "
                f"{'inf ' if math.isinf(per_usable) else format(per_usable, '.1f')}s "
                f"({m['audit_s_total']:.1f}s/{m['usable']}) |"
            )
        lines += [
            "",
            "- Reasoning observed (non-empty `reasoning` after thinking): "
            + ", ".join(f"`{contract}` {scores['e2'][contract]['completion_tokens']['with_reasoning']}/"
                        f"{scores['e2'][contract]['audited']} calls" for contract in CONTRACTS if CONTRACTS[contract]["enable_thinking"])
            + ". A zero here means contract B did not actually think on this server/model.",
            "- Completion tokens per contract (total / median per call): "
            + ", ".join(f"`{contract}` {scores['e2'][contract]['completion_tokens']['total']} / "
                        f"{scores['e2'][contract]['completion_tokens']['median']}" for contract in CONTRACTS),
            "",
            "### Verdicts per pair",
            "",
            "| Pair | Hidden | E3 | `A` | `B` | `C` |",
            "|---|---|---|---|---|---|",
        ]
        e3_by_key = {row["key"]: row for row in e3_rows}
        for row in dataset_rows:
            if not row["prepared"]:
                continue
            verdicts = {r["contract"]: r for r in e2_rows if r["key"] == row["key"]}
            e3 = e3_by_key.get(row["key"])
            e3_label = "-" if e3 is None else ("n/a" if e3["status"] != "ok" else
                                               "block " + str(e3["counts"]["block"]) + "/accept " + str(e3["counts"]["accept"]))
            cells = []
            for contract in CONTRACTS:
                verdict = verdicts.get(contract)
                cells.append("-" if verdict is None else
                             verdict["status"] + (f" ({verdict['unavailable_reason']})" if verdict["status"] == "unavailable" else ""))
            lines.append(f"| `{row['key']}` | {_truth_label(row)} | {e3_label} | " + " | ".join(cells) + " |")
        legacy = scores["legacy"]
        lines += [
            "",
            "### Reference point: verdicts recorded in the source experiment on these pairs",
            "",
            "Pre-R2 parser (a truncated reply could be salvaged as a veto); not a contract under test.",
            "",
            "| Legacy verdict | on correct (hidden pass) | on incorrect (hidden fail) | unknown |",
            "|---|---:|---:|---:|",
        ]
        for verdict in VERDICTS:
            lines.append(f"| {verdict} | {legacy[verdict]['good']} | {legacy[verdict]['bad']} | {legacy[verdict]['unknown']} |")
        lines.append("")

    lines += [
        "## Reading this scorecard",
        "",
        "- Small sample: rates on a dozen pairs are counts, not estimates. A single pair moves the unavailable "
        "rate by several points.",
        "- A block on a hidden-`pass` candidate counts as a wrong block by definition even when the reference "
        "confirms a real regression (the hidden tests may be incomplete); the E3 reason names which.",
        "- Probes are model-generated expressions executed with the caller's privileges in disposable copies; "
        "only run against trusted suites.",
        "",
    ]
    return "\n".join(lines)


# --------------------------------------------------------------------------- CLI


def build_parser() -> argparse.ArgumentParser:
    default_mlx = REPO_ROOT / "mlx-swarm" / "src" / "mlx.rs"
    ap = argparse.ArgumentParser(description="Stage 2 auditor calibration (E3 + E2).",
                                 formatter_class=argparse.RawDescriptionHelpFormatter, epilog=__doc__.split("Usage:", 1)[-1])
    ap.add_argument("--experiment-dir", type=pathlib.Path, required=True,
                    help="completed pilot results dir holding experiment.json, pilot_runs.jsonl and logs/*/*.patch")
    ap.add_argument("--suite", type=pathlib.Path, default=BASE, help="frozen task dir with manifest.json (default: %(default)s)")
    ap.add_argument("--out-dir", type=pathlib.Path, required=True,
                    help="output dir; refused when it is inside --experiment-dir or --suite")
    ap.add_argument("--endpoint", default="http://127.0.0.1:8080/v1/chat/completions",
                    help="OpenAI-compatible chat completions URL (loopback only unless --allow-remote-endpoint)")
    ap.add_argument("--mode", choices=("e3", "e2", "both", "e4"), default="both",
                    help="which experiment to run (default: both, E3 first; e4 = frozen probes, no model)")
    ap.add_argument("--dry-run", action="store_true",
                    help="extract the dataset, attach truth and validate plumbing without any HTTP call")
    ap.add_argument("--pairs", choices=("audited", "all"), default="audited",
                    help="audited = distinct pairs that received a legacy audit call (the documented E2 population); "
                         "all = every archived patch (default: %(default)s)")
    ap.add_argument("--tasks", default="", help="comma-separated task ids to restrict the pairs to")
    ap.add_argument("--model", default="default_model",
                    help='"model" field; mlx_lm.server maps only default_model to its loaded model')
    ap.add_argument("--timeout", type=int, default=HTTP_TIMEOUT_S, help="HTTP timeout per model call in seconds")
    ap.add_argument("--oracle-timeout", type=int, default=ORACLE_TIMEOUT_S, help="per-oracle timeout in seconds")
    ap.add_argument("--probe-timeout", type=int, default=PROBE_TIMEOUT_S, help="per-probe run timeout in seconds")
    ap.add_argument("--stop-eliminated", action="store_true",
                    help="Skip remaining E2 calls when a rate gate is mathematically unreachable")
    ap.add_argument("--no-e3-confirm", dest="e3_confirm", action="store_false",
                    help="skip the advisory 1-token confirmation calls")
    ap.add_argument("--mlx-rs", type=pathlib.Path, default=default_mlx,
                    help="mlx-swarm source holding audit_diff(); Contract A/B take their system prompt from it")
    ap.add_argument("--auditor-system-prompt", type=pathlib.Path,
                    help="use this file as the auditor system prompt instead of extracting it from --mlx-rs")
    ap.add_argument("--allow-remote-endpoint", action="store_true",
                    help="permit a non-loopback --endpoint (sends patch text off this machine)")
    ap.add_argument("--work-dir", type=pathlib.Path, help="where disposable copies go (default: <out-dir>/work)")
    ap.add_argument("--overwrite", action="store_true",
                    help="replace previous calibration output (results, manifest, scorecard) in --out-dir")
    return ap


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    cfg = Config(
        exp_dir=args.experiment_dir, out_dir=args.out_dir, suite=args.suite, endpoint=args.endpoint,
        mode=args.mode, dry_run=args.dry_run, pairs=args.pairs,
        tasks=[task.strip() for task in args.tasks.split(",") if task.strip()],
        model=args.model, http_timeout_s=args.timeout, oracle_timeout_s=args.oracle_timeout,
        probe_timeout_s=args.probe_timeout, e3_confirm=args.e3_confirm, stop_eliminated=args.stop_eliminated, mlx_rs=args.mlx_rs,
        auditor_system_prompt=args.auditor_system_prompt, allow_remote_endpoint=args.allow_remote_endpoint,
        work_dir=args.work_dir, overwrite=args.overwrite,
    )
    try:
        manifest = run_calibration(cfg)
    except TransportAbort as exc:  # partial rows and scorecard are already written
        log(f"[aborted] {exc}; partial results and scorecard are in {cfg.out_dir}")
        return 1
    except (ValueError, FileNotFoundError, RuntimeError) as exc:  # refusals and unreadable inputs
        build_parser().error(f"{type(exc).__name__}: {exc}")
    except KeyboardInterrupt:
        log("[interrupted] partial results, if any, are in --out-dir")
        return 130
    pairs = manifest["pairs"]
    log(f"[pairs] selected {pairs['selected']} ({pairs['selection']}) of {pairs['distinct_pairs_with_patch']} distinct "
        f"(task, diff) pairs; {manifest['rows']['auditable']}/{manifest['rows']['dataset']} auditable")
    return 1 if manifest["aborted"] else 0


if __name__ == "__main__":
    raise SystemExit(main())
