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
use crate::custody::{self, AgentId, LeaseManager, LeaseMode};
use crate::decision::{self, CandidateReport, DecisionEngine, MergeDecision};
use crate::execution::{CandidateLineage, Execution, Strategy};
use crate::finalize::{self, AuditOutcome, OracleKind, ProposedPatch};
use crate::json::JsonValue as J;
use crate::lsp::HeadlessLsp;
use crate::memory::{RepoMemory, SharedScratchpad};
use crate::mlx::TaskPlan;
use crate::oracle;
use crate::region::{self, EditMode};
use crate::router::SwarmRouter;
use crate::worktree::{self, TreeSnapshot, WorktreeSandbox};
use crate::{search, verification};
use std::collections::{BTreeMap, BTreeSet};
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
    pub base_tree_hash: String,
    pub candidate_rev: Option<String>,
    pub patch_sha256: Option<String>,
    pub patch_file: Option<PathBuf>,
    pub applied: bool,
    pub elapsed_s: f64,
    pub jev_cost_usd: f64,
    /// The run's stage report (`stage | ran | fell back | reason`), F16.
    pub stages: Vec<crate::execution::StageRow>,
}

const WORKER_STRATEGIES: &[&str] = &[
    "Minimal, conservative surgical edit strictly preserving existing idioms.",
    "Clean structural refactor prioritizing clarity, edge-case safety, and zero warnings.",
    "Defensive systems approach: validate invariants explicitly and handle boundary conditions.",
    "Alternative algorithmic decomposition avoiding brittle coupling.",
];

fn worker_warning(cfg: &SwarmConfig) -> Option<String> {
    (cfg.strategy == Strategy::Single && cfg.workers_explicit && cfg.workers > 1).then(|| {
        format!(
            "--strategy single forces 1 worker; ignoring --workers {}",
            cfg.workers
        )
    })
}

#[test]
fn warns_only_for_explicit_excess_single_workers() {
    let mut cfg = SwarmConfig {
        strategy: Strategy::Single,
        workers: 3,
        workers_explicit: false,
        ..Default::default()
    };
    assert!(worker_warning(&cfg).is_none());
    cfg.workers_explicit = true;
    assert_eq!(
        worker_warning(&cfg).as_deref(),
        Some("--strategy single forces 1 worker; ignoring --workers 3")
    );
    cfg.strategy = Strategy::Fixed;
    assert!(worker_warning(&cfg).is_none());
    cfg.strategy = Strategy::Single;
    cfg.workers = 1;
    assert!(worker_warning(&cfg).is_none());
}

