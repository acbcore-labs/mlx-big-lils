"""Strict acceptance on the original machine. No server or model code."""
import csv
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from inputs import (ARCHIVE, BASE, FIELD, PYTHON, ROOT, STORE, SUITE, digest, encode, output, require,
                    save, sha, sources)
import prepare
import gate_replay


def run(*args):
    subprocess.run(args, cwd=ROOT, check=True)


def check():
    require(digest(FIELD/"gate-contracts.csv") ==
            "624ec33b801defdf37e7ca476c6d343b4fe8e62e54780a4c5304f656a2e69543",
            "recorded contract decisions changed")
    start = time.monotonic()
    original = sources()
    cargo = ["--offline", "--locked", "--manifest-path", "mlx-swarm/Cargo.toml", "-j", "2"]
    run("cargo", "test", *cargo, "--", "--test-threads=2")
    for folder in ("benchmarks/pilot-24", "benchmarks/field-12", "scripts", "benchmarks/capability"):
        run(PYTHON if folder == "scripts" else sys.executable, "-B", "-m", "unittest", "discover", "-s", folder)
    # Incremental debug adapters avoid a release LTO rebuild on battery.
    run("cargo", "build", *cargo, "--lib")
    target = Path(json.loads(output("cargo", "metadata", "--offline", "--no-deps",
                                    "--format-version=1", "--manifest-path", "mlx-swarm/Cargo.toml"))
                  ["target_directory"])/"debug"
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        for name in ("roundtrip", "gate"):
            run("rustc", "--edition=2021", "--extern", f"mlx_swarm={target}/libmlx_swarm.rlib",
                FIELD/(name+".rs"), "-o", tmp/name)
        roots = dict(mlx=ROOT, sopher=Path.home()/"Projects/sopher",
                     counterfield=Path.home()/"Projects/Counterfield")
        for version, suite in [(1, FIELD/"local/suite"), (2, SUITE)]:
            prepare.build(roots, suite, True, version, adapter=tmp/"roundtrip")
        run(sys.executable, "-B", FIELD/"replay.py")
        rows = []
        for field, folder in [(True, "solo-9b.Tp0YU6Y7"), (False, "solo-9b.mFYNNW4Y")]:
            rows.extend(gate_replay.replay(tmp/"gate", ARCHIVE/folder, field, ARCHIVE/"eada093", True))
        stream = io.StringIO()
        writer = csv.writer(stream, lineterminator="\n")
        writer.writerow(gate_replay.COLUMNS[:6])
        writer.writerows(rows)
        require(len(rows) == 58 and stream.getvalue().encode() == (FIELD/"gate-contracts.csv").read_bytes(),
                "archived applications did not reproduce exactly")
    require(original == sources(), "sources changed during acceptance")
    return dict(outcome="PASS", scope="offline controls only", baseline=BASE, promotion=False,
                sources=sha(encode(original)), elapsed_s=round(time.monotonic()-start, 2),
                field_exact={"v1": 12, "v2": 12}, archived_decisions=len(rows),
                verified_retained=sum(r[3] and r[4]=="approved" for r in rows),
                wrong_approved=sum(not r[3] and r[4]=="approved" for r in rows),
                inference_calls=0, downloads=0)


def acceptance():
    STORE.mkdir(parents=True, exist_ok=True)
    path = STORE/"offline.json"
    save(path, dict(outcome="INCONCLUSIVE", reason="offline checks interrupted or running"))
    try:
        result = check()
    except Exception as error:
        result = dict(outcome="FAIL", reason=str(error))
    save(path, result)
    return result
