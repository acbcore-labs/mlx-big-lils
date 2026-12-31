//! Macro–Meso–Micro Multi-Role Swarm Orchestrator with Auditable Agent Custody (v0.4.0):
//! - Fail-closed Trust Boundary (`finalize.rs`):
//!   `ProposedPatch` -> `VerifiedPatch` (real oracle + 4 mechanical pins) -> `ApprovedPatch` (fail-closed audit)
//! - Dirty-working-tree base snapshot via temporary `GIT_INDEX_FILE` (`worktree.rs`, F2)
//! - Baseline oracle check before Stage 1 (F3)
//! - Touched-path-only diffs excluding build artifacts (F5)
//! - Bounded edit modes (`auto|whole|region|patch`) + system-message KV prefix alignment (F13)
//! - Conservative N=1 default on single-file tasks with automatic escalation to N=cfg.workers

use crate::blackboard::{self, Blackboard, RunSummaryRecord};
use crate::cartographer::RepoGraph;
use crate::config::SwarmConfig;
use crate::context::Profile;
use crate::custody::{self, AgentId, LeaseManager, LeaseMode};
use crate::decision::{self, CandidateReport, DecisionEngine, MergeDecision};
use crate::execution::{Execution, Strategy};
use crate::finalize::{self, AuditOutcome, FinalVerdict, OracleKind, ProposedPatch};
use crate::intelligence::fingerprint;
use crate::json::JsonValue as J;
use crate::lsp::HeadlessLsp;
use crate::memory::MilestoneHandoff;
use crate::memory::{RepoMemory, SharedScratchpad};
use crate::mlx::TaskPlan;
use crate::oracle;
use crate::region::{self, EditMode};
use crate::router::SwarmRouter;
use crate::worktree::{self, TreeSnapshot, WorktreeSandbox};
use crate::{search, verification};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct SwarmOutcome {
    pub run_id: String,
    pub plan: TaskPlan,
    pub candidates: Vec<CandidateReport>,
    pub winner_id: Option<usize>,
    pub winning_diff: Option<String>,
    pub judge_engine: String,
    pub confidence: f64,
    pub merge_decision: MergeDecision,
    pub audit: AuditOutcome,
    pub pin_violations: Vec<String>,
    pub solved: bool,
    pub verdict: FinalVerdict,
    pub base_tree_hash: String,
    pub patch_file: Option<PathBuf>,
    pub applied: bool,
    pub elapsed_s: f64,
    pub jev_cost_usd: f64,
}

const WORKER_STRATEGIES: &[&str] = &[
    "Minimal, conservative surgical edit strictly preserving existing idioms.",
    "Clean structural refactor prioritizing clarity, edge-case safety, and zero warnings.",
    "Defensive systems approach: validate invariants explicitly and handle boundary conditions.",
    "Alternative algorithmic decomposition avoiding brittle coupling.",
];

/// Entry point: dispatches to Meso multi-milestone mode (`--deep`) or standard single-stage swarm.
pub fn execute_swarm(
    cfg: &SwarmConfig,
    task: &str,
    explicit_files: &[String],
) -> Result<SwarmOutcome, String> {
    let mut run = cfg.clone();
    run.execution = Arc::new(Execution::new(cfg.limits));
    if run.jev_observe && run.validate_jev_host().is_err() {
        eprintln!("[jev] invalid observation endpoint or credential, staying local");
        run.offline_only = true;
    }
    run.execution.event(
        "settings",
        J::from_pairs([
            ("policies", cfg.policies.report()),
            ("deep_model", cfg.deep_model.as_str().into()),
            ("fast_model", cfg.fast_model.as_str().into()),
            ("workers", cfg.workers.into()),
            ("attempt_limit", cfg.attempt_limit().into()),
            ("planner", cfg.enable_planner.into()),
            ("no_planner_invariants", cfg.no_planner_invariants.into()),
            ("allow_test_edits", cfg.allow_test_edits.into()),
            ("spec_probe", cfg.spec_probe.into()),
            ("public_gate", cfg.public_gate.into()),
            ("public_examples", cfg.public_examples.is_some().into()),
            ("public_probe", cfg.public_probe.is_some().into()),
            (
                "mutation_floor_pct",
                cfg.mutation_floor_pct
                    .map(|n| J::from(usize::from(n)))
                    .unwrap_or(J::Null),
            ),
            ("visible_test_chars", cfg.visible_test_chars.into()),
            (
                "max_swap_mb",
                cfg.max_swap_mb.map(J::from).unwrap_or(J::Null),
            ),
            ("audit", cfg.enable_auditor.into()),
            ("audit_policy", cfg.audit_policy().into()),
            ("caller_check_mode", cfg.caller_mode().into()),
            ("offline", run.offline_only.into()),
            ("jev_mode", run.jev_mode().into()),
            ("jev_timeout_ms", cfg.jev_timeout_ms.into()),
            ("jev_max_calls", cfg.jev_max_calls.into()),
            ("jev_max_state_bytes", cfg.jev_max_state_bytes.into()),
            ("jev_merge_threshold", cfg.jev_merge_threshold.into()),
            (
                "jev_convergence_threshold",
                cfg.jev_convergence_threshold.into(),
            ),
            ("deep", cfg.deep_decompose.into()),
            ("edit_mode", format!("{:?}", cfg.edit_mode).into()),
            ("tdd", cfg.enable_tdd.into()),
            ("caller_check", cfg.caller_check.into()),
            ("task_id", crate::intelligence::fingerprint(task).into()),
        ]),
    );
    let result = (|| {
        run.execution.preflight_swap(run.max_swap_mb)?;
        run.validate_jev_host()?;
        if run.deep_decompose && run.audit_policy() == "observe" {
            return Err("observe requires a single stage without --deep".into());
        }
        if run.caller_check && (run.enable_tdd || run.deep_decompose) {
            return Err("--caller-check requires a single stage without --tdd".into());
        }
        run.execution.timeout(run.http_timeout_s)?;
        if !run.deep_decompose && !run.milestone_oracles.is_empty() {
            return Err("milestone_oracles require --deep".into());
        }
        if let Some(cmd) = run.challenge_cmd.as_deref() {
            if oracle::classify_oracle_kind(cmd) == OracleKind::Unchecked {
                return Err("empty or no-op challenge".into());
            }
        }
        let files = explicit_files
            .iter()
            .map(|f| crate::patch::sanitize_rel_path(f))
            .collect::<Result<Vec<_>, _>>()?;
        if run.deep_decompose {
            deep_stages(&run, task, &files)
        } else {
            execute_single_stage(&run, task, &files, None, None)
        }
    })();
    if let Ok(out) = &result {
        run.execution.event(
            "decision",
            J::from_pairs([
                ("approved", out.solved.into()),
                ("verdict", out.verdict.label().into()),
                ("reason", out.verdict.reason().into()),
                ("applied", out.applied.into()),
                (
                    "diff_id",
                    out.winning_diff
                        .as_deref()
                        .map(fingerprint)
                        .map(J::from)
                        .unwrap_or(J::Null),
                ),
                ("base_tree", out.base_tree_hash.as_str().into()),
                ("audit", out.audit.label().into()),
            ]),
        );
    }
    let id = result
        .as_ref()
        .map(|o| o.run_id.clone())
        .unwrap_or_else(|_| run_id());
    if let Err(e) = run
        .execution
        .report(&run.repo_root, &id, run.strategy, &result)
    {
        eprintln!("run report unavailable: {e}");
    }
    result
}

fn run_id() -> String {
    static ID: AtomicUsize = AtomicUsize::new(0);
    format!(
        "run-{}-{}-{}",
        blackboard::unix_now(),
        std::process::id(),
        ID.fetch_add(1, Ordering::Relaxed)
    )
}

pub fn execute_deep_swarm(
    cfg: &SwarmConfig,
    task: &str,
    files: &[String],
) -> Result<SwarmOutcome, String> {
    execute_swarm(
        &SwarmConfig {
            deep_decompose: true,
            ..cfg.clone()
        },
        task,
        files,
    )
}

