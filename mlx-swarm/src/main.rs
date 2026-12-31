use mlx_swarm::blackboard::Blackboard;
use mlx_swarm::cartographer::{Language, RepoGraph};
use mlx_swarm::config::{is_allowed_jev_host, normalize_endpoint, SwarmConfig};
use mlx_swarm::daemon;
use mlx_swarm::finalize::AuditOutcome;
use mlx_swarm::json::JsonValue;
use mlx_swarm::lsp::HeadlessLsp;
use mlx_swarm::memory::RepoMemory;
use mlx_swarm::region::EditMode;
use mlx_swarm::router::SwarmRouter;
use mlx_swarm::swarm;
use mlx_swarm::worktree;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn print_usage() {
    eprintln!(
        "mlx-swarm v0.6.0 — Local MLX Macro-Meso-Micro Coding Swarm Orchestrator\n\n\
         USAGE:\n\
         \x20 mlx-swarm run --task <DESC> [OPTIONS]\n\
         \x20 mlx-swarm plan --task <DESC> [--repo <DIR>] [--file <REL>] [--config <FILE>]\n\
         \x20 mlx-swarm map [--repo <DIR>] [--task <QUERY>] [--file <REL>] [--max-chars <N>]\n\
         \x20 mlx-swarm daemon [--repo <DIR>] [--socket <PATH>] [--lsp] [--config <FILE>]\n\
         \x20 mlx-swarm client --op <ping|status|reindex|map|hover|run|shutdown> [--socket <PATH>] [...]\n\
         \x20 mlx-swarm lsp-hover --file <PATH> --line <0-BASED> --col <0-BASED> [--repo <DIR>] [--lsp-bin <BIN>]\n\
         \x20 mlx-swarm history [--repo <DIR>] [--limit <N>]\n\
         \x20 mlx-swarm stats [--repo <DIR>]\n\
         \x20 mlx-swarm audit [--repo <DIR>] [--run <RUN_ID>] [--limit <N>]\n\
         \x20 mlx-swarm note --text <LESSON> [--tag <TAG>] [--repo <DIR>]\n\
         \x20 mlx-swarm notes [--repo <DIR>] [--task <QUERY>]\n\
         \x20 mlx-swarm apply --patch <FILE> [--repo <DIR>]\n\
         \x20 mlx-swarm jev-review --task <DESC> < patch.diff\n\
         \x20 mlx-swarm jev-ping [--config <FILE>] [--env-file <PATH>]\n\
         \x20 mlx-swarm doctor [--config <FILE>] [--env-file <PATH>]\n\n\
         RUN OPTIONS:\n\
         \x20 --repo <DIR>          Target git repository (default: . or $SWARM_REPO)\n\
         \x20 --file <REL>          Focus file relative to repo (repeatable)\n\
         \x20 --task <DESC>         Task description (or $SWARM_TASK)\n\
         \x20 --oracle <CMD>        Verification command (default: auto-detected; fails if none)\n\
         \x20 --edit-mode <MODE>    auto | whole | function | region | patch (default: auto)\n\
         \x20 --thinking <on|off>   Control worker reasoning tokens (default: off)\n\
         \x20 --evidence-policy <default|map|diagnostic|repository>\n\
         \x20 --planning-policy <auto|direct|existing|grounded>\n\
         \x20 --context-policy <legacy|bounded>\n\
         \x20 --recovery-policy <legacy|bounded|clean>\n\
         \x20 --handoff-policy <legacy|verified>\n\
         \x20 --fast-profile / --deep-profile <auto|legacy|compact|standard>\n\
         \x20 --fast-context-tokens / --deep-context-tokens <N> (8192 / 16384)\n\
         \x20 --strategy <MODE>     legacy (default), single, fixed or adaptive\n\
         \x20 --budget-seconds <N>  Run-wide scheduling deadline\n\
         \x20 --budget-tokens <N>   Shared MLX completion token limit\n\
         \x20 --memory-mb <N>       Stop scheduling at this host memory usage (MiB)\n\
         \x20 --challenge <CMD>     Additional independent verification command\n\
         \x20 --workers <N>         Parallel git worktree workers (default: 3; 1-file escalates 1->3)\n\
         \x20 --quorum <N>          Early-stop once N workers pass oracle (default: 0 = run all)\n\
         \x20 --max-repairs <N>     Max compiler repair turns per worker (default: 3)\n\
         \x20 --deep                Enable Meso milestone decomposition on isolated staging worktree\n\
         \x20 --no-auto-tier        Always use Deep tier (disable Jev/heuristic fast-tier routing)\n\
         \x20 --deep-url <URL>      Deep-tier MLX server (default: 127.0.0.1:8080)\n\
         \x20 --deep-model <ID>     Deep-tier model ID (default: default_model)\n\
         \x20 --fast-url <URL>      Fast-tier MLX server (default: 127.0.0.1:8081)\n\
         \x20 --fast-model <ID>     Fast-tier model ID (default: default_model)\n\
         \x20 --config <FILE>       JSON config file\n\
         \x20 --env-file <FILE>     Explicit trusted .env file for Jev credentials\n\
         \x20 --allow-jev-host      Allow non-default Jev API hosts\n\
         \x20 --tdd                 Enable Red-Team Test Engineer stage\n\
         \x20 --caller-check        Generate a standalone caller regression (Python/Rust/C++)\n\
         \x20 --lsp                 Enable Headless LSP type grounding\n\
         \x20 --no-planner          Skip planning (supply files or a unique symbol)\n\
         \x20 --no-planner-invariants  Omit advisory planner notes\n\
         \x20 --spec-probe          Probe a Python winner with spec-only JSON examples\n\
         \x20 --public-gate         After a visible pass, run public examples and abstain on mismatch\n\
         \x20 --public-examples <FILE>  Public example file installed only in the review worktree\n\
         \x20 --public-probe <CMD>  Public probe command run only in the review worktree\n\
         \x20 --mutation-floor-pct <N>  Require static checks and 1..100% visible mutation kills (off by default)\n\
         \x20 --allow-test-edits    Permit test files within the selected scope\n\
         \x20 --visible-test-chars <N>  Test evidence cap (3600, 0 disables)\n\
         \x20 --max-swap-mb <N>     Refuse startup at or above N MiB swap used\n\
         \x20 --audit-policy MODE  off | observe (nonblocking) | gate | repair (default)\n\
         \x20 --caller-check-mode MODE  off | advisory (allow inconclusive base) | required\n\
         \x20 --no-auditor          Skip Adversarial Auditor gate\n\
         \x20 --jev                 Opt into configured Jev with non-legacy strategies\n\
         \x20 --jev-observe         Review only the locally approved final patch without gating\n\
         \x20 --offline             Force offline mode (skip Jev even if key is set)\n\
         \x20 --apply               Apply winning diff to repo under OS flock if approved\n"
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        print_usage();
        return ExitCode::SUCCESS;
    }

    let sub = args[0].as_str();
    let rest = &args[1..];

    let result = match sub {
        "run" => cmd_run(rest),
        "plan" => cmd_plan(rest),
        "map" => cmd_map(rest),
        "daemon" => cmd_daemon(rest),
        "client" => cmd_client(rest),
        "lsp-hover" => cmd_lsp_hover(rest),
        "history" => cmd_history(rest),
        "stats" => cmd_stats(rest),
        "audit" => cmd_audit(rest),
        "note" => cmd_note(rest),
        "notes" => cmd_notes(rest),
        "apply" => cmd_apply(rest),
        "jev-review" => cmd_jev_review(rest),
        "jev-ping" => cmd_jev_ping(rest),
        "doctor" => cmd_doctor(rest),
        other => Err(format!(
            "unknown subcommand `{other}` (run `mlx-swarm --help`)"
        )),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

struct ParsedArgs {
    config_file: Option<PathBuf>,
    env_file: Option<PathBuf>,
    repo: Option<PathBuf>,
    files: Vec<String>,
    task: Option<String>,
    oracle: Option<String>,
    edit_mode: Option<EditMode>,
    thinking: Option<bool>,
    policies: Vec<(String, String)>,
    strategy: Option<mlx_swarm::execution::Strategy>,
    seconds: Option<u64>,
    tokens: Option<usize>,
    memory_mb: Option<u64>,
    challenge: Option<String>,
    workers: Option<usize>,
    quorum: Option<usize>,
    max_repairs: Option<usize>,
    deep_url: Option<String>,
    deep_model: Option<String>,
    fast_url: Option<String>,
    fast_model: Option<String>,
    max_chars: Option<usize>,
    limit: Option<usize>,
    line: Option<u32>,
    col: Option<u32>,
    lsp_bin: Option<String>,
    patch_file: Option<PathBuf>,
    socket: Option<PathBuf>,
    op: Option<String>,
    run_id: Option<String>,
    text: Option<String>,
    tags: Vec<String>,
    allow_jev_host: bool,
    deep: bool,
    no_auto_tier: bool,
    caller_check: bool,
    tdd: bool,
    lsp: bool,
    no_planner: bool,
    no_planner_invariants: bool,
    allow_test_edits: bool,
    mutation_floor_pct: Option<u8>,
    spec_probe: bool,
    public_gate: bool,
    public_examples: Option<PathBuf>,
    public_probe: Option<String>,
    visible_test_chars: Option<usize>,
    max_swap_mb: Option<u64>,
    audit_policy: Option<String>,
    caller_mode: Option<String>,
    no_auditor: bool,
    jev: bool,
    jev_observe: bool,
    offline: bool,
    apply: bool,
}

fn parse_flags(args: &[String]) -> Result<ParsedArgs, String> {
    let mut p = ParsedArgs {
        config_file: None,
        env_file: None,
        repo: None,
        files: Vec::new(),
        task: None,
        oracle: None,
        edit_mode: None,
        thinking: None,
        policies: Vec::new(),
        strategy: None,
        seconds: None,
        tokens: None,
        memory_mb: None,
        challenge: None,
        workers: None,
        quorum: None,
        max_repairs: None,
        deep_url: None,
        deep_model: None,
        fast_url: None,
        fast_model: None,
        max_chars: None,
        limit: None,
        line: None,
        col: None,
        lsp_bin: None,
        patch_file: None,
        socket: None,
        op: None,
        run_id: None,
        text: None,
        tags: Vec::new(),
        allow_jev_host: false,
        deep: false,
        no_auto_tier: false,
        caller_check: false,
        tdd: false,
        lsp: false,
        no_planner: false,
        no_planner_invariants: false,
        allow_test_edits: false,
        mutation_floor_pct: None,
        spec_probe: false,
        public_gate: false,
        public_examples: None,
        public_probe: None,
        visible_test_chars: None,
        max_swap_mb: None,
        audit_policy: None,
        caller_mode: None,
        no_auditor: false,
        jev: false,
        jev_observe: false,
        offline: false,
        apply: false,
    };

    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let next_val = |idx: &mut usize, name: &str| -> Result<String, String> {
            *idx += 1;
            args.get(*idx)
                .cloned()
                .ok_or_else(|| format!("missing value for {name}"))
        };

        match flag {
            "--config" => p.config_file = Some(PathBuf::from(next_val(&mut i, "--config")?)),
            "--env-file" => p.env_file = Some(PathBuf::from(next_val(&mut i, "--env-file")?)),
            "--repo" => p.repo = Some(PathBuf::from(next_val(&mut i, "--repo")?)),
            "--file" => p.files.push(next_val(&mut i, "--file")?),
            "--task" => p.task = Some(next_val(&mut i, "--task")?),
            "--oracle" => p.oracle = Some(next_val(&mut i, "--oracle")?),
            "--edit-mode" => {
                let raw = next_val(&mut i, "--edit-mode")?;
                p.edit_mode = Some(EditMode::parse(&raw)?);
            }
            "--thinking" => {
                let raw = next_val(&mut i, "--thinking")?;
                p.thinking = match raw.trim().to_ascii_lowercase().as_str() {
                    "on" | "true" | "1" => Some(true),
                    "off" | "false" | "0" => Some(false),
                    other => return Err(format!("invalid --thinking `{other}` (use on|off)")),
                };
            }
            "--evidence-policy"
            | "--planning-policy"
            | "--context-policy"
            | "--recovery-policy"
            | "--handoff-policy"
            | "--deep-profile"
            | "--fast-profile"
            | "--deep-context-tokens"
            | "--fast-context-tokens" => {
                p.policies
                    .push((flag[2..].replace('-', "_"), next_val(&mut i, flag)?));
            }
            "--strategy" => p.strategy = Some(next_val(&mut i, "--strategy")?.parse()?),
            "--budget-seconds" => {
                p.seconds = Some(
                    next_val(&mut i, "--budget-seconds")?
                        .parse()
                        .map_err(|_| "invalid seconds")?,
                )
            }
            "--budget-tokens" => {
                p.tokens = Some(
                    next_val(&mut i, "--budget-tokens")?
                        .parse()
                        .map_err(|_| "invalid token limit")?,
                )
            }
            "--memory-mb" => {
                p.memory_mb = Some(
                    next_val(&mut i, "--memory-mb")?
                        .parse()
                        .map_err(|_| "invalid memory limit")?,
                )
            }
            "--challenge" => p.challenge = Some(next_val(&mut i, "--challenge")?),
            "--workers" => {
                p.workers = Some(
                    next_val(&mut i, "--workers")?
                        .parse()
                        .map_err(|_| "--workers must be a positive integer")?,
                )
            }
            "--quorum" => {
                p.quorum = Some(
                    next_val(&mut i, "--quorum")?
                        .parse()
                        .map_err(|_| "--quorum must be a non-negative integer")?,
                )
            }
            "--max-repairs" => {
                p.max_repairs = Some(
                    next_val(&mut i, "--max-repairs")?
                        .parse()
                        .map_err(|_| "--max-repairs must be a positive integer")?,
                )
            }
            "--deep-url" => p.deep_url = Some(next_val(&mut i, "--deep-url")?),
            "--deep-model" => p.deep_model = Some(next_val(&mut i, "--deep-model")?),
            "--fast-url" => p.fast_url = Some(next_val(&mut i, "--fast-url")?),
            "--fast-model" => p.fast_model = Some(next_val(&mut i, "--fast-model")?),
            "--max-chars" => {
                p.max_chars = Some(
                    next_val(&mut i, "--max-chars")?
                        .parse()
                        .map_err(|_| "--max-chars must be an integer")?,
                )
            }
            "--limit" => {
                p.limit = Some(
                    next_val(&mut i, "--limit")?
                        .parse()
                        .map_err(|_| "--limit must be an integer")?,
                )
            }
            "--line" => {
                p.line = Some(
                    next_val(&mut i, "--line")?
                        .parse()
                        .map_err(|_| "--line must be a 0-based integer")?,
                )
            }
            "--col" => {
                p.col = Some(
                    next_val(&mut i, "--col")?
                        .parse()
                        .map_err(|_| "--col must be a 0-based integer")?,
                )
            }
            "--lsp-bin" => p.lsp_bin = Some(next_val(&mut i, "--lsp-bin")?),
            "--lsp" => p.lsp = true,
            "--patch" => p.patch_file = Some(PathBuf::from(next_val(&mut i, "--patch")?)),
            "--socket" => p.socket = Some(PathBuf::from(next_val(&mut i, "--socket")?)),
            "--op" => p.op = Some(next_val(&mut i, "--op")?),
            "--run" => p.run_id = Some(next_val(&mut i, "--run")?),
            "--text" => p.text = Some(next_val(&mut i, "--text")?),
            "--tag" => p.tags.push(next_val(&mut i, "--tag")?),
            "--allow-jev-host" => p.allow_jev_host = true,
            "--deep" => p.deep = true,
            "--no-auto-tier" => p.no_auto_tier = true,
            "--caller-check" => p.caller_check = true,
            "--tdd" => p.tdd = true,
            "--no-planner" => p.no_planner = true,
            "--no-planner-invariants" => p.no_planner_invariants = true,
            "--allow-test-edits" => p.allow_test_edits = true,
            "--spec-probe" => p.spec_probe = true,
            "--public-gate" => p.public_gate = true,
            "--public-examples" => {
                p.public_examples = Some(PathBuf::from(next_val(&mut i, "--public-examples")?))
            }
            "--public-probe" => p.public_probe = Some(next_val(&mut i, "--public-probe")?),
            "--mutation-floor-pct" => {
                p.mutation_floor_pct = Some(
                    next_val(&mut i, flag)?
                        .parse::<u8>()
                        .ok()
                        .filter(|n| (1..=100).contains(n))
                        .ok_or("mutation floor must be 1..100")?,
                );
            }
            "--visible-test-chars" => {
                p.visible_test_chars = Some(
                    next_val(&mut i, flag)?
                        .parse()
                        .map_err(|_| "invalid test evidence cap")?,
                )
            }
            "--max-swap-mb" => {
                p.max_swap_mb = Some(
                    next_val(&mut i, flag)?
                        .parse()
                        .map_err(|_| "invalid swap limit")?,
                )
            }
            "--audit-policy" => p.audit_policy = Some(next_val(&mut i, flag)?),
            "--caller-check-mode" => p.caller_mode = Some(next_val(&mut i, flag)?),
            "--no-auditor" => p.no_auditor = true,
            "--jev" => p.jev = true,
            "--jev-observe" => p.jev_observe = true,
            "--offline" => p.offline = true,
            "--apply" => p.apply = true,
            other => return Err(format!("unrecognized flag: {other}")),
        }
        i += 1;
    }

    Ok(p)
}

fn build_config(p: &ParsedArgs) -> Result<SwarmConfig, String> {
    let mut cfg = SwarmConfig::load_with_env_file(p.config_file.as_deref(), p.env_file.as_deref())?;
    for (key, value) in &p.policies {
        cfg.policies.set(key, value)?;
    }
    if let Some(ref r) = p.repo {
        cfg.repo_root = r.clone();
    }
    if let Some(ref o) = p.oracle {
        cfg.oracle_cmd = Some(o.clone());
    }
    if let Some(em) = p.edit_mode {
        cfg.edit_mode = em;
    }
    if let Some(th) = p.thinking {
        cfg.worker_thinking = Some(th);
    }
    if let Some(x) = p.strategy {
        cfg.strategy = x;
    }
    if let Some(x) = p.seconds {
        cfg.limits.seconds = x;
    }
    if let Some(x) = p.tokens {
        cfg.limits.tokens = x;
    }
    if let Some(x) = p.memory_mb {
        cfg.limits.memory_mb = x;
    }
    if let Some(x) = &p.challenge {
        cfg.challenge_cmd = Some(x.clone());
    }
    if let Some(w) = p.workers {
        cfg.workers = w.max(1);
        cfg.workers_explicit = true;
    }
    if let Some(q) = p.quorum {
        cfg.quorum = q;
    }
    if let Some(m) = p.max_repairs {
        cfg.max_repairs = m.max(1);
    }
    if let Some(ref u) = p.deep_url {
        cfg.deep_url = normalize_endpoint(u);
    }
    if let Some(ref m) = p.deep_model {
        cfg.deep_model = m.clone();
    }
    if let Some(ref u) = p.fast_url {
        cfg.fast_url = normalize_endpoint(u);
    }
    if let Some(ref m) = p.fast_model {
        cfg.fast_model = m.clone();
    }
    if let Some(mc) = p.max_chars {
        cfg.repo_map_chars = mc;
    }
    if let Some(ref bin) = p.lsp_bin {
        cfg.lsp_bin = Some(bin.clone());
    }
    if p.allow_jev_host {
        cfg.allow_jev_host = true;
    }
    if p.deep {
        cfg.deep_decompose = true;
    }
    if p.no_auto_tier {
        cfg.auto_tier = false;
    }
    if p.caller_check && p.caller_mode.is_some() {
        return Err("--caller-check conflicts with --caller-check-mode".into());
    }
    if let Some(mode) = &p.caller_mode {
        cfg.set_caller_mode(mode)?;
    } else if p.caller_check {
        cfg.set_caller_mode("required")?;
    }
    if p.tdd {
        cfg.enable_tdd = true;
    }
    if p.lsp {
        cfg.enable_lsp = true;
    }
    cfg.no_planner_invariants |= p.no_planner_invariants;
    cfg.allow_test_edits |= p.allow_test_edits;
    cfg.spec_probe |= p.spec_probe;
    cfg.public_gate |= p.public_gate;
    if p.public_examples.is_some() {
        cfg.public_examples = p.public_examples.clone();
    }
    if p.public_probe.is_some() {
        cfg.public_probe = p.public_probe.clone();
    }
    cfg.mutation_floor_pct = p.mutation_floor_pct.or(cfg.mutation_floor_pct);
    cfg.max_swap_mb = p.max_swap_mb.or(cfg.max_swap_mb);
    if let Some(cap) = p.visible_test_chars {
        cfg.visible_test_chars = cap;
    }
    if p.no_planner {
        cfg.enable_planner = false;
    }
    if let Some(mode) = &p.audit_policy {
        if p.no_auditor {
            return Err("--no-auditor conflicts with --audit-policy".into());
        }
        cfg.set_audit_policy(mode)?;
    }
    if p.no_auditor {
        cfg.enable_auditor = false;
    }
    if p.jev_observe && (p.jev || p.offline) {
        return Err("--jev-observe conflicts with --jev and --offline".into());
    }
    cfg.jev_observe = p.jev_observe;
    if p.jev && p.offline {
        return Err("--jev conflicts with --offline".into());
    }
    if p.offline
        || (cfg.strategy != mlx_swarm::execution::Strategy::Legacy && !p.jev && !p.jev_observe)
    {
        cfg.offline_only = true;
    }
    if (p.jev || p.jev_observe) && cfg.jev_mode() == "off" {
        eprintln!(
            "[jev] disabled by offline environment or missing credentials, using local decisions"
        );
    }
    if p.apply {
        cfg.apply_winner = true;
    }
    Ok(cfg)
}

fn cmd_run(args: &[String]) -> Result<(), String> {
    let p = parse_flags(args)?;
    let cfg = build_config(&p)?;
    let task = p
        .task
        .or_else(|| env::var("SWARM_TASK").ok())
        .ok_or("missing --task <DESC> (or SWARM_TASK)")?;

    let mut files = p.files;
    if files.is_empty() {
        if let Ok(f) = env::var("SWARM_FILE") {
            if !f.trim().is_empty() {
                files.push(f);
            }
        }
    }

    let outcome = swarm::execute_swarm(&cfg, &task, &files)?;

    println!("\n=== SWARM SUMMARY ({}) ===", outcome.run_id);
    println!(
        "Solved: {} | Judge: {} | Winner: {:?} | Merge: {:?} | Confidence: {:.2} | Elapsed: {:.2}s | Jev Cost: ${:.6}",
        if outcome.solved { "YES" } else { "NO" },
        outcome.judge_engine,
        outcome.winner_id,
        outcome.merge_decision,
        outcome.confidence,
        outcome.elapsed_s,
        outcome.jev_cost_usd
    );
    println!(
        "Final verdict: {} ({})",
        outcome.verdict.label(),
        outcome.verdict.reason()
    );
    match &outcome.audit {
        AuditOutcome::Approved(av) => {
            println!("Adversarial Auditor: APPROVED (risk={})", av.risk_level);
            for f in &av.findings {
                println!("  - {f}");
            }
        }
        AuditOutcome::Vetoed(av) => {
            println!("Adversarial Auditor: VETOED (risk={})", av.risk_level);
            for f in &av.findings {
                println!("  - {f}");
            }
        }
        AuditOutcome::Unavailable(reason) => {
            println!("Adversarial Auditor: UNAVAILABLE (fail-closed: {reason})");
        }
        AuditOutcome::Disabled => {
            println!("Adversarial Auditor: DISABLED");
        }
    }
    if !outcome.pin_violations.is_empty() {
        println!("Mechanical Pin Violations:");
        for v in &outcome.pin_violations {
            println!("  - {v}");
        }
    }
    if let Some(ref pf) = outcome.patch_file {
        println!("Saved patch: {}", pf.display());
    }
    if let Some(ref diff) = outcome.winning_diff {
        println!("\n=== WINNING DIFF ===\n{diff}");
    } else {
        println!("\nNo candidate passed verification.");
        for c in &outcome.candidates {
            println!(
                "  worker {} (T={:.2}, attempts={}): {}",
                c.id, c.temperature, c.attempts, c.oracle_summary
            );
        }
    }

    // F16: Return non-zero exit status whenever no verified, approved solution was produced
    if !outcome.solved {
        return Err(format!(
            "swarm run {} did not produce an approved verified patch (audit={}, pins={})",
            outcome.run_id,
            outcome.audit.label(),
            outcome.pin_violations.len()
        ));
    }
    Ok(())
}

fn cmd_plan(args: &[String]) -> Result<(), String> {
    let p = parse_flags(args)?;
    let cfg = build_config(&p)?;
    let task = p.task.ok_or("missing --task <DESC>")?;
    cfg.execution.preflight_swap(cfg.max_swap_mb)?;
    let graph = RepoGraph::index(&cfg.repo_root)?;
    let map = graph.render_map_for_task(&task, &p.files, cfg.repo_map_chars);
    let mem = RepoMemory::open(&cfg.repo_root)?;
    let lessons = mem.render_relevant(&task, 6, 1200);
    let router = SwarmRouter::from_config(&cfg);
    let plan = router.deep.plan_task(
        &task,
        &p.files,
        &map,
        if lessons.is_empty() {
            None
        } else {
            Some(&lessons)
        },
        cfg.max_tokens_plan,
    )?;
    println!("Target files: {:?}", plan.target_files);
    println!("Complexity:   {}", plan.complexity);
    println!("Test plan:    {}", plan.test_strategy);
    println!("Advisory planner notes");
    for inv in &plan.invariants {
        println!("  - {inv}");
    }
    Ok(())
}

fn cmd_map(args: &[String]) -> Result<(), String> {
    let p = parse_flags(args)?;
    let repo = p.repo.unwrap_or_else(|| PathBuf::from("."));
    let max_chars = p.max_chars.unwrap_or(6000);
    let graph = RepoGraph::index(&repo)?;
    if let Some(ref query) = p.task {
        let snippets = graph.evidence(&repo, query, &p.files, max_chars / 3);
        println!(
            "{snippets}{}",
            graph.render_map_for_task(query, &p.files, max_chars.saturating_sub(snippets.len()))
        );
    } else {
        println!("{}", graph.render_map(&p.files, max_chars));
    }
    Ok(())
}

fn cmd_daemon(args: &[String]) -> Result<(), String> {
    let p = parse_flags(args)?;
    let cfg = build_config(&p)?;
    let sock = p
        .socket
        .unwrap_or_else(|| PathBuf::from(daemon::DEFAULT_SOCKET_PATH));
    daemon::serve_daemon(cfg, &sock)
}

fn cmd_client(args: &[String]) -> Result<(), String> {
    let p = parse_flags(args)?;
    let sock = p
        .socket
        .unwrap_or_else(|| PathBuf::from(daemon::DEFAULT_SOCKET_PATH));
    if p.jev_observe || p.jev || p.offline {
        return Err("configure Jev or offline mode on the daemon at startup".into());
    }
    let op =
        p.op.ok_or("missing --op <ping|status|reindex|map|hover|run|shutdown>")?;

    let mut req = JsonValue::from_pairs([("op", JsonValue::from(op.as_str()))]);
    if let Some(ref t) = p.task {
        req.insert("task", JsonValue::from(t.as_str()));
    }
    if !p.files.is_empty() {
        req.insert(
            "files",
            JsonValue::array(
                p.files
                    .iter()
                    .map(|s| JsonValue::from(s.as_str()))
                    .collect(),
            ),
        );
        req.insert("file", JsonValue::from(p.files[0].as_str()));
    }
    if let Some(mc) = p.max_chars {
        req.insert("max_chars", JsonValue::from(mc));
    }
    if let Some(l) = p.line {
        req.insert("line", JsonValue::from(l as u64));
    }
    if let Some(c) = p.col {
        req.insert("col", JsonValue::from(c as u64));
    }
    if p.apply {
        req.insert("apply", JsonValue::from(true));
    }

    let resp = daemon::send_client_request(&sock, &req)?;
    println!("{}", resp.to_json_string());
    Ok(())
}

fn cmd_lsp_hover(args: &[String]) -> Result<(), String> {
    let p = parse_flags(args)?;
    let repo = p.repo.unwrap_or_else(|| PathBuf::from("."));
    let file = p.files.first().ok_or("missing --file <PATH>")?;
    let line = p.line.ok_or("missing --line <0-BASED>")?;
    let col = p.col.ok_or("missing --col <0-BASED>")?;
    let full = if Path::new(file).is_absolute() {
        PathBuf::from(file)
    } else {
        repo.join(file)
    };
    let lang = Language::from_path(&full).unwrap_or(Language::Cpp);
    let bin = p
        .lsp_bin
        .as_deref()
        .unwrap_or_else(|| HeadlessLsp::default_binary(lang));
    let mut lsp = HeadlessLsp::start(bin, &repo)?;
    lsp.open_file(&full, lang.lsp_id())?;
    let hover = lsp.hover(&full, line, col)?;
    lsp.shutdown();
    match hover {
        Some(h) => println!("{h}"),
        None => println!("(no hover info at {file}:{line}:{col})"),
    }
    Ok(())
}

fn cmd_history(args: &[String]) -> Result<(), String> {
    let p = parse_flags(args)?;
    let cfg = build_config(&p)?;
    let db = cfg.repo_root.join(&cfg.blackboard_db);
    let jsonl = cfg.repo_root.join(&cfg.telemetry_jsonl);
    let bb = Blackboard::open(&db, &jsonl)?;
    let out = bb.recent_runs(p.limit.unwrap_or(15))?;
    if out.trim().is_empty() {
        println!("No swarm runs recorded yet.");
    } else {
        print!("{out}");
    }
    Ok(())
}

fn cmd_stats(args: &[String]) -> Result<(), String> {
    let p = parse_flags(args)?;
    let cfg = build_config(&p)?;
    let db = cfg.repo_root.join(&cfg.blackboard_db);
    let jsonl = cfg.repo_root.join(&cfg.telemetry_jsonl);
    let bb = Blackboard::open(&db, &jsonl)?;
    let out = bb.model_stats()?;
    if out.trim().is_empty() {
        println!("No swarm runs recorded yet.");
    } else {
        print!("{out}");
    }
    Ok(())
}

fn cmd_audit(args: &[String]) -> Result<(), String> {
    let p = parse_flags(args)?;
    let cfg = build_config(&p)?;
    let db = cfg.repo_root.join(&cfg.blackboard_db);
    let jsonl = cfg.repo_root.join(&cfg.telemetry_jsonl);
    let bb = Blackboard::open(&db, &jsonl)?;
    let out = bb.audit_trail(p.run_id.as_deref(), p.limit.unwrap_or(40))?;
    if out.trim().is_empty() {
        println!("No audit trail entries recorded yet.");
    } else {
        print!("{out}");
    }
    Ok(())
}

fn cmd_note(args: &[String]) -> Result<(), String> {
    let p = parse_flags(args)?;
    let repo = p.repo.unwrap_or_else(|| PathBuf::from("."));
    let text = p.text.ok_or("missing --text <LESSON>")?;
    let mem = RepoMemory::open(&repo)?;
    mem.add_lesson("user", &p.tags, &text)?;
    println!(
        "Saved institutional repo note to {}/.mlx-swarm/lessons.jsonl",
        repo.display()
    );
    Ok(())
}

fn cmd_notes(args: &[String]) -> Result<(), String> {
    let p = parse_flags(args)?;
    let repo = p.repo.unwrap_or_else(|| PathBuf::from("."));
    let mem = RepoMemory::open(&repo)?;
    if let Some(ref query) = p.task {
        let out = mem.render_relevant(query, 12, 4000);
        if out.trim().is_empty() {
            println!("No institutional notes recorded yet.");
        } else {
            print!("{out}");
        }
    } else {
        let all = mem.load_all();
        if all.is_empty() {
            println!("No institutional notes recorded yet.");
        } else {
            for (idx, l) in all.iter().enumerate() {
                let tag_s = if l.tags.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", l.tags.join(", "))
                };
                println!("{}. [{}]{} {}", idx + 1, l.source, tag_s, l.text);
            }
        }
    }
    Ok(())
}

