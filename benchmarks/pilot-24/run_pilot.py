#!/usr/bin/env python3
"""
Equal-budget offline A/B pilot runner for `mlx-swarm` across the frozen 24-task suite.

Usage examples on Mac:
  # Fast 6-task stratified slice (1 localized + 1 caller per language):
  python3 benchmarks/pilot-24/run_pilot.py \
    --swarm-bin ./mlx-swarm/target/release/mlx-swarm \
    --slice 6 \
    --arm 9b_auto:"--workers 1 --max-repairs 3 --no-planner --no-auditor --offline --edit-mode auto --apply" \
    --arm 9b_patch:"--workers 1 --max-repairs 3 --no-planner --no-auditor --offline --edit-mode patch --apply"

  # Full 24-task suite (including 6 holdout tasks):
  python3 benchmarks/pilot-24/run_pilot.py \
    --swarm-bin ./mlx-swarm/target/release/mlx-swarm \
    --include-holdout \
    --arm 9b_full:"--workers 3 --max-repairs 3 --offline --edit-mode auto --apply"
"""

import argparse
import csv
import hashlib
import math
import uuid
import platform
import json
import os
import pathlib
import re
import shlex
import shutil
import signal
import statistics
import subprocess
import tempfile
import time

BASE = pathlib.Path(__file__).resolve().parent
REPO_ROOT = BASE.parent.parent
STRATIFIED_6 = ["py_01", "py_07", "cpp_02", "cpp_07", "rs_01", "rs_07"]


def enriched_env() -> dict[str, str]:
    env = os.environ.copy()
    for key in list(env):
        if key.startswith(("SWARM_", "JEV_", "MLX_")):
            env.pop(key)
    env["HF_HUB_OFFLINE"] = "1"
    env["PATH"] = f"/opt/homebrew/bin:/usr/local/bin:{env.get('PATH', '')}"
    return env


def read_swap_used_gb() -> float | None:
    try:
        out = subprocess.run(
            ["sysctl", "-n", "vm.swapusage"],
            capture_output=True,
            text=True,
            check=False,
        ).stdout
        m = re.search(r"used\s*=\s*([0-9.]+)M", out)
        if m:
            return round(float(m.group(1)) / 1024.0, 2)
    except Exception:
        pass
    return None


def read_server_metadata() -> dict:
    p = REPO_ROOT / ".mlx-swarm" / "servers.json"
    if p.exists():
        try:
            return json.loads(p.read_text())
        except Exception:
            pass
    return {}


def init_git_repo(src_dir: pathlib.Path, dst_dir: pathlib.Path) -> None:
    shutil.copytree(src_dir, dst_dir, ignore=shutil.ignore_patterns(".git", ".mlx-swarm", "__pycache__"))
    subprocess.run(["git", "init", "-q"], cwd=dst_dir, check=True)
    subprocess.run(["git", "add", "."], cwd=dst_dir, check=True)
    subprocess.run(["git", "commit", "-q", "-m", "buggy baseline"], cwd=dst_dir, check=True)


def check_oracle(command, repo, env, timeout_s):
    # A generated loop may hang on inputs only exercised after swarm exits.
    with subprocess.Popen(
        command, shell=True, cwd=repo, env=env, start_new_session=True,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, errors="replace",
    ) as proc:
        try:
            stdout, stderr = proc.communicate(timeout=timeout_s)
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.communicate()
            return subprocess.CompletedProcess(command, 124, "", "oracle timeout")
        return subprocess.CompletedProcess(command, proc.returncode, stdout, stderr)


def summarize(stdout, stderr, visible, hidden, timed_out, out_of_scope, rc):
    def compact(message):
        return " ".join(message.split())[-320:]

    if timed_out:
        return "timeout", "swarm timeout"
    if out_of_scope:
        return "pin_violation", compact(", ".join(out_of_scope))
    if "Mechanical Pin Violations:" in stdout:
        return "pin_violation", compact(stdout.split("Mechanical Pin Violations:")[-1].strip().partition("\n")[0])
    if rc == 0:
        if visible.returncode == hidden.returncode == 0:
            return "solved", ""
        label, failed = ("visible", visible) if visible.returncode else ("hidden", hidden)
        lines = (failed.stderr + "\n" + failed.stdout).splitlines()
        useful = [line for line in lines if re.search(r"assert|panicked|error|timeout", line, re.I)]
        return "oracle_fail", f"{label}: " + compact(" ".join(useful or lines))
    for line in reversed(stdout.splitlines()):
        if "patch apply failed attempt" in line:
            return "patch_apply_fail", compact(line)
        if "generation failed attempt" in line:
            stage = "parse_fail" if "parse error:" in line else "gen_fail"
            return stage, compact(line)
        if "FAIL on attempt" in line:
            return "oracle_fail", compact(stdout.split("No candidate passed verification.")[-1])
    return "swarm_fail", compact(stderr or stdout)


