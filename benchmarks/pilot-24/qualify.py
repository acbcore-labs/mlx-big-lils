"""Evaluate frozen v0.6 comparisons. Never start inference or change defaults."""
import argparse
import hashlib
import json
import math
import shlex
import statistics
from collections import Counter
from pathlib import Path

from check_results import BASE, ROOT, check_results, require
from run_pilot import STRATIFIED_6


def preflight(suite, lock):
    suite, lock = suite.resolve(), lock.resolve()
    require(suite != BASE and not suite.is_relative_to(ROOT) and not lock.is_relative_to(suite),
            "use an independent external suite and a separate lock")
    frozen = json.loads(lock.read_text())
    manifest = (suite / "manifest.json").read_bytes()
    require(frozen.get("manifest.json") == hashlib.sha256(manifest).hexdigest(), "manifest changed")
    tasks = json.loads(manifest)
    counts = Counter(t["language"] for t in tasks)
    require(counts == {"python": 8, "cpp": 8, "rust": 8}, "expected 24 tasks balanced by language")
    require(all(t["holdout"] is True for t in tasks), "exposed tasks in blind suite")
    require(any(len(t["target_files"]) > 1 for t in tasks), "missing multi-file tasks")
    require(any(t.get("deep") is True for t in tasks), "missing multi-milestone tasks")
    return frozen


def summarize(rows):
    solves = sum(r["verified_solve"] for r in rows)
    elapsed = sorted(r["elapsed_s"] for r in rows)
    require(solves and sum(elapsed) > 0, "no verified solves or missing elapsed time")
    require(all(r.get("completion_complete") and r.get("prompt_tokens") is not None and
                r.get("swap_delta_gb") is not None and r.get("peak_host_used_mb") is not None
                for r in rows), "missing token or memory evidence")
    inputs = sum(r["prompt_tokens"] for r in rows)
    outputs = sum(r["completion_tokens"] for r in rows)
    return dict(solves=solves, false_accepts=sum(r["false_accept"] for r in rows),
                per_minute=60 * solves / sum(elapsed), p95=elapsed[math.ceil(.95*len(rows))-1],
                input_per_solve=inputs/solves, output_per_solve=outputs/solves,
                total_per_solve=(inputs+outputs)/solves,
                median_swap=statistics.median(r["swap_delta_gb"] for r in rows))


def assess(trials, screen=False):
    failed = []
    groups = {"single": [], "combined": []}
    for rows in trials:
        tasks = {}
        wins = {}
        for arm, group in groups.items():
            subset = [r for r in rows if r["arm"] == arm]
            tasks[arm] = {r["task_id"] for r in subset}
            require(len(tasks[arm]) == len(subset) > 0, "duplicate or missing task")
            wins[arm] = sum(r["verified_solve"] for r in subset)
            group.extend(subset)
        require(tasks["single"] == tasks["combined"] and len(rows) == 2 * len(tasks["single"]),
                "mismatched arms")
        if wins["combined"] < wins["single"] - 1:
            failed.append("lost more than one solve in a paired run")
        if any(r["unpinned_apply"] or r["exit_code"] < 0 or r["exit_code"] in (137, 143)
               or r.get("context_overflows") or r.get("inference_failures") for r in rows):
            failed.append("unsafe application, process failure, overflow or failed inference")
        require(not any(r["timed_out"] for r in rows), "external timeout, incomplete evidence")
    a, b = [summarize(group) for group in groups.values()]
    if b["false_accepts"] > a["false_accepts"]:
        failed.append("increased false accepts")
    if not screen:
        if b["solves"] < a["solves"]:
            failed.append("fewer verified solves")
        for key in ("p95", "input_per_solve", "output_per_solve"):
            if b[key] > a[key] * 1.10:
                failed.append(key + " increased more than 10%")
        if b["per_minute"] < a["per_minute"] * .95:
            failed.append("throughput below 95%")
        if b["median_swap"] > a["median_swap"] + .25:
            failed.append("median swap growth exceeds allowance")
        if not (b["solves"] >= a["solves"]+2 or b["false_accepts"] <= a["false_accepts"]-2 or
                b["per_minute"] >= a["per_minute"]*1.10 or
                b["total_per_solve"] <= a["total_per_solve"]*.85):
            failed.append("no material benefit")
    return dict(passed=not failed, reasons=failed, single=a, combined=b)


