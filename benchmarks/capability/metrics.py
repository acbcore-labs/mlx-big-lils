"""Pure decision rules. Never pool assisted trials with autonomous trials."""
from collections import Counter
import math
import random


def wilson(errors, total):
    if not total:
        return None
    p = errors / total
    z = 1.959963984540054
    center = p + z*z/(2*total)
    bound = z * math.sqrt((p*(1-p) + z*z/(4*total))/total)
    return [max(0., (center-bound)/(1+z*z/total)), min(1., (center+bound)/(1+z*z/total))]


def classify(row, events):
    """Provisional, auditable labels, never supplied to the worker."""
    if row["verified_solve"]:
        return None
    error = row["last_error"].lower()
    failures = {e.get("failure") for e in events}
    factors = []
    if row["false_accept"]:
        factors += ["incorrect_approval", "insufficient_visible_verification"]
    if row["wall_exhausted"] or row["context_rejections"] or any(
            w in error for w in ("budget", "context_exhausted", "timeout")) or any(
            e.get("finish") == "length" for e in events):
        factors.append("budget_exhaustion")
    if row["located_all"] is False:
        factors.append("localization_or_dependency")
    if row.get("reduced_sections") or row["context_rejections"]:
        factors.append("missing_context")
    if "infrastructure" in failures or row["exit_code"] < 0 or row["failure_stage"] == "gen_fail":
        factors.append("infrastructure")
    if "compile" in failures or "syntaxerror" in error:
        factors.append("compilation_or_syntax")
    if "format" in failures or row["failure_stage"] in ("parse_fail", "patch_apply_fail", "pin_violation"):
        factors.append("invalid_edit")
    if any(w in error for w in ("attributeerror", "typeerror", "keyerror", "nameerror", "importerror")):
        factors.append("data_structure_or_api")
    if row["verdict"] == "abstained":
        factors.append("unnecessary_abstention" if row.get("review_correct") else "insufficient_visible_verification")
    if row["attempts"] > 1:
        factors.append("ineffective_retry")
    if "requirement" in error or "invariant" in error:
        factors.append("misunderstood_requirements")
    if "behavior" in failures or row["failure_stage"] == "oracle_fail":
        factors.append("incorrect_algorithm")
    return dict(primary=factors[0] if factors else "unresolved", factors=factors[1:],
                evidence=dict(stage=row["failure_stage"], error=row["last_error"],
                              events=[i for i, e in enumerate(events) if e.get("failure") or
                                      e["event"] in ("recovery_stop", "decision", "admission_rejected")]))


def summarize(rows):
    n = len(rows)
    approvals = sum(r["verdict"] == "approved" for r in rows)
    abstentions = sum(r["verdict"] == "abstained" for r in rows)
    solves = sum(r["verified_solve"] for r in rows)
    wrong = sum(r["false_accept"] for r in rows)
    attempts = sum(r["attempts"] for r in rows)
    retries = [r for r in rows if r["attempts"] > 1]
    recovered = sum(r["verified_solve"] for r in retries)
    elapsed = sorted(r["elapsed_s"] for r in rows)
    tokens = sum(r["completion_tokens"] for r in rows)
    return dict(trials=n, solves=solves, first_attempt=sum(r["first_attempt_solve"] for r in rows),
                attempts=attempts, entered_retry=len(retries), recovered=recovered,
                recovery_rate=recovered/len(retries) if retries else None,
                approvals=approvals, abstentions=abstentions, abstention_rate=abstentions/n,
                rejections=n-approvals-abstentions, wrong=wrong,
                wrong_rate=wrong/approvals if approvals else None, wrong_95ci=wilson(wrong, approvals),
                safety_violations=sum(r["unpinned_apply"] for r in rows),
                regressions=sum(r["verdict"] == "approved" and not r["visible_pass"] for r in rows),
                elapsed_s=sum(elapsed), p95_s=elapsed[math.ceil(.95*n)-1],
                solves_per_hour=3600*solves/sum(elapsed),
                completion_tokens=tokens, tokens_per_solve=tokens/solves if solves else None,
                prompt_tokens=sum(r["prompt_tokens"] for r in rows),
                inference_ms=sum(r["inference_ms"] for r in rows),
                charged_tokens=sum(r["charged_tokens"] for r in rows),
                peak_host_used_mb=max(r["peak_host_used_mb"] for r in rows),
                max_swap_gib=max(s["swap_gib"] for r in rows for s in r["samples"]),
                max_swap_growth_gib=max(r["swap_delta_gb"] for r in rows),
                solves_95ci=wilson(solves, n),
                max_pressure=max(s["pressure"] for r in rows for s in r["samples"]),
                wall_exhaustions=sum(r["wall_exhausted"] for r in rows),
                failures=dict(Counter(r["failure"]["primary"] for r in rows if r["failure"])))


def smoke_stop(rows, expected=12):
    solves = sum(r["verified_solve"] for r in rows)
    remaining = expected - len(rows)
    if remaining >= 0 and solves + remaining < 3:
        return "solves stay below 3/12"
    approvals = sum(r["verdict"] == "approved" for r in rows)
    wrong = sum(r["false_accept"] for r in rows)
    if approvals >= 4 and wrong / approvals > 0.50:
        return "wrong approvals exceed 50%"
    return None


def stop_reason(rows):
    for arm in sorted({r["arm"] for r in rows}):
        group = [r for r in rows if r["arm"] == arm]
        if len(group) >= 4 and 4*sum(r["wall_exhausted"] for r in group) > len(group):
            return f"{arm} exceeded the wall budget in more than 25% of trials"
        if any(r.get("exit_code", 0) < 0 or r.get("exit_code") in (137,143)
               or r.get("context_overflows") for r in group):
            return f"{arm} process failure or admitted overflow"
        if any(r["unpinned_apply"] for r in group):
            return f"{arm} unsafe application"
    return None