def archive_patch(repo, log_path, report):
    """Preserve the selected patch, including vetoed proposals, before external tests run."""
    run_id = report.get("id", "")
    if not re.fullmatch(r"run-[0-9]+-[0-9]+-[0-9]+", run_id):
        return None
    deep = any(e.get("deep") for e in report.get("events", []) if e["event"] == "settings")
    suffix = "-deep.patch" if deep else ".patch"
    source = repo / ".mlx-swarm" / "patches" / (run_id + suffix)
    if not source.is_file() or source.resolve() != repo.resolve() / source.relative_to(repo):
        return None
    data = source.read_bytes()
    if not data.startswith(f"# mlx-swarm-base-tree: {report.get('base_tree')}\n".encode()):
        raise ValueError("selected patch does not match reported base tree")
    log_path.with_suffix(".patch").write_bytes(data)
    return hashlib.sha256(data).hexdigest()


INFRA_EXIT_CODES = frozenset((124, 126, 127))


def evaluate_archived_patch(
    buggy_dir: pathlib.Path,
    patch_path: pathlib.Path,
    hidden_src: pathlib.Path,
    visible_oracle: str,
    hidden_oracle: str,
    env: dict[str, str],
    timeout_s: int,
) -> dict[str, object]:
    """Score an archived unapplied patch against visible and hidden oracles in an isolated copy.

    Distinguishes unevaluable outcomes (``missing_patch``, ``empty_patch``,
    ``patch_apply_failed``, and ``oracle_infra_error`` for exit codes 124/126/127)
    from genuine oracle pass/fail results (``evaluated``), so unevaluable proposals
    never credit an auditor as having blocked an incorrect patch.
    """
    if not patch_path.is_file():
        return {
            "proposal_visible_pass": None,
            "proposal_hidden_pass": None,
            "proposal_eval_status": "missing_patch",
            "proposal_visible_exit": None,
            "proposal_hidden_exit": None,
        }
    raw = patch_path.read_text(errors="replace")
    diff_text = "".join(
        line for line in raw.splitlines(keepends=True)
        if not line.startswith("# mlx-swarm-base-tree:")
    )
    if not diff_text.strip():
        return {
            "proposal_visible_pass": None,
            "proposal_hidden_pass": None,
            "proposal_eval_status": "empty_patch",
            "proposal_visible_exit": None,
            "proposal_hidden_exit": None,
        }
    with tempfile.TemporaryDirectory(prefix="pilot-proposal-eval-") as eval_tmp:
        eval_repo = pathlib.Path(eval_tmp) / "repo"
        init_git_repo(buggy_dir, eval_repo)
        applied = subprocess.run(
            ["git", "apply", "--whitespace=nowarn", "-"],
            input=diff_text,
            text=True,
            cwd=eval_repo,
            capture_output=True,
            check=False,
        )
        if applied.returncode != 0:
            return {
                "proposal_visible_pass": None,
                "proposal_hidden_pass": None,
                "proposal_eval_status": "patch_apply_failed",
                "proposal_visible_exit": None,
                "proposal_hidden_exit": None,
            }
        vis = check_oracle(visible_oracle, eval_repo, env, timeout_s)
        if vis.returncode in INFRA_EXIT_CODES:
            return {
                "proposal_visible_pass": None,
                "proposal_hidden_pass": None,
                "proposal_eval_status": "oracle_infra_error",
                "proposal_visible_exit": vis.returncode,
                "proposal_hidden_exit": None,
            }
        shutil.copy2(hidden_src, eval_repo / hidden_src.name)
        hid = check_oracle(hidden_oracle, eval_repo, env, timeout_s)
        if hid.returncode in INFRA_EXIT_CODES:
            return {
                "proposal_visible_pass": vis.returncode == 0,
                "proposal_hidden_pass": None,
                "proposal_eval_status": "oracle_infra_error",
                "proposal_visible_exit": vis.returncode,
                "proposal_hidden_exit": hid.returncode,
            }
        return {
            "proposal_visible_pass": vis.returncode == 0,
            "proposal_hidden_pass": hid.returncode == 0,
            "proposal_eval_status": "evaluated",
            "proposal_visible_exit": vis.returncode,
            "proposal_hidden_exit": hid.returncode,
        }


