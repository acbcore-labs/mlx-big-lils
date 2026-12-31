"""Check local offline pilot receipts before comparing experiments."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import shlex

BASE = Path(__file__).resolve().parent
ROOT = BASE.parents[1]


def require(ok, message):
    if not ok:
        raise ValueError(message)


def check_context(row, report, flags, settings):
    from run_pilot import context_metrics
    events = report["events"]
    policy = settings["policies"]
    for key, value in policy.items():
        flag = "--" + key.replace("_", "-")
        if flag in flags:
            require(str(value) == flags[flags.index(flag)+1], f"wrong {flag}")
    for key, value in context_metrics(report).items():
        require(key in row and row[key] == value, f"wrong {key} measurement")
    calls = [e for e in events if e["event"] == "inference"]
    usage = [e["usage"] or {} for e in calls]
    for key, known, items in (
        ("prompt_tokens", "prompt_complete", usage),
        ("completion_tokens", "completion_complete", usage),
        ("cached_tokens", "cache_complete", [u.get("prompt_tokens_details") or {} for u in usage]),
    ):
        require(report[known] == all(u.get(key) is not None for u in items), f"invalid {known}")
        require(report[key] == sum(u.get(key) or 0 for u in items), f"invalid {key} accounting")
    charged = 0
    for call, used in zip(calls, usage):
        require(call["role"] and call["tier"] in ("fast", "deep") and call["attempt"] >= 1,
                "missing inference attribution")
        require(0 < call["reserved"] <= call["requested"], "invalid reservation")
        require(used.get("completion_tokens", 0) <= call["reserved"], "server exceeded reservation")
        charged += used.get("completion_tokens", call["reserved"])
        estimate = sum(s["estimated_tokens"] for s in call["sections"])
        require(call["estimated_tokens"] == estimate, "section sum mismatch")
        if policy["context_policy"] == "bounded":
            window = policy[call["tier"] + "_context_tokens"]
            require(call["window"] == window and call["safety_reserve"] == max(512, (window+9)//10),
                    "context window mismatch")
            require(estimate + call["requested"] + call["safety_reserve"] <= window, "admission overflow")
            require(not call["overflow"] and used.get("prompt_tokens", 0) + call["reserved"] <= window,
                    "reported context overflow")
    require(charged == report["charged_tokens"], "reservation accounting mismatch")
    active = candidate = None
    repair_calls = 0
    for event in events:
        kind = event["event"]
        if kind == "repair_started":
            require(active is None, "nested repair")
            active, candidate, repair_calls = event, None, 0
        elif kind == "inference" and event["role"] == "audit_repair":
            require(active and event["worker"] == active["worker"] and event["tier"] == "deep",
                    "missing repair origin")
            repair_calls += 1
            require(repair_calls == 1, "extra repair call")
        elif kind == "repair_candidate":
            require(active and repair_calls == 1 and candidate is None and
                    event["worker"] == active["worker"] and event["base_tree"] == active["base_tree"],
                    "invalid repair candidate")
            candidate = event
        elif kind in ("post_audit_repair", "repair_rejected"):
            require(active and active["worker"] == event["worker"], "unattributed repair")
            if kind == "post_audit_repair":
                require(active["prior_diff_id"] != event["diff_id"], "unchanged repair")
                require(candidate and event["passed"] and candidate["diff_id"] == event["diff_id"],
                        "repair lacks matching candidate")
            active = None
    if report["applied"]:
        require(active is None and calls, "incomplete inference or repair history")
        require(any(e["event"] == "attempt_result" and e["passed"] for e in events),
                "missing successful candidate")
        final = events[-1]
        require(final["event"] == "decision" and final["approved"] and final["applied"]
                and final["base_tree"] == report["base_tree"] and final["audit"] == report["audit"],
                "missing or inconsistent final decision")
        deep = settings.get("deep") and not any(e["event"] == "single_fallback" for e in events)
        if not deep:
            accepted = [e for e in events if e["event"] == "post_audit_repair" or
                        (e["event"] == "candidate" and e["passed"] and e["worker"] == report["winner"])]
            require(accepted and accepted[-1]["diff_id"] == final["diff_id"], "unverified final diff")
        if deep:
            require(events[-2]["event"] == "integration_review" and events[-2]["pins_passed"]
                    and events[-2]["diff_id"] == final["diff_id"] and events[-2]["audit"] == final["audit"],
                    "missing cumulative verification")
            if settings.get("audit"):
                require(final["audit"] == "approved", "integration audit missing")
        if deep and policy["handoff_policy"] == "verified":
            pending = set()
            done = set()
            replayed = set()
            for event in events:
                if event["event"] == "milestone":
                    require(not pending and event["id"] not in done and set(event["depends_on"]) <= done,
                            "milestones out of order")
                    pending.add(event["id"])
                    replayed.clear()
                if event["event"] == "verification" and event["phase"] == "final_replay" and event["exit"] == 0:
                    replayed.add(event["command_id"])
                if event["event"] == "checkpoint":
                    require(event["oracle_passed"] and event["paths"] and event["tree"] and
                            event["id"] in pending and event["oracle_id"] in replayed, "unverified checkpoint")
                    done.add(event["id"])
                    replayed.clear()
                    pending.remove(event["id"])
            require(not pending and len(done) > 1 and replayed, "missing milestone or integration evidence")


def check_probe(report, settings, flags, mutations):
    events = report["events"]
    enabled = settings.get("spec_probe", False)
    require(type(enabled) is bool and ("--spec-probe" not in flags or enabled), "probe disabled")
    probes = [e for e in events if e["event"] == "spec_probe"]
    calls = [e for e in events if e["event"] == "inference" and e.get("role") == "spec_probe"]
    if not probes:
        require(not calls and (not enabled or report.get("verdict") == "rejected"
                               or (mutations and mutations[0]["reason"] != "passed")), "probe missing")
        return False
    require(enabled and len(probes) == 1 and len(calls) <= 1, "unexpected probe")
    probe = probes[0]
    at = events.index(probe)
    before = events[:events.index(calls[0]) if calls else at]
    require(any(e["event"] == "verification" and e.get("phase") == "final_replay"
                and e["exit"] == 0 and e.get("diff_id") == probe["diff_id"] for e in before),
            "probe without matching replay")
    require(not mutations or (mutations[0] in before and mutations[0]["reason"] == "passed"
                              and mutations[0]["diff_id"] == probe["diff_id"]), "probe bypassed mutation")
    start = events.index(calls[0]) if calls else at
    require(start <= at and not any(e["event"] in ("attempt", "repair_started", "candidate", "inference")
                                    for e in events[start+1:]), "unexpected repair after probe")
    reason = probe["reason"]
    require(reason in ("passed", "probe_disagreement", "probe_mismatch", "probe_unsupported",
                       "probe_unavailable", "probe_inconclusive"), "unknown probe result")
    if reason in ("passed", "probe_disagreement", "probe_mismatch"):
        require(calls and calls[0]["ok"] and probe["examples_id"], "missing examples")
    peer = probe.get("peer_diff_id")
    require(peer or reason != "probe_disagreement", "missing comparison")
    if peer:
        require(peer != probe["diff_id"] and any(e["event"] == "candidate" and e["passed"]
                and e["diff_id"] == peer for e in before), "invalid peer")
    later_gate = any(e["event"] == "public_gate" for e in events[at+1:])
    if "error" not in report and not later_gate:
        require(events[-1]["diff_id"] == probe["diff_id"] and events[-1]["reason"] == reason
                and report["verdict"] == ("approved" if reason == "passed" else "abstained"),
                "probe decision mismatch")
    if later_gate:
        require(reason == "passed", "public gate ran after a failed probe")
    return True


def check_public_gate(report, settings, flags, mutations, probed):
    events = report["events"]
    enabled = settings.get("public_gate", False)
    require(type(enabled) is bool and ("--public-gate" not in flags or enabled), "public gate disabled")
    checks = [e for e in events if e["event"] == "public_gate"]
    verdict = report.get("verdict")
    if not checks:
        blocked = verdict == "rejected" or (mutations and mutations[0]["reason"] != "passed") or probed
        require(not enabled or blocked, "public gate missing")
        return False
    require(enabled and len(checks) == 1, "unexpected public gate")
    check = checks[0]
    at = events.index(check)
    require(any(e["event"] == "verification" and e.get("phase") == "final_replay"
                and e["exit"] == 0 and e.get("diff_id") == check["diff_id"] for e in events[:at]),
            "public gate without matching replay")
    require(not any(e["event"] in ("attempt", "repair_started", "candidate", "inference")
                    for e in events[at+1:]), "unexpected repair after public gate")
    reason = check["reason"]
    require(reason in ("passed", "public_mismatch", "public_unavailable"), "unknown public gate result")
    if "error" not in report:
        require(events[-1]["diff_id"] == check["diff_id"] and events[-1]["reason"] == reason
                and report["verdict"] == ("approved" if reason == "passed" else "abstained"),
                "public gate decision mismatch")
    return True


def check_mutation(report, settings, flags):
    floor = settings.get("mutation_floor_pct")
    if "--mutation-floor-pct" in flags:
        require(floor == int(flags[flags.index("--mutation-floor-pct") + 1]), "wrong mutation floor")
    events = report["events"]
    checks = [e for e in events if e["event"] == "mutation"]
    verdict = report.get("verdict")
    if verdict is not None:
        require(verdict in ("approved", "abstained", "rejected")
                and report["solved"] is (verdict == "approved")
                and (not report["applied"] or report["solved"]), "inconsistent final verdict")
        if "error" not in report:
            final = events[-1]
            require(final["event"] == "decision" and final["verdict"] == verdict and
                    final["approved"] == report["solved"] and final["applied"] == report["applied"],
                    "wrong final decision")
        else:
            require(verdict == "rejected", "execution error marked successful")
    probed = check_probe(report, settings, flags, checks)
    gated = check_public_gate(report, settings, flags, checks, probed)
    if floor is None:
        require(not checks and (probed or gated or verdict != "abstained"), "unexpected mutation verdict")
        return
    require(type(floor) is int and 1 <= floor <= 100, "invalid mutation floor")
    require(verdict is not None, "missing final verdict")
    if not checks and verdict == "rejected":
        return  # Earlier pins, audit or an execution error blocked the check.
    require(len(checks) == 1, "expected exactly one mutation check")
    check = checks[0]
    require(check["floor_pct"] == floor and check["diff_id"], "mutation settings mismatch")
    require(any(e["event"] == "verification" and e.get("phase") == "final_replay"
                and e["exit"] == 0 and e.get("diff_id") == check["diff_id"]
                for e in events[:events.index(check)]), "missing clean replay before mutation")
    killed, survived, unknown, attempted = (check[k] for k in ("killed", "survived", "inconclusive", "attempted"))
    require(all(type(n) is int and n >= 0 for n in (killed, survived, unknown, attempted)) and
            killed + survived + unknown == attempted <= 8, "invalid mutation counts")
    valid = killed + survived
    static = check["static_passed"]
    require(type(static) is bool and (static or attempted == 0), "invalid static check")
    reason = check["reason"]
    if reason in ("passed", "weak_oracle", "insufficient_mutants"):
        expected = ("insufficient_mutants" if valid < 3 else
                    "weak_oracle" if 100 * killed < floor * valid else "passed")
        require(static and reason == expected, "inconsistent mutation evidence")
    elif reason in ("mutation_timeout", "mutation_unavailable"):
        require(static, "mutation started before static check")
    else:
        require(not static and reason in ("static_failed", "static_unavailable",
                                          "no_test_oracle", "unsupported_static_check"),
                "unexpected static check result")
    if probed or gated or "error" in report:
        return  # The probe, public gate, or a subsequent execution error determined the outcome.
    expected = {"passed": "approved", "static_failed": "rejected"}.get(reason, "abstained")
    require(check["diff_id"] == final["diff_id"] and reason == final["reason"] and
            verdict == expected, "mutation decision mismatch")


def check_report(row, report, flags):
    label = f"{row['arm']}/{row['task_id']}"
    events = report["events"]
    settings = next((e for e in events if e["event"] == "settings"), {})
    check_mutation(report, settings, flags)
    if "--edit-mode" in flags and flags[flags.index("--edit-mode")+1] == "function":
        require(settings["edit_mode"] == "Function" and
                all(e["edit"] == "Function" for e in events if e["event"] == "attempt"),
                f"{label} function edit setting mismatch")
    if "verdict" in row:
        require(row["verdict"] == report.get("verdict"), f"{label} verdict mismatch")
    if report.get("verdict") == "abstained":
        require(row["failure_stage"] == "abstained" and row["exit_code"] != 0 and
                not row["timed_out"] and not row["files_changed"] and
                row["last_error"] == events[-1]["reason"], f"{label} invalid abstention")
        if "--config" not in flags:
            require(row.get("patch_sha256"), f"{label} missing review patch")
    if report.get("schema") == 2:
        check_context(row, report, flags, settings)
    require(settings.get("offline"), f"{label} missing offline setting")
    require(settings.get("jev_mode", "off") == "off" and not report.get("jev_calls")
            and not any(e["event"].startswith("jev_") for e in events), f"{label} Jev activity")
    require(report["applied"] == bool(row["files_changed"]), f"{label} application mismatch")
    require(row["completion_tokens"] == report["completion_tokens"], f"{label} usage mismatch")
    for option, key in [("--budget-tokens", "tokens"), ("--budget-seconds", "seconds")]:
        if option in flags:
            limit = int(flags[flags.index(option) + 1])
            require(limit == report["limits"][key], f"{label} wrong {key} limit")
    if "--strategy" in flags:
        require(report["strategy"].lower() == flags[flags.index("--strategy") + 1],
                f"{label} strategy mismatch")
    cap = report["limits"]["tokens"]
    require(not cap or report["charged_tokens"] <= cap, f"{label} over token limit")
    if "--caller-check" in flags:
        require(settings.get("caller_check"), f"{label} caller check missing")
    from run_pilot import policy_metrics
    for key, value in policy_metrics(events).items():
        if key in row:
            require(row[key] == value, f"{label} {key} receipt mismatch")
    policy = settings.get("audit_policy")
    if "--no-auditor" in flags:
        require(not settings.get("audit") and policy in (None, "off"), f"{label} audit enabled")
    if "--audit-policy" in flags:
        require(policy == flags[flags.index("--audit-policy") + 1], f"{label} audit policy mismatch")
    audits = [e["status"] for e in events if e["event"] == "winner_audit"]
    repairs = [e["audit"] for e in events if e["event"] == "post_audit_repair"]
    if policy in ("gate", "observe"):
        require(not repairs and not any(e["event"]=="repair_started" for e in events), f"{label} unexpected repair")
    if "--caller-check-mode" in flags:
        mode = flags[flags.index("--caller-check-mode") + 1]
        require(settings.get("caller_check_mode") == mode and settings.get("caller_check") == (mode != "off"),
                f"{label} caller mode mismatch")
    skipped = [i for i, e in enumerate(events) if e["event"] == "caller_inconclusive"]
    if skipped:
        require(len(skipped) == 1 and settings.get("caller_check_mode") == "advisory"
                and settings.get("caller_check") and not settings.get("tdd")
                and any(e.get("phase") == "regression_red" for e in events[:skipped[0]])
                and not any(e.get("phase") == "regression_red" and e["exit"] in (-1, 124, 125, 126, 127, 137, 143)
                            for e in events)
                and not any(e.get("phase") == "candidate" for e in events[:skipped[0]])
                and not any(e.get("phase") in ("regression_red", "regression_green")
                            for e in events[skipped[0]:]), f"{label} invalid caller waiver")
    if report["applied"]:
        if policy in ("observe", "gate", "repair") and (not settings.get("deep") or any(e["event"] == "single_fallback" for e in events)):
            require(len(audits) == 1 and audits[0] in ("approved", "vetoed", "unavailable"),
                    f"{label} missing winner audit")
            review = next(i for i, e in enumerate(events) if e["event"] == "winner_audit")
            require(any(e.get("phase") == "candidate" and e["exit"] == 0 for e in events[:review])
                    and any(e.get("phase") == "final_replay" and e["exit"] == 0 for e in events[review+1:]),
                    f"{label} out-of-order review")
            if repairs:
                repair = next(i for i, e in enumerate(events) if e["event"] == "post_audit_repair")
                require(review < repair and any(e.get("phase") == "candidate" and e["exit"] == 0
                                               for e in events[review+1:repair])
                        and any(e.get("phase") == "final_replay" and e["exit"] == 0 for e in events[repair+1:]),
                        f"{label} unverified repair")
            if policy == "observe":
                require(report["audit"] == "disabled", f"{label} observation enforced")
            else:
                require(report["audit"] == "approved" and (repairs or audits) == ["approved"],
                        f"{label} missing approval")
        require(report["solved"], f"{label} unapproved application")
        phases = [(e["phase"], e["exit"]) for e in events if e["event"] == "verification"]
        expected = ["candidate", "final_replay"]
        if (settings.get("caller_check") and not skipped) or settings.get("tdd"):
            reds = [i for i, (phase, _) in enumerate(phases) if phase == "regression_red"]
            require(reds and phases[reds[-1]][1] in (1, 101, 134), f"{label} missing failing base check")
            phases = phases[reds[-1] + 1:]
            expected = ["candidate", "regression_green", "final_replay"]
        for step in expected:
            for i, (phase, code) in enumerate(phases):
                if phase == step and code == 0:
                    phases = phases[i + 1:]
                    break
            else:
                raise ValueError(f"{label} missing or out-of-order {step}")


def check_results(folder, suite, binary):
    experiment = json.loads((folder / "experiment.json").read_text())
    inputs = [(suite / name, sha) for name, sha in experiment["inputs"].items()]
    inputs.append((binary, experiment["binary_sha256"]))
    for path, digest in inputs:
        require(hashlib.sha256(path.read_bytes()).hexdigest() == digest, f"changed input {path}")
    arms = {spec.split(":", 1)[0]: shlex.split(spec.split(":", 1)[1]) for spec in experiment["arms"]}
    tasks = {task["task_id"]: task for task in experiment["tasks"]}
    pending = {(arm, task) for arm in arms for task in tasks}
    rows = [json.loads(line) for line in (folder / "pilot_runs.jsonl").read_text().splitlines()]
    with (folder / "measurements.csv").open() as stream:
        metrics = list(csv.DictReader(stream))
    require(rows and len(metrics) == len(rows), "missing task metrics")
    required = {"experiment", "binary_sha256", "task_id", "arm", "verified_solve",
                "false_accept", "unpinned_apply", "elapsed_s", "completion_tokens"}
    require(required.issubset(metrics[0]), "incomplete metrics header")
    for row, metric in zip(rows, metrics):
        arm, task = row["arm"], row["task_id"]
        require((arm, task) in pending, "unexpected or duplicate result")
        pending.remove((arm, task))
        require(row["experiment"] == experiment["experiment"], "mixed experiments")
        values = dict(row, binary_sha256=experiment["binary_sha256"])
        for key, value in metric.items():
            require(value == ("" if values.get(key) is None else str(values[key])), f"CSV mismatch {key}")
        changed = set(row["files_changed"])
        outside = changed.difference(tasks[task]["target_files"])
        applied = bool(changed) and row["exit_code"] == 0
        passed = row["visible_pass"] and row["hidden_pass"] and not outside
        require(row["verified_solve"] == (applied and passed), "incorrect solve")
        require(row["false_accept"] == (applied and not passed), "incorrect false accept")
        require(row["unpinned_apply"] == bool(outside or (changed and not applied)), "incorrect scope")
        log = folder / "logs" / arm / f"{task}.json"
        if "patch_sha256" in row:
            patch = log.with_suffix(".patch")
            if row["patch_sha256"]:
                require(hashlib.sha256(patch.read_bytes()).hexdigest() == row["patch_sha256"],
                        f"{arm}/{task} changed patch")
            elif applied and "--config" not in arms[arm]:
                raise ValueError(f"{arm}/{task} missing selected patch")
        if not row["timed_out"] or log.exists():
            report = json.loads(log.read_text())
            if report.get("schema") == 2 and experiment["locked"]:
                settings = next(e for e in report["events"] if e["event"] == "settings")
                require(settings["deep"] == bool(tasks[task].get("deep")), "wrong milestone policy")
            check_report(row, report, arms[arm])
    require(not pending, "incomplete experiment")
    return len(rows), sum(r["timed_out"] for r in rows)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--suite", type=Path, default=BASE)
    parser.add_argument("--binary", type=Path, default=ROOT / "mlx-swarm/target/release/mlx-swarm")
    args = parser.parse_args()
    count, timeouts = check_results(args.folder, args.suite, args.binary)
    print(f"Checked {count} task rows, including {timeouts} external timeouts")