/// Meso Multi-Milestone Deep Swarm:
/// Decomposes a complex task into 2–4 sequential verifiable milestones on an isolated staging
/// worktree, carries `milestone_handoff` notes forward, keeps telemetry/blackboard under the
/// real `repo_root` (F11), runs fail-closed finalization, and records the run.
fn deep_stages(
    cfg: &SwarmConfig,
    task: &str,
    explicit_files: &[String],
) -> Result<SwarmOutcome, String> {
    let t0 = Instant::now();
    let run_id = run_id();
    let repo_root = cfg
        .repo_root
        .canonicalize()
        .unwrap_or_else(|_| cfg.repo_root.clone());

    let _ = finalize::ensure_git_info_exclude(&repo_root);
    let base_snap = worktree::snapshot_working_tree(&repo_root)?;

    let db_path = resolve_under(&repo_root, &cfg.blackboard_db);
    let jsonl_path = resolve_under(&repo_root, &cfg.telemetry_jsonl);
    let bb = Arc::new(Blackboard::open(&db_path, &jsonl_path)?);
    let repo_mem = RepoMemory::open(&repo_root)?;
    let lessons = repo_mem.render_relevant(task, 6, 1200);

    let graph = RepoGraph::cached(&repo_root)?;
    let include_tests = !matches!(cfg.policies.evidence, "map" | "diagnostic");
    let initial_map =
        graph.render_map_for_task_filtered(task, explicit_files, cfg.repo_map_chars, include_tests);
    let mut router = SwarmRouter::from_config(cfg);
    router.deep.stage = run_id.clone();

    let decomposer_id = AgentId::role(&run_id, "decomposer");
    println!("[swarm {run_id}] Meso Decomposer splitting task into sequential milestones...");
    let objective = if cfg.milestone_oracles.is_empty() {
        task.into()
    } else {
        format!(
            "{task}\nInclude these mandatory milestone IDs: {:?}",
            cfg.milestone_oracles.keys().collect::<Vec<_>>()
        )
    };
    let milestones = match router.deep.decompose_milestones(
        &objective,
        explicit_files,
        &initial_map,
        if lessons.is_empty() {
            None
        } else {
            Some(&lessons)
        },
        cfg.max_tokens_plan,
    ) {
        Ok(ms) if ms.len() > 1 => {
            bb.log_audit(
                &run_id,
                &decomposer_id.canonical(),
                "decompose",
                None,
                "ok",
                &format!("{} milestones planned", ms.len()),
            );
            ms
        }
        Err(e) if cfg.policies.verified || e.starts_with("context_exhausted") => return Err(e),
        _ if !cfg.milestone_oracles.is_empty() => {
            return Err("could not plan required milestone checks".into())
        }
        Ok(_) => {
            println!("[swarm {run_id}] Task is atomic (1 milestone) — running standard swarm.");
            cfg.execution.event(
                "single_fallback",
                J::from_pairs([("stage", "atomic".into())]),
            );
            return execute_single_stage(cfg, task, explicit_files, None, None);
        }
        Err(e) => {
            println!("[swarm {run_id}] Meso decomposer fallback ({e}) — running standard swarm.");
            bb.log_audit(
                &run_id,
                &decomposer_id.canonical(),
                "decompose",
                None,
                "fallback",
                &e,
            );
            cfg.execution.event(
                "single_fallback",
                J::from_pairs([("stage", "decomposition_failure".into())]),
            );
            return execute_single_stage(cfg, task, explicit_files, None, None);
        }
    };

    if cfg
        .milestone_oracles
        .keys()
        .any(|id| !milestones.iter().any(|m| &m.id == id))
    {
        return Err("missing required milestone checks".into());
    }
    // Isolate all milestone mutations inside a staging worktree rooted at the exact working-tree snapshot (F2)
    let staging =
        WorktreeSandbox::create_at_ref(&repo_root, "staging-deep", &base_snap.commit_hash)?;
    let base_head = git_rev_parse_head(staging.dir())?;
    let shared_handoff = (!cfg.policies.verified).then(|| Arc::new(SharedScratchpad::new()));
    let mut handoffs = Vec::<MilestoneHandoff>::new();

    if !explicit_files.is_empty()
        && milestones
            .iter()
            .flat_map(|m| &m.target_files)
            .any(|f| !explicit_files.contains(f))
    {
        return Err("milestone exceeds user scope".into());
    }
    let mut last_outcome: Option<SwarmOutcome> = None;
    let mut total_jev_cost = 0.0;
    let mut contracts = Vec::new();
    let mut resolved_targets = std::collections::BTreeSet::new();
    let mut all_candidates = Vec::new();
    let cmd = match &cfg.oracle_cmd {
        Some(s) => s.clone(),
        None => oracle::detect_default_oracle(&repo_root, graph.dominant_language())?.0,
    };
    let before = WorktreeSandbox::create_at_ref(&repo_root, "deep-base", &base_snap.commit_hash)?;
    let baseline = verification::check(cfg, before.dir(), &cmd, "deep_baseline")?;
    before.cleanup();
    let mut total_repair_turns: usize = 0;

    for (idx, m) in milestones.iter().enumerate() {
        println!(
            "\n[swarm {run_id}] === Milestone {}/{} [{}]: {} ===",
            idx + 1,
            milestones.len(),
            m.id,
            m.goal
        );
        let mut stage_cfg = cfg.clone();
        stage_cfg.repo_root = staging.dir().to_path_buf();
        // F11: Keep blackboard and telemetry pointed at the REAL repo root, not the temp worktree!
        stage_cfg.blackboard_db = db_path.clone();
        stage_cfg.telemetry_jsonl = jsonl_path.clone();
        stage_cfg.deep_decompose = false;
        stage_cfg.apply_winner = false;
        stage_cfg.oracle_cmd = Some(cfg.milestone_oracles.get(&m.id).unwrap_or(&cmd).clone());
        stage_cfg.challenge_cmd = None; // cross-milestone contracts are checked on the combined patch
        stage_cfg.spec_probe = false;
        stage_cfg.public_gate = false;
        stage_cfg.mutation_floor_pct = None; // score only the cumulative patch
        stage_cfg.enable_auditor = false; // Audit the full cumulative diff at the end

        let mut m_task = format!(
            "Original task (takes priority):\n{task}\nAdvisory milestone {} of {}: {}\nProposed acceptance criteria: {}",
            m.id,
            milestones.len(),
            m.goal,
            m.acceptance_criteria,
        );
        for prior in &handoffs {
            // Each staging checkpoint includes the effects of all predecessors.
            m_task.push_str(&format!(
                "\nVerified checkpoint: {}",
                prior.evidence().to_json_string()
            ));
        }
        let m_files = if m.target_files.is_empty() {
            explicit_files.to_vec()
        } else {
            m.target_files.clone()
        };

        cfg.execution.event(
            "milestone",
            J::from_pairs([
                ("id", m.id.clone().into()),
                ("contract", m.acceptance_criteria.clone().into()),
                (
                    "depends_on",
                    J::array(m.depends_on.iter().cloned().map(J::from).collect()),
                ),
            ]),
        );
        let mut m_out = execute_single_stage(
            &stage_cfg,
            &m_task,
            &m_files,
            Some(&m.id),
            shared_handoff.clone(),
        )?;
        total_jev_cost += m_out.jev_cost_usd;
        total_repair_turns += m_out.candidates.iter().map(|c| c.attempts).sum::<usize>();

        if !m_out.solved
            && m_out.merge_decision != MergeDecision::Undecided
            && cfg.strategy == Strategy::Adaptive
            && m_out
                .candidates
                .iter()
                .all(|c| search::failure(&c.oracle_summary) != "infrastructure")
        {
            let evidence = search::branch_feedback(&m_out.candidates).unwrap_or_default();
            let revised = format!(
                "{m_task}\nRevise your approach from the last verified checkpoint. {evidence}"
            );
            stage_cfg.enable_planner = true;
            cfg.execution
                .event("replan", J::from_pairs([("id", m.id.clone().into())]));
            m_out = execute_single_stage(
                &stage_cfg,
                &revised,
                &m_files,
                Some(&m.id),
                shared_handoff.clone(),
            )?;
            total_jev_cost += m_out.jev_cost_usd;
            total_repair_turns += m_out.candidates.iter().map(|c| c.attempts).sum::<usize>();
        }
        if !m_out.solved {
            return Err(format!("unapproved milestone {}", m.id));
        }
        let Some(ref diff) = m_out.winning_diff else {
            return Err(format!(
                "Deep swarm halted at milestone {} ({}): no candidate passed verification",
                m.id, m.goal
            ));
        };

        worktree::apply_diff_to_repo(
            staging.dir(),
            &finalize::format_pinned_patch(&m_out.base_tree_hash, diff),
        )?;
        git_commit_staging(staging.dir(), &format!("mlx-swarm milestone {}", m.id))?;

        resolved_targets.extend(m_out.plan.target_files.iter().cloned());
        contracts.push(format!("{}: {}", m.id, m.acceptance_criteria));
        all_candidates.append(&mut m_out.candidates);
        let handoff_msg = format!(
            "Completed {} ({}) affecting {:?}; oracle PASS.",
            m.id, m.goal, m_files
        );
        if let Some(shared_handoff) = &shared_handoff {
            shared_handoff.post(
                None,
                format!("{run_id}/{}", m.id),
                "milestone_handoff",
                &handoff_msg,
            );
        } else {
            let paths = git_changed_paths_range(staging.dir(), "HEAD^", "HEAD");
            if paths.is_empty() {
                return Err("missing checkpoint paths".into());
            }
            let tree = git_revision(staging.dir(), "HEAD^{tree}")?;
            let mut symbols = Vec::new();
            // Associate declarations with changed lines in their own file.
            let mut added = std::collections::BTreeMap::<&str, Vec<usize>>::new();
            let mut file = "";
            let mut line = 0;
            for row in diff.lines() {
                if row.starts_with("diff --git ") {
                    file = "";
                    line = 0;
                } else if line == 0 && row.starts_with("+++ b/") {
                    file = &row[6..];
                } else if row.starts_with("@@ ") {
                    line = row
                        .split_whitespace()
                        .nth(2)
                        .and_then(|r| r.trim_start_matches('+').split(',').next()?.parse().ok())
                        .unwrap_or(0);
                } else if line > 0 && !file.is_empty() {
                    if row.starts_with('+') || row.starts_with('-') {
                        added.entry(file).or_default().push(line);
                    }
                    if row.starts_with('+') || row.starts_with(' ') {
                        line += 1;
                    }
                }
            }
            for (path, body) in read_snapshots(staging.dir(), &paths)? {
                if let Some(lang) = crate::cartographer::Language::from_path(Path::new(&path)) {
                    let declarations = crate::cartographer::extract_structure(&body, lang).0;
                    let Some(lines) = added.get(path.as_str()) else {
                        continue;
                    };
                    for (i, sym) in declarations.iter().enumerate() {
                        let next = declarations.get(i + 1).map_or(usize::MAX, |d| d.line);
                        if symbols.len() < 8 && lines.iter().any(|n| *n >= sym.line && *n < next) {
                            symbols.push(format!(
                                "{path}:{} {}",
                                sym.line,
                                sym.signature.chars().take(120).collect::<String>()
                            ));
                        }
                    }
                }
            }
            let handoff = MilestoneHandoff {
                id: m.id.clone(),
                depends_on: m.depends_on.clone(),
                tree,
                paths,
                symbols,
                criteria: m.acceptance_criteria.clone(),
                invariants: Vec::new(),
                command_id: fingerprint(stage_cfg.oracle_cmd.as_deref().unwrap_or(&cmd)),
                remaining: milestones[idx + 1..]
                    .iter()
                    .map(|m| format!("{}: {}", m.id, m.acceptance_criteria))
                    .collect(),
            };
            cfg.execution.event("checkpoint", handoff.evidence());
            handoffs.push(handoff);
        }
        bb.log_audit(
            &run_id,
            &format!("{run_id}/{}", m.id),
            "milestone_commit",
            Some(&m_files.join(",")),
            "ok",
            &handoff_msg,
        );
        last_outcome = Some(m_out);
    }

    let cumulative_diff = git_diff_range(staging.dir(), &base_head, "HEAD")?;
    let all_changed_paths = git_changed_paths_range(staging.dir(), &base_head, "HEAD");
    if all_changed_paths.is_empty() {
        return Err("no cumulative paths verified".into());
    }
    staging.cleanup();

    let mut final_out = last_outcome.ok_or("no milestones executed")?;
    final_out.run_id = run_id.clone();
    final_out.winning_diff = Some(cumulative_diff.clone());
    final_out.base_tree_hash = base_snap.tree_hash.clone();

    final_out.plan.invariants = contracts;
    final_out.plan.target_files = all_changed_paths.clone();
    final_out.candidates = all_candidates;
    let replay = verification::replay(
        cfg,
        &repo_root,
        &base_snap.commit_hash,
        &cumulative_diff,
        &cmd,
    )?;
    for stage_cmd in cfg.milestone_oracles.values() {
        verification::replay(
            cfg,
            &repo_root,
            &base_snap.commit_hash,
            &cumulative_diff,
            stage_cmd,
        )?;
    }
    if let Some(failed) = verification::challenge(
        cfg,
        &repo_root,
        &base_snap.commit_hash,
        &cumulative_diff,
        &cmd,
        None,
    )? {
        return Err(format!("integration challenge failed: {}", failed.summary));
    }
    // Mechanical pins on cumulative diff
    let proposed = ProposedPatch {
        base_tree_hash: base_snap.tree_hash.clone(),
        diff: cumulative_diff.clone(),
        changed_paths: all_changed_paths.clone(),
        oracle_kind: replay.oracle_kind,
        oracle_passed: replay.passed,
        tests_before: baseline.test_count,
        tests_after: replay.test_count,
    };
    let resolved_targets = resolved_targets.into_iter().collect::<Vec<_>>();
    let allowed = if explicit_files.is_empty() {
        &resolved_targets
    } else {
        explicit_files
    };
    let verified_res = finalize::verify_with_test_policy(proposed, allowed, cfg.allow_test_edits);
    let pin_violations: Vec<String> = match &verified_res {
        Ok(_) => Vec::new(),
        Err(vs) => vs
            .iter()
            .map(|v| format!("[{}] {}", v.pin, v.detail))
            .collect(),
    };

    // Fail-closed cumulative audit (F1)
    let audit = if cfg.enable_auditor && !cumulative_diff.trim().is_empty() {
        let auditor_id = AgentId::role(&run_id, "auditor");
        println!("[swarm {run_id}] Auditing cumulative multi-milestone diff...");
        match router.deep.audit_diff(
            task,
            &[],
            &cumulative_diff,
            &replay.summary,
            cfg.max_tokens_audit,
        ) {
            Ok(av) => {
                let outcome = if av.approved {
                    AuditOutcome::Approved(av.clone())
                } else {
                    AuditOutcome::Vetoed(av.clone())
                };
                bb.log_audit(
                    &run_id,
                    &auditor_id.canonical(),
                    "audit_cumulative",
                    None,
                    outcome.label(),
                    &format!("risk={} findings={:?}", av.risk_level, av.findings),
                );
                outcome
            }
            Err(e) => {
                bb.log_audit(
                    &run_id,
                    &auditor_id.canonical(),
                    "audit_cumulative",
                    None,
                    "unavailable",
                    &e,
                );
                AuditOutcome::Unavailable(e)
            }
        }
    } else {
        AuditOutcome::Disabled
    };

    let pins_passed = verified_res.is_ok();
    let (decision, _) = finalize::decide(
        cfg,
        &repo_root,
        &base_snap.commit_hash,
        &cmd,
        verified_res.ok(),
        finalize::Review {
            audit: audit.clone(),
            blocked: false,
            probe: cfg.spec_probe.then_some(crate::probe::SpecProbe {
                task,
                client: &router.deep,
                peer: None,
            }),
        },
    )?;
    cfg.execution.event(
        "integration_review",
        J::from_pairs([
            ("audit", audit.label().into()),
            ("diff_id", fingerprint(&cumulative_diff).into()),
            ("pins_passed", pins_passed.into()),
        ]),
    );
    let out_dir = resolve_under(&repo_root, &cfg.patch_out_dir);
    let ppath = out_dir.join(format!("{run_id}-deep{}", decision.suffix()));
    let pinned_patch = finalize::format_pinned_patch(&base_snap.tree_hash, &cumulative_diff);
    custody::atomic_write(&ppath, pinned_patch.as_bytes())?;
    final_out.patch_file = Some(ppath.clone());

    let solved = matches!(decision, FinalVerdict::Approved(_));
    let applied = apply_approved(cfg, &decision, &repo_root, &ppath, &bb, &run_id)?;
    final_out.verdict = decision;

    if applied && audit.allows_lesson_capture() {
        let _ = repo_mem.record_verified(
            &run_id,
            &all_changed_paths,
            &final_out
                .plan
                .invariants
                .join(" | ")
                .chars()
                .take(450)
                .collect::<String>(),
            &base_snap.tree_hash,
            &cmd,
        );
    }
    final_out.audit = audit.clone();
    final_out.pin_violations = pin_violations;
    final_out.solved = solved;
    final_out.applied = applied;
    if solved {
        total_jev_cost += observe_final(cfg, task, &final_out.plan.invariants, &cumulative_diff);
    }
    final_out.jev_cost_usd = total_jev_cost;
    final_out.elapsed_s = t0.elapsed().as_secs_f64();

    // F11: Record --deep run telemetry in the real repo blackboard
    bb.record_run(&RunSummaryRecord {
        run_id: run_id.clone(),
        task: task.to_string(),
        deep_model: cfg.deep_model.clone(),
        fast_model: cfg.fast_model.clone(),
        judge_engine: final_out.judge_engine.clone(),
        winner_id: if solved { final_out.winner_id } else { None },
        confidence: final_out.confidence,
        auditor_approved: match &audit {
            AuditOutcome::Approved(_) => Some(true),
            AuditOutcome::Vetoed(_) | AuditOutcome::Unavailable(_) => Some(false),
            AuditOutcome::Disabled => None,
        },
        auditor_status: audit.label().to_string(),
        solved,
        passed_workers: final_out
            .candidates
            .iter()
            .filter(|c| c.passed_oracle)
            .count(),
        total_workers: final_out.candidates.len(),
        total_repair_turns,
        elapsed_s: final_out.elapsed_s,
        jev_cost_usd: total_jev_cost,
        applied,
        patch_file: Some(ppath.display().to_string()),
    })?;

    Ok(final_out)
}