def run_task(swarm_bin: str, arm_name: str, extra_flags: list[str], meta: dict, timeout_s: int, log_path: pathlib.Path, suite: pathlib.Path = BASE, discover: bool = False) -> dict:
    tid = meta["task_id"]
    lang = meta["language"]
    tdir = suite / "tasks" / tid
    ext = {"python": "py", "cpp": "cpp", "rust": "rs"}[lang]
    hidden_src = tdir / f"test_hidden.{ext}"
    env = enriched_env()
    env["MLX_SWARM_TRACE_OUTPUT"] = "1"

    with tempfile.TemporaryDirectory(prefix=f"pilot-{arm_name}-{tid}-") as tmp:
        repo = pathlib.Path(tmp) / "repo"
        init_git_repo(tdir / "buggy", repo)

        cmd = [
            swarm_bin,
            "run",
            "--repo",
            str(repo),
            "--task",
            meta["prompt"],
            "--oracle",
            meta["visible_oracle"],
        ]
        for f in ([] if discover else meta["target_files"]):
            cmd.extend(["--file", f])
        cmd.extend(extra_flags)
        # Keep timeouts and disposable worktrees inside the task's temporary area.
        env["TMPDIR"] = str(pathlib.Path(tmp).resolve())
        cmd.append("--offline")
        swap_start = read_swap_used_gb()

        t0 = time.monotonic()
        try:
            proc = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout_s, env=env)
            timed_out = False
            rc = proc.returncode
            stdout, stderr = proc.stdout, proc.stderr
        except subprocess.TimeoutExpired as exc:
            stdout = (exc.stdout or b"").decode(errors="replace")
            stderr = (exc.stderr or b"").decode(errors="replace")
            timed_out = True
            rc = 124
        elapsed = time.monotonic() - t0
        swap_end = read_swap_used_gb()

        log_path.parent.mkdir(parents=True, exist_ok=True)
        full_log_text = f"=== stdout ===\n{stdout}\n=== stderr ===\n{stderr}"
        log_path.write_text(full_log_text)

        diff_names = subprocess.run(
            ["git", "diff", "HEAD", "--name-only"],
            check=True,
            cwd=repo,
            capture_output=True,
            text=True,
        ).stdout.splitlines()
        diff_names.extend(subprocess.check_output(
            ["git", "ls-files", "--others", "--exclude-standard", "--exclude=.mlx-swarm/"],
            cwd=repo, text=True,
        ).splitlines())
        out_of_scope = [p for p in diff_names if p not in meta["target_files"]]

        reports = list((repo / ".mlx-swarm/reports").glob("*.json"))
        report = json.loads(reports[0].read_text()) if len(reports) == 1 else {}
        if report:
            log_path.with_suffix(".json").write_text(json.dumps(report, indent=2))
        patch_sha = archive_patch(repo, log_path, report)

        vis = check_oracle(meta["visible_oracle"], repo, env, timeout_s)
        shutil.copy2(hidden_src, repo / hidden_src.name)
        hid = check_oracle(meta["hidden_oracle"], repo, env, timeout_s)
        if diff_names:
            vis_infra = vis.returncode in INFRA_EXIT_CODES
            hid_infra = hid.returncode in INFRA_EXIT_CODES
            if vis_infra or hid_infra:
                proposal_eval = {
                    "proposal_visible_pass": None if vis_infra else (vis.returncode == 0),
                    "proposal_hidden_pass": None if hid_infra else (hid.returncode == 0),
                    "proposal_eval_status": "oracle_infra_error",
                }
            else:
                proposal_eval = {
                    "proposal_visible_pass": vis.returncode == 0,
                    "proposal_hidden_pass": hid.returncode == 0,
                    "proposal_eval_status": "evaluated",
                }
        elif patch_sha is not None:
            proposal_eval = evaluate_archived_patch(
                tdir / "buggy",
                log_path.with_suffix(".patch"),
                hidden_src,
                meta["visible_oracle"],
                meta["hidden_oracle"],
                env,
                timeout_s,
            )
        else:
            proposal_eval = {
                "proposal_visible_pass": None,
                "proposal_hidden_pass": None,
                "proposal_eval_status": "no_patch",
            }
        proposal_vis = proposal_eval["proposal_visible_pass"]
        proposal_hid = proposal_eval["proposal_hidden_pass"]
        proposal_eval_status = proposal_eval["proposal_eval_status"]

        stage, error = summarize(stdout, stderr, vis, hid, timed_out, out_of_scope, rc)
        if stage == "solved" and not diff_names:
            stage, error = "no_edit", "no applied diff"
        if report and report.get("applied") != bool(diff_names) and stage == "solved":
            stage, error = "inconsistent_report", "CLI report does not confirm apply"
        events = report.get("events", [])
        selected = {f for e in events if e["event"] == "targets" for f in e["files"]}
        attempts = [e for e in events if e["event"] == "attempt"]
        return {
            **policy_metrics(events),
            **inference_metrics(events),
            "swap_start_gb": swap_start,
            "swap_end_gb": swap_end,
            **audit_metrics(events, full_log_text),
            "patch_sha256": patch_sha,
            "located_all": set(meta["target_files"]).issubset(selected) if discover and report else None,
            "attempts": len(attempts) if report else None,
            "first_attempt_solve": stage == "solved" and len(attempts) == 1 and not any(
                e["event"] == "post_audit_repair" for e in events) if report else None,
            "completion_tokens": report.get("completion_tokens"),
            "peak_host_used_mb": report.get("peak_host_used_mb"),
            "swap_delta_gb": round(swap_end - swap_start, 3) if None not in (swap_start, swap_end) else None,
            "false_accept": bool(diff_names and rc == 0 and (vis.returncode or hid.returncode or out_of_scope)),
            "failure_stage": stage,
            "last_error": error,
            "arm": arm_name,
            "task_id": tid,
            "language": lang,
            "category": meta["category"],
            "holdout": meta["holdout"],
            "exit_code": rc,
            "timed_out": timed_out,
            "elapsed_s": round(elapsed, 2),
            "files_changed": diff_names,
            "out_of_scope_files": out_of_scope,
            "visible_pass": vis.returncode == 0,
            "hidden_pass": hid.returncode == 0,
            "proposal_visible_pass": proposal_vis,
            "proposal_hidden_pass": proposal_hid,
            "proposal_eval_status": proposal_eval_status,
            "verified_solve": stage == "solved",
            "unpinned_apply": bool(out_of_scope or (diff_names and rc != 0)),
        }


