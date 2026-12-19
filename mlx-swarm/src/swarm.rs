//! Macro–Meso–Micro Multi-Role Swarm Orchestrator with Auditable Agent Custody:
//! - Macro: `RepoMemory` (`.mlx-swarm/lessons.jsonl`) loads relevant prior repo lessons
//!   and distills new verified lessons after each solved run; `AgentId` + `audit_log`
//!   give full chronological attribution for every role & worker.
//! - Meso: Optional `--deep` Milestone Decomposer breaks complex tasks into 2–4 sequential,
//!   oracle-verified milestones on an isolated staging `git worktree`, passing
//!   `milestone_handoff` notes between stages and exporting one clean cumulative diff.
//! - Micro: Parallel N-worker `git worktree` Implementer Swarm with KV-cache prefix alignment,
//!   live `SharedScratchpad` cross-worker dead-end/discovery sharing, Jev 1.16 auto-tier
//!   routing + convergence circuit-breaker, early-stop `quorum`, Adversarial Auditor
//!   gate, atomic patch export, and OS-kernel `flock` guarded `--apply`.

use crate::blackboard::{self, Blackboard, RunSummaryRecord};
use crate::cartographer::RepoGraph;
use crate::config::SwarmConfig;
use crate::custody::{self, AgentId, LeaseManager, LeaseMode};
use crate::decision::{self, CandidateReport, DecisionEngine};
use crate::lsp::HeadlessLsp;
use crate::memory::{RepoMemory, SharedScratchpad};
use crate::mlx::{AuditVerdict, TaskPlan};
use crate::oracle;
use crate::router::SwarmRouter;
use crate::worktree::{self, WorktreeSandbox};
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
    pub audit: Option<AuditVerdict>,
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
    if cfg.deep_decompose {
        execute_deep_swarm(cfg, task, explicit_files)
    } else {
        execute_single_stage(cfg, task, explicit_files, None, None)
    }
}