fn apply_approved(
    cfg: &SwarmConfig,
    decision: &FinalVerdict,
    root: &Path,
    path: &Path,
    bb: &Blackboard,
    run_id: &str,
) -> Result<bool, String> {
    let FinalVerdict::Approved(approved) = decision else {
        if cfg.apply_winner {
            println!(
                "[swarm {run_id}] Refused --apply: {} ({}). Inspect saved patch.",
                decision.label(),
                decision.reason()
            );
        }
        return Ok(false);
    };
    cfg.execution.timeout(cfg.oracle_timeout_s)?;
    if !cfg.apply_winner {
        return Ok(false);
    }
    let patch = &approved.verified;
    worktree::apply_diff_to_repo(
        root,
        &finalize::format_pinned_patch(&patch.base_tree_hash, &patch.diff),
    )?;
    bb.log_audit(
        run_id,
        &AgentId::role(run_id, "coordinator").canonical(),
        "repo_apply",
        Some(&path.display().to_string()),
        "applied",
        &format!("Applied under OS flock (audit={})", approved.audit.label()),
    );
    println!(
        "[swarm {run_id}] Applied winning diff cleanly to {} (under OS flock)",
        root.display()
    );
    Ok(true)
}

// Only called once the local outcome, including any requested application, is final.
// A review error cannot change that outcome or schedule additional work.
fn observe_final(cfg: &SwarmConfig, task: &str, invariants: &[String], diff: &str) -> f64 {
    if cfg.jev_mode() != "observe" {
        return 0.0;
    }
    let Some(jev) = decision::JevClient::from_config(cfg) else {
        return 0.0;
    };
    let (decision, prob, cost) = jev.observe(task, invariants, diff);
    println!("[jev] observation only: {decision:?}, probability={prob:?}");
    cost
}