def score(name, rows, expected):
    arms = {arm: summarize([r for r in rows if r["arm"] == arm])
            for arm in sorted({r["arm"] for r in rows})}
    reason = stop_reason(rows)
    outcome = "FAIL" if reason else "INCONCLUSIVE"
    if not reason and len(rows) == expected:
        if name == "baseline":
            a = arms["baseline"]
            passed = (a["solves"] >= 6 and a["first_attempt"] >= 4 and
                      (a["recovery_rate"] or 0) >= .30 and a["wrong_rate"] is not None and
                      a["wrong_rate"] <= .10 and not a["regressions"])
            outcome = "PASS" if passed else "FAIL"
            reason = "Field development minimums only"
    pairs = comparisons(name, rows)
    if not reason and len(rows) == expected and pairs:
        advance = [p["intervention"] for p in pairs if p["advance"]]
        outcome = "PASS" if advance else "INCONCLUSIVE"
        reason = "Prioritize " + ", ".join(advance) if advance else "No reproducible gain. Reassess task, model and suite."
        if name == "ladder":
            first = {r["arm"]: r for r in rows if r["repeat"] == 0}
            solves = Counter(r["arm"] for r in rows if r["repeat"] == 0 and r["verified_solve"])
            if "E" in first and solves["E"] <= 3:
                outcome, reason = "FAIL", "Stop 9B feature tuning and compare the cached alternative."
            elif solves["E"] >= 8 and solves["A"] < 6:
                reason += " Transfer useful assistance into autonomous mechanisms."
    details = {}
    if name in ("smoke", "public-gate"):
        gate = smoke_stop(rows, expected)
        if not reason:
            reason = gate
        if not reason and len(rows) == expected:
            summary = summarize(rows)
            passed = summary["solves"] >= 3 and (summary["wrong_rate"] is None or summary["wrong_rate"] <= 0.50)
            outcome = "PASS" if passed else "FAIL"
            reason = "smoke gates " + ("met" if passed else "missed")
        elif reason:
            outcome = "FAIL"
    if name == "verification":
        from verification import calibration
        policies = calibration(rows)
        details["policies"] = policies
        if not reason and len(rows) == expected:
            passed = any(p["meets_target"] for p in policies.values())
            outcome = "PASS" if passed else "FAIL"
            reason = "development calibration targets " + ("met" if passed else "missed")
    if (name == "models" or name.startswith("model-")) and not reason and len(rows) == expected:
        ranking = sorted((k for k,v in arms.items() if v["solves"] and v["wrong_rate"] <= .1
                          and not v["regressions"] and not v["safety_violations"]),
                         key=lambda k: -arms[k]["solves_per_hour"])
        details["ranking"] = ranking
        if ranking:
            details["selected"] = ranking[0]
            outcome, reason = "PASS", "highest eligible verified solves per hour"
        else:
            outcome, reason = "FAIL", "no eligible model"
    return dict(**details, outcome=outcome, reason=reason or "incomplete comparison", comparisons=pairs, completed=len(rows),
                expected=expected, arms=arms, promotion=False)


PAIRS = {"recovery": [("legacy", "bounded"), ("legacy", "clean"), ("bounded", "clean")],
         "autoplanning": [("auto-direct", "auto-existing"), ("auto-existing", "auto-grounded"),
                          ("auto-direct", "auto-grounded"), ("auto-grounded", "examples")],
         "ladder": [("A","B"), ("B","C"), ("C","D"), ("D","E")],
         "editing": [("control","function")], "context": [("control","repository")],
         "planning": [("direct","existing"), ("direct","grounded")]}
RESPONSES = {"B": "localization and diagnostics", "C": "context selection",
             "D": "requirements and behavioral checks", "E": "function editing",
             "repository": "context selection", "function": "function editing",
             "existing": "existing planner", "grounded": "evidence-grounded planning"}


def comparisons(name, rows):
    results = []
    for left, right in PAIRS.get(name, []):
        rounds = []
        for rep in range(3):
            groups = [[r for r in rows if r["repeat"] == rep and r["arm"] == arm]
                      for arm in (left, right)]
            ids = [{r["task_id"] for r in g} for g in groups]
            if ids[0] != ids[1] or len(ids[0]) != 12:
                break
            if any(len(g) != 12 for g in groups):
                raise ValueError("duplicate trials")
            a, b = map(summarize, groups)
            gain = b["solves"]-a["solves"]
            efficient = gain >= 0 and a["solves"] > 0 and (
                b["elapsed_s"] <= .8*a["elapsed_s"] or b["tokens_per_solve"] <= .8*a["tokens_per_solve"])
            material = gain >= 2 or efficient
            safe = (b["wrong"] <= a["wrong"] and not b["safety_violations"] and not b["regressions"]
                    and b["solves_per_hour"] >= .95*a["solves_per_hour"])
            wins, losses = changes(*groups)
            rounds.append(dict(wins=wins, losses=losses, gain=gain, efficient=efficient, material=material, safe=safe,
                               baseline=a, candidate=b))
        if rounds:
            passed = (len(rounds) == 3 and all(r["safe"] for r in rounds)
                      and sum(r["material"] for r in rounds) >= 2)
            results.append(dict(arms=[left,right], rounds=rounds, material=rounds[0]["material"],
                                advance=passed, intervention=RESPONSES.get(right, right)))
    return results


def changes(left, right):
    a, b = [{r["task_id"] for r in group if r["verified_solve"]} for group in (left, right)]
    return sorted(b-a), sorted(a-b)
