"""Offline acceptance and manual MLX campaign entry points."""
import argparse
from pathlib import Path
import subprocess

from inputs import CONFIG, STORE, encode, preflight, require, sha, sources
from trials import read, report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["preflight", "offline", "report", "run", "resume", "smoke"])
    parser.add_argument("--experiment", choices=CONFIG["experiments"])
    parser.add_argument("--run", type=Path)
    parser.add_argument("--wall-power", action="store_true")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()
    try:
        if args.action == "preflight":
            result = preflight()
        elif args.action == "offline":
            from offline import acceptance
            result = acceptance()
        elif args.action == "report":
            if args.run:
                result = report(args.run)
            else:
                result = read(STORE/"offline.json")
                if result.get("outcome") == "PASS":
                    require(result["sources"] == sha(encode(sources())), "stale acceptance")
        elif args.action == "smoke" and args.dry_run:
            from trials import smoke_plan
            result = smoke_plan()
        else:
            require(args.wall_power, "Confirm actual wall power with WALL_POWER=yes")
            if args.action == "smoke":
                require(not args.run and not args.experiment, "smoke starts a new Field-12 screen")
                from live import run
                result = run("smoke", None, wall_power=True)
            else:
                require((args.action == "resume" and args.run and not args.experiment) or
                        (args.action == "run" and args.experiment and not args.run), "specify EXPERIMENT or resume RUN")
                from live import run
                result = run(args.experiment, args.run, wall_power=True)
    except (ValueError, KeyError, OSError, subprocess.SubprocessError) as exc:
        result = dict(outcome="INVALID", reason=str(exc))
    print(encode(result).decode())
    return int(result.get("outcome") in ("INVALID", "FAIL"))


if __name__ == "__main__":
    raise SystemExit(main())