fn execute_single_stage(
    cfg: &SwarmConfig,
    task: &str,
    explicit_files: &[String],
    milestone_tag: Option<&str>,
    inherited_scratchpad: Option<Arc<SharedScratchpad>>,
) -> Result<SwarmOutcome, String> {
    let t0 = Instant::now();
    let run_id = run_id();
    let repo_root = cfg
        .repo_root
        .canonicalize()
        .unwrap_or_else(|_| cfg.repo_root.clone());

    let _ = finalize::ensure_git_info_exclude(&repo_root);
    let base_snap = worktree::snapshot_working_tree(&repo_root)?;

    let db_path = resolve_under(&repo_root, &cfg.blackboard_db);
    let jsonl_path = resolve_under(&repo_root, &cfg.telemetry_jsonl);
    let bb = Arc::new(Blackboard::open(&db_path, &jsonl_path)?);
    let leases = LeaseManager::new();
    let repo_mem = RepoMemory::open(&repo_root)?;
    let repo_lessons = Arc::new(repo_mem.render_relevant(task, 6, 1200));
    let scratchpad = inherited_scratchpad.unwrap_or_else(|| Arc::new(SharedScratchpad::new()));

    let coord_id = AgentId::role(&run_id, "coordinator");
    bb.log_event(&run_id, None, "init", "started", task);
    bb.log_audit(
        &run_id,
        &coord_id.canonical(),
        "run_start",
        Some(&repo_root.display().to_string()),
        "started",
        task,
    );

    // Stage 0: Cartographer indexing + strict oracle resolution (F7: never silently `true`)
    let graph = RepoGraph::cached(&repo_root)?;
    cfg.execution.event(
        "index",
        J::from_pairs([
            ("files", graph.files.len().into()),
            ("hits", graph.cache_hits.into()),
        ]),
    );
    let dominant_lang = graph.dominant_language();
    let (oracle_cmd, detected_kind) = match &cfg.oracle_cmd {
        Some(cmd) => {
            let k = oracle::classify_oracle_kind(cmd);
            if k == OracleKind::Unchecked {
                return Err(format!(
                    "refusing no-op --oracle `{cmd}`; pass a real build or test command"
                ));
            }
            (cmd.clone(), k)
        }
        None => oracle::detect_default_oracle(&repo_root, dominant_lang)?,
    };

    println!(
        "[swarm {run_id}] Indexed {} files | Base: {} ({}) | Oracle: `{oracle_cmd}` ({:?}) | Lessons: {}",
        graph.files.len(),
        &base_snap.tree_hash[..base_snap.tree_hash.len().min(8)],
        if base_snap.is_dirty { "dirty-snapshot" } else { "clean-HEAD" },
        detected_kind,
        if repo_lessons.is_empty() { 0 } else { repo_lessons.lines().count() }
    );

    // Stage 0.5: Baseline oracle check (F3) inside an ephemeral worktree at base_snap
    let mut baseline_diagnostic = String::new();
    let baseline_tests = {
        let base_wt =
            WorktreeSandbox::create_at_ref(&repo_root, "baseline", &base_snap.commit_hash)?;
        let res = verification::check(cfg, base_wt.dir(), &oracle_cmd, "baseline");
        base_wt.cleanup();
        match res {
            Ok(b) => {
                println!(
                    "[swarm {run_id}] Baseline oracle: {} (exit={}, tests={:?}, {}ms)",
                    if b.passed { "PASS" } else { "FAIL" },
                    b.exit_code,
                    b.test_count,
                    b.duration_ms
                );
                bb.log_event(
                    &run_id,
                    None,
                    "baseline_oracle",
                    if b.passed { "pass" } else { "fail" },
                    &format!("exit={} tests={:?}", b.exit_code, b.test_count),
                );
                if matches!(b.exit_code, 124 | 126 | 127) {
                    return Err(format!(
                        "baseline unavailable (exit {}): {}",
                        b.exit_code, b.summary
                    ));
                }
                if !b.passed {
                    baseline_diagnostic = oracle::baseline_tail(&b.raw_output);
                }
                b.test_count
            }
            Err(e) => return Err(format!("baseline oracle error: {e}")),
        }
    };

    let mut router = SwarmRouter::from_config(cfg);
    router.deep.stage = run_id.clone();
    router.fast.stage = run_id.clone();
    router.deep.milestone = milestone_tag.map(str::to_owned);
    router.fast.milestone = router.deep.milestone.clone();
    let judge: Arc<Box<dyn DecisionEngine>> = Arc::new(decision::build_decision_engine(cfg));

    // Dynamic Auto-Tier Routing via Jev 1.16 / Deterministic router
    let mut use_fast_implementer = false;
    if cfg.strategy != Strategy::Single
        && cfg.auto_tier
        && cfg.fast_attempts > 0
        && router.fast_available
    {
        if let Ok(route) = judge.route_task(task, explicit_files.len()) {
            use_fast_implementer = route.use_fast_tier;
            bb.log_audit(
                &run_id,
                &AgentId::role(&run_id, "router").canonical(),
                "route_tier",
                None,
                if use_fast_implementer {
                    "fast_tier"
                } else {
                    "deep_tier"
                },
                &format!(
                    "conf={:.2} multi_file={}",
                    route.confidence, route.needs_multi_file_plan
                ),
            );
        }
    }

    println!(
        "[swarm {run_id}] Deep: {} | Fast: {} ({}) | Active: {} | EditMode: {:?} | Judge: {}",
        router.deep.model,
        router.fast.model,
        if router.fast_available {
            "2-tier"
        } else {
            "1-tier"
        },
        if use_fast_implementer { "FAST" } else { "DEEP" },
        cfg.edit_mode,
        judge.name()
    );

    // Stage 1: Architect Planner (using task-relevance scored repo map + macro lessons)
    let arch_id = AgentId::role(&run_id, "architect");
    let localized = if explicit_files.is_empty() {
        graph.locate(task)
    } else {
        None
    };
    let bypass = match cfg.policies.planning {
        "direct" | "grounded" => true,
        "existing" => false,
        _ => explicit_files.len() == 1 || localized.is_some(),
    };
    if bypass && cfg.enable_planner {
        cfg.execution.event(
            "planner_bypass",
            J::from_pairs([(
                "reason",
                if matches!(cfg.policies.planning, "direct" | "grounded") {
                    cfg.policies.planning
                } else if localized.is_some() {
                    "unique_symbol_or_path"
                } else {
                    "one_explicit_file"
                }
                .into(),
            )]),
        );
    }
    let mut plan = if cfg.enable_planner && !bypass {
        println!("[swarm {run_id}] Stage 1: Architect ({arch_id}) proposing targets...");
        let include_tests = !matches!(cfg.policies.evidence, "map" | "diagnostic");
        let initial_map = graph.render_map_for_task_filtered(
            task,
            explicit_files,
            cfg.repo_map_chars,
            include_tests,
        );
        match router.deep.plan_task(
            task,
            explicit_files,
            &initial_map,
            if repo_lessons.is_empty() {
                None
            } else {
                Some(&repo_lessons)
            },
            cfg.max_tokens_plan,
        ) {
            Ok(p) => {
                bb.log_event(
                    &run_id,
                    None,
                    "planner",
                    "ok",
                    &format!(
                        "files={:?} invariants={}",
                        p.target_files,
                        p.invariants.len()
                    ),
                );
                bb.log_audit(
                    &run_id,
                    &arch_id.canonical(),
                    "plan_contract",
                    Some(&p.target_files.join(",")),
                    "ok",
                    &format!(
                        "complexity={} invariants={}",
                        p.complexity,
                        p.invariants.len()
                    ),
                );
                p
            }
            Err(e) if e.starts_with("context_exhausted") => return Err(e),
            Err(e) => {
                println!("[swarm {run_id}] Architect planner fallback ({e})");
                bb.log_event(&run_id, None, "planner", "fallback", &e);
                bb.log_audit(
                    &run_id,
                    &arch_id.canonical(),
                    "plan_contract",
                    None,
                    "fallback",
                    &e,
                );
                TaskPlan {
                    target_files: explicit_files.to_vec(),
                    invariants: Vec::new(),
                    test_strategy: oracle_cmd.clone(),
                    complexity: "medium".to_string(),
                }
            }
        }
    } else {
        TaskPlan {
            target_files: explicit_files.to_vec(),
            invariants: Vec::new(),
            test_strategy: oracle_cmd.clone(),
            complexity: "medium".to_string(),
        }
    };

    if !explicit_files.is_empty() {
        plan.target_files = explicit_files.to_vec();
    }
    if let Some(localized) = localized {
        plan.target_files = vec![localized];
    }
    if cfg.no_planner_invariants {
        plan.invariants.clear();
    }
    for file in &mut plan.target_files {
        *file = crate::patch::sanitize_rel_path(file)?;
        if finalize::protected_path(file, cfg.allow_test_edits) {
            if explicit_files.is_empty() && finalize::is_test(file) {
                continue;
            }
            return Err(format!("protected target {file}"));
        }
        let mut path = repo_root.clone();
        for part in Path::new(file).components() {
            path.push(part);
            if path.is_symlink() {
                return Err(format!("symlink target {file}"));
            }
        }
    }
    // Tests proposed by the planner are evidence, never implicit edit permissions.
    plan.target_files
        .retain(|path| !finalize::protected_path(path, cfg.allow_test_edits));
    if plan.target_files.is_empty() {
        return Err(
            "no target files identified (pass --file <path> or enable planner on a non-empty repo)"
                .to_string(),
        );
    }

    cfg.execution.event(
        "targets",
        J::from_pairs([(
            "files",
            J::array(plan.target_files.iter().cloned().map(J::from).collect()),
        )]),
    );
    let mut context = if cfg.strategy == Strategy::Adaptive {
        graph.evidence(&repo_root, task, &plan.target_files, cfg.repo_map_chars / 3)
    } else {
        String::new()
    };
    if cfg.policies.evidence == "map" {
        baseline_diagnostic.clear();
    }
    let tests = if matches!(cfg.policies.evidence, "map" | "diagnostic") {
        String::new()
    } else {
        graph.visible_tests(&repo_root, &plan.target_files, cfg.visible_test_chars)
    };
    if cfg.policies.evidence == "repository" || cfg.policies.planning == "grounded" {
        context.push_str(&crate::evidence::select(
            cfg,
            &repo_root,
            &graph,
            task,
            &plan.target_files,
        )?);
    }
    router.deep.baseline = baseline_diagnostic.into();
    router.fast.baseline = router.deep.baseline.clone();
    router.deep.visible_tests = tests.into();
    router.fast.visible_tests = router.deep.visible_tests.clone();
    let router = Arc::new(router);
    context.push_str(&graph.render_map_for_task_filtered(
        task,
        &plan.target_files,
        cfg.repo_map_chars.saturating_sub(context.len()),
        !matches!(cfg.policies.evidence, "map" | "diagnostic"),
    ));
    let focused_map = Arc::new(context);

    let lsp_context = if cfg.enable_lsp {
        gather_lsp_context(
            &repo_root,
            &graph,
            &plan.target_files,
            cfg.lsp_bin.as_deref(),
            task,
        )
    } else {
        None
    };
    let lsp_context = Arc::new(lsp_context);

    // Stage 2: Optional Red-Team TDD pre-patch
    let tdd_ops = if cfg.enable_tdd || cfg.caller_check {
        let tdd_id = AgentId::role(&run_id, "red-team");
        println!("[swarm {run_id}] Stage 2: Red-Team ({tdd_id}) generating tests...");
        let snapshots = read_snapshots(&repo_root, &plan.target_files)?;
        let validate = |ops: &[crate::patch::PatchOp]| {
            verification::validate_red(cfg, &repo_root, &base_snap.commit_hash, &oracle_cmd, ops)
        };
        let ops = if cfg.caller_check {
            let probe = verification::caller_probe(&plan.target_files)?;
            let generate = |feedback: Option<&str>| {
                let mut caller = router.deep.clone();
                caller.attempt = if feedback.is_some() { 2 } else { 1 };
                caller.write_caller_check(task, &snapshots, &probe, cfg.max_tokens_patch, feedback)
            };
            let fixed_input = matches!(
                verification::AssertionFrame::infer(&snapshots),
                Some(verification::AssertionFrame::OptionalBool { .. })
            );
            verification::prepare_caller(cfg, fixed_input, generate, validate)?
        } else {
            let tests = router
                .deep
                .write_red_team_tests(task, &plan, &snapshots, cfg.max_tokens_patch)
                .map_err(|e| format!("TDD generation failed: {e}"))?;
            validate(&tests)?.require()?;
            Some(tests)
        };
        let status = if ops.is_some() { "ok" } else { "inconclusive" };
        let detail = format!("ops={}", ops.as_ref().map_or(0, Vec::len));
        bb.log_event(&run_id, None, "red_team_tdd", status, &detail);
        bb.log_audit(
            &run_id,
            &tdd_id.canonical(),
            "red_team_tests",
            Some(&plan.target_files.join(",")),
            status,
            &detail,
        );
        ops.map(Arc::new)
    } else {
        None
    };

    // Stage 3: Escalation ladder — default to conservative N=1 on localized single-file tasks,
    // escalating to remaining workers only if Wave 1 fails to pass.
    let adaptive = cfg.strategy == Strategy::Adaptive;
    let ladder =
        cfg.strategy == Strategy::Legacy && !cfg.workers_explicit && explicit_files.len() == 1;
    let limit = if cfg.strategy == Strategy::Single {
        1
    } else {
        cfg.workers
    };
    let passing_counter = Arc::new(AtomicUsize::new(0));
    let mut candidates = Vec::new();
    while candidates.len() < limit {
        let first = candidates.len();
        let pressure = cfg.execution.under_pressure();
        let end = if adaptive || pressure || (ladder && first == 0) {
            first + 1
        } else {
            limit
        };
        if pressure {
            cfg.execution.event(
                "memory_serialize",
                J::from_pairs([("worker", first.into())]),
            );
        }
        cfg.execution.timeout(cfg.oracle_timeout_s)?;
        let feedback = if cfg.policies.clean_retry {
            candidates
                .last()
                .map(|c: &CandidateReport| search::clean_diagnostic(&c.oracle_summary))
        } else {
            search::branch_feedback(&candidates)
        };
        if adaptive {
            if let Some(ref note) = feedback {
                scratchpad.post(None, &run_id, "hypothesis", note);
            }
        }
        println!(
            "[swarm {run_id}] Stage 3: workers {first}..{end} strategy={:?}",
            cfg.strategy
        );
        let branch_context = if adaptive
            && feedback
                .as_ref()
                .is_some_and(|x| matches!(search::failure(x), "context" | "compile"))
        {
            let query = format!("{task} {}", feedback.as_deref().unwrap_or_default());
            let mut revised = graph.evidence(
                &repo_root,
                &query,
                &plan.target_files,
                cfg.repo_map_chars / 2,
            );
            revised.push_str(&graph.render_map_for_task_filtered(
                &query,
                &plan.target_files,
                cfg.repo_map_chars.saturating_sub(revised.len()),
                !matches!(cfg.policies.evidence, "map" | "diagnostic"),
            ));
            Arc::new(revised)
        } else {
            focused_map.clone()
        };
        let wave = run_worker_wave(
            first..end,
            cfg,
            &repo_root,
            &base_snap,
            &router,
            &judge,
            &bb,
            &leases,
            &scratchpad,
            &repo_lessons,
            &plan,
            &branch_context,
            &lsp_context,
            task,
            &oracle_cmd,
            &run_id,
            milestone_tag,
            first == 0 && use_fast_implementer,
            &tdd_ops,
            &passing_counter,
            feedback,
        )?;
        for c in &wave {
            cfg.execution.event(
                "candidate",
                J::from_pairs([
                    ("stage", run_id.as_str().into()),
                    ("worker", c.id.into()),
                    ("base_tree", base_snap.tree_hash.as_str().into()),
                    ("diff_id", fingerprint(&c.diff).into()),
                    (
                        "diagnostic_id",
                        fingerprint(&search::normalize(&c.oracle_summary)).into(),
                    ),
                    ("attempts", c.attempts.into()),
                    ("passed", c.passed_oracle.into()),
                    (
                        "files",
                        J::array(c.changed_paths.iter().cloned().map(J::from).collect()),
                    ),
                    (
                        "diagnostic",
                        c.oracle_summary
                            .chars()
                            .take(600)
                            .collect::<String>()
                            .into(),
                    ),
                    (
                        "pruned",
                        c.pruned_reason.clone().map(J::from).unwrap_or(J::Null),
                    ),
                ]),
            );
        }
        candidates.extend(wave);
        let passed = passing_counter.load(Ordering::Relaxed);
        if (passed > 0 && (adaptive || ladder || (cfg.quorum > 0 && passed >= cfg.quorum)))
            || (adaptive
                && candidates.last().is_some_and(|c| {
                    matches!(
                        search::failure(&c.oracle_summary),
                        "infrastructure" | "capacity"
                    )
                }))
        {
            break;
        }
    }
    candidates.sort_by_key(|c| c.id);

    // Stage 4: Decision Engine Best-of-N Judging (with strict F12 validation)
    let judge_id = AgentId::role(&run_id, "judge");
    cfg.execution.timeout(cfg.http_timeout_s)?;
    let verify = |cand: &CandidateReport| {
        finalize::verify_with_test_policy(
            ProposedPatch {
                base_tree_hash: base_snap.tree_hash.clone(),
                diff: cand.diff.clone(),
                changed_paths: cand.changed_paths.clone(),
                oracle_kind: cand.oracle_kind.clone(),
                oracle_passed: cand.passed_oracle,
                tests_before: baseline_tests,
                tests_after: cand.test_count,
            },
            &plan.target_files,
            cfg.allow_test_edits,
        )
    };
    // Never send an out-of-scope or otherwise disallowed patch for ranking.
    // If all fail, keep the local candidate for the normal pin rejection report.
    let mut verdict = if cfg.jev_mode() == "gate" {
        let eligible: Vec<_> = candidates
            .iter()
            .filter(|c| c.passed_oracle && verify(c).is_ok())
            .cloned()
            .collect();
        if eligible.is_empty() {
            decision::DeterministicJudge.pick_winner(task, &[], &candidates)?
        } else {
            judge.pick_winner(task, &[], &eligible)?
        }
    } else {
        judge.pick_winner(task, &[], &candidates)?
    };
    verdict.winner_id = decision::validate_or_fallback_winner(verdict.winner_id, &candidates);

    bb.log_event(
        &run_id,
        verdict.winner_id,
        "judge",
        if verdict.winner_id.is_some() {
            "selected"
        } else {
            "none"
        },
        &format!(
            "engine={} conf={:.2} safe={:?} decision={:?}",
            verdict.engine, verdict.confidence, verdict.safe_to_merge_prob, verdict.merge_decision
        ),
    );
    bb.log_audit(
        &run_id,
        &judge_id.canonical(),
        "pick_winner",
        verdict.winner_id.map(|w| format!("worker-{w}")).as_deref(),
        if verdict.winner_id.is_some() {
            "selected"
        } else {
            "none"
        },
        &format!(
            "engine={} conf={:.2} decision={:?}",
            verdict.engine, verdict.confidence, verdict.merge_decision
        ),
    );

    let winning_cand = verdict
        .winner_id
        .and_then(|wid| candidates.iter().find(|c| c.id == wid))
        .cloned();
    let mut winning_diff = winning_cand.as_ref().map(|c| c.diff.clone());

    // Stage 4.5: Mechanical Pins Verification (`ProposedPatch` -> `VerifiedPatch`)
    let (mut verified_patch, pin_violations) = if let Some(ref cand) = winning_cand {
        match verify(cand) {
            Ok(vp) => (Some(vp), Vec::new()),
            Err(vs) => {
                let msgs: Vec<String> = vs
                    .iter()
                    .map(|v| format!("[{}] {}", v.pin, v.detail))
                    .collect();
                bb.log_audit(
                    &run_id,
                    &coord_id.canonical(),
                    "mechanical_pins",
                    Some(&format!("worker-{}", cand.id)),
                    "rejected",
                    &msgs.join("; "),
                );
                (None, msgs)
            }
        }
    } else {
        (None, Vec::new())
    };

    // Stage 5: Fail-Closed Adversarial Auditor Gate (F1)
    let mut audit = if !cfg.enable_auditor {
        AuditOutcome::Disabled
    } else if let (Some(ref cand), Some(_)) = (&winning_cand, &verified_patch) {
        let auditor_id = AgentId::role(&run_id, "auditor");
        println!(
            "[swarm {run_id}] Stage 5: Adversarial Auditor ({auditor_id}) reviewing worker {} diff...",
            cand.id
        );
        let mut reviewer = router.deep.clone();
        reviewer.worker = Some(cand.id);
        match reviewer.audit_diff(
            task,
            &[],
            &cand.diff,
            &cand.oracle_summary,
            cfg.max_tokens_audit,
        ) {
            Ok(av) => {
                let outcome = if av.approved {
                    AuditOutcome::Approved(av.clone())
                } else {
                    AuditOutcome::Vetoed(av.clone())
                };
                bb.log_event(
                    &run_id,
                    Some(cand.id),
                    "auditor",
                    outcome.label(),
                    &format!("risk={} findings={:?}", av.risk_level, av.findings),
                );
                bb.log_audit(
                    &run_id,
                    &auditor_id.canonical(),
                    "audit_diff",
                    Some(&format!("worker-{}", cand.id)),
                    outcome.label(),
                    &format!("risk={} findings={:?}", av.risk_level, av.findings),
                );
                outcome
            }
            Err(e) => {
                println!(
                    "[swarm {run_id}] Auditor unavailable ({e}), policy={}",
                    cfg.audit_policy()
                );
                bb.log_event(&run_id, Some(cand.id), "auditor", "unavailable", &e);
                bb.log_audit(
                    &run_id,
                    &auditor_id.canonical(),
                    "audit_diff",
                    Some(&format!("worker-{}", cand.id)),
                    "unavailable",
                    &e,
                );
                AuditOutcome::Unavailable(e)
            }
        }
    } else {
        AuditOutcome::Disabled
    };

    let observing = cfg.audit_policy() == "observe";
    if !matches!(audit, AuditOutcome::Disabled) {
        let mut event = J::from_pairs([("status", audit.label().into())]);
        if let AuditOutcome::Approved(v) | AuditOutcome::Vetoed(v) = &audit {
            event.insert("risk", v.risk_level.as_str().into());
            event.insert(
                "findings",
                J::array(v.findings.iter().cloned().map(J::from).collect()),
            );
        }
        cfg.execution.event("winner_audit", event);
        if observing {
            eprintln!(
                "Observation only: {}. Audit enforcement is disabled.",
                audit.label()
            );
            audit = AuditOutcome::Disabled;
        }
    }

    // Stage 5.5: Post-Audit / Post-Jev-Reject 1-Turn Deep Repair Loop (v0.5.0)
    // When a candidate passes the real oracle & all 4 mechanical pins but is vetoed by the
    // Adversarial Auditor or rejected by Jev 1.16, feed the exact findings into 1 targeted
    // Deep-tier repair turn and re-verify through the full fail-closed trust boundary.
    let mut post_audit_repair_turns: usize = 0;
    if let (Some(ref cand), Some(_)) = (&winning_cand, &verified_patch) {
        if let Some(feedback) = format_post_audit_feedback(
            &audit,
            verdict.merge_decision,
            verdict.safe_to_merge_prob.unwrap_or_default(),
        )
        .filter(|_| !matches!(cfg.audit_policy(), "gate" | "observe"))
        {
            post_audit_repair_turns = 1;
            cfg.execution.event(
                "repair_started",
                J::from_pairs([
                    ("worker", cand.id.into()),
                    ("prior_diff_id", fingerprint(&cand.diff).into()),
                    ("base_tree", base_snap.tree_hash.as_str().into()),
                ]),
            );
            let repair_id = AgentId::role(&run_id, "audit-repair");
            println!(
                "[swarm {run_id}] Stage 5.5: Post-gate Deep repair ({repair_id}) addressing veto/reject findings..."
            );
            bb.log_event(
                &run_id,
                Some(cand.id),
                "audit_repair",
                "started",
                &feedback.chars().take(240).collect::<String>(),
            );

            match run_post_audit_repair(
                cfg,
                &repo_root,
                &base_snap,
                &router,
                &bb,
                &leases,
                &repo_lessons,
                &plan,
                &focused_map,
                &lsp_context,
                task,
                &oracle_cmd,
                &run_id,
                cand,
                &feedback,
                &tdd_ops,
            ) {
                Ok(repaired_cand) => match verify(&repaired_cand) {
                    Ok(repaired_vp) => {
                        let repaired_audit = if cfg.enable_auditor {
                            let auditor_id = AgentId::role(&run_id, "auditor");
                            println!(
                                    "[swarm {run_id}] Stage 5.5: Re-auditing repaired diff ({auditor_id})..."
                                );
                            let mut reviewer = router.deep.clone();
                            reviewer.attempt = 2;
                            reviewer.worker = Some(repaired_cand.id);
                            match reviewer.audit_diff(
                                task,
                                &[],
                                &repaired_cand.diff,
                                &repaired_cand.oracle_summary,
                                cfg.max_tokens_audit,
                            ) {
                                Ok(av) => {
                                    let outcome = if av.approved {
                                        AuditOutcome::Approved(av.clone())
                                    } else {
                                        AuditOutcome::Vetoed(av.clone())
                                    };
                                    bb.log_event(
                                        &run_id,
                                        Some(cand.id),
                                        "auditor_repaired",
                                        outcome.label(),
                                        &format!(
                                            "risk={} findings={:?}",
                                            av.risk_level, av.findings
                                        ),
                                    );
                                    bb.log_audit(
                                        &run_id,
                                        &auditor_id.canonical(),
                                        "audit_diff_repaired",
                                        Some(&format!("worker-{}", cand.id)),
                                        outcome.label(),
                                        &format!(
                                            "risk={} findings={:?}",
                                            av.risk_level, av.findings
                                        ),
                                    );
                                    outcome
                                }
                                Err(e) => {
                                    println!("[swarm {run_id}] Re-audit unavailable ({e}) — failing closed.");
                                    bb.log_audit(
                                        &run_id,
                                        &auditor_id.canonical(),
                                        "audit_diff_repaired",
                                        Some(&format!("worker-{}", cand.id)),
                                        "unavailable",
                                        &e,
                                    );
                                    AuditOutcome::Unavailable(e)
                                }
                            }
                        } else {
                            AuditOutcome::Disabled
                        };

                        verdict =
                            judge.pick_winner(task, &[], std::slice::from_ref(&repaired_cand))?;
                        bb.log_audit(
                            &run_id,
                            &judge_id.canonical(),
                            "rejudge_repaired",
                            Some(&format!("worker-{}", cand.id)),
                            &format!("{:?}", verdict.merge_decision),
                            &format!(
                                "conf={:.2} safe={:?}",
                                verdict.confidence, verdict.safe_to_merge_prob
                            ),
                        );

                        cfg.execution.event(
                            "post_audit_repair",
                            J::from_pairs([
                                ("worker", repaired_cand.id.into()),
                                ("diff_id", fingerprint(&repaired_cand.diff).into()),
                                ("audit", repaired_audit.label().into()),
                                ("passed", repaired_cand.passed_oracle.into()),
                            ]),
                        );
                        winning_diff = Some(repaired_cand.diff.clone());
                        verified_patch = Some(repaired_vp);
                        audit = repaired_audit;
                        bb.log_audit(
                            &run_id,
                            &repair_id.canonical(),
                            "audit_repair",
                            Some(&repaired_cand.changed_paths.join(",")),
                            audit.label(),
                            &format!(
                                "re-verified oracle+pins; merge={:?}",
                                verdict.merge_decision
                            ),
                        );
                    }
                    Err(vs) => {
                        let msgs: Vec<String> = vs
                            .iter()
                            .map(|v| format!("[{}] {}", v.pin, v.detail))
                            .collect();
                        cfg.execution.event(
                            "repair_rejected",
                            J::from_pairs([
                                ("worker", cand.id.into()),
                                ("reason", "pin_rejected".into()),
                            ]),
                        );
                        println!(
                                "[swarm {run_id}] Stage 5.5: Repaired patch violated mechanical pins ({:?}) — keeping fail-closed state.",
                                msgs
                            );
                        bb.log_audit(
                            &run_id,
                            &repair_id.canonical(),
                            "audit_repair",
                            None,
                            "pin_rejected",
                            &msgs.join("; "),
                        );
                    }
                },
                Err(e) => {
                    println!(
                        "[swarm {run_id}] Stage 5.5: Post-gate repair unsuccessful ({e}) — keeping fail-closed state."
                    );
                    cfg.execution.event(
                        "repair_rejected",
                        J::from_pairs([
                            ("worker", cand.id.into()),
                            ("reason", e.chars().take(400).collect::<String>().into()),
                        ]),
                    );
                    bb.log_event(&run_id, Some(cand.id), "audit_repair", "failed", &e);
                    bb.log_audit(
                        &run_id,
                        &repair_id.canonical(),
                        "audit_repair",
                        None,
                        "failed",
                        &e,
                    );
                }
            }
        }
    }

    // Stage 6: Atomic pinned patch export, fail-closed `--apply`, & Macro Lesson Reflection
    let mut patch_file: Option<PathBuf> = None;
    let mut applied = false;
    let jev_blocks_apply = verdict.merge_decision == MergeDecision::Reject
        || (verdict.merge_decision == MergeDecision::Undecided
            && (!cfg.enable_auditor || observing));
    if let Some(vp) = &verified_patch {
        if audit.allows_apply() && !jev_blocks_apply {
            let replay = verification::replay(
                cfg,
                &repo_root,
                &base_snap.commit_hash,
                &vp.diff,
                &oracle_cmd,
            )?;
            if baseline_tests
                .zip(replay.test_count)
                .is_some_and(|(b, a)| a < b)
            {
                return Err("clean replay lost tests".into());
            }
        }
    }
    let (decision, _) = finalize::decide(
        cfg,
        &repo_root,
        &base_snap.commit_hash,
        &oracle_cmd,
        verified_patch,
        finalize::Review {
            audit: audit.clone(),
            blocked: jev_blocks_apply,
            probe: cfg.spec_probe.then(|| crate::probe::SpecProbe {
                task,
                client: &router.deep,
                peer: candidates
                    .iter()
                    .filter(|c| {
                        c.passed_oracle
                            && Some(c.id) != verdict.winner_id
                            && Some(&c.diff) != winning_diff.as_ref()
                    })
                    .find_map(|c| verify(c).ok()),
            }),
        },
    )?;
    let solved = matches!(decision, FinalVerdict::Approved(_));
    if let Some(ref diff) = winning_diff {
        let out_dir = resolve_under(&repo_root, &cfg.patch_out_dir);
        let ppath = out_dir.join(format!("{run_id}{}", decision.suffix()));
        let _patch_lease =
            leases.acquire(ppath.display().to_string(), &coord_id, LeaseMode::Write)?;
        let pinned_patch = finalize::format_pinned_patch(&base_snap.tree_hash, diff);
        custody::atomic_write(&ppath, pinned_patch.as_bytes())?;
        patch_file = Some(ppath.clone());
        applied = apply_approved(cfg, &decision, &repo_root, &ppath, &bb, &run_id)?;

        // Macro Reflection: ONLY capture lessons from verified + audit-approved solves (F1/F16)
        let notes_summary = scratchpad.render_all(1200);
        if applied
            && !observing
            && audit.allows_lesson_capture()
            && !notes_summary.is_empty()
            && milestone_tag.is_none()
        {
            let reflector_id = AgentId::role(&run_id, "reflector");
            let lesson = if router.fast_available && cfg.strategy != Strategy::Single {
                router
                    .fast
                    .distill_lesson(task, diff, &notes_summary)
                    .ok()
                    .flatten()
            } else {
                None
            }
            .unwrap_or_else(|| {
                format!(
                    "Verified change to {} for task {}",
                    plan.target_files.join(", "),
                    task.chars().take(220).collect::<String>()
                )
            });
            if repo_mem
                .record_verified(
                    &reflector_id.canonical(),
                    &plan.target_files,
                    &lesson,
                    &base_snap.tree_hash,
                    &oracle_cmd,
                )
                .is_ok()
            {
                bb.log_audit(
                    &run_id,
                    &reflector_id.canonical(),
                    "distill_lesson",
                    Some(".mlx-swarm/lessons.jsonl"),
                    "saved",
                    &lesson,
                );
            }
        }
    }

    let total_repair_turns: usize =
        candidates.iter().map(|c| c.attempts).sum::<usize>() + post_audit_repair_turns;
    let passed_workers = candidates.iter().filter(|c| c.passed_oracle).count();
    let mut jev_cost_usd = judge.total_cost_usd();
    if solved && milestone_tag.is_none() {
        if let Some(diff) = winning_diff.as_deref() {
            jev_cost_usd += observe_final(cfg, task, &[], diff);
        }
    }

    let elapsed_s = t0.elapsed().as_secs_f64();
    bb.record_run(&RunSummaryRecord {
        run_id: run_id.clone(),
        task: task.to_string(),
        deep_model: if use_fast_implementer {
            cfg.fast_model.clone()
        } else {
            cfg.deep_model.clone()
        },
        fast_model: cfg.fast_model.clone(),
        judge_engine: verdict.engine.clone(),
        winner_id: if solved { verdict.winner_id } else { None },
        confidence: verdict.confidence,
        auditor_approved: match &audit {
            AuditOutcome::Approved(_) => Some(true),
            AuditOutcome::Vetoed(_) | AuditOutcome::Unavailable(_) => Some(false),
            AuditOutcome::Disabled => None,
        },
        auditor_status: audit.label().to_string(),
        solved,
        passed_workers,
        total_workers: candidates.len(),
        total_repair_turns,
        elapsed_s,
        jev_cost_usd,
        applied,
        patch_file: patch_file.as_ref().map(|p| p.display().to_string()),
    })?;

    Ok(SwarmOutcome {
        run_id,
        plan,
        candidates,
        winner_id: verdict.winner_id,
        winning_diff,
        judge_engine: verdict.engine,
        confidence: verdict.confidence,
        merge_decision: verdict.merge_decision,
        verdict: decision,
        audit,
        pin_violations,
        solved,
        base_tree_hash: base_snap.tree_hash,
        patch_file,
        applied,
        elapsed_s,
        jev_cost_usd,
    })
}