def evaluate(folders, binary, suite, lock):
    screen = len(folders) == 1
    require(screen or len(folders) == 2, "supply one screen or two opposite-order trials")
    blind = lock is not None
    require(not (screen and blind), "screens cannot qualify a default")
    frozen = preflight(suite, lock) if blind else None
    require(blind or suite.resolve() == BASE, "independent evaluation needs a lock")
    trials, experiments = [], []
    for i, folder in enumerate(folders):
        check_results(folder, suite, binary)
        exp = json.loads((folder / "experiment.json").read_text())
        require(exp["locked"] == blind and exp["discover"] == blind, "wrong target visibility")
        if blind:
            require(exp["inputs"] == frozen, "wrong blind lock")
        manifest = json.loads((suite / "manifest.json").read_text())
        expected = [t for t in manifest if not screen or t["task_id"] in STRATIFIED_6]
        require(exp["tasks"] == expected, "unexpected task set")
        server = exp["servers"]
        require(server["profile"] in (("solo-2b", "solo-12b") if screen else ("solo-9b",)),
                "incorrect server profile")
        check = server["tokenizer_check"]
        require(check["window"] == (8192 if server["profile"] == "solo-2b" else 16384),
                "unexpected working window")
        require(check["model"] == server["deep_model"] and check["revision"] and check["samples"] >= 8
                and check["model_capacity"] >= check["window"]
                and check["max_sample_overhead"] <= max(512, math.ceil(check["window"]/10)),
                "missing tokenizer validation")
        require(exp["timeout"] == (310 if blind else 100), "unexpected deadline")
        arms = {spec.split(":", 1)[0]: shlex.split(spec.split(":", 1)[1]) for spec in exp["arms"]}
        order = ["single", "combined"]
        require(list(arms) == (order[::-1] if i else order), "expected forward then reverse order")
        flags = arms["single"]
        profile = "compact" if server["profile"] == "solo-2b" else "standard"
        common = ["--strategy", "single", "--deep-url", f"127.0.0.1:{server['port']}",
                  "--fast-url", f"127.0.0.1:{server['port']}", "--apply", "--offline",
                  "--no-auto-tier", "--workers", "1", "--max-repairs", "2", "--thinking", "off"]
        common += (["--audit-policy", "repair", "--budget-seconds", "300", "--budget-tokens", "6000"]
                   if blind else ["--no-planner", "--no-auditor", "--budget-seconds", "90",
                                  "--budget-tokens", "2048"])
        require(flags == common and arms["combined"] == common + [
            "--context-policy", "bounded", "--deep-profile", profile, "--deep-context-tokens",
            str(check["window"]), "--recovery-policy", "bounded", "--handoff-policy", "verified"],
            "unmatched profile or run controls")
        if experiments:
            require(exp["experiment"] != experiments[0]["experiment"], "duplicate experiment")
            for key in ("inputs", "binary_sha256", "runner_sha256", "servers", "source"):
                require(exp[key] == experiments[0][key], f"unmatched {key}")
        experiments.append(exp)
        rows = [json.loads(line) for line in (folder / "pilot_runs.jsonl").read_text().splitlines()]
        require(all(r.get("inference_calls", 0) or r.get("context_rejections") for r in rows),
                "missing inference evidence")
        if blind:
            require(any(r["arm"] == "combined" and r.get("checkpoints", 0) >= 2 and
                        r["verified_solve"] for r in rows), "no verified multi-stage evidence")
        trials.append(rows)
    return dict(stage="screen" if screen else "blind" if blind else "development",
                profile=server["profile"], experiments=[e["experiment"] for e in experiments],
                **assess(trials, screen))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folders", nargs="*", type=Path)
    parser.add_argument("--binary", type=Path, default=ROOT / "mlx-swarm/target/release/mlx-swarm")
    parser.add_argument("--suite", type=Path, default=BASE)
    parser.add_argument("--blind-lock", type=Path)
    parser.add_argument("--preflight", nargs=2, type=Path)
    args = parser.parse_args()
    try:
        if args.preflight:
            preflight(*args.preflight)
        else:
            result = evaluate(args.folders, args.binary, args.suite, args.blind_lock)
            print(json.dumps(result, indent=2))
            raise SystemExit(0 if result["passed"] else 1)
    except (OSError, KeyError, ValueError, TypeError) as exc:
        parser.error(f"blocked: {exc}")