fn cmd_apply(args: &[String]) -> Result<(), String> {
    let p = parse_flags(args)?;
    let repo = p.repo.unwrap_or_else(|| PathBuf::from("."));
    let patch_path = p.patch_file.ok_or("missing --patch <FILE>")?;
    let diff = fs::read_to_string(&patch_path)
        .map_err(|e| format!("failed reading {}: {e}", patch_path.display()))?;
    worktree::apply_diff_to_repo(&repo, &diff)?;
    println!(
        "Applied {} cleanly to {} (under OS flock)",
        patch_path.display(),
        repo.display()
    );
    Ok(())
}

/// Standalone review of a frozen patch. Never run an oracle or apply input.
fn cmd_jev_review(args: &[String]) -> Result<(), String> {
    use std::io::Read;
    let p = parse_flags(args)?;
    let cfg = build_config(&p)?;
    cfg.validate_jev_host()?;
    let task = p.task.ok_or("missing --task")?;
    let jev =
        mlx_swarm::decision::JevClient::from_config(&cfg).ok_or("Jev disabled or unconfigured")?;
    let mut diff = String::new();
    std::io::stdin()
        .take(cfg.jev_max_state_bytes as u64 + 1)
        .read_to_string(&mut diff)
        .map_err(|_| "expected UTF-8 patch on stdin")?;
    if diff.len() > cfg.jev_max_state_bytes || diff.trim().is_empty() {
        return Err("empty or oversized patch".into());
    }
    let t0 = std::time::Instant::now();
    let (decision, probability, cost) = jev.observe(&task, &[], &diff);
    let answer = JsonValue::from_pairs([
        ("decision", format!("{decision:?}").into()),
        ("probability", probability.ok_or("no valid review")?.into()),
        ("model", cfg.jev_model.into()),
        ("cost_usd", cost.into()),
        ("elapsed_ms", (t0.elapsed().as_millis() as u64).into()),
    ]);
    println!("{}", answer.to_json_string());
    Ok(())
}

