"""Additional exposed py_06 probes selected after the smoke miss. Keep the first screen intact."""
import argparse
import json
import tempfile
from pathlib import Path

import boundary_replay as br

VALUES = ["'a=b'", '"a=b"', "'a=b\"", '"a=b\'', "''", '""', "'a=b=c'"]


def check(archives):
    seen, controls = {}, {}
    meta = br.ca.load_suite_manifest(br.BASE)["py_06"]
    calls = [f"parse_env_line({'item=' + value!r})" for value in VALUES]
    for directory in archives:
        pairs, stats = br.archive_data(directory)
        for pair in pairs:
            if pair.task_id != "py_06":
                continue
            if pair.diff_sha256 not in seen:
                with tempfile.TemporaryDirectory() as tmp:
                    root = Path(tmp)
                    if not controls and not br.ca.verify_reference(
                            br.BASE / "tasks/py_06", meta, br.ca.api.enriched_env(), 30, root)["verified"]:
                        raise ValueError("reference failed")
                    probes = br.observe(pair, meta, root, controls, calls)
                seen[pair.diff_sha256] = dict(key=pair.key, probes=probes, experiments=[])
            seen[pair.diff_sha256]["experiments"].append(stats["experiment"])
    if not seen:
        raise ValueError("no Python patches")
    return seen


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archives", nargs="+", type=Path)
    print(json.dumps(check(parser.parse_args().archives), indent=2))
