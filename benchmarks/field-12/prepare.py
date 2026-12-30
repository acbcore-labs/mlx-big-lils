"""Build a local Pilot-compatible suite from Git blobs, without importing projects."""
import argparse
import ast
import hashlib
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

from cases import CASES, MUTATIONS, PROBES

HERE = Path(__file__).resolve().parent
SUITE_SHA256 = "c7bf4663e17da6fa3b13f736b28cb7ec31ee4c7930a998a7fb9d8499794a7ca9"
V2_SHA256 = "e64ed00e238e067113036fb355a7a4c65a8399a403ac0ab5d47393fda24a41c4"
PINS = {
    "mlx": "a89d7448a42d167770047bbecf64deff650a9520",
    "counterfield": "6add19f61039cdedc6da246f5439898386fea842",
    "sopher": "491b0586d6d7489e0210ca82d8637f2ea684ab69",
}
# Only the listed definitions are copied into each disposable package.
MODULES = {
    "mlx": {
        "scripts/bench_suite.py": "THINK_PAIRS strip_thinking extract_code_block",
        "benchmarks/pilot-24/run_pilot.py": "policy_metrics context_metrics",
    },
    "counterfield": {
        "counterfield/ledger.py": "require",
        "counterfield/invalidation.py": "expand",
        "counterfield/supervision.py": "vote",
        "counterfield/workload.py": "expected verify",
    },
    "sopher": {
        "sopher/benchmarks/causal/source_extract.py": "fields number parse_event parse_question",
        "sopher/benchmarks/causal/source_score.py": "state",
    },
}
IMPORTS = {"invalidation": "from ledger import require\n", "workload": "import ast\n",
           "source_extract": "import re\n"}
REJECT = """
def reject(fn, *args):
    try:
        fn(*args)
    except ValueError:
        return
    raise AssertionError('expected ValueError')

"""


def extract(root, pin, path, names):
    source = subprocess.check_output(
        ["git", "-C", root, "show", f"{pin}:{path}"], text=True)
    selected = {}
    for node in ast.parse(source).body:
        if isinstance(node, ast.FunctionDef):
            name = node.name
        elif isinstance(node, ast.Assign) and isinstance(node.targets[0], ast.Name):
            name = node.targets[0].id
        else:
            continue
        if name in names.split():
            selected[name] = ast.get_source_segment(source, node)
    if set(selected) != set(names.split()):
        raise ValueError(f"missing definition in {path}")
    return selected


def render(path, definitions, missing=None):
    parts = [IMPORTS.get(Path(path).stem, "")]
    for name, code in definitions.items():
        if name == missing:
            code = code.splitlines()[0] + '\n    raise NotImplementedError("field task")'
        parts.append(code)
    return "\n\n".join(parts).strip() + "\n"


def review_probe(target, function):
    return f"from {Path(target).stem} import *\n" + REJECT + PROBES[function] + "\n"


def check(folder, target, reference, function):
    # Run controls outside the suite so neither answers nor bytecode reach the agent.
    with TemporaryDirectory() as temp:
        work = Path(temp)
        for file in (folder / "buggy").glob("*.py"):
            (work / file.name).write_bytes(file.read_bytes())
        (work / "test_hidden.py").write_bytes((folder / "test_hidden.py").read_bytes())
        (work / "probe.py").write_text(review_probe(target, function))
        old, new = MUTATIONS[function]
        if reference.count(old) != 1:
            raise ValueError(f"ambiguous mutation for {function}")
        for control in ("stub", "reference", "mutant"):
            if control != "stub":
                (work / target).write_text(reference if control == "reference"
                                           else reference.replace(old, new))
            tests = ["test_visible.py", "test_hidden.py"]
            if control == "reference":
                tests.append("probe.py")
            for test in tests:
                p = subprocess.run([sys.executable, "-ESB", test], cwd=work,
                                   capture_output=True, text=True, timeout=5)
                if control == "mutant" and test == "test_hidden.py":
                    if p.returncode == 1 and "AssertionError" in p.stderr:
                        continue
                elif control != "stub" and p.returncode == 0:
                    continue
                if control == "stub" and p.returncode == 1 and p.stderr.rstrip().endswith(
                        "NotImplementedError: field task"):
                    continue
                raise ValueError(f"{folder.name} {test} control={control}: {p.stderr}")