#[allow(clippy::too_many_arguments)]
fn run_worker_wave(
    worker_ids: std::ops::Range<usize>,
    cfg: &SwarmConfig,
    repo_root: &Path,
    base_snap: &TreeSnapshot,
    router: &Arc<SwarmRouter>,
    judge: &Arc<Box<dyn DecisionEngine>>,
    bb: &Arc<Blackboard>,
    leases: &Arc<LeaseManager>,
    scratchpad: &Arc<SharedScratchpad>,
    repo_lessons: &Arc<String>,
    plan: &TaskPlan,
    focused_map: &Arc<String>,
    lsp_context: &Arc<Option<String>>,
    task: &str,
    oracle_cmd: &str,
    run_id: &str,
    milestone_tag: Option<&str>,
    use_fast_implementer: bool,
    tdd_ops: &Option<Arc<Vec<crate::patch::PatchOp>>>,
    passing_counter: &Arc<AtomicUsize>,
    feedback: Option<String>,
) -> Result<Vec<CandidateReport>, String> {
    let plan_arc = Arc::new(plan.clone());
    let task_arc = Arc::new(task.to_string());
    let oracle_arc = Arc::new(oracle_cmd.to_string());
    let run_id_arc = Arc::new(run_id.to_string());
    let base_commit_arc = Arc::new(base_snap.commit_hash.clone());
    let base_tree = &base_snap.tree_hash;
    let quorum = cfg.quorum;
    let milestone_owned = milestone_tag.map(|s| s.to_string());

    let mut handles = Vec::new();
    for worker_id in worker_ids {
        let repo = repo_root.to_path_buf();
        let base_commit = Arc::clone(&base_commit_arc);
        let base_tree = base_tree.clone();
        let router = Arc::clone(router);
        let judge = Arc::clone(judge);
        let bb = Arc::clone(bb);
        let leases = Arc::clone(leases);
        let scratchpad = Arc::clone(scratchpad);
        let repo_lessons = Arc::clone(repo_lessons);
        let plan = Arc::clone(&plan_arc);
        let focused_map = Arc::clone(focused_map);
        let lsp_ctx = Arc::clone(lsp_context);
        let task_s = Arc::clone(&task_arc);
        let oracle_s = Arc::clone(&oracle_arc);
        let run_s = Arc::clone(&run_id_arc);
        let passing_counter = Arc::clone(passing_counter);
        let tdd_ops = tdd_ops.clone();
        let m_tag = milestone_owned.clone();
        let temp = cfg.temperature_for_worker(worker_id);
        let clean_retry = cfg.policies.clean_retry;
        let max_repairs = cfg.attempt_limit();
        let fast_attempts = cfg.fast_attempts;
        let max_tokens_patch = cfg.max_tokens_patch;
        let worker_cfg = cfg.clone();
        let edit_mode = cfg.edit_mode;
        let worker_thinking = cfg.worker_thinking;
        let adaptive = cfg.strategy == Strategy::Adaptive;
        let feedback = feedback.clone();
        let initial = WORKER_STRATEGIES[worker_id % WORKER_STRATEGIES.len()];

        let worker = move || -> CandidateReport {
            let agent_id = AgentId::worker(run_s.as_str(), worker_id, m_tag.as_deref());
            let agent_str = agent_id.canonical();

            let sandbox =
                match WorktreeSandbox::create_at_ref(&repo, &format!("w{worker_id}"), &base_commit)
                {
                    Ok(sb) => sb,
                    Err(e) => {
                        bb.log_audit(&run_s, &agent_str, "worktree_create", None, "error", &e);
                        return CandidateReport {
                            id: worker_id,
                            temperature: temp,
                            attempts: 0,
                            passed_oracle: false,
                            oracle_kind: OracleKind::Unchecked,
                            test_count: None,
                            warning_count: 0,
                            error_count: 1,
                            changed_paths: Vec::new(),
                            diff: String::new(),
                            oracle_summary: format!("worktree create failed: {e}"),
                            pruned_reason: Some("worktree_error".to_string()),
                        };
                    }
                };

            let _wt_lease = leases.acquire(
                format!("worktree:{}", sandbox.dir().display()),
                &agent_id,
                LeaseMode::Write,
            );

            let mut last_error: Option<String> = if adaptive { feedback } else { None };
            let mut progress = search::Progress::default();
            let bounded = worker_cfg.policies.recovery || clean_retry;
            let mut recovery = search::Recovery::default();
            // The sandbox is reset to the same base on every turn. Compare
            // the canonical Git diff byte-for-byte, including whitespace.
            let mut failed_diffs = std::collections::HashSet::new();
            let mut force_deep = false;

            let stop = |attempt: usize, reason: &str| {
                bb.log_event(&run_s, Some(worker_id), "recovery", "stop", reason);
                worker_cfg.execution.event(
                    "recovery_stop",
                    J::from_pairs([
                        ("agent", agent_str.as_str().into()),
                        ("attempt", attempt.into()),
                        ("reason", reason.into()),
                    ]),
                );
            };
            let mut reused_compiler_draft = false;
            let mut last_diff: Option<String> = None;
            let mut prev_raw_error: Option<String> = None;
            let mut report = CandidateReport {
                id: worker_id,
                temperature: temp,
                attempts: 0,
                passed_oracle: false,
                oracle_kind: OracleKind::Unchecked,
                test_count: None,
                warning_count: 0,
                error_count: 0,
                changed_paths: Vec::new(),
                diff: String::new(),
                oracle_summary: String::new(),
                pruned_reason: None,
            };

            for attempt in 1..=max_repairs {
                if quorum > 0 && passing_counter.load(Ordering::Relaxed) >= quorum {
                    let msg = format!("quorum ({quorum}) already reached by peers");
                    report.pruned_reason = Some(msg.clone());
                    bb.log_audit(&run_s, &agent_str, "quorum_stop", None, "pruned", &msg);
                    break;
                }

                // Only worker 0 (low temperature) uses the 2B fast tier; higher-temperature
                // exploratory workers (worker_id > 0) run directly on Deep to prevent 2B loops.
                let (impl_client, fast) = router.implementer(
                    use_fast_implementer && worker_id == 0 && !force_deep,
                    fast_attempts,
                    max_repairs,
                    attempt,
                );
                let tier = if fast { "FAST" } else { "DEEP" };
                println!("  [{agent_str}] attempt {attempt}/{max_repairs} tier={tier}");
                report.attempts = attempt;
                if let Err(e) = worker_cfg.execution.timeout(worker_cfg.http_timeout_s) {
                    report.oracle_summary = e;
                    break;
                }
                if let Err(e) = sandbox.reset_hard() {
                    report.oracle_summary = e;
                    break;
                }

                let snapshots = match read_snapshots(sandbox.dir(), &plan.target_files) {
                    Ok(x) => x,
                    Err(e) => {
                        report.oracle_summary = e;
                        break;
                    }
                };
                let peer_notes = scratchpad.render_for_worker(worker_id, 900);

                let mut resolved = edit_mode.for_targets(&snapshots, max_tokens_patch);
                let reason = last_error
                    .as_deref()
                    .map(search::failure)
                    .unwrap_or("initial");
                if bounded && attempt > 1 && reason == "format" && !recovery.allow_format() {
                    stop(attempt - 1, "format retry exhausted");
                    report.attempts = attempt - 1;
                    report.pruned_reason = Some("format retry exhausted".into());
                    break;
                }
                let strategy = if (adaptive || bounded) && last_error.is_some() {
                    if edit_mode == EditMode::Auto {
                        resolved = search::retry_mode(resolved, snapshots.len(), reason);
                    }
                    search::hypothesis(reason, worker_id + attempt - 1)
                } else {
                    initial
                };
                // A short stub can expand into a long implementation. Run-wide
                // admission still caps the reservation by the remaining budget.
                worker_cfg.execution.event(
                    "attempt",
                    J::from_pairs([
                        ("agent", agent_str.as_str().into()),
                        ("attempt", attempt.into()),
                        ("tier", tier.into()),
                        ("reason", reason.into()),
                        ("strategy", strategy.into()),
                        ("edit", format!("{resolved:?}").into()),
                        ("max_tokens", max_tokens_patch.into()),
                    ]),
                );
                let revised;
                let map = if bounded && matches!(reason, "context" | "compile") {
                    let query = format!("{task_s} {}", last_error.as_deref().unwrap_or(""));
                    revised = RepoGraph::index(sandbox.dir())
                        .map(|g| {
                            g.evidence(
                                sandbox.dir(),
                                &query,
                                &plan.target_files,
                                worker_cfg.repo_map_chars,
                            )
                        })
                        .unwrap_or_default();
                    if revised.is_empty() {
                        focused_map.as_str()
                    } else {
                        &revised
                    }
                } else {
                    focused_map.as_str()
                };
                let request = EditRequest {
                    task: &task_s,
                    plan: &plan,
                    snapshots: &snapshots,
                    map,
                    lessons: Some(&repo_lessons),
                    lsp: lsp_ctx.as_deref(),
                    notes: (!clean_retry).then_some(peer_notes.as_str()),
                    diff: last_diff.as_deref(),
                    error: last_error.as_deref(),
                    strategy,
                    temperature: temp,
                    tokens: max_tokens_patch,
                    thinking: worker_thinking,
                };
                let generate = |mut client: crate::mlx::MlxClient| {
                    client.worker = Some(worker_id);
                    client.attempt = attempt;
                    request.generate(&client, resolved)
                };
                let mut gen_res = generate(impl_client.clone());
                let mut fast = fast;
                if fast
                    && gen_res
                        .as_ref()
                        .is_err_and(|e| search::failure(e) == "capacity")
                {
                    worker_cfg.execution.event(
                        "escalate",
                        J::from_pairs([
                            ("agent", agent_str.as_str().into()),
                            ("attempt", attempt.into()),
                            ("reason", "capacity".into()),
                        ]),
                    );
                    fast = false;
                    force_deep = true;
                    gen_res = generate(router.deep.clone());
                }
                // After one Fast generation, bounded recovery moves to Deep.
                force_deep |= bounded && fast;
                let tier = if fast { "FAST" } else { "DEEP" };

                // Only pair a failed diff with diagnostics from that same attempt.
                last_diff = None;
                match gen_res {
                    Ok((ops, comp)) => {
                        bb.log_event(
                            &run_s,
                            Some(worker_id),
                            "implementer",
                            "generated",
                            &format!(
                                "attempt={attempt} ops={} tok={}/{} cached={} ms={}",
                                ops.len(),
                                comp.prompt_tokens,
                                comp.completion_tokens,
                                comp.cached_tokens,
                                comp.elapsed_ms
                            ),
                        );
                        match sandbox.apply_ops(&ops) {
                            Ok(touched) => {
                                bb.log_audit(
                                    &run_s,
                                    &agent_str,
                                    "patch_apply",
                                    Some(&touched.join(",")),
                                    "ok",
                                    &format!("attempt={attempt} ops={}", ops.len()),
                                );
                                let diff = match sandbox.diff_paths(&touched) {
                                    Ok(diff) => diff,
                                    Err(e) => {
                                        report.oracle_summary = e;
                                        break;
                                    }
                                };
                                let diff_id = fingerprint(&diff);
                                if !failed_diffs.insert(diff.clone()) {
                                    worker_cfg.execution.event(
                                        "attempt_result",
                                        J::from_pairs([
                                            ("agent", agent_str.as_str().into()),
                                            ("attempt", attempt.into()),
                                            ("tier", tier.into()),
                                            ("base_tree", base_tree.as_str().into()),
                                            ("diff_id", diff_id.into()),
                                            ("failure", "repeated_failed_diff".into()),
                                            ("passed", false.into()),
                                        ]),
                                    );
                                    stop(attempt, "repeated_failed_diff");
                                    report.diff = diff;
                                    report.changed_paths = touched;
                                    report.pruned_reason = Some("repeated_failed_diff".into());
                                    break;
                                }
                                match verification::candidate(
                                    &worker_cfg,
                                    &sandbox,
                                    &repo,
                                    &base_commit,
                                    &oracle_s,
                                    &diff,
                                    tdd_ops.as_deref(),
                                ) {
                                    Ok(ores) => {
                                        report.passed_oracle = ores.passed;
                                        report.oracle_kind = ores.oracle_kind.clone();
                                        report.test_count = ores.test_count;
                                        report.warning_count = ores.warning_count;
                                        report.error_count = ores.error_count;
                                        report.changed_paths = touched.clone();
                                        report.diff = diff.clone();
                                        report.oracle_summary = ores.summary.clone();

                                        bb.log_event(
                                            &run_s,
                                            Some(worker_id),
                                            "oracle",
                                            if ores.passed { "pass" } else { "fail" },
                                            &ores.summary,
                                        );
                                        bb.log_audit(
                                            &run_s,
                                            &agent_str,
                                            "oracle_verify",
                                            Some(&touched.join(",")),
                                            if ores.passed { "pass" } else { "fail" },
                                            &ores.summary,
                                        );

                                        let diagnostic = if ores.passed {
                                            String::new()
                                        } else if clean_retry {
                                            let mut message =
                                                search::clean_diagnostic(&ores.raw_output);
                                            if attempt < max_repairs && ores.command == *oracle_s {
                                                if let Some(trace) = crate::probe::trace_failure(
                                                    &worker_cfg,
                                                    &repo,
                                                    &base_commit,
                                                    &diff,
                                                    &touched,
                                                    &ores,
                                                ) {
                                                    message.push_str(&trace);
                                                }
                                            }
                                            message
                                        } else {
                                            router.compress_diagnostic(&ores.raw_output)
                                        };
                                        let (improved, prune) = if !ores.passed {
                                            recovery.record(
                                                &diff,
                                                &diagnostic,
                                                ores.error_count,
                                                ores.test_count.unwrap_or_default(),
                                                fast,
                                            )
                                        } else {
                                            (None, None)
                                        };
                                        worker_cfg.execution.event(
                                            "attempt_result",
                                            J::from_pairs([
                                                ("tier", tier.into()),
                                                ("base_tree", base_tree.as_str().into()),
                                                ("diff_id", diff_id.clone().into()),
                                                (
                                                    "diagnostic_id",
                                                    fingerprint(&search::normalize(&diagnostic))
                                                        .into(),
                                                ),
                                                (
                                                    "improved",
                                                    if ores.passed && attempt > 1 {
                                                        true.into()
                                                    } else {
                                                        improved.map(J::from).unwrap_or(J::Null)
                                                    },
                                                ),
                                                (
                                                    "failure",
                                                    if ores.passed {
                                                        J::Null
                                                    } else {
                                                        search::failure(&diagnostic).into()
                                                    },
                                                ),
                                                ("agent", agent_str.as_str().into()),
                                                ("attempt", attempt.into()),
                                                (
                                                    "changed_lines",
                                                    report.diff_lines_changed().into(),
                                                ),
                                                ("passed", ores.passed.into()),
                                                ("errors", ores.error_count.into()),
                                                (
                                                    "diagnostic",
                                                    ores.summary
                                                        .chars()
                                                        .take(500)
                                                        .collect::<String>()
                                                        .into(),
                                                ),
                                            ]),
                                        );
                                        if ores.passed {
                                            passing_counter.fetch_add(1, Ordering::Relaxed);
                                            scratchpad.post(
                                                Some(worker_id),
                                                &agent_str,
                                                "discovery",
                                                format!(
                                                    "Verified passing solution on attempt {attempt} modifying {:?} (warnings={}, cached_tok={})",
                                                    touched, ores.warning_count, comp.cached_tokens
                                                ),
                                            );
                                            println!(
                                                "  [{agent_str} | T={temp:.2}] PASS on attempt {attempt}/{max_repairs} (warnings={}, cached_tok={}, {}ms)",
                                                ores.warning_count, comp.cached_tokens, ores.duration_ms
                                            );
                                            break;
                                        }

                                        let short_err: String =
                                            ores.summary.chars().take(180).collect();
                                        scratchpad.post(
                                            Some(worker_id),
                                            &agent_str,
                                            "dead_end",
                                            format!("Attempt {attempt} failed oracle: {short_err}"),
                                        );
                                        println!(
                                            "  [{agent_str} | T={temp:.2}] FAIL on attempt {attempt}/{max_repairs} (errors={}, cached_tok={})",
                                            ores.error_count, comp.cached_tokens
                                        );

                                        if bounded {
                                            let reason = if matches!(
                                                ores.exit_code,
                                                -1 | 124..=127 | 137 | 143
                                            ) {
                                                Some("oracle infrastructure failure")
                                            } else {
                                                prune
                                            };
                                            if let Some(reason) = reason {
                                                stop(attempt, reason);
                                                report.pruned_reason = Some(reason.into());
                                                break;
                                            }
                                            if let Some((best, why)) = recovery.backtrack() {
                                                if !clean_retry
                                                    || (!reused_compiler_draft
                                                        && search::keep_draft(&best, &why))
                                                {
                                                    reused_compiler_draft = true;
                                                    last_diff = Some(best);
                                                }
                                                last_error = Some(why);
                                            }
                                            continue;
                                        }
                                        if attempt < max_repairs {
                                            if adaptive {
                                                if !progress.record(
                                                    &diff,
                                                    &diagnostic,
                                                    ores.error_count,
                                                ) && !fast
                                                {
                                                    report.pruned_reason =
                                                        Some("repeated diff and diagnostic".into());
                                                    break;
                                                }
                                                if let Some((best, why)) = progress.backtrack() {
                                                    last_diff = Some(best);
                                                    last_error = Some(why);
                                                }
                                                continue;
                                            }
                                            // A changed diagnostic with measurable progress deserves
                                            // the next attempt without waiting for a remote opinion.
                                            if let Some(prev) =
                                                prev_raw_error.as_ref().filter(|_| {
                                                    worker_cfg.jev_mode() != "gate"
                                                        || improved != Some(true)
                                                })
                                            {
                                                if let Ok(conv) =
                                                    judge.check_convergence(prev, &ores.summary)
                                                {
                                                    if !conv.should_continue {
                                                        println!(
                                                            "  [{agent_str}] PRUNED: {}",
                                                            conv.reason
                                                        );
                                                        bb.log_event(
                                                            &run_s,
                                                            Some(worker_id),
                                                            "convergence",
                                                            "pruned",
                                                            &conv.reason,
                                                        );
                                                        bb.log_audit(
                                                            &run_s,
                                                            &agent_str,
                                                            "convergence_prune",
                                                            None,
                                                            "pruned",
                                                            &conv.reason,
                                                        );
                                                        report.pruned_reason = Some(conv.reason);
                                                        break;
                                                    }
                                                }
                                            }
                                            // Repeated Fast errors must never prune the Deep repair.
                                            prev_raw_error = (!fast).then(|| ores.summary.clone());
                                            last_diff = Some(diff);
                                            last_error = Some(diagnostic);
                                        }
                                    }
                                    Err(e) => {
                                        report.oracle_summary = format!("oracle exec error: {e}");
                                        worker_cfg.execution.event(
                                            "candidate_failure",
                                            J::from_pairs([
                                                ("diff_id", diff_id.into()),
                                                ("agent", agent_str.as_str().into()),
                                                ("attempt", attempt.into()),
                                                ("failure", search::failure(&e).into()),
                                            ]),
                                        );
                                        if bounded && !e.contains("no source change") {
                                            stop(attempt, "oracle execution failure");
                                            report.pruned_reason =
                                                Some("oracle execution failure".into());
                                            break;
                                        }
                                        last_error = Some(e);
                                    }
                                }
                            }
                            Err(e) => {
                                worker_cfg.execution.event(
                                    "patch_failure",
                                    J::from_pairs([
                                        ("agent", agent_str.as_str().into()),
                                        ("attempt", attempt.into()),
                                        ("failure", search::failure(&e).into()),
                                    ]),
                                );
                                println!(
                                    "  [{agent_str}] patch apply failed attempt {attempt}: {e}"
                                );
                                bb.log_event(&run_s, Some(worker_id), "patch", "apply_fail", &e);
                                bb.log_audit(&run_s, &agent_str, "patch_apply", None, "fail", &e);
                                scratchpad.post(
                                    Some(worker_id),
                                    &agent_str,
                                    "dead_end",
                                    format!(
                                        "Patch mismatch: {}",
                                        e.chars().take(160).collect::<String>()
                                    ),
                                );
                                report.oracle_summary = e.clone();
                                last_error = Some(if bounded {
                                    format!("patch format mismatch: {e}")
                                } else {
                                    e
                                });
                            }
                        }
                    }
                    Err(e) => {
                        println!("  [{agent_str}] generation failed attempt {attempt}: {e}");
                        worker_cfg.execution.event(
                            "generation_failure",
                            J::from_pairs([
                                ("agent", agent_str.as_str().into()),
                                ("attempt", attempt.into()),
                                ("failure", search::failure(&e).into()),
                                ("error", e.chars().take(400).collect::<String>().into()),
                            ]),
                        );
                        bb.log_event(&run_s, Some(worker_id), "implementer", "gen_fail", &e);
                        bb.log_audit(&run_s, &agent_str, "generate_patch", None, "fail", &e);
                        report.oracle_summary = e.clone();
                        if search::failure(&e) == "capacity"
                            || (search::failure(&e) == "infrastructure" && (!fast || bounded))
                        {
                            stop(attempt, search::failure(&e));
                            report.pruned_reason = Some(search::failure(&e).into());
                            break;
                        }
                        last_error = Some(e);
                    }
                }
            }

            if bounded
                && !report.passed_oracle
                && report.pruned_reason.is_none()
                && report.attempts == max_repairs
            {
                stop(max_repairs, "attempt limit");
                report.pruned_reason = Some("attempt limit".into());
            }
            sandbox.cleanup();
            report
        };
        handles.push(thread::spawn(worker));
    }

    let mut out = Vec::with_capacity(handles.len());
    for h in handles {
        match h.join() {
            Ok(rep) => out.push(rep),
            Err(_) => return Err("worker thread panicked".to_string()),
        }
    }
    Ok(out)
}