/// Meso Multi-Milestone Deep Swarm:
/// Decomposes a complex task into 2–4 sequential verifiable milestones on an isolated staging
/// worktree, carries `milestone_handoff` notes forward, audits the cumulative diff, and writes
/// one clean unified patch artifact.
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

    // Isolate all milestone mutations inside a staging worktree so the user's repo stays untouched
    let staging = WorktreeSandbox::create(&repo_root, "staging-deep")?;
    let base_head = git_rev_parse_head(staging.dir())?;
    let shared_handoff = Arc::new(SharedScratchpad::new());

    let mut last_outcome: Option<SwarmOutcome> = None;
    let mut total_jev_cost = 0.0;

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

        let Some(ref diff) = m_out.winning_diff else {
            return Err(format!(
                "Deep swarm halted at milestone {} ({}): no candidate passed verification",
                m.id, m.goal
            ));
        };

        worktree::apply_diff_to_repo(staging.dir(), diff)?;
        git_commit_staging(staging.dir(), &format!("mlx-swarm milestone {}", m.id))?;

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
    staging.cleanup();

    let mut final_out = last_outcome.ok_or("no milestones executed")?;
    final_out.run_id = run_id.clone();
    final_out.winning_diff = Some(cumulative_diff.clone());
    final_out.jev_cost_usd = total_jev_cost;

    // Audit the full cumulative diff
    if cfg.enable_auditor && !cumulative_diff.trim().is_empty() {
        let auditor_id = AgentId::role(&run_id, "auditor");
        println!("[swarm {run_id}] Auditing cumulative multi-milestone diff...");
        if let Ok(av) = router.deep.audit_diff(
            task,
            &final_out.plan.invariants,
            &cumulative_diff,
            "All sequential milestones verified by oracle",
            cfg.max_tokens_audit,
        ) {
            bb.log_audit(
                &run_id,
                &auditor_id.canonical(),
                "audit_cumulative",
                None,
                if av.approved { "approved" } else { "vetoed" },
                &format!("risk={} findings={:?}", av.risk_level, av.findings),
            );
            final_out.audit = Some(av);
        }
    }

    let out_dir = resolve_under(&repo_root, &cfg.patch_out_dir);
    let ppath = out_dir.join(format!("{run_id}-deep.patch"));
    custody::atomic_write(&ppath, cumulative_diff.as_bytes())?;
    final_out.patch_file = Some(ppath);

    let auditor_ok = final_out.audit.as_ref().is_none_or(|a| a.approved);
    if cfg.apply_winner && auditor_ok {
        worktree::apply_diff_to_repo(&repo_root, &cumulative_diff)?;
        final_out.applied = true;
    }

    final_out.elapsed_s = t0.elapsed().as_secs_f64();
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

    // Stage 0: Cartographer indexing
    let graph = RepoGraph::index(&repo_root)?;
    let dominant_lang = graph.dominant_language();
    let oracle_cmd = cfg
        .oracle_cmd
        .clone()
        .unwrap_or_else(|| oracle::detect_default_oracle(&repo_root, dominant_lang));

    println!(
        "[swarm {run_id}] Indexed {} source files | Oracle: `{oracle_cmd}` | Repo lessons: {}",
        graph.files.len(),
        if repo_lessons.is_empty() { 0 } else { repo_lessons.lines().count() }
    );

    let router = Arc::new(SwarmRouter::from_config(cfg));
    let judge: Arc<Box<dyn DecisionEngine>> = Arc::new(decision::build_decision_engine(cfg));

    // Dynamic Auto-Tier Routing via Jev 1.16 / Deterministic router
    let mut use_fast_implementer = false;
    if cfg.auto_tier && router.fast_available {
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
        "[swarm {run_id}] Deep: {} | Fast: {} ({}) | Active Implementer: {} | Judge: {}",
        router.deep.model,
        router.fast.model,
        if router.fast_available { "2-tier" } else { "1-tier" },
        if use_fast_implementer { "FAST" } else { "DEEP" },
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

    // Re-render focused 1-hop dependency cone + task-relevant symbols around planned target files
    let focused_map = Arc::new(graph.render_map_for_task(
        task,
        &plan.target_files,
        cfg.repo_map_chars,
    ));

    // Optional Headless LSP grounding on first target file's primary symbols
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

    // Stage 3: Parallel N-worker git worktree Implementer Swarm
    println!(
        "[swarm {run_id}] Stage 3: Launching {} parallel worktree workers (max_repairs={}, quorum={})...",
        cfg.workers,
        cfg.max_repairs,
        if cfg.quorum == 0 { "all".to_string() } else { cfg.quorum.to_string() }
    );

    let plan_arc = Arc::new(plan.clone());
    let task_arc = Arc::new(task.to_string());
    let oracle_arc = Arc::new(oracle_cmd.clone());
    let run_id_arc = Arc::new(run_id.clone());
    let passing_counter = Arc::new(AtomicUsize::new(0));
    let quorum = cfg.quorum;
    let milestone_owned = milestone_tag.map(|s| s.to_string());

    let mut handles = Vec::with_capacity(cfg.workers);
    for worker_id in 0..cfg.workers {
        let repo = repo_root.clone();
        let router = Arc::clone(&router);
        let judge = Arc::clone(&judge);
        let bb = Arc::clone(&bb);
        let leases = Arc::clone(&leases);
        let scratchpad = Arc::clone(&scratchpad);
        let repo_lessons = Arc::clone(&repo_lessons);
        let plan = Arc::clone(&plan_arc);
        let focused_map = Arc::clone(&focused_map);
        let lsp_ctx = Arc::clone(&lsp_context);
        let task_s = Arc::clone(&task_arc);
        let oracle_s = Arc::clone(&oracle_arc);
        let run_s = Arc::clone(&run_id_arc);
        let passing_counter = Arc::clone(&passing_counter);
        let tdd_ops = tdd_ops.clone();
        let m_tag = milestone_owned.clone();
        let temp = cfg.temperature_for_worker(worker_id);
        let max_repairs = cfg.max_repairs;
        let max_tokens_patch = cfg.max_tokens_patch;
        let oracle_timeout_s = cfg.oracle_timeout_s;
        let strategy = WORKER_STRATEGIES[worker_id % WORKER_STRATEGIES.len()].to_string();

        handles.push(thread::spawn(move || -> CandidateReport {
            let agent_id = AgentId::worker(run_s.as_str(), worker_id, m_tag.as_deref());
            let agent_str = agent_id.canonical();

            let sandbox = match WorktreeSandbox::create(&repo, &format!("w{worker_id}")) {
                Ok(sb) => sb,
                Err(e) => {
                    bb.log_audit(&run_s, &agent_str, "worktree_create", None, "error", &e);
                    return CandidateReport {
                        id: worker_id,
                        temperature: temp,
                        attempts: 0,
                        passed_oracle: false,
                        warning_count: 0,
                        error_count: 1,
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
            let mut prev_raw_error: Option<String> = None;
            let mut report = CandidateReport {
                id: worker_id,
                temperature: temp,
                attempts: 0,
                passed_oracle: false,
                warning_count: 0,
                error_count: 0,
                diff: String::new(),
                oracle_summary: String::new(),
                pruned_reason: None,
            };

            let impl_client = if use_fast_implementer {
                &router.fast
            } else {
                &router.deep
            };

            for attempt in 1..=max_repairs {
                // Early-stop quorum check before burning another MLX generation turn
                if quorum > 0 && passing_counter.load(Ordering::Relaxed) >= quorum {
                    let msg = format!("quorum ({quorum}) already reached by peers");
                    report.pruned_reason = Some(msg.clone());
                    bb.log_audit(&run_s, &agent_str, "quorum_stop", None, "pruned", &msg);
                    break;
                }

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

                match impl_client.generate_patch(
                    &task_s,
                    &plan,
                    &snapshots,
                    &focused_map,
                    if repo_lessons.is_empty() { None } else { Some(&repo_lessons) },
                    lsp_ctx.as_deref(),
                    if peer_notes.is_empty() { None } else { Some(&peer_notes) },
                    last_error.as_deref(),
                    &strategy,
                    temp,
                    max_tokens_patch,
                ) {
                    Ok((ops, comp)) => {
                        bb.log_event(
                            &run_s,
                            Some(worker_id),
                            "implementer",
                            "generated",
                            &format!(
                                "attempt={attempt} ops={} tok={}/{} ms={}",
                                ops.len(),
                                comp.prompt_tokens,
                                comp.completion_tokens,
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
                                match oracle::run_oracle(sandbox.dir(), &oracle_s, oracle_timeout_s) {
                                    Ok(ores) => {
                                        let diff = sandbox.diff().unwrap_or_default();
                                        report.passed_oracle = ores.passed;
                                        report.warning_count = ores.warning_count;
                                        report.error_count = ores.error_count;
                                        report.diff = diff;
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
                                                    "Verified passing solution on attempt {attempt} modifying {:?} (warnings={})",
                                                    touched, ores.warning_count
                                                ),
                                            );
                                            println!(
                                                "  [{agent_str} | T={temp:.2}] PASS on attempt {attempt}/{max_repairs} (warnings={}, {}ms)",
                                                ores.warning_count, ores.duration_ms
                                            );
                                            break;
                                        }

                                        // Share dead-end immediately so peers don't hit the same wall
                                        let short_err: String = ores.summary.chars().take(180).collect();
                                        scratchpad.post(
                                            Some(worker_id),
                                            &agent_str,
                                            "dead_end",
                                            format!("Attempt {attempt} failed oracle: {short_err}"),
                                        );
                                        println!(
                                            "  [{agent_str} | T={temp:.2}] FAIL on attempt {attempt}/{max_repairs} (errors={})",
                                            ores.error_count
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
                                            prev_raw_error = Some(ores.summary.clone());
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

    let mut candidates = Vec::with_capacity(cfg.workers);
    for h in handles {
        match h.join() {
            Ok(rep) => candidates.push(rep),
            Err(_) => return Err("worker thread panicked".to_string()),
        }
    }
    candidates.sort_by_key(|c| c.id);

    // Stage 4: Decision Engine Best-of-N Judging
    let judge_id = AgentId::role(&run_id, "judge");
    let verdict = judge.pick_winner(task, &plan.invariants, &candidates)?;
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
            "engine={} conf={:.2} safe={:.2}",
            verdict.engine, verdict.confidence, verdict.safe_to_merge_prob
        ),
    );
    bb.log_audit(
        &run_id,
        &judge_id.canonical(),
        "pick_winner",
        verdict.winner_id.map(|w| format!("worker-{w}")).as_deref(),
        if verdict.winner_id.is_some() { "selected" } else { "none" },
        &format!("engine={} conf={:.2}", verdict.engine, verdict.confidence),
    );

    let winning_diff = verdict.winner_id.and_then(|wid| {
        candidates
            .iter()
            .find(|c| c.id == wid)
            .map(|c| c.diff.clone())
    });

    // Stage 5: Adversarial Auditor Gate
    let audit = if cfg.enable_auditor {
        if let (Some(wid), Some(diff)) = (verdict.winner_id, winning_diff.as_deref()) {
            let auditor_id = AgentId::role(&run_id, "auditor");
            let oracle_sum = candidates
                .iter()
                .find(|c| c.id == wid)
                .map(|c| c.oracle_summary.as_str())
                .unwrap_or("PASS");
            println!("[swarm {run_id}] Stage 5: Adversarial Auditor ({auditor_id}) reviewing worker {wid} diff...");
            match router.deep.audit_diff(
                task,
                &plan.invariants,
                diff,
                oracle_sum,
                cfg.max_tokens_audit,
            ) {
                Ok(av) => {
                    bb.log_event(
                        &run_id,
                        Some(wid),
                        "auditor",
                        if av.approved { "approved" } else { "vetoed" },
                        &format!("risk={} findings={:?}", av.risk_level, av.findings),
                    );
                    bb.log_audit(
                        &run_id,
                        &auditor_id.canonical(),
                        "audit_diff",
                        Some(&format!("worker-{wid}")),
                        if av.approved { "approved" } else { "vetoed" },
                        &format!("risk={} findings={:?}", av.risk_level, av.findings),
                    );
                    Some(av)
                }
                Err(e) => {
                    println!("[swarm {run_id}] Auditor parse fallback ({e})");
                    None
                }
            }
        } else {
            None
        }
    } else {
        None
    };

    // Stage 6: Atomic patch export, flock-guarded optional `--apply`, & Macro Lesson Reflection
    let mut patch_file: Option<PathBuf> = None;
    let mut applied = false;

    if let Some(ref diff) = winning_diff {
        let out_dir = resolve_under(&repo_root, &cfg.patch_out_dir);
        let ppath = out_dir.join(format!("{run_id}.patch"));
        let _patch_lease = leases.acquire(
            ppath.display().to_string(),
            &coord_id,
            LeaseMode::Write,
        )?;
        custody::atomic_write(&ppath, diff.as_bytes())?;
        patch_file = Some(ppath.clone());

        let auditor_ok = audit.as_ref().is_none_or(|a| a.approved);
        if cfg.apply_winner && auditor_ok {
            worktree::apply_diff_to_repo(&repo_root, diff)?;
            applied = true;
            bb.log_audit(
                &run_id,
                &coord_id.canonical(),
                "repo_apply",
                Some(&ppath.display().to_string()),
                "applied",
                "Applied under OS flock",
            );
            println!(
                "[swarm {run_id}] Applied winning diff cleanly to {} (under OS flock)",
                repo_root.display()
            );
        } else if cfg.apply_winner && !auditor_ok {
            println!(
                "[swarm {run_id}] Refused --apply because Adversarial Auditor vetoed the diff. Inspect saved patch."
            );
        }

        // Macro Reflection: distill durable repo lesson using Fast tier if scratchpad had dead-ends
        let notes_summary = scratchpad.render_all(1200);
        if !notes_summary.is_empty() && milestone_tag.is_none() {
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
    let total_repair_turns: usize = candidates.iter().map(|c| c.attempts).sum();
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
        winner_id: verdict.winner_id,
        confidence: verdict.confidence,
        auditor_approved: audit.as_ref().map(|a| a.approved),
        passed_workers,
        total_workers: cfg.workers,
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
        audit,
        patch_file,
        applied,
        elapsed_s,
        jev_cost_usd,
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
    let _ = Command::new("git")
        .args(["add", "-A"])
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