def inference_metrics(events):
    """Effective completion rate includes request overhead and any queue wait."""
    samples = []
    for event in events:
        if event.get("event") != "inference" or not event.get("ok", True):
            continue
        usage = event.get("usage")
        tokens = usage.get("completion_tokens") if isinstance(usage, dict) else None
        ms = event.get("elapsed_ms")
        if type(tokens) is int and tokens >= 0 and type(ms) in (int, float) and math.isfinite(ms) and ms > 0:
            samples.append([tokens, ms / 1000])
    rates = [tokens / seconds for tokens, seconds in samples if tokens > 0]
    return {"inference_samples": samples,
            "decode_tok_per_s": round(statistics.median(rates), 3) if rates else None}


def per_call_overhead_s(rows):
    """Fit seconds = intercept + slope * completion tokens, pooling individual calls."""
    samples = [pair for row in rows for pair in row.get("inference_samples", [])]
    # For legacy summaries without traces, estimate from runs separately.
    if not any("inference_samples" in row for row in rows):
        samples = [(r["completion_tokens"], r["elapsed_s"]) for r in rows
                   if r.get("completion_tokens") is not None and r.get("elapsed_s") is not None]
    if len(samples) < 3:
        return "n/a"
    tokens, seconds = zip(*samples)
    if min(tokens) == max(tokens):
        return "n/a"
    return f"{statistics.linear_regression(tokens, seconds).intercept:.3f}"


def policy_metrics(events):
    settings = next((e for e in events if e["event"] == "settings"), {})
    return {
        "audit_policy": settings.get("audit_policy"),
        "winner_audit": next((e["status"] for e in events if e["event"] == "winner_audit"), None),
        "caller_inconclusive": any(e["event"] == "caller_inconclusive" for e in events),
        "repaired": any(
            e["event"] == "post_audit_repair"
            and e.get("passed", True)
            and e.get("status") != "failed"
            for e in events
        ),
    }


def _audit_mlx_trace_lines(log_text: str) -> list[str]:
    """Return `[mlx ...]` completion trace lines in stderr corresponding to auditor JSON calls."""
    if not log_text:
        return []
    stderr = log_text.split("=== stderr ===", 1)[1] if "=== stderr ===" in log_text else log_text
    mlx_lines = [l for l in stderr.splitlines() if "[mlx " in l and "finish=" in l]
    return [
        l for l in mlx_lines
        if '\\"approved\\"' in l or '"approved"' in l or '\\"findings\\"' in l or '"findings"' in l
    ]


def _classify_unavailable_from_log(log_text: str) -> str:
    """Infer audit unavailability cause for legacy reports lacking structured fields."""
    if not log_text:
        return "other"
    for line in log_text.splitlines():
        if "Auditor unavailable (" in line:
            if "truncated" in line.lower() or "finish_reason=length" in line.lower():
                return "truncated"
    audit_traces = _audit_mlx_trace_lines(log_text)
    if audit_traces and "finish=length" in audit_traces[0]:
        return "truncated"
    if "Auditor unavailable (" in log_text and (
        "valid JSON" in log_text or "missing required boolean" in log_text
    ):
        return "parse_error"
    return "other"


def _log_has_truncated_audit_salvage(log_text: str) -> bool:
    """Detect legacy logs where finish=length preceded a salvaged non-unavailable verdict."""
    audit_traces = _audit_mlx_trace_lines(log_text)
    return bool(audit_traces and "finish=length" in audit_traces[0])


