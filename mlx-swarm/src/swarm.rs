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
use crate::finalize::{self, AuditOutcome, OracleKind, ProposedPatch};
use crate::lsp::HeadlessLsp;
use crate::memory::{RepoMemory, SharedScratchpad};
use crate::mlx::TaskPlan;
use crate::oracle;
use crate::region::{self, EditMode};
use crate::router::SwarmRouter;
use crate::worktree::{self, TreeSnapshot, WorktreeSandbox};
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
    cfg.validate_jev_host()?;
    if cfg.deep_decompose {
        execute_deep_swarm(cfg, task, explicit_files)
    } else {
        execute_single_stage(cfg, task, explicit_files, None, None)
    }
}

/// Meso Multi-Milestone Deep Swarm:
/// Decomposes a complex task into 2–4 sequential verifiable milestones on an isolated staging
/// worktree, carries `milestone_handoff` notes forward, keeps telemetry/blackboard under the
/// real `repo_root` (F11), runs fail-closed finalization, and records the run.
pub fn execute_deep_swarm(
    cfg: &SwarmConfig,
    task: &str,
    explicit_files: &[String],
) -> Result<SwarmOutcome, String> {
    let t0 = Instant::now();
    let run_id = format!("run-{}-{}", blackboard::unix_now(), std::process::id());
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

    let graph = RepoGraph::index(&repo_root)?;
    let initial_map = graph.render_map_for_task(task, explicit_files, cfg.repo_map_chars);
    let router = SwarmRouter::from_config(cfg);

    let decomposer_id = AgentId::role(&run_id, "decomposer");
    println!("[swarm {run_id}] Meso Decomposer splitting task into sequential milestones...");
    let milestones = match router.deep.decompose_milestones(
        task,
        explicit_files,
        &initial_map,
        if lessons.is_empty() { None } else { Some(&lessons) },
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
        Ok(_) => {
            println!("[swarm {run_id}] Task is atomic (1 milestone) — running standard swarm.");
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
            return execute_single_stage(cfg, task, explicit_files, None, None);
        }
    };

    // Isolate all milestone mutations inside a staging worktree rooted at the exact working-tree snapshot (F2)
    let staging = WorktreeSandbox::create_at_ref(&repo_root, "staging-deep", &base_snap.commit_hash)?;
    let base_head = git_rev_parse_head(staging.dir())?;
    let shared_handoff = Arc::new(SharedScratchpad::new());

    let mut last_outcome: Option<SwarmOutcome> = None;
    let mut total_jev_cost = 0.0;
    let mut all_changed_paths: Vec<String> = Vec::new();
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

        let m_out = execute_single_stage(
            &stage_cfg,
            &m_task,
            &m_files,
            Some(&m.id),
            Some(Arc::clone(&shared_handoff)),
        )?;
        total_jev_cost += m_out.jev_cost_usd;
        total_repair_turns += m_out.candidates.iter().map(|c| c.attempts).sum::<usize>();

        let Some(ref diff) = m_out.winning_diff else {
            return Err(format!(
                "Deep swarm halted at milestone {} ({}): no candidate passed verification",
                m.id, m.goal
            ));
        };

        worktree::apply_diff_to_repo(staging.dir(), diff)?;
        git_commit_staging(staging.dir(), &format!("mlx-swarm milestone {}", m.id))?;

        for f in &m_files {
            if !all_changed_paths.contains(f) {
                all_changed_paths.push(f.clone());
            }
        }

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
    let changed_from_git = git_changed_paths_range(staging.dir(), &base_head, "HEAD");
    if !changed_from_git.is_empty() {
        all_changed_paths = changed_from_git;
    }
    staging.cleanup();

    let mut final_out = last_outcome.ok_or("no milestones executed")?;
    final_out.run_id = run_id.clone();
    final_out.winning_diff = Some(cumulative_diff.clone());
    final_out.jev_cost_usd = total_jev_cost;
    final_out.base_tree_hash = base_snap.tree_hash.clone();

    // Mechanical pins on cumulative diff
    let proposed = ProposedPatch {
        base_tree_hash: base_snap.tree_hash.clone(),
        diff: cumulative_diff.clone(),
        changed_paths: all_changed_paths.clone(),
        oracle_kind: OracleKind::TestsPassed,
        oracle_passed: !cumulative_diff.trim().is_empty(),
        tests_before: None,
        tests_after: None,
    };
    let verified_res = finalize::verify_mechanical_pins(proposed, &[]);
    let pin_violations: Vec<String> = match &verified_res {
        Ok(_) => Vec::new(),
        Err(vs) => vs.iter().map(|v| format!("[{}] {}", v.pin, v.detail)).collect(),
    };

    // Fail-closed cumulative audit (F1)
    let audit = if cfg.enable_auditor && !cumulative_diff.trim().is_empty() {
        let auditor_id = AgentId::role(&run_id, "auditor");
        println!("[swarm {run_id}] Auditing cumulative multi-milestone diff...");
        match router.deep.audit_diff(
            task,
            &final_out.plan.invariants,
            &cumulative_diff,
            "All sequential milestones verified by oracle",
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
                        &format!("deep cumulative diff applied (audit={})", approved.audit.label()),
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
        total_workers: cfg.workers,
        total_repair_turns,
        elapsed_s: final_out.elapsed_s,
        jev_cost_usd: total_jev_cost,
        applied,
        patch_file: Some(ppath.display().to_string()),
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
    let run_id = format!("run-{}-{}", blackboard::unix_now(), std::process::id());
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
    let graph = RepoGraph::index(&repo_root)?;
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
    let baseline_tests = {
        let base_wt = WorktreeSandbox::create_at_ref(&repo_root, "baseline", &base_snap.commit_hash)?;
        let res = oracle::run_oracle(base_wt.dir(), &oracle_cmd, cfg.oracle_timeout_s);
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
                b.test_count
            }
            Err(e) => {
                println!("[swarm {run_id}] Baseline oracle error: {e}");
                None
            }
        }
    };

    let router = Arc::new(SwarmRouter::from_config(cfg));
    let judge: Arc<Box<dyn DecisionEngine>> = Arc::new(decision::build_decision_engine(cfg));

    // Dynamic Auto-Tier Routing via Jev 1.16 / Deterministic router
    let mut use_fast_implementer = false;
    if cfg.auto_tier && cfg.fast_attempts > 0 && router.fast_available {
        if let Ok(route) = judge.route_task(task, explicit_files.len()) {
            use_fast_implementer = route.use_fast_tier;
            bb.log_audit(
                &run_id,
                &AgentId::role(&run_id, "router").canonical(),
                "route_tier",
                None,
                if use_fast_implementer { "fast_tier" } else { "deep_tier" },
                &format!("conf={:.2} multi_file={}", route.confidence, route.needs_multi_file_plan),
            );
        }
    }

    println!(
        "[swarm {run_id}] Deep: {} | Fast: {} ({}) | Active: {} | EditMode: {:?} | Judge: {}",
        router.deep.model,
        router.fast.model,
        if router.fast_available { "2-tier" } else { "1-tier" },
        if use_fast_implementer { "FAST" } else { "DEEP" },
        cfg.edit_mode,
        judge.name()
    );

    // Stage 1: Architect Planner (using task-relevance scored repo map + macro lessons)
    let initial_map = graph.render_map_for_task(task, explicit_files, cfg.repo_map_chars);
    let arch_id = AgentId::role(&run_id, "architect");
    let plan = if cfg.enable_planner {
        println!("[swarm {run_id}] Stage 1: Architect ({arch_id}) planning contract...");
        match router.deep.plan_task(
            task,
            explicit_files,
            &initial_map,
            if repo_lessons.is_empty() { None } else { Some(&repo_lessons) },
            cfg.max_tokens_plan,
        ) {
            Ok(p) => {
                bb.log_event(
                    &run_id,
                    None,
                    "planner",
                    "ok",
                    &format!("files={:?} invariants={}", p.target_files, p.invariants.len()),
                );
                bb.log_audit(
                    &run_id,
                    &arch_id.canonical(),
                    "plan_contract",
                    Some(&p.target_files.join(",")),
                    "ok",
                    &format!("complexity={} invariants={}", p.complexity, p.invariants.len()),
                );
                p
            }
            Err(e) => {
                println!("[swarm {run_id}] Architect planner fallback ({e})");
                bb.log_event(&run_id, None, "planner", "fallback", &e);
                bb.log_audit(&run_id, &arch_id.canonical(), "plan_contract", None, "fallback", &e);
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

    if plan.target_files.is_empty() {
        return Err(
            "no target files identified (pass --file <path> or enable planner on a non-empty repo)"
                .to_string(),
        );
    }

    let focused_map = Arc::new(graph.render_map_for_task(
        task,
        &plan.target_files,
        cfg.repo_map_chars,
    ));

    let lsp_context = if cfg.enable_lsp {
        gather_lsp_context(&repo_root, &graph, &plan.target_files, cfg.lsp_bin.as_deref())
    } else {
        None
    };
    let lsp_context = Arc::new(lsp_context);

    // Stage 2: Optional Red-Team TDD pre-patch
    let tdd_ops = if cfg.enable_tdd {
        let tdd_id = AgentId::role(&run_id, "red-team");
        println!("[swarm {run_id}] Stage 2: Red-Team ({tdd_id}) generating tests...");
        let snapshots = read_snapshots(&repo_root, &plan.target_files);
        match router
            .deep
            .write_red_team_tests(task, &plan, &snapshots, cfg.max_tokens_patch)
        {
            Ok(ops) => {
                bb.log_event(
                    &run_id,
                    None,
                    "red_team_tdd",
                    "ok",
                    &format!("generated {} test patch ops", ops.len()),
                );
                bb.log_audit(
                    &run_id,
                    &tdd_id.canonical(),
                    "red_team_tests",
                    Some(&plan.target_files.join(",")),
                    "ok",
                    &format!("ops={}", ops.len()),
                );
                Some(Arc::new(ops))
            }
            Err(e) => {
                println!("[swarm {run_id}] Red-Team TDD skipped ({e})");
                bb.log_event(&run_id, None, "red_team_tdd", "skipped", &e);
                None
            }
        }
    } else {
        None
    };

    // Stage 3: Escalation ladder — default to conservative N=1 on localized single-file tasks,
    // escalating to remaining workers only if Wave 1 fails to pass.
    let use_ladder = !cfg.workers_explicit && explicit_files.len() == 1 && cfg.workers > 1;
    let wave1_workers = if use_ladder { 1 } else { cfg.workers };

    println!(
        "[swarm {run_id}] Stage 3: Launching {} worktree worker(s) (max_repairs={}, quorum={}, ladder={})...",
        wave1_workers,
        cfg.max_repairs,
        if cfg.quorum == 0 { "all".to_string() } else { cfg.quorum.to_string() },
        use_ladder
    );

    let passing_counter = Arc::new(AtomicUsize::new(0));
    let mut candidates = run_worker_wave(
        0..wave1_workers,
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
        &focused_map,
        &lsp_context,
        task,
        &oracle_cmd,
        &run_id,
        milestone_tag,
        use_fast_implementer,
        &tdd_ops,
        &passing_counter,
    )?;

    if use_ladder && passing_counter.load(Ordering::Relaxed) == 0 && cfg.workers > 1 {
        println!(
            "[swarm {run_id}] Stage 3b: Escalating to {} additional parallel workers (Wave 2)...",
            cfg.workers - 1
        );
        let wave2 = run_worker_wave(
            1..cfg.workers,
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
            &focused_map,
            &lsp_context,
            task,
            &oracle_cmd,
            &run_id,
            milestone_tag,
            false, // Escalate Wave 2 to Deep tier
            &tdd_ops,
            &passing_counter,
        )?;
        candidates.extend(wave2);
    }
    candidates.sort_by_key(|c| c.id);

    // Stage 4: Decision Engine Best-of-N Judging (with strict F12 validation)
    let judge_id = AgentId::role(&run_id, "judge");
    let mut verdict = judge.pick_winner(task, &plan.invariants, &candidates)?;
    verdict.winner_id = decision::validate_or_fallback_winner(verdict.winner_id, &candidates);

    bb.log_event(
        &run_id,
        verdict.winner_id,
        "judge",
        if verdict.winner_id.is_some() { "selected" } else { "none" },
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
        if verdict.winner_id.is_some() { "selected" } else { "none" },
        &format!("engine={} conf={:.2} decision={:?}", verdict.engine, verdict.confidence, verdict.merge_decision),
    );

    let winning_cand = verdict
        .winner_id
        .and_then(|wid| candidates.iter().find(|c| c.id == wid))
        .cloned();
    let mut winning_diff = winning_cand.as_ref().map(|c| c.diff.clone());

    // Stage 4.5: Mechanical Pins Verification (`ProposedPatch` -> `VerifiedPatch`)
    let allowed_scope: Vec<String> = if !explicit_files.is_empty() && !cfg.enable_tdd {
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
                let msgs: Vec<String> = vs.iter().map(|v| format!("[{}] {}", v.pin, v.detail)).collect();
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
        match router.deep.audit_diff(
            task,
            &plan.invariants,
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
                println!("[swarm {run_id}] Auditor unavailable ({e}) — failing closed.");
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

    // Stage 5.5: Post-Audit / Post-Jev-Reject 1-Turn Deep Repair Loop (v0.5.0)
    // When a candidate passes the real oracle & all 4 mechanical pins but is vetoed by the
    // Adversarial Auditor or rejected by Jev 1.16, feed the exact findings into 1 targeted
    // Deep-tier repair turn and re-verify through the full fail-closed trust boundary.
    let mut post_audit_repair_turns: usize = 0;
    if let (Some(ref cand), Some(_)) = (&winning_cand, &verified_patch) {
        if let Some(feedback) = format_post_audit_feedback(
            &audit,
            verdict.merge_decision,
            verdict.safe_to_merge_prob,
        ) {
            post_audit_repair_turns = 1;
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
                Ok(repaired_cand) => {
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
                                            &format!("risk={} findings={:?}", av.risk_level, av.findings),
                                        );
                                        bb.log_audit(
                                            &run_id,
                                            &auditor_id.canonical(),
                                            "audit_diff_repaired",
                                            Some(&format!("worker-{}", cand.id)),
                                            outcome.label(),
                                            &format!("risk={} findings={:?}", av.risk_level, av.findings),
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

                            if let Ok(repaired_verdict) = judge.pick_winner(
                                task,
                                &plan.invariants,
                                std::slice::from_ref(&repaired_cand),
                            ) {
                                verdict.merge_decision = repaired_verdict.merge_decision;
                                verdict.confidence = repaired_verdict.confidence;
                                verdict.safe_to_merge_prob = repaired_verdict.safe_to_merge_prob;
                                bb.log_audit(
                                    &run_id,
                                    &judge_id.canonical(),
                                    "rejudge_repaired",
                                    Some(&format!("worker-{}", cand.id)),
                                    &format!("{:?}", verdict.merge_decision),
                                    &format!("conf={:.2} safe={:.2}", verdict.confidence, verdict.safe_to_merge_prob),
                                );
                            }

                            winning_diff = Some(repaired_cand.diff.clone());
                            verified_patch = Some(repaired_vp);
                            audit = repaired_audit;
                            bb.log_audit(
                                &run_id,
                                &repair_id.canonical(),
                                "audit_repair",
                                Some(&repaired_cand.changed_paths.join(",")),
                                audit.label(),
                                &format!("re-verified oracle+pins; merge={:?}", verdict.merge_decision),
                            );
                        }
                        Err(vs) => {
                            let msgs: Vec<String> =
                                vs.iter().map(|v| format!("[{}] {}", v.pin, v.detail)).collect();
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
                    }
                }
                Err(e) => {
                    println!(
                        "[swarm {run_id}] Stage 5.5: Post-gate repair unsuccessful ({e}) — keeping fail-closed state."
                    );
                    bb.log_event(&run_id, Some(cand.id), "audit_repair", "failed", &e);
                    bb.log_audit(&run_id, &repair_id.canonical(), "audit_repair", None, "failed", &e);
                }
            }
        }
    }

    // Stage 6: Atomic pinned patch export, fail-closed `--apply`, & Macro Lesson Reflection
    let mut patch_file: Option<PathBuf> = None;
    let mut applied = false;
    let mut solved = false;

    if let Some(ref diff) = winning_diff {
        let out_dir = resolve_under(&repo_root, &cfg.patch_out_dir);
        let ppath = out_dir.join(format!("{run_id}.patch"));
        let _patch_lease = leases.acquire(
            ppath.display().to_string(),
            &coord_id,
            LeaseMode::Write,
        )?;
        let pinned_patch = finalize::format_pinned_patch(&base_snap.tree_hash, diff);
        custody::atomic_write(&ppath, pinned_patch.as_bytes())?;
        patch_file = Some(ppath.clone());

        let jev_blocks_apply = verdict.merge_decision == MergeDecision::Reject
            || (verdict.merge_decision == MergeDecision::Undecided && !cfg.enable_auditor);

        if let Some(vp) = verified_patch {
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

        // Macro Reflection: ONLY capture lessons from verified + audit-approved solves (F1/F16)
        let notes_summary = scratchpad.render_all(1200);
        if solved && audit.allows_lesson_capture() && !notes_summary.is_empty() && milestone_tag.is_none() {
            let reflector_id = AgentId::role(&run_id, "reflector");
            if let Ok(Some(lesson)) = router.fast.distill_lesson(task, diff, &notes_summary) {
                let _ = repo_mem.add_lesson(&reflector_id.canonical(), &plan.target_files, &lesson);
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
) -> Result<Vec<CandidateReport>, String> {
    let plan_arc = Arc::new(plan.clone());
    let task_arc = Arc::new(task.to_string());
    let oracle_arc = Arc::new(oracle_cmd.to_string());
    let run_id_arc = Arc::new(run_id.to_string());
    let base_commit_arc = Arc::new(base_snap.commit_hash.clone());
    let quorum = cfg.quorum;
    let milestone_owned = milestone_tag.map(|s| s.to_string());

    let mut handles = Vec::new();
    for worker_id in worker_ids {
        let repo = repo_root.to_path_buf();
        let base_commit = Arc::clone(&base_commit_arc);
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
        let oracle_timeout_s = cfg.oracle_timeout_s;
        let edit_mode = cfg.edit_mode;
        let worker_thinking = cfg.worker_thinking;
        let strategy = WORKER_STRATEGIES[worker_id % WORKER_STRATEGIES.len()].to_string();

        handles.push(thread::spawn(move || -> CandidateReport {
            let agent_id = AgentId::worker(run_s.as_str(), worker_id, m_tag.as_deref());
            let agent_str = agent_id.canonical();

            let sandbox = match WorktreeSandbox::create_at_ref(&repo, &format!("w{worker_id}"), &base_commit) {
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

            let mut last_error: Option<String> = None;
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
                    use_fast_implementer && worker_id == 0, fast_attempts, max_repairs, attempt,
                );
                let tier = if fast { "FAST" } else { "DEEP" };
                println!("  [{agent_str}] attempt {attempt}/{max_repairs} tier={tier}");
                report.attempts = attempt;
                if let Err(e) = sandbox.reset_hard() {
                    report.oracle_summary = e;
                    break;
                }
                if let Some(ref ops) = tdd_ops {
                    let _ = sandbox.apply_ops(ops);
                }

                let snapshots = read_snapshots(sandbox.dir(), &plan.target_files);
                let peer_notes = scratchpad.render_for_worker(worker_id, 900);

                let resolved = edit_mode.for_targets(&snapshots, max_tokens_patch);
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
                    &strategy,
                    temp,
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
                        &strategy,
                        temp,
                        max_tokens_patch,
                        worker_thinking,
                    ),
                    EditMode::Region => {
                        let (target_path, base_body) = &snapshots[0];
                        match region::extract_region(target_path, base_body, 0, 120, 20) {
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
                                &strategy,
                                temp,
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
                                // F5: Capture diff strictly from touched paths BEFORE or AFTER oracle (never sweeping build artifacts)
                                match oracle::run_oracle(sandbox.dir(), &oracle_s, oracle_timeout_s) {
                                    Ok(ores) => {
                                        let diff = sandbox.diff_paths(&touched).unwrap_or_default();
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
                        bb.log_event(&run_s, Some(worker_id), "implementer", "gen_fail", &e);
                        bb.log_audit(&run_s, &agent_str, "generate_patch", None, "fail", &e);
                        report.oracle_summary = e.clone();
                        last_error = Some(e);
                    }
                }
            }

            sandbox.cleanup();
            report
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
) -> Result<CandidateReport, String> {
    let agent_id = AgentId::role(run_id, "audit-repair");
    let agent_str = agent_id.canonical();
    let sandbox = WorktreeSandbox::create_at_ref(repo_root, "audit-repair", &base_snap.commit_hash)?;
    let _wt_lease = leases.acquire(
        format!("worktree:{}", sandbox.dir().display()),
        &agent_id,
        LeaseMode::Write,
    )?;

    if let Some(ref ops) = tdd_ops {
        let _ = sandbox.apply_ops(ops);
    }

    let snapshots = read_snapshots(sandbox.dir(), &plan.target_files);
    let strategy = "Fix every adversarial audit finding and edge-case invariant while keeping all tests passing; always fail closed on missing or invalid state.";
    let temp = 0.15;
    let resolved = cfg.edit_mode.for_targets(&snapshots, cfg.max_tokens_patch);

    let patch = || {
        router.deep.generate_patch(
            task,
            plan,
            &snapshots,
            focused_map,
            if repo_lessons.is_empty() { None } else { Some(repo_lessons.as_str()) },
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
        EditMode::WholeFile => router.deep.generate_whole_file(
            task,
            plan,
            &snapshots,
            focused_map,
            if repo_lessons.is_empty() { None } else { Some(repo_lessons.as_str()) },
            lsp_context.as_deref(),
            None,
            Some(&original_cand.diff),
            Some(feedback),
            strategy,
            temp,
            cfg.max_tokens_patch,
            cfg.worker_thinking,
        )?,
        EditMode::Region => {
            let (target_path, base_body) = &snapshots[0];
            match region::extract_region(target_path, base_body, 0, 120, 20) {
                Ok(reg) => router.deep.generate_region_edit(
                    base_body,
                    &reg,
                    task,
                    plan,
                    focused_map,
                    if repo_lessons.is_empty() { None } else { Some(repo_lessons.as_str()) },
                    lsp_context.as_deref(),
                    None,
                    Some(&original_cand.diff),
                    Some(feedback),
                    strategy,
                    temp,
                    cfg.max_tokens_patch,
                    cfg.worker_thinking,
                )?,
                Err(_) => patch()?,
            }
        }
        EditMode::SearchReplace | EditMode::Auto => patch()?,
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

    let touched = sandbox.apply_ops(&ops)?;
    let ores = oracle::run_oracle(sandbox.dir(), oracle_cmd, cfg.oracle_timeout_s)?;
    let diff = sandbox.diff_paths(&touched)?;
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
        return Err(format!("repaired candidate failed oracle: {}", ores.summary));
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

fn read_snapshots(root: &Path, rel_files: &[String]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for rel in rel_files {
        let full = root.join(rel);
        let body = fs::read_to_string(&full).unwrap_or_else(|_| String::new());
        out.push((rel.clone(), body));
    }
    out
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
    let _ = Command::new("git")
        .args(["add", "-A", "--", ".", ":!.mlx-swarm"])
        .current_dir(dir)
        .output();
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=mlx-swarm",
            "-c",
            "user.email=swarm@local",
            "commit",
            "--allow-empty",
            "-m",
            msg,
        ])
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
) -> Option<String> {
    let first_rel = target_files.first()?;
    let idx = graph.files.get(first_rel)?;
    let bin = explicit_bin.unwrap_or_else(|| HeadlessLsp::default_binary(idx.language));
    let mut lsp = HeadlessLsp::start(bin, repo_root).ok()?;
    let abs = repo_root.join(first_rel);
    lsp.open_file(&abs, idx.language.lsp_id()).ok()?;

    let mut notes = Vec::new();
    for sym in idx.symbols.iter().take(6) {
        let line0 = sym.line.saturating_sub(1) as u32;
        if let Ok(Some(hover)) = lsp.hover(&abs, line0, 4) {
            let compact = hover.lines().take(3).collect::<Vec<_>>().join(" | ");
            notes.push(format!("{first_rel}:L{} -> {compact}", sym.line));
        }
    }
    lsp.shutdown();
    if notes.is_empty() {
        None
    } else {
        Some(notes.join("\n"))
    }
}