def fingerprint(suite):
    digest = hashlib.sha256()
    for file in sorted(suite.rglob("*")):
        if file.is_symlink():
            raise ValueError(f"symlink in suite: {file}")
        if file.is_dir() or file == suite / "manifest.json":
            continue
        if not file.is_file() or file.suffix != ".py":
            raise ValueError(f"unexpected file in suite: {file}")
        digest.update(str(file.relative_to(suite)).encode() + b"\0")
        digest.update(hashlib.sha256(file.read_bytes()).digest())
    digest.update((suite / "manifest.json").read_bytes())
    return digest.hexdigest()


def cases_for(version):
    if version == 1:
        return CASES
    if version != 2:
        raise ValueError("unknown Field version")
    # Keep the real implementation and require its behavior explicitly.
    v2 = []
    for case in CASES:
        if case.function == "policy_metrics":
            case = case._replace(
                prompt=("Implement policy_metrics(events). Every entry has an event key. Return "
                        "audit_policy from the first settings event (None if the event or field is "
                        "missing). Return winner_audit from the first winner_audit event's status "
                        "(None if no event, raise KeyError if status is missing). Return booleans "
                        "caller_inconclusive and repaired indicating presence of caller_inconclusive "
                        "and post_audit_repair events respectively."),
                hidden=case.hidden + """
assert policy_metrics([dict(event='settings'), dict(event='settings', audit_policy='off')])['audit_policy'] is None
try:
    policy_metrics([dict(event='winner_audit'), dict(event='winner_audit', status='ok')])
except KeyError as exc:
    assert exc.args == ('status',)
else:
    raise AssertionError("missing winner status must raise KeyError")""")
        v2.append(case)
    return v2


def build(roots, output, roundtrip=False, version=1, *, adapter=None):
    sources = {project: {path: extract(roots[project], PINS[project], path, names)
                         for path, names in files.items()}
               for project, files in MODULES.items()}
    manifest = []
    output.parent.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=output.parent) as temp:
        suite = Path(temp)
        parser = adapter
        if roundtrip and adapter is None:
            library = HERE.parents[1] / "mlx-swarm/target/release/libmlx_swarm.rlib"
            parser = suite / "roundtrip"
            subprocess.run(["rustc", "--edition=2021", "-Clto", "--extern", f"mlx_swarm={library}",
                            HERE / "roundtrip.rs", "-o", parser], check=True)
        for case in cases_for(version):
            project = case.project
            tid = project + "_" + case.function
            folder = suite / "tasks" / tid
            buggy = folder / "buggy"
            buggy.mkdir(parents=True)
            files = sources[project]
            path, = [p for p, defs in files.items() if case.function in defs]
            target = Path(path).name
            for filename, defs in files.items():
                (buggy / Path(filename).name).write_text(render(filename, defs, case.function))
            prefix = f"from {Path(target).stem} import *\n" + REJECT
            (buggy / "test_visible.py").write_text(prefix + case.visible + "\n")
            (folder / "test_hidden.py").write_text(prefix + case.hidden + "\n")
            reference = render(path, files[path])
            check(folder, target, reference, case.function)
            if roundtrip:
                result = subprocess.check_output([parser, buggy / target, case.prompt], input=reference, text=True)
                print(tid, result.strip())
            manifest.append(dict(task_id=tid, language="python", category=case.category,
                                 project=project, revision=PINS[project], source=path,
                                 holdout=False, target_files=[target], prompt=case.prompt,
                                 visible_oracle="python3 -ESB test_visible.py",
                                 hidden_oracle="python3 -ESB test_hidden.py"))
        if roundtrip and adapter is None:
            parser.unlink()
        data = json.dumps(manifest, indent=2) + "\n"
        (suite / "manifest.json").write_text(data)
        digest = fingerprint(suite)
        if digest != (V2_SHA256 if version == 2 else SUITE_SHA256):
            raise ValueError(f"unexpected Field-12 suite SHA256 {digest}")
        if output.exists():
            if fingerprint(output) != digest:
                raise FileExistsError(f"suite differs, choose a fresh --out directory: {output}")
        else:
            suite.rename(output)
        print(f"{len(manifest)} tasks checked, suite SHA256 {digest}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path)
    parser.add_argument("--v2", action="store_true", help="prepare the separate policy contract revision")
    parser.add_argument("--roundtrip", action="store_true", help="test the release parser with exact solutions")
    for project in PINS:
        default = HERE.parents[1] if project == "mlx" else Path.home() / "Projects" / (
            "Counterfield" if project == "counterfield" else "sopher")
        parser.add_argument("--" + project, type=Path, default=default)
    args = parser.parse_args()
    output = args.out or HERE / ("local/field-12-v2" if args.v2 else "local/suite")
    build({name: getattr(args, name) for name in PINS}, output, args.roundtrip, 2 if args.v2 else 1)