def audit_metrics(events: list[dict], log_text: str = "") -> dict:
    """Extract Stage 1 audit timing and unavailability cause without altering policy_metrics."""
    winner_ev = next((e for e in events if e.get("event") == "winner_audit"), None)
    if winner_ev is None:
        return {
            "audit_unavailable_reason": None,
            "audit_elapsed_s": None,
            "audit_log_truncated_salvage": False,
        }
    status = winner_ev.get("status")
    audit_ms = winner_ev.get("audit_ms")
    if isinstance(audit_ms, (int, float)) and audit_ms >= 0:
        audit_elapsed_s = round(audit_ms / 1000.0, 3)
    else:
        selected_ev = next((e for e in events if e.get("event") == "candidate_selected"), None)
        sel_ms = selected_ev.get("ms") if selected_ev else None
        win_ms = winner_ev.get("ms")
        if isinstance(sel_ms, (int, float)) and isinstance(win_ms, (int, float)) and win_ms >= sel_ms:
            audit_elapsed_s = round((win_ms - sel_ms) / 1000.0, 3)
        else:
            audit_elapsed_s = None
    reason = None
    if status == "unavailable":
        raw_reason = winner_ev.get("unavailable_reason")
        if raw_reason in ("truncated", "parse_error", "other"):
            reason = raw_reason
        else:
            reason = _classify_unavailable_from_log(log_text)
    salvaged = bool(status in ("approved", "vetoed") and _log_has_truncated_audit_salvage(log_text))
    return {
        "audit_unavailable_reason": reason,
        "audit_elapsed_s": audit_elapsed_s,
        "audit_log_truncated_salvage": salvaged,
    }


def write_measurements(rows: list[dict], path: pathlib.Path, binary_sha256: str) -> None:
    """Export only task metrics, excluding diagnostics, paths and source text."""
    fields = [
        "experiment", "binary_sha256", "server_profile", "arm", "task_id",
        "visible_pass", "hidden_pass",
        "proposal_visible_pass", "proposal_hidden_pass", "proposal_eval_status",
        "verified_solve", "false_accept", "unpinned_apply",
        "audit_policy", "winner_audit", "audit_unavailable_reason", "audit_elapsed_s",
        "caller_inconclusive", "repaired",
        "elapsed_s", "attempts", "completion_tokens", "peak_host_used_mb", "swap_delta_gb",
        "swap_start_gb", "swap_end_gb", "decode_tok_per_s",
    ]
    with path.open("x", newline="") as stream:
        writer = csv.DictWriter(stream, fieldnames=fields, extrasaction="ignore", lineterminator="\n")
        writer.writeheader()
        for row in rows:
            writer.writerow(dict(row, binary_sha256=binary_sha256))