fn cmd_jev_ping(args: &[String]) -> Result<(), String> {
    let p = parse_flags(args)?;
    let cfg = build_config(&p)?;
    cfg.validate_jev_host()?;
    let jev = mlx_swarm::decision::JevClient::from_config(&cfg)
        .ok_or("Jev is not configured (set JEV_API_KEY and JEV_API_URL in trusted .env or env)")?;
    let t0 = std::time::Instant::now();
    let (model, prob, cost) = jev.ping()?;
    println!(
        "Jev OK | model={model} | noul={prob:.3} | latency={}ms | cost=${cost:.6}",
        t0.elapsed().as_millis()
    );
    Ok(())
}

fn cmd_doctor(args: &[String]) -> Result<(), String> {
    let p = parse_flags(args)?;
    let cfg = build_config(&p)?;
    let router = SwarmRouter::from_config(&cfg);
    println!("mlx-swarm v0.6.0 doctor:");
    println!(
        "  Deep MLX ({}) : {} (request_model={})",
        router.deep.base_url,
        if router.deep.is_healthy() {
            "ONLINE"
        } else {
            "OFFLINE"
        },
        cfg.deep_model
    );
    println!(
        "  Fast MLX ({}) : {} (request_model={})",
        cfg.fast_url,
        if router.fast_available {
            "ONLINE (dedicated 2-tier)"
        } else {
            "OFFLINE (falls back to Deep)"
        },
        cfg.fast_model
    );
    println!(
        "  Jev 1.16 Judge : {}",
        if cfg.offline_only {
            "DISABLED (--offline)".to_string()
        } else if cfg.jev_api_key.is_some() && cfg.jev_api_url.is_some() {
            let url = cfg.jev_api_url.as_deref().unwrap_or("");
            let host_status = if cfg.allow_jev_host || is_allowed_jev_host(url) {
                "allowlisted"
            } else {
                "BLOCKED (non-allowlisted host)"
            };
            format!(
                "CONFIGURED (mode={} | model={} | host={} | source={})",
                cfg.jev_mode(),
                cfg.jev_model,
                host_status,
                cfg.jev_credential_source.as_deref().unwrap_or("unknown")
            )
        } else {
            "OFFLINE FALLBACK (set JEV_API_KEY + JEV_API_URL in tool-home .env or --env-file)"
                .to_string()
        }
    );
    Ok(())
}
