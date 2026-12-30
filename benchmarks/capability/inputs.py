"""Local-only provenance, cache inventory and resource checks."""
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
FIELD = HERE.parent / "field-12"
PILOT = HERE.parent / "pilot-24"
sys.path[:0] = [str(FIELD), str(PILOT)]
from check_results import require
from prepare import V2_SHA256, fingerprint

CONFIG = json.loads((HERE / "experiments.json").read_text())
BASE = "e60bfff8808a4bc382e3d7e653bd18f4dad3d6ca"
STORE = ROOT / ".mlx-swarm/capability"
SUITE = FIELD / "local/field-12-v2"
PYTHON = ROOT / "mlx-2b-bench/.venv/bin/python"
ARCHIVE = ROOT / ".mlx-swarm/experiments"
PORT = 18768


def encode(obj):
    return (json.dumps(obj, sort_keys=True, allow_nan=False, indent=2) + "\n").encode()


def save(file, obj):
    with tempfile.NamedTemporaryFile(dir=file.parent, delete=False) as tmp:
        tmp.write(encode(obj))
        tmp.flush()
        os.fsync(tmp.fileno())
    os.replace(tmp.name, file)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def digest(path):
    require(path.is_file() and not path.is_symlink(), f"missing or linked file {path}")
    return sha(path.read_bytes())


def output(*args):
    return subprocess.check_output(args, text=True, cwd=ROOT, timeout=10).strip()


def sources():
    require(CONFIG["version"] == 1 and CONFIG["baseline"] == BASE and
            CONFIG["suite"] == "field-12-v2", "unknown campaign definition")
    paths = [p for folder in (FIELD, PILOT, HERE, ROOT/"scripts", ROOT/"mlx-swarm/src",
                              ROOT/"mlx-swarm/tests") for p in folder.glob("*")
             if p.suffix in (".py", ".rs", ".json")]
    paths.extend([ROOT/"mlx-swarm/Cargo.toml", ROOT/"mlx-swarm/Cargo.lock", ROOT/"Makefile"])
    return {str(p.relative_to(ROOT)): digest(p) for p in sorted(paths)}


def cache(key):
    model, revision = CONFIG["models"][key]
    hub = Path.home()/".cache/huggingface/hub"/("models--"+model.replace("/", "--"))
    snap = hub/"snapshots"/revision
    required = {"config.json", "tokenizer_config.json", "tokenizer.json", "chat_template.jinja"}
    files = {p.name: p for p in snap.iterdir()}
    require(required <= files.keys(), f"incomplete local model {model}")
    index = files.get("model.safetensors.index.json")
    shards = set(json.loads(index.read_bytes())["weight_map"].values()) if index else {"model.safetensors"}
    require(shards and shards == {k for k in files if k.endswith(".safetensors")}, "missing or extra weights")
    records = {}
    for name, file in files.items():
        blob = file.resolve(strict=True)
        require((blob.parent == hub/"blobs" or blob.is_relative_to(hub.parent/"blobs"))
                and blob.is_file(), "unexpected cache layout")
        stat = blob.stat()
        require(stat.st_size > 0, "empty cache entry")
        # Do not read gigabytes of weights on battery. Pin content-addressed
        # blob names and local file metadata, hash the small configuration files.
        records[name] = [blob.name, stat.st_size, stat.st_mtime_ns,
                         None if name in shards else digest(blob)]
    return dict(model=model, revision=revision, path=str(snap), files=records)


def environment():
    return dict(system=platform.platform(), python=sys.version, rust=output("rustc", "-V"),
                git=output("git", "--version"), baseline_tree=output("git", "rev-parse", BASE+":mlx-swarm"),
                mlx=output(PYTHON, "-IB", "-c", "from importlib.metadata import version; "
                           "print([version(k) for k in ('mlx','mlx-lm','transformers','tokenizers')])"))


def sample():
    swap = re.search(r"used\s*=\s*([\d.]+)M", output("sysctl", "-n", "vm.swapusage"))
    require(swap, "cannot measure swap")
    return dict(swap_gib=float(swap[1])/1024,
                pressure=int(output("sysctl", "-n", "kern.memorystatus_vm_pressure_level")),
                ac="AC Power" in output("pmset", "-g", "batt").splitlines()[0])


def safe(s):
    return s["ac"] is True and 0 <= s["swap_gib"] < 4 and s["pressure"] == 1


def preflight():
    models = {}
    for key in CONFIG["models"]:
        try:
            models[key] = cache(key)["revision"]
        except (OSError, ValueError) as e:
            models[key] = str(e)
    s = sample()
    return dict(version=1, baseline=BASE, environment=environment(), models=models,
                field_v2=SUITE.exists() and fingerprint(SUITE) == V2_SHA256,
                sources=sha(encode(sources())), resources=s, resource_check=safe(s),
                manual_wall_confirmation_required=True, inference=False)