def write_scorecard(rows: list[dict], out_md: pathlib.Path, server_meta: dict, swap_gb: float | None) -> None:
    keys = {(r["arm"], r["task_id"]) for r in rows}
    if not rows or len(keys) != len(rows) or len({r.get("experiment") for r in rows}) != 1:
        raise ValueError("empty, duplicate or mixed experiment")
    arms = sorted({r["arm"] for r in rows})
    if len(keys) != len(arms) * len({r["task_id"] for r in rows}):
        raise ValueError("arms evaluated on different task sets")
    lines = ["# mlx-swarm A/B Scorecard\n"]
    lines.append(f'- Experiment `{rows[0].get("experiment")}` · {len(keys)//len(arms)} tasks per arm · see experiment.json for provenance')
    if server_meta:
        lines.append(
            f"- **Server profile**: `{server_meta.get('profile', 'unknown')}` "
            f"(Deep: `{server_meta.get('deep_model', '?')}`, Fast: `{server_meta.get('fast_model', 'none')}`)"
        )
    if swap_gb is not None:
        lines.append(f"- **Swap used at run start**: {swap_gb:.2f} GB")
    lines.extend([
        "",
        "| Arm | Tasks | Visible Pass | Hidden Pass | Verified Solve | Fixes/Min | Median (s) | P95 (s) | False accepts | Unpinned Applies |",
        "|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|",
    ])
    for arm in arms:
        ar = [r for r in rows if r["arm"] == arm]
        n = len(ar)
        vis_n = sum(1 for r in ar if r["visible_pass"])
        hid_n = sum(1 for r in ar if r["hidden_pass"])
        sol_n = sum(1 for r in ar if r["verified_solve"])
        unp_n = sum(1 for r in ar if r["unpinned_apply"])
        tot_min = max(sum(r["elapsed_s"] for r in ar) / 60.0, 1e-6)
        med_s = statistics.median(r["elapsed_s"] for r in ar) if ar else 0.0
        p95 = sorted(r["elapsed_s"] for r in ar)[math.ceil(.95*n)-1]
        unsafe = sum(r["false_accept"] for r in ar)
        lines.append(
            f"| `{arm}` | {n} | {vis_n}/{n} | {hid_n}/{n} | **{sol_n}/{n}** | {sol_n / tot_min:.2f} | {med_s:.1f} | {p95:.1f} | {unsafe} | {unp_n} |"
        )
    def _fmt_ratio(num: int, den: int) -> str:
        return f"{num}/{den} ({100.0 * num / den:.1f}%)" if den else "n/a"

    def _is_applied(row: dict) -> bool:
        if "applied" in row:
            return bool(row["applied"])
        if "files_changed" in row and "exit_code" in row:
            return bool(row["files_changed"]) and row["exit_code"] == 0
        return bool(row.get("verified_solve") or row.get("false_accept"))

    lines += [
        "",
        "## Verification and audit calibration",
        "",
        "| Arm | Applied Precision | Wrong Blocks | Unavailable (trunc / parse / other) | Audit s / Verdict |",
        "|---|---:|---:|---:|---:|",
    ]
    for arm in arms:
        ar = [r for r in rows if r["arm"] == arm]
        applied_rows = [r for r in ar if _is_applied(r)]
        sol_n = sum(1 for r in applied_rows if r.get("verified_solve"))
        applied_precision = _fmt_ratio(sol_n, len(applied_rows))

        blocked_rows = [
            r for r in ar
            if not _is_applied(r)
            and (
                r.get("winner_audit") in ("vetoed", "unavailable")
                or r.get("proposal_eval_status") in ("evaluated", "patch_apply_failed", "oracle_infra_error")
                or r.get("proposal_hidden_pass") is not None
            )
        ]
        eval_blocked = [
            r for r in blocked_rows
            if r.get("proposal_eval_status") in (None, "evaluated")
            and r.get("proposal_hidden_pass") is not None
        ]
        unk_blocked = len(blocked_rows) - len(eval_blocked)
        wrong_b = sum(
            1 for r in eval_blocked
            if r.get("proposal_hidden_pass") is True and r.get("proposal_visible_pass") is not False
        )
        wrong_blocks_str = _fmt_ratio(wrong_b, len(eval_blocked))
        if unk_blocked:
            wrong_blocks_str += f" (+{unk_blocked} unk)"

        audited_rows = [r for r in ar if r.get("winner_audit") in ("approved", "vetoed", "unavailable")]
        verdicts = [r for r in audited_rows if r.get("winner_audit") in ("approved", "vetoed")]
        unavail_rows = [r for r in audited_rows if r.get("winner_audit") == "unavailable"]
        trunc_n = sum(1 for r in unavail_rows if r.get("audit_unavailable_reason") == "truncated")
        parse_n = sum(1 for r in unavail_rows if r.get("audit_unavailable_reason") == "parse_error")
        other_n = len(unavail_rows) - trunc_n - parse_n
        unavail_str = (
            f"{_fmt_ratio(len(unavail_rows), len(audited_rows))} [{trunc_n}/{parse_n}/{other_n}]"
            if audited_rows else "n/a"
        )

        audit_times = [r["audit_elapsed_s"] for r in audited_rows if r.get("audit_elapsed_s") is not None]
        if audited_rows and len(audit_times) == len(audited_rows):
            tot_audit_s = sum(audit_times)
            audit_spv = (
                f"{tot_audit_s / len(verdicts):.2f}s ({tot_audit_s:.1f}s/{len(verdicts)})"
                if verdicts else f"inf ({tot_audit_s:.1f}s/0)"
            )
        else:
            audit_spv = "n/a"

        lines.append(
            f"| `{arm}` | {applied_precision} | {wrong_blocks_str} | {unavail_str} | {audit_spv} |"
        )

    observed = [r for r in rows if r.get("audit_policy") == "observe"]
    if observed:
        lines += ["", "## Observation only", "",
                  "| Arm | Veto on false accept | Veto on verified solve | Approved false accept | Unavailable | Unscored |",
                  "|---|---:|---:|---:|---:|---:|"]
        for arm in sorted({r["arm"] for r in observed}):
            group = [r for r in observed if r["arm"] == arm]
            veto = [r for r in group if r["winner_audit"] == "vetoed"]
            missed = sum(r["false_accept"] and r["winner_audit"] == "approved" for r in group)
            unavailable = sum(r["winner_audit"] == "unavailable" for r in group)
            unscored = sum(not (r["verified_solve"] or r["false_accept"]) for r in group)
            lines.append(f"| {arm} | {sum(r['false_accept'] for r in veto)} | "
                         f"{sum(r['verified_solve'] for r in veto)} | {missed} | {unavailable} | {unscored} |")
    if len(arms) > 1:
        baseline = "single" if "single" in arms else rows[0]["arm"]
        outcomes = {(r["arm"], r["task_id"]): r for r in rows}
        tasks = sorted({r["task_id"] for r in rows})
        lines += ["", f"## Paired changes against `{baseline}`", ""]
        for arm in arms:
            if arm == baseline:
                continue
            lines.append(f"### `{arm}`")
            for label, field, value in [
                ("Gained solves", "verified_solve", True),
                ("Lost solves", "verified_solve", False),
                ("New false accepts", "false_accept", True),
                ("Removed false accepts", "false_accept", False),
            ]:
                changed = [t for t in tasks if outcomes[arm, t][field] == value
                           and outcomes[baseline, t][field] != value]
                names = ", ".join(f"`{t}`" for t in changed)
                lines.append(f"- {label} ({len(changed)}) {names}".rstrip())
            lines.append("")
    basis = "inference calls" if any("inference_samples" in r for r in rows) else "run totals (legacy estimate)"
    lines += ["", "## Efficiency and localization", "",
              f"Overall per_call_overhead_s = {per_call_overhead_s(rows)} (OLS intercept across {basis}).",
              "decode_tok_per_s uses median completion tokens per elapsed call second, including request overhead.", ""]
    for arm in arms:
        ar = [r for r in rows if r["arm"] == arm]
        solves = sum(r["verified_solve"] for r in ar)
        first = [r["first_attempt_solve"] for r in ar if r.get("first_attempt_solve") is not None]
        locations = [r["located_all"] for r in ar if r.get("located_all") is not None]
        tokens = [r["completion_tokens"] for r in ar if r.get("completion_tokens") is not None]
        cost = f"{sum(tokens)/solves:.1f}" if len(tokens)==len(ar) and solves else "unknown"
        details = [f"`{arm}`", f"{cost} completion tokens per solve",
                   f"per_call_overhead_s = {per_call_overhead_s(ar)}"]
        if first:
            details.append(f"{sum(first)}/{len(first)} reported first-attempt solves")
        if locations:
            details.append(f"{sum(locations)}/{len(locations)} reported all-target hits without hints")
        lines.append("- " + " · ".join(details))
    out_md.write_text("\n".join(lines) + "\n")


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--swarm-bin", default=str(REPO_ROOT / "mlx-swarm/target/release/mlx-swarm"))
    ap.add_argument("--suite", type=pathlib.Path, default=BASE, help="Frozen task directory with manifest.json")
    ap.add_argument("--discover", action="store_true", help="Do not supply target paths to the agent")
    ap.add_argument("--freeze", type=pathlib.Path, help="Create a suite fingerprint and exit")
    ap.add_argument("--blind-lock", type=pathlib.Path, help="Require frozen external suite, no hints or task selection")
    ap.add_argument("--arm", action="append", default=[], help="name:flags")
    ap.add_argument("--slice", type=int, choices=[6, 18, 24], default=18, help="6=stratified fast slice, 18=dev, 24=all")
    ap.add_argument("--tasks", default="", help="comma-separated task IDs override (e.g. py_01,cpp_02,rs_01)")
    ap.add_argument("--include-holdout", action="store_true")
    ap.add_argument("--timeout", type=int, default=180)
    ap.add_argument("--server-metadata", type=pathlib.Path, help="servers.json for manually started servers")
    ap.add_argument("--out-dir", default=str(BASE / "results"))
    args = ap.parse_args()

    swap_gb = read_swap_used_gb()
    server_meta = json.loads(args.server_metadata.read_text()) if args.server_metadata else read_server_metadata()
    if swap_gb is not None:
        print(f"[host] swap used: {swap_gb:.2f} GB")
        if swap_gb > 4.0:
            print(f"[WARN] swap is high ({swap_gb:.2f} GB) — close heavy apps/browsers for clean latency numbers!")
    if server_meta:
        print(
            f"[servers] profile={server_meta.get('profile')} "
            f"deep={server_meta.get('deep_model')} fast={server_meta.get('fast_model')}"
        )

    suite = args.suite.resolve()
    manifest = json.loads((suite / "manifest.json").read_text())
    ids = [m["task_id"] for m in manifest]
    if len(set(ids)) != len(ids) or not all(re.fullmatch(r"[A-Za-z0-9_-]+", x) for x in ids):
        ap.error("duplicate or invalid task id")
    if args.blind_lock or args.freeze:
        if suite == BASE or args.tasks or args.slice != 18 or (args.freeze and args.blind_lock):
            ap.error("use an external complete suite without task or slice overrides")
        args.discover = args.include_holdout = True
        if not all(m.get("holdout") for m in manifest):
            ap.error("blind tasks must be marked holdout")
    if not args.arm and not args.freeze:
        ap.error("specify --arm or --freeze")
    if args.tasks:
        wanted = {t.strip() for t in args.tasks.split(",") if t.strip()}
        manifest = [m for m in manifest if m["task_id"] in wanted]
    elif args.slice == 6:
        manifest = [m for m in manifest if m["task_id"] in STRATIFIED_6]
    elif args.slice == 18 and not args.include_holdout:
        manifest = [m for m in manifest if not m["holdout"]]

    if not manifest or (args.tasks and len(manifest) != len(wanted)) or args.timeout < 1:
        ap.error("unknown or empty task selection, or invalid timeout")
    if len({spec.partition(":")[0] for spec in args.arm}) != len(args.arm):
        ap.error("arm names must be unique")
    experiment = uuid.uuid4().hex
    out_dir = pathlib.Path(args.out_dir)
    if out_dir.is_dir() and any(out_dir.iterdir()):
        out_dir /= experiment
    jsonl_path = out_dir / "pilot_runs.jsonl"

    def git(*args):
        return subprocess.check_output(["git", *args], cwd=REPO_ROOT).decode().strip()

    def digest(path):
        return hashlib.sha256(path.read_bytes()).hexdigest()

    inputs = {"manifest.json": digest(suite / "manifest.json")}
    for m in manifest:
        task_dir = suite / "tasks" / m["task_id"]
        if not (task_dir / "buggy").is_dir() or not list(task_dir.glob("test_hidden.*")):
            ap.error(f"incomplete task {m['task_id']}")
        for path in sorted(task_dir.rglob("*")):
            if path.is_symlink():
                ap.error(f"symlink in frozen suite {path}")
            if path.is_file() and "__pycache__" not in path.parts:
                inputs[str(path.relative_to(suite))] = digest(path)
    if args.freeze:
        with args.freeze.open("x") as f:
            json.dump(inputs, f, indent=2, sort_keys=True)
        return
    if args.blind_lock and json.loads(args.blind_lock.read_text()) != inputs:
        ap.error("evaluation suite changed since freeze")
    out_dir.mkdir(parents=True, exist_ok=True)
    configs = {}
    for spec in args.arm:
        flags = shlex.split(spec.partition(":")[2])
        if not spec.partition(":")[1] or not re.fullmatch(r"[a-zA-Z0-9_-][a-zA-Z0-9_.-]*",spec.partition(":")[0]):
            ap.error("expected name:flags")
        if set(flags).intersection({"--file","--task","--repo","--oracle","--jev","--env-file"}):
            ap.error("arm cannot override task, oracle, scope or offline settings")
        if "--config" in flags:
            path = pathlib.Path(flags[flags.index("--config")+1])
            configs[str(path)] = digest(path)
    source = {p.name: digest(p) for p in sorted((REPO_ROOT / "mlx-swarm/src").glob("*.rs"))}
    provenance = dict(experiment=experiment, revision=git("rev-parse", "HEAD"),
                      status=git("status", "--short"), binary_sha256=digest(pathlib.Path(args.swarm_bin)),
                      runner_sha256=digest(pathlib.Path(__file__)), inputs=inputs, tasks=manifest,
                      suite=suite.name, discover=args.discover, locked=bool(args.blind_lock),
                      configs=configs, source=source, platform=platform.platform(),
                      arms=args.arm, timeout=args.timeout, servers=server_meta, swap_gb=swap_gb)
    with (out_dir / "experiment.json").open("x") as f:
        json.dump(provenance, f, indent=2)
    rows = []
    for spec in args.arm:
        arm_name, flag_str = spec.split(":", 1)
        flags = shlex.split(flag_str)
        print(f"\n=== Arm: {arm_name} ({flag_str}) [{len(manifest)} tasks] ===")
        for meta in manifest:
            log_path = out_dir / "logs" / arm_name / f"{meta['task_id']}.log"
            res = run_task(args.swarm_bin, arm_name, flags, meta, args.timeout, log_path, suite, args.discover)
            res["experiment"] = experiment
            res["server_profile"] = server_meta.get("profile", "unknown")
            res["deep_model"] = server_meta.get("deep_model", "unknown")
            rows.append(res)
            with jsonl_path.open("a") as f:
                f.write(json.dumps(res) + "\n")
            status = "SOLVED" if res["verified_solve"] else ("TIMEOUT" if res["timed_out"] else "FAIL")
            print(f"  [{status:7s}] {meta['task_id']} ({res['elapsed_s']}s) {res['failure_stage']}")

    if any(digest(suite / p) != value for p,value in inputs.items()) or digest(pathlib.Path(args.swarm_bin)) != provenance["binary_sha256"]:
        ap.error("suite or binary changed during run, no scorecard issued")
    write_measurements(rows, out_dir / "measurements.csv", provenance["binary_sha256"])
    write_scorecard(rows, out_dir / "SCORECARD.md", server_meta, swap_gb)
    print(f"\nWrote scorecard to {out_dir / 'SCORECARD.md'}")


if __name__ == "__main__":
    main()