/// Builds targeted feedback for the 1-turn post-gate Deep repair loop when a candidate
/// passes the oracle & mechanical pins but is vetoed by the Adversarial Auditor or rejected by Jev.
/// Returns `None` when the candidate already passed both gates or when the auditor was unavailable.
pub fn format_post_audit_feedback(
    audit: &AuditOutcome,
    merge_decision: MergeDecision,
    safe_to_merge_prob: f64,
) -> Option<String> {
    let mut sections: Vec<String> = Vec::new();
    if let AuditOutcome::Vetoed(av) = audit {
        let findings = if av.findings.is_empty() {
            "- Auditor vetoed the diff without itemized findings; re-check all task invariants and edge cases.".to_string()
        } else {
            av.findings
                .iter()
                .map(|f| format!("- {f}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        sections.push(format!(
            "ADVERSARIAL AUDITOR VETO (risk={}):\n{findings}",
            av.risk_level
        ));
    }
    if merge_decision == MergeDecision::Reject {
        sections.push(format!(
            "SAFETY JUDGE REJECTED MERGE (safe_to_merge_prob={safe_to_merge_prob:.2}):\n
- The previous diff passed visible tests but was flagged as unsafe to merge.\n
- Check for hidden edge cases (multi-byte UTF-8, boundary indices, missing/None state fail-closed behavior, or incomplete invariant coverage) and fix them cleanly."
        ));
    }
    if sections.is_empty() {
        None
    } else {
        Some(format!(
            "Your previous diff passed visible tests, but failed the post-oracle safety gate:\n\n{}\n\nProduce a corrected edit that fixes every finding above while still passing all tests.",
            sections.join("\n\n")
        ))
    }
}

/// Both worker edits and post-veto repairs use the same admission and
/// representation rules. A rejected admission never consumes an inference.
struct EditRequest<'a> {
    task: &'a str,
    plan: &'a TaskPlan,
    snapshots: &'a [(String, String)],
    map: &'a str,
    lessons: Option<&'a str>,
    lsp: Option<&'a str>,
    notes: Option<&'a str>,
    diff: Option<&'a str>,
    error: Option<&'a str>,
    strategy: &'a str,
    temperature: f32,
    tokens: usize,
    thinking: Option<bool>,
}