/// Entry point: dispatches to Meso multi-milestone mode (`--deep`) or standard single-stage swarm.
pub fn execute_swarm(
    cfg: &SwarmConfig,
    task: &str,
    explicit_files: &[String],
) -> Result<SwarmOutcome, String> {
    if let Some(warning) = worker_warning(cfg) {
        eprintln!("Warning: {warning}");
    }
    let mut run = cfg.clone();
    run.execution = Arc::new(Execution::new(cfg.limits));
    run.execution.event(
        "settings",
        J::from_pairs([
            ("deep_model", cfg.deep_model.as_str().into()),
            ("fast_model", cfg.fast_model.as_str().into()),
            ("workers", cfg.workers.into()),
            ("attempt_limit", cfg.max_repairs.into()),
            ("planner", cfg.enable_planner.into()),
            ("audit", cfg.enable_auditor.into()),
            ("audit_policy", cfg.audit_policy().into()),
            ("caller_check_mode", cfg.caller_mode().into()),
            ("offline", cfg.offline_only.into()),
            ("deep", cfg.deep_decompose.into()),
            ("edit_mode", format!("{:?}", cfg.edit_mode).into()),
            ("tdd", cfg.enable_tdd.into()),
            ("caller_check", cfg.caller_check.into()),
            ("task_id", crate::intelligence::fingerprint(task).into()),
        ]),
    );
    let result = (|| {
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
    let initial_map = graph.render_map_for_task(task, explicit_files, cfg.repo_map_chars);
    let router = SwarmRouter::from_config(cfg);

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
            cfg.execution.stage("decomposer", true, false, "ok");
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
        _ if !cfg.milestone_oracles.is_empty() => {
            return Err("could not plan required milestone checks".into())
        }
        Ok(_) => {
            println!("[swarm {run_id}] Task is atomic (1 milestone) — running standard swarm.");
            return execute_single_stage(cfg, task, explicit_files, None, None);
        }
        Err(e) => {
            cfg.execution.stage("decomposer", false, true, "failed");
            println!("[swarm {run_id}] Meso decomposer fallback ({e}) — running standard swarm.");
            bb.log_audit(
                &run_id,
                &decomposer_id.canonical(),
                "decompose",
                None,
                "fallback",
                &e,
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
    let shared_handoff = Arc::new(SharedScratchpad::new());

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
        stage_cfg.enable_auditor = false; // Audit the full cumulative diff at the end

        let m_task = format!(
            "[Milestone {} of {}] {}\nAcceptance criteria: {}\nOverall objective: {}",
            m.id,
            milestones.len(),
            m.goal,
            m.acceptance_criteria,
            task
        );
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
            Some(Arc::clone(&shared_handoff)),
        )?;
        total_jev_cost += m_out.jev_cost_usd;
        total_repair_turns += m_out.candidates.iter().map(|c| c.attempts).sum::<usize>();

        if !m_out.solved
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
                Some(Arc::clone(&shared_handoff)),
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

        contracts.push(format!("{}: {}", m.id, m.acceptance_criteria));
        contracts.extend(m_out.plan.invariants.iter().cloned());
        all_candidates.append(&mut m_out.candidates);
        let handoff_msg = format!(
            "Completed {} ({}) affecting {:?}; oracle PASS.",
            m.id, m.goal, m_files
        );
        shared_handoff.post(
            None,
            format!("{run_id}/{}", m.id),
            "milestone_handoff",
            &handoff_msg,
        );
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
    final_out.jev_cost_usd = total_jev_cost;
    final_out.base_tree_hash = base_snap.tree_hash.clone();

    final_out.plan.invariants = contracts;
    final_out.plan.target_files = all_changed_paths.clone();
    final_out.candidates = all_candidates;
    let deep_lineage = CandidateLineage {
        candidate_rev: cfg.execution.next_candidate_rev(),
        parent_rev: None,
        base_tree: base_snap.tree_hash.clone(),
        patch_sha256: finalize::pinned_patch_sha256(&base_snap.tree_hash, &cumulative_diff),
    };
    let mut sel_ev = J::from_pairs([("deep", true.into())]);
    deep_lineage.stamp(&mut sel_ev);
    cfg.execution.event("candidate_selected", sel_ev);

    let replay = verification::replay(
        cfg,
        &repo_root,
        &base_snap.commit_hash,
        &cumulative_diff,
        &cmd,
        Some(&deep_lineage),
    )?;
    for stage_cmd in cfg.milestone_oracles.values() {
        verification::replay(
            cfg,
            &repo_root,
            &base_snap.commit_hash,
            &cumulative_diff,
            stage_cmd,
            Some(&deep_lineage),
        )?;
    }
    if let Some(failed) = verification::challenge(
        cfg,
        &repo_root,
        &base_snap.commit_hash,
        &cumulative_diff,
        &cmd,
        None,
        Some(&deep_lineage),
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
    let verified_res = finalize::verify_mechanical_pins(proposed, explicit_files);
    let pin_violations: Vec<String> = match &verified_res {
        Ok(_) => Vec::new(),
        Err(vs) => vs
            .iter()
            .map(|v| format!("[{}] {}", v.pin, v.detail))
            .collect(),
    };

    // Fail-closed cumulative audit (F1)
    let mut audit_ms: Option<u64> = None;
    let audit = if cfg.enable_auditor && !cumulative_diff.trim().is_empty() {
        let auditor_id = AgentId::role(&run_id, "auditor");
        println!("[swarm {run_id}] Auditing cumulative multi-milestone diff...");
        let audit_t0 = Instant::now();
        let res = router.deep.audit_diff(
            task,
            &final_out.plan.invariants,
            &cumulative_diff,
            &replay.summary,
            cfg.max_tokens_audit,
        );
        audit_ms = Some(audit_t0.elapsed().as_millis() as u64);
        match res {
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
    if !matches!(audit, AuditOutcome::Disabled) {
        let mut event = J::from_pairs([("status", audit.label().into())]);
        deep_lineage.stamp(&mut event);
        if let Some(ms) = audit_ms {
            event.insert("audit_ms", ms.into());
        }
        match &audit {
            AuditOutcome::Approved(v) | AuditOutcome::Vetoed(v) => {
                event.insert("risk", v.risk_level.as_str().into());
                event.insert(
                    "findings",
                    J::array(v.findings.iter().cloned().map(J::from).collect()),
                );
            }
            AuditOutcome::Unavailable(err) => {
                event.insert("unavailable_reason", classify_audit_unavailable(err).into());
            }
            AuditOutcome::Disabled => {}
        }
        cfg.execution.event("winner_audit", event);
    }

    let out_dir = resolve_under(&repo_root, &cfg.patch_out_dir);
    let ppath = out_dir.join(format!("{run_id}-deep.patch"));
    let pinned_patch = finalize::format_pinned_patch(&base_snap.tree_hash, &cumulative_diff);
    custody::atomic_write(&ppath, pinned_patch.as_bytes())?;
    final_out.patch_file = Some(ppath.clone());

    let mut applied = false;
    let mut solved = false;
    if let Ok(verified) = verified_res {
        match finalize::approve_patch(verified, audit.clone()) {
            Ok(approved) => {
                cfg.execution.timeout(cfg.oracle_timeout_s)?;
                solved = true;
                if cfg.apply_winner {
                    worktree::apply_diff_to_repo(&repo_root, &pinned_patch)?;
                    applied = true;
                    bb.log_audit(
                        &run_id,
                        &AgentId::role(&run_id, "coordinator").canonical(),
                        "repo_apply",
                        Some(&ppath.display().to_string()),
                        "applied",
                        &format!(
                            "deep cumulative diff applied (audit={})",
                            approved.audit.label()
                        ),
                    );
                }
            }
            Err((_, ref blocked_audit)) => {
                if cfg.apply_winner {
                    println!(
                        "[swarm {run_id}] Refused --apply: auditor status is `{}` (fail-closed).",
                        blocked_audit.label()
                    );
                }
            }
        }
    }
    let mut app_ev = J::from_pairs([
        (
            "outcome",
            (if applied { "applied" } else { "not_applied" }).into(),
        ),
        ("audit", audit.label().into()),
    ]);
    deep_lineage.stamp(&mut app_ev);
    cfg.execution.event("application", app_ev);

    if applied {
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
    final_out.candidate_rev = Some(deep_lineage.candidate_rev);
    final_out.patch_sha256 = Some(deep_lineage.patch_sha256);
    final_out.audit = audit.clone();
    final_out.pin_violations = pin_violations;
    final_out.solved = solved;
    final_out.applied = applied;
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
        stages_json: cfg.execution.stages_json(),
    })?;

    Ok(final_out)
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
    cfg.execution.stage("decomposer", false, false, "disabled");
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
                if !b.passed && cfg.strategy == Strategy::Adaptive {
                    baseline_diagnostic = oracle::extract_repair_diagnostic(
                        &b.raw_output,
                        cfg.repo_map_chars.min(650),
                    );
                }
                cfg.execution
                    .stage("oracle", true, false, if b.passed { "ok" } else { "failing_baseline" });
                b.test_count
            }
            Err(e) => return Err(format!("baseline oracle error: {e}")),
        }
    };

    let router = Arc::new(SwarmRouter::from_config(cfg));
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
    cfg.execution.stage(
        "implementer",
        true,
        false,
        if use_fast_implementer {
            "fast_tier"
        } else {
            "deep_tier"
        },
    );

    // Stage 1: Architect Planner (using task-relevance scored repo map + macro lessons)
    let initial_map = graph.render_map_for_task(task, explicit_files, cfg.repo_map_chars);
    let arch_id = AgentId::role(&run_id, "architect");
    let mut plan = if cfg.enable_planner {
        println!("[swarm {run_id}] Stage 1: Architect ({arch_id}) planning contract...");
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
                cfg.execution.stage("planner", true, false, "ok");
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
                cfg.execution.stage("planner", false, true, "failed");
                TaskPlan {
                    target_files: explicit_files.to_vec(),
                    invariants: Vec::new(),
                    test_strategy: oracle_cmd.clone(),
                    complexity: "medium".to_string(),
                }
            }
        }
    } else {
        cfg.execution.stage("planner", false, false, "disabled");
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
    if plan.target_files.is_empty() && cfg.strategy == Strategy::Adaptive {
        if let Some(path) = graph.locate(task) {
            plan.target_files.push(path);
        }
    }
    for file in &mut plan.target_files {
        *file = crate::patch::sanitize_rel_path(file)?;
        let mut path = repo_root.clone();
        for part in Path::new(file).components() {
            path.push(part);
            if path.is_symlink() {
                return Err(format!("symlink target {file}"));
            }
        }
    }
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
    if !baseline_diagnostic.is_empty() {
        let note = format!("\nBaseline failure:\n{baseline_diagnostic}\n");
        context.extend(
            note.chars()
                .take(cfg.repo_map_chars.saturating_sub(context.len())),
        );
    }
    context.push_str(&graph.render_map_for_task(
        task,
        &plan.target_files,
        cfg.repo_map_chars.saturating_sub(context.len()),
    ));
    let focused_map = Arc::new(context);

    let lsp_context = if cfg.enable_lsp {
        let lsp = gather_lsp_context(
            &repo_root,
            &graph,
            &plan.target_files,
            cfg.lsp_bin.as_deref(),
            task,
        );
        match lsp {
            Some(_) => cfg.execution.stage("lsp", true, false, "ok"),
            None => cfg.execution.stage("lsp", true, true, "unavailable"),
        }
        lsp
    } else {
        cfg.execution.stage("lsp", false, false, "disabled");
        None
    };
    let lsp_context = Arc::new(lsp_context);

    // Stage 2: Optional Red-Team TDD pre-patch
    // Required checks still generate and must pass red/green even without
    // indexed callers. Only advisory mode can omit generation altogether.
    let caller_probe = cfg
        .caller_check
        .then(|| verification::caller_probe(&plan.target_files))
        .transpose()?;
    let tdd_ops = if cfg.caller_mode() == "advisory"
        && !verification::has_non_test_caller(&graph, &plan.target_files)
    {
        cfg.execution.event(
            "caller_skipped",
            J::from_pairs([("reason", "no_non_test_caller".into())]),
        );
        cfg.execution
            .stage("caller_check", false, false, "skipped_no_caller");
        cfg.execution.stage("tdd", false, false, "skipped_no_caller");
        None
    } else if cfg.enable_tdd || cfg.caller_check {
        let tdd_id = AgentId::role(&run_id, "red-team");
        println!("[swarm {run_id}] Stage 2: Red-Team ({tdd_id}) generating tests...");
        let snapshots = read_snapshots(&repo_root, &plan.target_files)?;
        let validate = |ops: &[crate::patch::PatchOp]| {
            verification::validate_red(cfg, &repo_root, &base_snap.commit_hash, &oracle_cmd, ops)
        };
        let ops = if let Some(probe) = caller_probe {
            let generate = |feedback: Option<&str>| {
                router.deep.write_caller_check(
                    task,
                    &snapshots,
                    &probe,
                    cfg.max_tokens_patch,
                    feedback,
                )
            };
            let fixed_input = matches!(
                verification::AssertionFrame::infer(&snapshots),
                Some(verification::AssertionFrame::OptionalBool { .. })
            );
            match verification::prepare_caller(cfg, fixed_input, generate, validate) {
                Ok(ops) => {
                    cfg.execution.stage(
                        "caller_check",
                        true,
                        ops.is_none(),
                        if ops.is_none() {
                            "waived_inconclusive"
                        } else {
                            "ok"
                        },
                    );
                    cfg.execution.stage(
                        "tdd",
                        false,
                        false,
                        if cfg.enable_tdd {
                            "caller_mode"
                        } else {
                            "disabled"
                        },
                    );
                    ops
                }
                Err(e) => {
                    cfg.execution.stage("caller_check", true, true, "failed");
                    return Err(e);
                }
            }
        } else {
            cfg.execution.stage("caller_check", false, false, "disabled");
            let tests = match router
                .deep
                .write_red_team_tests(task, &plan, &snapshots, cfg.max_tokens_patch)
            {
                Ok(tests) => tests,
                Err(e) => {
                    cfg.execution.stage("tdd", true, true, "failed");
                    return Err(format!("TDD generation failed: {e}"));
                }
            };
            match validate(&tests) {
                Ok(evidence) => match evidence.require() {
                    Ok(()) => {
                        cfg.execution.stage("tdd", true, false, "ok");
                        Some(tests)
                    }
                    Err(e) => {
                        cfg.execution.stage("tdd", true, true, "inconclusive");
                        return Err(e);
                    }
                },
                Err(e) => {
                    cfg.execution.stage("tdd", true, true, "failed");
                    return Err(e);
                }
            }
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
        cfg.execution.stage("caller_check", false, false, "disabled");
        cfg.execution.stage("tdd", false, false, "disabled");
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
    let mut worker_lineages: BTreeMap<usize, CandidateLineage> = BTreeMap::new();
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
        let feedback = search::branch_feedback(&candidates);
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
            revised.push_str(&graph.render_map_for_task(
                &query,
                &plan.target_files,
                cfg.repo_map_chars.saturating_sub(revised.len()),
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
        for (c, lin) in wave {
            let mut ev = J::from_pairs([
                ("stage", run_id.as_str().into()),
                ("worker", c.id.into()),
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
            ]);
            if let Some(ref lineage) = lin {
                lineage.stamp(&mut ev);
                worker_lineages.insert(c.id, lineage.clone());
            }
            cfg.execution.event("candidate", ev);
            candidates.push(c);
        }
        let passed = passing_counter.load(Ordering::Relaxed);
        if (passed > 0 && (adaptive || ladder || (cfg.quorum > 0 && passed >= cfg.quorum)))
            || (adaptive
                && candidates
                    .last()
                    .is_some_and(|c| search::failure(&c.oracle_summary) == "infrastructure"))
        {
            break;
        }
    }
    candidates.sort_by_key(|c| c.id);

    // Stage 4: Decision Engine Best-of-N Judging (with strict F12 validation)
    let judge_id = AgentId::role(&run_id, "judge");
    cfg.execution.timeout(cfg.http_timeout_s)?;
    let mut verdict = judge.pick_winner(task, &plan.invariants, &candidates)?;
    let raw_winner = verdict.winner_id;
    verdict.winner_id = decision::validate_or_fallback_winner(verdict.winner_id, &candidates);
    cfg.execution.stage(
        "judge",
        true,
        verdict.winner_id != raw_winner,
        match verdict.winner_id {
            None => "no_candidate",
            Some(w) if Some(w) != raw_winner => "invalid_winner_fallback",
            Some(_) => "ok",
        },
    );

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
            "engine={} conf={:.2} safe={:.2} decision={:?}",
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
    let mut active_lineage: Option<CandidateLineage> = winning_cand.as_ref().map(|cand| {
        worker_lineages
            .get(&cand.id)
            .filter(|lin| lin.base_tree == base_snap.tree_hash)
            .cloned()
            .unwrap_or_else(|| CandidateLineage {
                candidate_rev: cfg.execution.next_candidate_rev(),
                parent_rev: None,
                base_tree: base_snap.tree_hash.clone(),
                patch_sha256: finalize::pinned_patch_sha256(&base_snap.tree_hash, &cand.diff),
            })
    });
    if let (Some(ref cand), Some(ref lin)) = (&winning_cand, &active_lineage) {
        let mut ev = J::from_pairs([("worker", cand.id.into())]);
        lin.stamp(&mut ev);
        cfg.execution.event("candidate_selected", ev);
    }

    // Stage 4.5: Mechanical Pins Verification (`ProposedPatch` -> `VerifiedPatch`)
    let allowed_scope: Vec<String> = if !explicit_files.is_empty() {
        explicit_files.to_vec()
    } else {
        Vec::new()
    };

    let (mut verified_patch, pin_violations) = if let Some(ref cand) = winning_cand {
        let proposed = ProposedPatch {
            base_tree_hash: base_snap.tree_hash.clone(),
            diff: cand.diff.clone(),
            changed_paths: cand.changed_paths.clone(),
            oracle_kind: cand.oracle_kind.clone(),
            oracle_passed: cand.passed_oracle,
            tests_before: baseline_tests,
            tests_after: cand.test_count,
        };
        match finalize::verify_mechanical_pins(proposed, &allowed_scope) {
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
    let mut audit_ms: Option<u64> = None;
    let mut audit = if !cfg.enable_auditor {
        AuditOutcome::Disabled
    } else if let (Some(ref cand), Some(_)) = (&winning_cand, &verified_patch) {
        let auditor_id = AgentId::role(&run_id, "auditor");
        println!(
            "[swarm {run_id}] Stage 5: Adversarial Auditor ({auditor_id}) reviewing worker {} diff...",
            cand.id
        );
        let audit_t0 = Instant::now();
        let res = router.deep.audit_diff(
            task,
            &plan.invariants,
            &cand.diff,
            &cand.oracle_summary,
            cfg.max_tokens_audit,
        );
        audit_ms = Some(audit_t0.elapsed().as_millis() as u64);
        match res {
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
        if let Some(ref lin) = active_lineage {
            lin.stamp(&mut event);
        }
        if let Some(ms) = audit_ms {
            event.insert("audit_ms", ms.into());
        }
        match &audit {
            AuditOutcome::Approved(v) | AuditOutcome::Vetoed(v) => {
                event.insert("risk", v.risk_level.as_str().into());
                event.insert(
                    "findings",
                    J::array(v.findings.iter().cloned().map(J::from).collect()),
                );
            }
            AuditOutcome::Unavailable(err) => {
                event.insert("unavailable_reason", classify_audit_unavailable(err).into());
            }
            AuditOutcome::Disabled => {}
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
    if observing {
        cfg.execution.stage("auditor", true, false, "observe");
    } else {
        match &audit {
            AuditOutcome::Disabled => cfg.execution.stage(
                "auditor",
                false,
                false,
                if cfg.enable_auditor {
                    "no_candidate"
                } else {
                    "disabled"
                },
            ),
            AuditOutcome::Approved(_) => cfg.execution.stage("auditor", true, false, "ok"),
            AuditOutcome::Vetoed(_) => cfg.execution.stage("auditor", true, false, "vetoed"),
            AuditOutcome::Unavailable(_) => {
                cfg.execution.stage("auditor", true, true, "unavailable")
            }
        }
    }

    // Stage 5.5: Post-Audit / Post-Jev-Reject 1-Turn Deep Repair Loop (v0.5.0)
    // When a candidate passes the real oracle & all 4 mechanical pins but is vetoed by the
    // Adversarial Auditor or rejected by Jev 1.16, feed the exact findings into 1 targeted
    // Deep-tier repair turn and re-verify through the full fail-closed trust boundary.
    let mut post_audit_repair_turns: usize = 0;
    if let (Some(ref cand), Some(_)) = (&winning_cand, &verified_patch) {
        if let Some(feedback) =
            format_post_audit_feedback(&audit, verdict.merge_decision, verdict.safe_to_merge_prob)
                .filter(|_| !matches!(cfg.audit_policy(), "gate" | "observe"))
        {
            post_audit_repair_turns = 1;
            let repair_rev = cfg.execution.next_candidate_rev();
            let parent_rev = active_lineage
                .as_ref()
                .map(|lin| lin.candidate_rev.clone())
                .unwrap_or_else(|| cfg.execution.next_candidate_rev());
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
                &repair_rev,
                &parent_rev,
            ) {
                Ok((repaired_cand, repair_lineage)) => {
                    let repaired_proposed = ProposedPatch {
                        base_tree_hash: base_snap.tree_hash.clone(),
                        diff: repaired_cand.diff.clone(),
                        changed_paths: repaired_cand.changed_paths.clone(),
                        oracle_kind: repaired_cand.oracle_kind.clone(),
                        oracle_passed: repaired_cand.passed_oracle,
                        tests_before: baseline_tests,
                        tests_after: repaired_cand.test_count,
                    };
                    match finalize::verify_mechanical_pins(repaired_proposed, &allowed_scope) {
                        Ok(repaired_vp) => {
                            let repaired_audit = if cfg.enable_auditor {
                                let auditor_id = AgentId::role(&run_id, "auditor");
                                println!(
                                    "[swarm {run_id}] Stage 5.5: Re-auditing repaired diff ({auditor_id})..."
                                );
                                match router.deep.audit_diff(
                                    task,
                                    &plan.invariants,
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

                            let repaired_verdict = judge.pick_winner(
                                task,
                                &plan.invariants,
                                std::slice::from_ref(&repaired_cand),
                            )?;
                            {
                                verdict.merge_decision = repaired_verdict.merge_decision;
                                verdict.confidence = repaired_verdict.confidence;
                                verdict.safe_to_merge_prob = repaired_verdict.safe_to_merge_prob;
                                bb.log_audit(
                                    &run_id,
                                    &judge_id.canonical(),
                                    "rejudge_repaired",
                                    Some(&format!("worker-{}", cand.id)),
                                    &format!("{:?}", verdict.merge_decision),
                                    &format!(
                                        "conf={:.2} safe={:.2}",
                                        verdict.confidence, verdict.safe_to_merge_prob
                                    ),
                                );
                            }

                            let mut repair_ev = J::from_pairs([
                                ("worker", repaired_cand.id.into()),
                                ("status", "repaired".into()),
                                ("audit", repaired_audit.label().into()),
                                ("passed", repaired_cand.passed_oracle.into()),
                            ]);
                            repair_lineage.stamp(&mut repair_ev);
                            cfg.execution.event("post_audit_repair", repair_ev);
                            cfg.execution
                                .stage("post_audit_repair", true, false, "repaired");
                            winning_diff = Some(repaired_cand.diff.clone());
                            verified_patch = Some(repaired_vp);
                            audit = repaired_audit;
                            active_lineage = Some(repair_lineage);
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
                            println!(
                                "[swarm {run_id}] Stage 5.5: Repaired patch violated mechanical pins ({:?}) — keeping fail-closed state.",
                                msgs
                            );
                            let mut repair_ev = J::from_pairs([
                                ("worker", repaired_cand.id.into()),
                                ("status", "failed".into()),
                                ("audit", "none".into()),
                                ("passed", false.into()),
                            ]);
                            repair_lineage.stamp(&mut repair_ev);
                            cfg.execution.event("post_audit_repair", repair_ev);
                            cfg.execution
                                .stage("post_audit_repair", true, true, "pin_rejected");
                            bb.log_audit(
                                &run_id,
                                &repair_id.canonical(),
                                "audit_repair",
                                None,
                                "pin_rejected",
                                &msgs.join("; "),
                            );
                        }
                    }
                }
                Err((e, opt_lineage)) => {
                    println!(
                        "[swarm {run_id}] Stage 5.5: Post-gate repair unsuccessful ({e}) — keeping fail-closed state."
                    );
                    let mut repair_ev = J::from_pairs([
                        ("worker", cand.id.into()),
                        ("status", "failed".into()),
                        ("audit", "none".into()),
                        ("passed", false.into()),
                    ]);
                    if let Some(lin) = opt_lineage {
                        lin.stamp(&mut repair_ev);
                    } else {
                        repair_ev.insert("candidate_rev", repair_rev.as_str().into());
                        repair_ev.insert("parent_rev", parent_rev.as_str().into());
                        repair_ev.insert("base_tree", base_snap.tree_hash.as_str().into());
                    }
        cfg.execution.event("post_audit_repair", repair_ev);
        cfg.execution.stage("post_audit_repair", true, true, "failed");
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
    if post_audit_repair_turns == 0 {
        cfg.execution
            .stage("post_audit_repair", false, false, "not_triggered");
    }

    // Stage 6: Atomic pinned patch export, fail-closed `--apply`, & Macro Lesson Reflection
    let mut patch_file: Option<PathBuf> = None;
    let mut applied = false;
    let mut solved = false;

    if let Some(ref diff) = winning_diff {
        let out_dir = resolve_under(&repo_root, &cfg.patch_out_dir);
        let ppath = out_dir.join(format!("{run_id}.patch"));
        let _patch_lease =
            leases.acquire(ppath.display().to_string(), &coord_id, LeaseMode::Write)?;
        let pinned_patch = finalize::format_pinned_patch(&base_snap.tree_hash, diff);
        custody::atomic_write(&ppath, pinned_patch.as_bytes())?;
        patch_file = Some(ppath.clone());

        let jev_blocks_apply = verdict.merge_decision == MergeDecision::Reject
            || (verdict.merge_decision == MergeDecision::Undecided
                && (!cfg.enable_auditor || observing));

        if let Some(vp) = verified_patch {
            if audit.allows_apply() && !jev_blocks_apply {
                let replay = verification::replay(
                    cfg,
                    &repo_root,
                    &base_snap.commit_hash,
                    diff,
                    &oracle_cmd,
                    active_lineage.as_ref(),
                )?;
                if baseline_tests
                    .zip(replay.test_count)
                    .is_some_and(|(b, a)| a < b)
                {
                    return Err("clean replay lost tests".into());
                }
                cfg.execution.timeout(cfg.oracle_timeout_s)?;
            }
            match finalize::approve_patch(vp, audit.clone()) {
                Ok(approved) if !jev_blocks_apply => {
                    solved = true;
                    if cfg.apply_winner {
                        worktree::apply_diff_to_repo(&repo_root, &pinned_patch)?;
                        applied = true;
                        bb.log_audit(
                            &run_id,
                            &coord_id.canonical(),
                            "repo_apply",
                            Some(&ppath.display().to_string()),
                            "applied",
                            &format!("Applied under OS flock (audit={})", approved.audit.label()),
                        );
                        println!(
                            "[swarm {run_id}] Applied winning diff cleanly to {} (under OS flock)",
                            repo_root.display()
                        );
                    }
                }
                Ok(_) => {
                    if cfg.apply_winner {
                        println!(
                            "[swarm {run_id}] Refused --apply: Jev safety verdict was {:?}. Inspect saved patch.",
                            verdict.merge_decision
                        );
                    }
                }
                Err((_, ref blocked)) => {
                    if cfg.apply_winner {
                        println!(
                            "[swarm {run_id}] Refused --apply because Adversarial Auditor status is `{}` (fail-closed). Inspect saved patch.",
                            blocked.label()
                        );
                    }
                }
            }
        } else if cfg.apply_winner {
            println!(
                "[swarm {run_id}] Refused --apply due to mechanical pin violation(s): {:?}",
                pin_violations
            );
        }

        let mut app_ev = J::from_pairs([
            (
                "outcome",
                (if applied { "applied" } else { "not_applied" }).into(),
            ),
            ("audit", audit.label().into()),
        ]);
        if let Some(ref lin) = active_lineage {
            lin.stamp(&mut app_ev);
        }
        cfg.execution.event("application", app_ev);

        // Macro Reflection: ONLY capture lessons from verified + audit-approved solves (F1/F16)
        let notes_summary = scratchpad.render_all(1200);
        if applied
            && !observing
            && audit.allows_lesson_capture()
            && !notes_summary.is_empty()
            && milestone_tag.is_none()
        {
            let reflector_id = AgentId::role(&run_id, "reflector");
            let fallback = || {
                format!(
                    "Verified change to {} for task {}",
                    plan.target_files.join(", "),
                    task.chars().take(220).collect::<String>()
                )
            };
            let used_model = router.fast_available && cfg.strategy != Strategy::Single;
            let model_lesson = if used_model {
                router
                    .fast
                    .distill_lesson(task, diff, &notes_summary)
                    .ok()
                    .flatten()
            } else {
                None
            };
            let (lesson, ran, reason) = match model_lesson {
                Some(l) => (l, true, "ok"),
                None if used_model => (fallback(), true, "model_failed"),
                None => (fallback(), false, "deterministic"),
            };
            cfg.execution
                .stage("lesson", ran, reason == "model_failed", reason);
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
            } else {
                cfg.execution.stage("lesson", true, true, "record_failed");
            }
        } else {
            cfg.execution.stage("lesson", false, false, "skipped");
        }
    }

    let elapsed_s = t0.elapsed().as_secs_f64();
    let total_repair_turns: usize =
        candidates.iter().map(|c| c.attempts).sum::<usize>() + post_audit_repair_turns;
    let passed_workers = candidates.iter().filter(|c| c.passed_oracle).count();
    let jev_cost_usd = judge.total_cost_usd();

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
        stages_json: cfg.execution.stages_json(),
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
        audit,
        pin_violations,
        solved,
        base_tree_hash: base_snap.tree_hash,
        candidate_rev: active_lineage.as_ref().map(|l| l.candidate_rev.clone()),
        patch_sha256: active_lineage.map(|l| l.patch_sha256),
        patch_file,
        applied,
        elapsed_s,
        jev_cost_usd,
        stages: cfg.execution.stages(),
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
) -> Result<Vec<(CandidateReport, Option<CandidateLineage>)>, String> {
    let plan_arc = Arc::new(plan.clone());
    let task_arc = Arc::new(task.to_string());
    let oracle_arc = Arc::new(oracle_cmd.to_string());
    let run_id_arc = Arc::new(run_id.to_string());
    let base_commit_arc = Arc::new(base_snap.commit_hash.clone());
    let base_tree_arc = Arc::new(base_snap.tree_hash.clone());
    let quorum = cfg.quorum;
    let milestone_owned = milestone_tag.map(|s| s.to_string());

    let mut handles = Vec::new();
    for worker_id in worker_ids {
        let repo = repo_root.to_path_buf();
        let base_commit = Arc::clone(&base_commit_arc);
        let base_tree = Arc::clone(&base_tree_arc);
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
        let max_repairs = cfg.max_repairs;
        let fast_attempts = cfg.fast_attempts;
        let max_tokens_patch = cfg.max_tokens_patch;
        let worker_cfg = cfg.clone();
        let edit_mode = cfg.edit_mode;
        let worker_thinking = cfg.worker_thinking;
        let adaptive = cfg.strategy == Strategy::Adaptive;
        let feedback = feedback.clone();
        let initial = WORKER_STRATEGIES[worker_id % WORKER_STRATEGIES.len()];

        handles.push(thread::spawn(move || -> (CandidateReport, Option<CandidateLineage>) {
            let agent_id = AgentId::worker(run_s.as_str(), worker_id, m_tag.as_deref());
            let agent_str = agent_id.canonical();

            let sandbox = match WorktreeSandbox::create_at_ref(&repo, &format!("w{worker_id}"), &base_commit) {
                Ok(sb) => sb,
                Err(e) => {
                    bb.log_audit(&run_s, &agent_str, "worktree_create", None, "error", &e);
                    return (
                        CandidateReport {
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
                        },
                        None,
                    );
                }
            };

            let _wt_lease = leases.acquire(
                format!("worktree:{}", sandbox.dir().display()),
                &agent_id,
                LeaseMode::Write,
            );

            let mut last_error: Option<String> = if adaptive { feedback } else { None };
            let mut progress = search::Progress::default();
            let mut last_diff: Option<String> = None;
            let mut last_lineage: Option<CandidateLineage> = None;
            let mut prev_raw_error: Option<String> = None;
            let mut seen_diff_hashes: BTreeSet<String> = BTreeSet::new();
            let mut duplicate_diff_count: usize = 0;
            let mut attempt_temp = temp;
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
                    use_fast_implementer && worker_id == 0, fast_attempts, max_repairs, attempt,
                );
                let tier = if fast { "FAST" } else { "DEEP" };
                println!("  [{agent_str}] attempt {attempt}/{max_repairs} tier={tier}");
                report.attempts = attempt;
                if let Err(e)=worker_cfg.execution.timeout(worker_cfg.http_timeout_s) {
                    report.oracle_summary=e;
                    break;
                }
                if let Err(e) = sandbox.reset_hard() {
                    report.oracle_summary = e;
                    break;
                }

                let snapshots = match read_snapshots(sandbox.dir(), &plan.target_files) {
                    Ok(x)=>x,
                    Err(e)=>{report.oracle_summary=e;break;}
                };
                let peer_notes = scratchpad.render_for_worker(worker_id, 900);

                let mut resolved = edit_mode.for_targets(&snapshots, max_tokens_patch);
                let reason = last_error.as_deref().map(search::failure).unwrap_or("initial");
                let strategy = if adaptive && last_error.is_some() {
                    if edit_mode==EditMode::Auto {resolved=search::retry_mode(resolved,snapshots.len(),reason);}
                    search::hypothesis(reason,worker_id+attempt-1)
                } else { initial };
                // Reserve less for tiny edits. A format retry can use the full allowance.
                let max_tokens_patch = if adaptive && resolved==EditMode::WholeFile && reason!="format" && worker_thinking==Some(false) {
                    max_tokens_patch.min(384 + snapshots.iter().map(|(_,body)|body.len()/2).sum::<usize>())
                } else {max_tokens_patch};
                worker_cfg.execution.event("attempt",J::from_pairs([
                    ("agent",agent_str.as_str().into()),("attempt",attempt.into()),("tier",tier.into()),
                    ("reason",reason.into()),("strategy",strategy.into()),("edit",format!("{resolved:?}").into()),
                ]));
                let patch = || impl_client.generate_patch(
                    &task_s,
                    &plan,
                    &snapshots,
                    &focused_map,
                    if repo_lessons.is_empty() { None } else { Some(&repo_lessons) },
                    lsp_ctx.as_deref(),
                    if peer_notes.is_empty() { None } else { Some(&peer_notes) },
                    last_diff.as_deref(),
                    last_error.as_deref(),
                    strategy,
                    attempt_temp,
                    max_tokens_patch,
                    worker_thinking,
                );
                let gen_res = match resolved {
                    EditMode::WholeFile => impl_client.generate_whole_file(
                        &task_s,
                        &plan,
                        &snapshots,
                        &focused_map,
                        if repo_lessons.is_empty() { None } else { Some(&repo_lessons) },
                        lsp_ctx.as_deref(),
                        if peer_notes.is_empty() { None } else { Some(&peer_notes) },
                        last_diff.as_deref(),
                        last_error.as_deref(),
                        strategy,
                        attempt_temp,
                        max_tokens_patch,
                        worker_thinking,
                    ),
                    EditMode::Region => {
                        let (target_path, base_body) = &snapshots[0];
                        match region::task_region(target_path,base_body,&task_s,last_error.as_deref(),max_tokens_patch) {
                            Ok(reg) => impl_client.generate_region_edit(
                                base_body,
                                &reg,
                                &task_s,
                                &plan,
                                &focused_map,
                                if repo_lessons.is_empty() { None } else { Some(&repo_lessons) },
                                lsp_ctx.as_deref(),
                                if peer_notes.is_empty() { None } else { Some(&peer_notes) },
                                last_diff.as_deref(),
                                last_error.as_deref(),
                                strategy,
                                attempt_temp,
                                max_tokens_patch,
                                worker_thinking,
                            ),
                            Err(_) => patch(),
                        }
                    }
                    EditMode::SearchReplace | EditMode::Auto => patch(),
                };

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
                                // R9: Detect byte-identical diff to a prior failed attempt by this worker
                                // and skip re-running the oracle while steering the next attempt.
                                if let Ok(preview_diff) = sandbox.diff_paths(&touched) {
                                    if !preview_diff.trim().is_empty() {
                                        let diff_hash = finalize::sha256_hex(preview_diff.as_bytes());
                                        if !seen_diff_hashes.insert(diff_hash.clone()) {
                                            duplicate_diff_count += 1;
                                            let short_hash = &diff_hash[..12];
                                            println!(
                                                "  [{agent_str}] duplicate diff on attempt {attempt}/{max_repairs} (sha256={short_hash}) — skipping oracle and steering next attempt"
                                            );
                                            bb.log_event(
                                                &run_s,
                                                Some(worker_id),
                                                "duplicate_diff",
                                                "skipped",
                                                &format!("attempt={attempt} sha256={short_hash}"),
                                            );
                                            bb.log_audit(
                                                &run_s,
                                                &agent_str,
                                                "duplicate_diff",
                                                Some(&touched.join(",")),
                                                "skipped",
                                                &format!("attempt={attempt} sha256={short_hash}"),
                                            );
                                            worker_cfg.execution.event(
                                                "duplicate_diff",
                                                J::from_pairs([
                                                    ("agent", agent_str.as_str().into()),
                                                    ("attempt", attempt.into()),
                                                    ("diff_sha256", diff_hash.as_str().into()),
                                                ]),
                                            );
                                            scratchpad.post(
                                                Some(worker_id),
                                                &agent_str,
                                                "dead_end",
                                                format!("Attempt {attempt} repeated identical failed diff (sha256={short_hash}); must try a different approach"),
                                            );
                                            if !fast && (duplicate_diff_count >= 2 || attempt >= max_repairs) {
                                                let reason = format!("repeated identical diff (sha256={short_hash})");
                                                println!("  [{agent_str}] PRUNED: {reason}");
                                                bb.log_event(
                                                    &run_s,
                                                    Some(worker_id),
                                                    "convergence",
                                                    "pruned",
                                                    &reason,
                                                );
                                                bb.log_audit(
                                                    &run_s,
                                                    &agent_str,
                                                    "convergence_prune",
                                                    None,
                                                    "pruned",
                                                    &reason,
                                                );
                                                report.pruned_reason = Some(reason);
                                                break;
                                            }
                                            let prev_diag = last_error
                                                .as_deref()
                                                .or(if report.oracle_summary.is_empty() { None } else { Some(report.oracle_summary.as_str()) })
                                                .unwrap_or("previous attempt failed oracle");
                                            last_diff = Some(preview_diff);
                                            last_error = Some(format!(
                                                "Attempt {attempt} produced a byte-identical diff to a previous failed attempt (sha256={short_hash}). Do NOT repeat this edit; choose a materially different fix.\nPrevious failure:\n{prev_diag}"
                                            ));
                                            attempt_temp = (attempt_temp + 0.15).min(0.85);
                                            continue;
                                        }
                                    }
                                }
                                // F5: Capture diff strictly from touched paths BEFORE or AFTER oracle (never sweeping build artifacts)
                                match verification::candidate(&worker_cfg, &sandbox, &repo, &base_commit, &base_tree, &oracle_s, &touched, tdd_ops.as_deref(), None) {
                                    Ok((diff, ores, lineage)) => {
                                        last_lineage = Some(lineage);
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

                                        worker_cfg.execution.event("attempt_result",J::from_pairs([
                                            ("agent",agent_str.as_str().into()),("attempt",attempt.into()),
                                            ("changed_lines",report.diff_lines_changed().into()),("passed",ores.passed.into()),
                                            ("errors",ores.error_count.into()),("diagnostic",ores.summary.chars().take(500).collect::<String>().into()),
                                        ]));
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

                                        let short_err: String = ores.summary.chars().take(180).collect();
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

                                        if attempt < max_repairs {
                                            if adaptive {
                                                let diagnostic=router.compress_diagnostic(&ores.raw_output);
                                                if !progress.record(&diff,&diagnostic,ores.error_count) && !fast {
                                                    report.pruned_reason=Some("repeated diff and diagnostic".into());
                                                    break;
                                                }
                                                if let Some((best,why))=progress.backtrack() {
                                                    last_diff=Some(best);
                                                    last_error=Some(why);
                                                }
                                                continue;
                                            }
                                            if let Some(ref prev) = prev_raw_error {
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
                                            last_error =
                                                Some(router.compress_diagnostic(&ores.raw_output));
                                        }
                                    }
                                    Err(e) => {
                                        report.oracle_summary = format!("oracle exec error: {e}");
                                        last_error = Some(e);
                                    }
                                }
                            }
                            Err(e) => {
                                println!(
                                    "  [{agent_str}] patch apply failed attempt {attempt}: {e}"
                                );
                                bb.log_event(&run_s, Some(worker_id), "patch", "apply_fail", &e);
                                bb.log_audit(&run_s, &agent_str, "patch_apply", None, "fail", &e);
                                scratchpad.post(
                                    Some(worker_id),
                                    &agent_str,
                                    "dead_end",
                                    format!("Patch mismatch: {}", e.chars().take(160).collect::<String>()),
                                );
                                report.oracle_summary = e.clone();
                                last_error = Some(e);
                            }
                        }
                    }
                    Err(e) => {
                        println!("  [{agent_str}] generation failed attempt {attempt}: {e}");
                        worker_cfg.execution.event("generation_failure",J::from_pairs([("agent",agent_str.as_str().into()),("error",e.chars().take(400).collect::<String>().into())]));
                        bb.log_event(&run_s, Some(worker_id), "implementer", "gen_fail", &e);
                        bb.log_audit(&run_s, &agent_str, "generate_patch", None, "fail", &e);
                        report.oracle_summary = e.clone();
                        if search::failure(&e)=="infrastructure" && !fast {break;}
                        last_error = Some(e);
                    }
                }
            }

            sandbox.cleanup();
            (report, last_lineage)
        }));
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
pub fn classify_audit_unavailable(err: &str) -> &'static str {
    let lower = err.to_ascii_lowercase();
    if lower.contains("truncated") || lower.contains("finish_reason=length") {
        "truncated"
    } else if lower.contains("valid json")
        || lower.contains("json error")
        || lower.contains("missing required boolean")
    {
        "parse_error"
    } else {
        "other"
    }
}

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
    repair_rev: &str,
    parent_rev: &str,
) -> Result<(CandidateReport, CandidateLineage), (String, Option<CandidateLineage>)> {
    let agent_id = AgentId::role(run_id, "audit-repair");
    let agent_str = agent_id.canonical();
    let sandbox = WorktreeSandbox::create_at_ref(repo_root, "audit-repair", &base_snap.commit_hash)
        .map_err(|e| (e, None))?;
    let _wt_lease = leases
        .acquire(
            format!("worktree:{}", sandbox.dir().display()),
            &agent_id,
            LeaseMode::Write,
        )
        .map_err(|e| (e, None))?;

    let snapshots = read_snapshots(sandbox.dir(), &plan.target_files).map_err(|e| (e, None))?;
    let strategy = "Fix every adversarial audit finding and edge-case invariant while keeping all tests passing; always fail closed on missing or invalid state.";
    let temp = 0.15;
    let resolved = cfg.edit_mode.for_targets(&snapshots, cfg.max_tokens_patch);

    let patch = || {
        router.deep.generate_patch(
            task,
            plan,
            &snapshots,
            focused_map,
            if repo_lessons.is_empty() {
                None
            } else {
                Some(repo_lessons.as_str())
            },
            lsp_context.as_deref(),
            None,
            Some(&original_cand.diff),
            Some(feedback),
            strategy,
            temp,
            cfg.max_tokens_patch,
            cfg.worker_thinking,
        )
    };
    let (ops, comp) = match resolved {
        EditMode::WholeFile => router
            .deep
            .generate_whole_file(
                task,
                plan,
                &snapshots,
                focused_map,
                if repo_lessons.is_empty() {
                    None
                } else {
                    Some(repo_lessons.as_str())
                },
                lsp_context.as_deref(),
                None,
                Some(&original_cand.diff),
                Some(feedback),
                strategy,
                temp,
                cfg.max_tokens_patch,
                cfg.worker_thinking,
            )
            .map_err(|e| (e, None))?,
        EditMode::Region => {
            let (target_path, base_body) = &snapshots[0];
            match region::task_region(
                target_path,
                base_body,
                task,
                Some(feedback),
                cfg.max_tokens_patch,
            ) {
                Ok(reg) => router
                    .deep
                    .generate_region_edit(
                        base_body,
                        &reg,
                        task,
                        plan,
                        focused_map,
                        if repo_lessons.is_empty() {
                            None
                        } else {
                            Some(repo_lessons.as_str())
                        },
                        lsp_context.as_deref(),
                        None,
                        Some(&original_cand.diff),
                        Some(feedback),
                        strategy,
                        temp,
                        cfg.max_tokens_patch,
                        cfg.worker_thinking,
                    )
                    .map_err(|e| (e, None))?,
                Err(_) => patch().map_err(|e| (e, None))?,
            }
        }
        EditMode::SearchReplace | EditMode::Auto => patch().map_err(|e| (e, None))?,
    };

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

    let touched = sandbox.apply_ops(&ops).map_err(|e| (e, None))?;
    let (diff, ores, lineage) = verification::candidate(
        cfg,
        &sandbox,
        repo_root,
        &base_snap.commit_hash,
        &base_snap.tree_hash,
        oracle_cmd,
        &touched,
        tdd_ops.as_deref(),
        Some((repair_rev, Some(parent_rev))),
    )
    .map_err(|e| (e, None))?;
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
        return Err((
            format!("repaired candidate failed oracle: {}", ores.summary),
            Some(lineage),
        ));
    }
    if diff.trim().is_empty() {
        return Err(("repaired candidate produced empty diff".to_string(), Some(lineage)));
    }
    // R4: Reject post-audit repairs that modify test files or inline #[cfg(test)] regions.
    if let Err(v) = finalize::check_no_test_edits(&touched, &diff, &snapshots) {
        bb.log_audit(
            run_id,
            &agent_str,
            "no_test_edits",
            Some(&touched.join(",")),
            "rejected",
            &v.detail,
        );
        return Err((format!("[{}] {}", v.pin, v.detail), Some(lineage)));
    }

    println!(
        "  [{agent_str}] PASS post-gate repair oracle (warnings={}, cached_tok={}, {}ms)",
        ores.warning_count, comp.cached_tokens, ores.duration_ms
    );

    Ok((
        CandidateReport {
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
        },
        lineage,
    ))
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
    let out = Command::new("git")
        .args(["rev-parse", "HEAD"])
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