impl EditRequest<'_> {
    /// Complete each site separately. Keep all edits in memory until every
    /// response is validated, then run the ordinary checks on the joint diff.
    fn functions(
        &self,
        client: &crate::mlx::MlxClient,
    ) -> Result<(Vec<crate::patch::PatchOp>, crate::mlx::ChatCompletion), String> {
        use crate::{function::Function, patch::PatchOp};
        if self.snapshots.is_empty()
            || self.snapshots.len() > 4
            || (client.repair && self.snapshots.len() != 1)
        {
            return Err("function mode supports 1–4 targets and one site per audit repair".into());
        }
        let sites = self
            .snapshots
            .iter()
            .map(|(path, body)| Function::locate(path, self.task, body))
            .collect::<Result<Vec<_>, _>>()?;
        let mut ops = Vec::new();
        let mut total: Option<crate::mlx::ChatCompletion> = None;
        for ((_, body), site) in self.snapshots.iter().zip(sites) {
            let instruction = format!("{} Replace exactly the complete function {} including its unchanged signature. Preserve indentation. Do not add sibling declarations.", self.strategy, site.name);
            let (part, comp) = client.generate_region_edit(
                body,
                &site.region,
                self.task,
                self.plan,
                self.map,
                self.lessons,
                self.lsp,
                self.notes,
                self.diff,
                self.error,
                &instruction,
                self.temperature,
                self.tokens,
                self.thinking,
            )?;
            let [PatchOp::NewFile { content, .. }] = part.as_slice() else {
                return Err("expected a single spliced edit".into());
            };
            site.validate(body, content)?;
            ops.extend(part);
            if let Some(sum) = total.as_mut() {
                sum.prompt_tokens += comp.prompt_tokens;
                sum.completion_tokens += comp.completion_tokens;
                sum.cached_tokens += comp.cached_tokens;
                sum.elapsed_ms += comp.elapsed_ms;
            } else {
                total = Some(comp);
            }
        }
        Ok((ops, total.ok_or("no function edits")?))
    }

    fn generate(
        &self,
        client: &crate::mlx::MlxClient,
        mode: EditMode,
    ) -> Result<(Vec<crate::patch::PatchOp>, crate::mlx::ChatCompletion), String> {
        if mode == EditMode::Function {
            return self.functions(client);
        }
        let patch = || {
            client.generate_patch(
                self.task,
                self.plan,
                self.snapshots,
                self.map,
                self.lessons,
                self.lsp,
                self.notes,
                self.diff,
                self.error,
                self.strategy,
                self.temperature,
                self.tokens,
                self.thinking,
            )
        };
        let region = || {
            let [(path, body)] = self.snapshots else {
                return None;
            };
            let reg = region::task_region(path, body, self.task, self.error, self.tokens).ok()?;
            Some(client.generate_region_edit(
                body,
                &reg,
                self.task,
                self.plan,
                self.map,
                self.lessons,
                self.lsp,
                self.notes,
                self.diff,
                self.error,
                self.strategy,
                self.temperature,
                self.tokens,
                self.thinking,
            ))
        };
        if client.policy.profile == Profile::Compact
            && self.snapshots.len() > 1
            && mode != EditMode::WholeFile
        {
            return Err(
                "unsupported_profile: complex multi-file edit requires standard profile".into(),
            );
        }
        let result = match mode {
            EditMode::WholeFile => client.generate_whole_file(
                self.task,
                self.plan,
                self.snapshots,
                self.map,
                self.lessons,
                self.lsp,
                self.notes,
                self.diff,
                self.error,
                self.strategy,
                self.temperature,
                self.tokens,
                self.thinking,
            ),
            EditMode::Region if self.snapshots.len() == 1 => return region().unwrap_or_else(patch),
            _ => patch(),
        };
        if self.snapshots.len() == 1
            && result
                .as_ref()
                .is_err_and(|e| e.starts_with("context_exhausted"))
        {
            return region().unwrap_or(result);
        }
        result
    }
}

#[allow(clippy::too_many_arguments)]
fn run_post_audit_repair(
    cfg: &SwarmConfig,
    repo_root: &Path,
    base_snap: &TreeSnapshot,
    router: &Arc<SwarmRouter>,
    bb: &Arc<Blackboard>,
    leases: &Arc<LeaseManager>,
    repo_lessons: &Arc<String>,
    plan: &TaskPlan,
    focused_map: &Arc<String>,
    lsp_context: &Arc<Option<String>>,
    task: &str,
    oracle_cmd: &str,
    run_id: &str,
    original_cand: &CandidateReport,
    feedback: &str,
    tdd_ops: &Option<Arc<Vec<crate::patch::PatchOp>>>,
) -> Result<CandidateReport, String> {
    let agent_id = AgentId::role(run_id, "audit-repair");
    let agent_str = agent_id.canonical();
    let sandbox =
        WorktreeSandbox::create_at_ref(repo_root, "audit-repair", &base_snap.commit_hash)?;
    let _wt_lease = leases.acquire(
        format!("worktree:{}", sandbox.dir().display()),
        &agent_id,
        LeaseMode::Write,
    )?;

    let snapshots = read_snapshots(sandbox.dir(), &plan.target_files)?;
    let strategy = "Fix every adversarial audit finding and edge-case invariant while keeping all tests passing; always fail closed on missing or invalid state.";
    let temp = 0.15;
    let resolved = cfg.edit_mode.for_targets(&snapshots, cfg.max_tokens_patch);

    let mut client = router.deep.clone();
    client.repair = true;
    client.worker = Some(original_cand.id);
    let (ops, comp) = EditRequest {
        task,
        plan,
        snapshots: &snapshots,
        map: focused_map,
        lessons: Some(repo_lessons),
        lsp: lsp_context.as_deref(),
        notes: None,
        diff: (!cfg.policies.clean_retry).then_some(original_cand.diff.as_str()),
        error: Some(feedback),
        strategy,
        temperature: temp,
        tokens: cfg.max_tokens_patch,
        thinking: cfg.worker_thinking,
    }
    .generate(&client, resolved)?;

    bb.log_event(
        run_id,
        Some(original_cand.id),
        "audit_repair_gen",
        "generated",
        &format!(
            "ops={} tok={}/{} cached={} ms={}",
            ops.len(),
            comp.prompt_tokens,
            comp.completion_tokens,
            comp.cached_tokens,
            comp.elapsed_ms
        ),
    );

    let touched = sandbox.apply_ops(&ops)?;
    // A second stochastic opinion cannot rehabilitate the exact same patch.
    let repair_diff = sandbox.diff_paths(&touched)?;
    cfg.execution.event(
        "repair_candidate",
        J::from_pairs([
            ("worker", original_cand.id.into()),
            ("base_tree", base_snap.tree_hash.as_str().into()),
            ("diff_id", fingerprint(&repair_diff).into()),
        ]),
    );
    if repair_diff == original_cand.diff {
        return Err("unchanged vetoed patch".into());
    }
    let ores = verification::candidate(
        cfg,
        &sandbox,
        repo_root,
        &base_snap.commit_hash,
        oracle_cmd,
        &repair_diff,
        tdd_ops.as_deref(),
    )?;
    let diff = repair_diff;
    sandbox.cleanup();

    bb.log_audit(
        run_id,
        &agent_str,
        "oracle_verify",
        Some(&touched.join(",")),
        if ores.passed { "pass" } else { "fail" },
        &ores.summary,
    );

    if !ores.passed {
        return Err(format!(
            "repaired candidate failed oracle: {}",
            ores.summary
        ));
    }
    if diff.trim().is_empty() {
        return Err("repaired candidate produced empty diff".to_string());
    }

    println!(
        "  [{agent_str}] PASS post-gate repair oracle (warnings={}, cached_tok={}, {}ms)",
        ores.warning_count, comp.cached_tokens, ores.duration_ms
    );

    Ok(CandidateReport {
        id: original_cand.id,
        temperature: temp,
        attempts: original_cand.attempts + 1,
        passed_oracle: true,
        oracle_kind: ores.oracle_kind,
        test_count: ores.test_count,
        warning_count: ores.warning_count,
        error_count: ores.error_count,
        changed_paths: touched,
        diff,
        oracle_summary: ores.summary,
        pruned_reason: None,
    })
}

fn read_snapshots(root: &Path, rel_files: &[String]) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for rel in rel_files {
        let full = root.join(rel);
        let body = match fs::read_to_string(&full) {
            Ok(body) => body,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("cannot read target {rel}: {e}")),
        };
        out.push((rel.clone(), body));
    }
    Ok(out)
}

fn resolve_under(repo_root: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        repo_root.join(path)
    }
}

fn git_rev_parse_head(dir: &Path) -> Result<String, String> {
    git_revision(dir, "HEAD")
}
fn git_revision(dir: &Path, revision: &str) -> Result<String, String> {
    let out = Command::new("git")
        .args(["rev-parse", revision])
        .current_dir(dir)
        .output()
        .map_err(|e| format!("git rev-parse failed: {e}"))?;
    if !out.status.success() {
        return Err("git rev-parse HEAD failed".to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn git_commit_staging(dir: &Path, msg: &str) -> Result<(), String> {
    // F11: Exclude `.mlx-swarm` when staging milestone commits
    if !Command::new("git")
        .args(["add", "-A", "--", ".", ":!.mlx-swar[m]/**"])
        .current_dir(dir)
        .output()
        .is_ok_and(|o| o.status.success())
    {
        return Err("failed staging milestone".into());
    }
    let out = Command::new("git")
        .args(["commit", "-m", msg])
        .current_dir(dir)
        .output()
        .map_err(|e| format!("git commit staging failed: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git commit staging failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

fn git_diff_range(dir: &Path, base: &str, head: &str) -> Result<String, String> {
    let out = Command::new("git")
        .args(["diff", &format!("{base}..{head}")])
        .current_dir(dir)
        .output()
        .map_err(|e| format!("git diff range failed: {e}"))?;
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

fn git_changed_paths_range(dir: &Path, base: &str, head: &str) -> Vec<String> {
    let out = Command::new("git")
        .args(["diff", "--name-only", &format!("{base}..{head}")])
        .current_dir(dir)
        .output();
    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

fn gather_lsp_context(
    repo_root: &Path,
    graph: &RepoGraph,
    target_files: &[String],
    explicit_bin: Option<&str>,
    task: &str,
) -> Option<String> {
    let first_rel = target_files.first()?;
    let idx = graph.files.get(first_rel)?;
    let bin = explicit_bin.unwrap_or_else(|| HeadlessLsp::default_binary(idx.language));
    let mut lsp = HeadlessLsp::start(bin, repo_root).ok()?;
    let abs = repo_root.join(first_rel);
    lsp.open_file(&abs, idx.language.lsp_id()).ok()?;

    let mut notes = Vec::new();
    let source = fs::read_to_string(&abs).ok()?;
    let lines = source.lines().collect::<Vec<_>>();
    for sym in crate::intelligence::rank_symbols(&idx.symbols, task)
        .into_iter()
        .take(4)
    {
        let line0 = sym.line.saturating_sub(1) as u32;
        let Some(name) = crate::intelligence::symbol_name(sym) else {
            continue;
        };
        let line = lines.get(line0 as usize)?;
        let Some((prefix, _)) = line.split_once(name) else {
            continue;
        };
        let col = prefix.encode_utf16().count() as u32;
        if let Ok(refs) = lsp.references(&abs, line0, col) {
            for (path, row) in refs.into_iter().take(4) {
                if let Ok(rel) = path.strip_prefix(repo_root) {
                    notes.push(format!("{name} referenced at {}:{row}", rel.display()));
                }
            }
        }
        if let Ok(Some(hover)) = lsp.hover(&abs, line0, col) {
            let compact = hover.lines().take(3).collect::<Vec<_>>().join(" | ");
            notes.push(format!("{first_rel}:L{} -> {compact}", sym.line));
        }
    }
    lsp.shutdown();
    if notes.is_empty() {
        None
    } else {
        Some(notes.join("\n").chars().take(1600).collect())
    }
}
