//! Layered configuration for mlx-swarm:
//! CLI flags > Environment variables > Config JSON file > Safe 16GB M1 Pro defaults.
//!
//! Security boundary (F8):
//! - Never auto-reads `.env` from untrusted target repo `cwd` or `cwd.parent()`.
//! - Loads `JEV_API_KEY` + `JEV_API_URL` atomically from a single trusted source
//!   (process env, explicit `--env-file`, or tool-home `.env`).
//! - Enforces a Jev host allowlist unless `--allow-jev-host` is explicitly passed.

use crate::execution::{Execution, Limits, Strategy};
use crate::json::{self, JsonValue};
use crate::region::EditMode;
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const ALLOWED_JEV_HOSTS: &[&str] = &["api.typesafe.ai", "api.us.typesafe.ai", "openrouter.ai"];

#[derive(Debug, Clone)]
pub enum AuditMode {
    Observe,
    Gate,
    Repair,
}

#[derive(Debug, Clone)]
pub struct SwarmConfig {
    pub audit_mode: AuditMode,
    pub caller_advisory: bool,
    pub repo_root: PathBuf,
    pub deep_url: String,
    pub deep_model: String,
    pub fast_url: String,
    pub fast_model: String,
    pub policies: crate::context::Policies,
    pub strategy: Strategy,
    pub limits: Limits,
    pub execution: std::sync::Arc<Execution>,
    pub challenge_cmd: Option<String>,
    pub milestone_oracles: BTreeMap<String, String>,
    pub workers: usize,
    pub workers_explicit: bool,
    pub quorum: usize,
    pub temperatures: Vec<f32>,
    pub max_repairs: usize,
    pub max_tokens_plan: usize,
    pub max_tokens_patch: usize,
    pub max_tokens_audit: usize,
    pub repo_map_chars: usize,
    pub oracle_cmd: Option<String>,
    pub oracle_timeout_s: u64,
    pub http_timeout_s: u64,
    pub enable_planner: bool,
    /// All strategies treat planner suggestions as advisory. This switch omits them.
    pub no_planner_invariants: bool,
    pub allow_test_edits: bool,
    pub mutation_floor_pct: Option<u8>,
    pub spec_probe: bool,
    pub public_gate: bool,
    pub public_examples: Option<PathBuf>,
    pub public_probe: Option<String>,
    pub visible_test_chars: usize,
    pub max_swap_mb: Option<u64>,
    pub caller_check: bool,
    pub enable_tdd: bool,
    pub enable_auditor: bool,
    pub enable_lsp: bool,
    pub auto_tier: bool,
    pub fast_attempts: usize,
    pub deep_decompose: bool,
    pub edit_mode: EditMode,
    pub worker_thinking: Option<bool>,
    pub lsp_bin: Option<String>,
    pub apply_winner: bool,
    pub patch_out_dir: PathBuf,
    pub blackboard_db: PathBuf,
    pub telemetry_jsonl: PathBuf,
    // Jev 1.16 Decision Engine settings
    pub jev_api_key: Option<String>,
    pub jev_api_url: Option<String>,
    pub jev_credential_source: Option<String>,
    pub allow_jev_host: bool,
    pub jev_model: String,
    pub jev_convergence_threshold: f64,
    pub jev_merge_threshold: f64,
    pub jev_max_state_bytes: usize,
    pub jev_timeout_ms: u64,
    pub jev_max_calls: usize,
    pub jev_observe: bool,
    pub offline_only: bool,
}

pub fn normalize_endpoint(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    }
}

pub fn extract_url_host(url: &str) -> Option<String> {
    let without_scheme = url
        .trim()
        .strip_prefix("https://")
        .or_else(|| url.trim().strip_prefix("http://"))?;
    let host_port = without_scheme.split('/').next()?;
    let host = host_port.split(':').next()?;
    if host.is_empty() {
        None
    } else {
        Some(host.to_ascii_lowercase())
    }
}

pub fn is_allowed_jev_host(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or_default();
    let host = authority.strip_suffix(":443").unwrap_or(authority);
    ALLOWED_JEV_HOSTS
        .iter()
        .any(|allowed| host.eq_ignore_ascii_case(allowed))
}

impl Default for SwarmConfig {
    fn default() -> Self {
        Self {
            repo_root: PathBuf::from("."),
            deep_url: normalize_endpoint("127.0.0.1:8080"),
            // F9: "default_model" prevents mlx_lm.server from evicting a loaded model (e.g. Gemma)
            deep_model: "default_model".to_string(),
            fast_url: normalize_endpoint("127.0.0.1:8081"),
            fast_model: "default_model".to_string(),
            policies: Default::default(),
            strategy: Strategy::Legacy,
            limits: Limits::default(),
            execution: Default::default(),
            challenge_cmd: None,
            milestone_oracles: Default::default(),
            workers: 3,
            workers_explicit: false,
            quorum: 0,
            temperatures: vec![0.15, 0.35, 0.55],
            max_repairs: 3,
            max_tokens_plan: 512,
            max_tokens_patch: 1536,
            max_tokens_audit: 512,
            repo_map_chars: 6000,
            oracle_cmd: None,
            oracle_timeout_s: 120,
            http_timeout_s: 180,
            enable_planner: true,
            no_planner_invariants: false,
            allow_test_edits: false,
            mutation_floor_pct: None,
            spec_probe: false,
            public_gate: false,
            public_examples: None,
            public_probe: None,
            visible_test_chars: 3600,
            max_swap_mb: None,
            audit_mode: AuditMode::Repair,
            caller_advisory: false,
            caller_check: false,
            enable_tdd: false,
            enable_auditor: true,
            enable_lsp: false,
            auto_tier: true,
            fast_attempts: 1,
            deep_decompose: false,
            edit_mode: EditMode::Auto,
            worker_thinking: Some(false),
            lsp_bin: None,
            apply_winner: false,
            patch_out_dir: PathBuf::from(".mlx-swarm/patches"),
            blackboard_db: PathBuf::from(".mlx-swarm/blackboard.sqlite"),
            telemetry_jsonl: PathBuf::from(".mlx-swarm/swarm_runs.jsonl"),
            jev_api_key: None,
            jev_api_url: None,
            jev_credential_source: None,
            allow_jev_host: false,
            jev_model: "typesafe/jev-1.16".to_string(),
            jev_convergence_threshold: 0.30,
            jev_merge_threshold: 0.70,
            jev_observe: false,
            jev_timeout_ms: 1500,
            jev_max_calls: 12,
            jev_max_state_bytes: 28_000,
            offline_only: false,
        }
    }
}

impl SwarmConfig {
    pub fn audit_policy(&self) -> &'static str {
        if !self.enable_auditor {
            return "off";
        }
        match self.audit_mode {
            AuditMode::Observe => "observe",
            AuditMode::Gate => "gate",
            AuditMode::Repair => "repair",
        }
    }

    pub fn set_audit_policy(&mut self, mode: &str) -> Result<(), String> {
        self.audit_mode = match mode {
            "observe" => AuditMode::Observe,
            "gate" => AuditMode::Gate,
            "off" | "repair" => AuditMode::Repair,
            _ => return Err("expected audit policy off, observe, gate or repair".into()),
        };
        self.enable_auditor = mode != "off";
        Ok(())
    }

    pub fn caller_mode(&self) -> &'static str {
        if !self.caller_check {
            "off"
        } else if self.caller_advisory {
            "advisory"
        } else {
            "required"
        }
    }

    pub fn set_caller_mode(&mut self, mode: &str) -> Result<(), String> {
        if !matches!(mode, "off" | "advisory" | "required") {
            return Err("expected caller mode off, advisory or required".into());
        }
        self.caller_advisory = mode == "advisory";
        self.caller_check = mode != "off";
        Ok(())
    }

    pub fn load(config_file: Option<&Path>) -> Result<Self, String> {
        Self::load_with_env_file(config_file, None)
    }

    pub fn load_with_env_file(
        config_file: Option<&Path>,
        explicit_env_file: Option<&Path>,
    ) -> Result<Self, String> {
        let mut cfg = Self::default();
        let (dotenv_map, dotenv_source) = load_trusted_dotenv(explicit_env_file)?;

        if let Some(path) = config_file {
            let text = fs::read_to_string(path)
                .map_err(|e| format!("failed to read config {}: {e}", path.display()))?;
            let val = json::parse(&text)
                .map_err(|e| format!("invalid JSON in {}: {e}", path.display()))?;
            cfg.apply_json(&val);
            for key in crate::context::Policies::KEYS {
                if let Some(v) = val.get(key) {
                    if key.ends_with("_tokens") {
                        let n = v
                            .as_u64()
                            .filter(|n| v.as_f64() == Some(*n as f64))
                            .ok_or_else(|| format!("invalid {key}"))?;
                        cfg.policies.set(key, &n.to_string())?;
                    } else {
                        cfg.policies
                            .set(key, v.as_str().ok_or_else(|| format!("invalid {key}"))?)?;
                    }
                }
            }
            if let Some(mode) = val.get("audit_policy") {
                if val.get("enable_auditor").is_some() {
                    return Err("choose either audit_policy or enable_auditor".into());
                }
                cfg.set_audit_policy(mode.as_str().ok_or("audit_policy must be a string")?)?;
            }
            if let Some(mode) = val.get("caller_check_mode") {
                if val.get("caller_check").is_some() {
                    return Err("choose either caller_check_mode or caller_check".into());
                }
                cfg.set_caller_mode(mode.as_str().ok_or("caller_check_mode must be a string")?)?;
            }
            if let Some(s) = val.get("strategy") {
                cfg.strategy = s.as_str().ok_or("strategy must be a string")?.parse()?;
            }
            let limit = |k| match val.get(k) {
                None => Ok(0),
                Some(v) => v
                    .as_u64()
                    .filter(|n| v.as_f64() == Some(*n as f64))
                    .ok_or_else(|| format!("{k} must be an unsigned integer")),
            };
            for key in ["jev_timeout_ms", "jev_max_calls", "jev_max_state_bytes"] {
                if val.get(key).is_some() {
                    let n = limit(key)?;
                    match key {
                        "jev_timeout_ms" if (1..=10_000).contains(&n) => cfg.jev_timeout_ms = n,
                        "jev_max_calls" if (1..=100).contains(&n) => cfg.jev_max_calls = n as usize,
                        "jev_max_state_bytes" if (1..=28_000).contains(&n) => {
                            cfg.jev_max_state_bytes = n as usize
                        }
                        _ => return Err(format!("invalid {key}")),
                    }
                }
            }
            for (key, range) in [
                ("jev_merge_threshold", 0.5..=1.0),
                ("jev_convergence_threshold", 0.0..=0.5),
            ] {
                if val
                    .get(key)
                    .is_some_and(|v| v.as_f64().is_none_or(|f| !range.contains(&f)))
                {
                    return Err(format!("invalid {key}"));
                }
            }
            if let Some(value) = val.get("allow_test_edits") {
                cfg.allow_test_edits = value.as_bool().ok_or("allow_test_edits must be boolean")?;
            }
            if let Some(value) = val.get("no_planner_invariants") {
                cfg.no_planner_invariants = value
                    .as_bool()
                    .ok_or("no_planner_invariants must be boolean")?;
            }
            if val.get("visible_test_chars").is_some() {
                cfg.visible_test_chars = limit("visible_test_chars")? as usize;
            }
            if let Some(value) = val.get("spec_probe") {
                cfg.spec_probe = value.as_bool().ok_or("spec_probe must be boolean")?;
            }
            if let Some(value) = val.get("public_gate") {
                cfg.public_gate = value.as_bool().ok_or("public_gate must be boolean")?;
            }
            if let Some(value) = val.get("public_examples") {
                cfg.public_examples = Some(PathBuf::from(
                    value.as_str().ok_or("public_examples must be a string")?,
                ));
            }
            if let Some(value) = val.get("public_probe") {
                cfg.public_probe = Some(
                    value
                        .as_str()
                        .ok_or("public_probe must be a string")?
                        .into(),
                );
            }
            if val.get("mutation_floor_pct").is_some() {
                let n = limit("mutation_floor_pct")?;
                if !(1..=100).contains(&n) {
                    return Err("mutation_floor_pct must be 1..100".into());
                }
                cfg.mutation_floor_pct = Some(n as u8);
            }
            if val.get("max_swap_mb").is_some() {
                cfg.max_swap_mb = Some(limit("max_swap_mb")?);
            }
            cfg.limits = Limits {
                seconds: limit("budget_seconds")?,
                tokens: limit("budget_tokens")? as usize,
                memory_mb: limit("memory_mb")?,
            };
            if let Some(command) = val.get("challenge_cmd") {
                cfg.challenge_cmd = Some(
                    command
                        .as_str()
                        .ok_or("challenge_cmd must be a string")?
                        .into(),
                );
            }
            if let Some(commands) = val.get("milestone_oracles") {
                for (id, command) in commands
                    .as_object()
                    .ok_or("milestone_oracles must map IDs to commands")?
                {
                    cfg.milestone_oracles.insert(
                        id.clone(),
                        command
                            .as_str()
                            .ok_or("milestone oracle must be a string")?
                            .into(),
                    );
                }
            }
        }

        cfg.apply_env(&dotenv_map, dotenv_source.as_deref());
        cfg.normalize_jev_model();
        Ok(cfg)
    }

    pub fn jev_mode(&self) -> &'static str {
        if self.offline_only || self.jev_api_key.is_none() || self.jev_api_url.is_none() {
            "off"
        } else if self.jev_observe {
            "observe"
        } else {
            "gate"
        }
    }

    pub fn validate_jev_host(&self) -> Result<(), String> {
        if self.offline_only {
            return Ok(());
        }
        if let (Some(key), Some(url)) = (&self.jev_api_key, &self.jev_api_url) {
            if key.is_empty() || key.chars().any(char::is_control) {
                return Err("invalid Jev credential".into());
            }
            if !url.starts_with("https://") && !url.starts_with("http://") {
                return Err("invalid Jev endpoint scheme".into());
            }
            if !self.allow_jev_host && !is_allowed_jev_host(url) {
                return Err(format!(
                    "refusing to send JEV_API_KEY to non-allowlisted host (allowed: {:?}; pass --allow-jev-host to override)",
                    ALLOWED_JEV_HOSTS
                ));
            }
        }
        Ok(())
    }

    pub fn normalize_jev_model(&mut self) {
        if let Some(ref url) = self.jev_api_url {
            if url.contains("typesafe.ai") {
                if self.jev_model == "typesafe/jev-1.16" || self.jev_model == "jev-1.16" {
                    self.jev_model = "jev-1.16.0".to_string();
                } else if let Some(stripped) = self.jev_model.strip_prefix("typesafe/") {
                    self.jev_model = stripped.to_string();
                }
            }
        }
    }

    fn apply_json(&mut self, v: &JsonValue) {
        if let Some(s) = v.get("deep_url").and_then(|x| x.as_str()) {
            self.deep_url = normalize_endpoint(s);
        }
        if let Some(s) = v.get("deep_model").and_then(|x| x.as_str()) {
            self.deep_model = s.to_string();
        }
        if let Some(s) = v.get("fast_url").and_then(|x| x.as_str()) {
            self.fast_url = normalize_endpoint(s);
        }
        if let Some(s) = v.get("fast_model").and_then(|x| x.as_str()) {
            self.fast_model = s.to_string();
        }
        if let Some(n) = v.get("workers").and_then(|x| x.as_usize()) {
            self.workers = n.max(1);
            self.workers_explicit = true;
        }
        if let Some(n) = v.get("quorum").and_then(|x| x.as_usize()) {
            self.quorum = n;
        }
        if let Some(b) = v.get("auto_tier").and_then(|x| x.as_bool()) {
            self.auto_tier = b;
        }
        if let Some(n) = v.get("fast_attempts").and_then(|x| x.as_usize()) {
            self.fast_attempts = n;
        }
        if let Some(b) = v.get("deep_decompose").and_then(|x| x.as_bool()) {
            self.deep_decompose = b;
        }
        if let Some(s) = v.get("edit_mode").and_then(|x| x.as_str()) {
            if let Ok(m) = EditMode::parse(s) {
                self.edit_mode = m;
            }
        }
        if let Some(b) = v.get("worker_thinking").and_then(|x| x.as_bool()) {
            self.worker_thinking = Some(b);
        }
        if let Some(arr) = v.get("temperatures").and_then(|x| x.as_array()) {
            let parsed: Vec<f32> = arr
                .iter()
                .filter_map(|x| x.as_f64().map(|f| f as f32))
                .collect();
            if !parsed.is_empty() {
                self.temperatures = parsed;
            }
        }
        if let Some(n) = v.get("max_tokens_patch").and_then(|x| x.as_usize()) {
            self.max_tokens_patch = n.max(1);
        }
        if let Some(n) = v.get("max_tokens_plan").and_then(|x| x.as_usize()) {
            self.max_tokens_plan = n.max(1);
        }
        if let Some(n) = v.get("max_tokens_audit").and_then(|x| x.as_usize()) {
            self.max_tokens_audit = n.max(1);
        }
        if let Some(n) = v.get("max_repairs").and_then(|x| x.as_usize()) {
            self.max_repairs = n.max(1);
        }
        if let Some(n) = v.get("repo_map_chars").and_then(|x| x.as_usize()) {
            self.repo_map_chars = n;
        }
        if let Some(s) = v.get("oracle_cmd").and_then(|x| x.as_str()) {
            self.oracle_cmd = Some(s.to_string());
        }
        if let Some(n) = v.get("oracle_timeout_s").and_then(|x| x.as_u64()) {
            self.oracle_timeout_s = n;
        }
        if let Some(b) = v.get("enable_planner").and_then(|x| x.as_bool()) {
            self.enable_planner = b;
        }
        if let Some(b) = v.get("caller_check").and_then(|x| x.as_bool()) {
            self.caller_check = b;
        }
        if let Some(b) = v.get("enable_tdd").and_then(|x| x.as_bool()) {
            self.enable_tdd = b;
        }
        if let Some(b) = v.get("enable_auditor").and_then(|x| x.as_bool()) {
            self.enable_auditor = b;
        }
        if let Some(b) = v.get("enable_lsp").and_then(|x| x.as_bool()) {
            self.enable_lsp = b;
        }
        if let Some(s) = v.get("jev_model").and_then(|x| x.as_str()) {
            self.jev_model = s.to_string();
        }
        if let Some(f) = v.get("jev_convergence_threshold").and_then(|x| x.as_f64()) {
            self.jev_convergence_threshold = f;
        }
        if let Some(f) = v.get("jev_merge_threshold").and_then(|x| x.as_f64()) {
            self.jev_merge_threshold = f;
        }
    }

    fn apply_env(&mut self, dotenv: &BTreeMap<String, String>, dotenv_source: Option<&str>) {
        let get_proc =
            |k: &str| -> Option<String> { env::var(k).ok().filter(|v| !v.trim().is_empty()) };
        let get_any = |k: &str| -> Option<String> {
            get_proc(k).or_else(|| dotenv.get(k).cloned().filter(|v| !v.trim().is_empty()))
        };

        if let Some(s) = get_any("SWARM_REPO") {
            self.repo_root = PathBuf::from(s);
        }
        if let Some(s) = get_any("MLX_DEEP_URL").or_else(|| get_any("MLX_URL")) {
            self.deep_url = normalize_endpoint(&s);
        }
        if let Some(s) = get_any("MLX_DEEP_MODEL").or_else(|| get_any("MLX_MODEL")) {
            self.deep_model = s;
        }
        if let Some(s) = get_any("MLX_FAST_URL") {
            self.fast_url = normalize_endpoint(&s);
        }
        if let Some(s) = get_any("MLX_FAST_MODEL") {
            self.fast_model = s;
        }
        if let Some(s) = get_any("SWARM_ORACLE") {
            self.oracle_cmd = Some(s);
        }
        if let Some(s) = get_any("SWARM_WORKERS") {
            if let Ok(n) = s.parse::<usize>() {
                self.workers = n.max(1);
                self.workers_explicit = true;
            }
        }
        if let Some(s) = get_any("SWARM_QUORUM") {
            if let Ok(n) = s.parse::<usize>() {
                self.quorum = n;
            }
        }
        if get_any("SWARM_DEEP").as_deref() == Some("1") {
            self.deep_decompose = true;
        }
        if let Some(s) = get_any("SWARM_MAX_REPAIRS") {
            if let Ok(n) = s.parse::<usize>() {
                self.max_repairs = n.max(1);
            }
        }

        // F8: Atomic credential-origin pairing — JEV_API_KEY and JEV_API_URL MUST come from the same source.
        let proc_key = get_proc("JEV_API_KEY")
            .or_else(|| get_proc("TYPESAFE_API_KEY"))
            .or_else(|| get_proc("OPENROUTER_API_KEY"));
        let proc_url = get_proc("JEV_API_URL")
            .or_else(|| get_proc("TYPESAFE_API_URL"))
            .or_else(|| get_proc("SYSTEMONE_API_URL"));

        if let (Some(k), Some(u)) = (proc_key, proc_url) {
            self.jev_api_key = Some(k);
            self.jev_api_url = Some(u);
            self.jev_credential_source = Some("process environment".to_string());
        } else {
            let dot_key = dotenv
                .get("JEV_API_KEY")
                .or_else(|| dotenv.get("TYPESAFE_API_KEY"))
                .or_else(|| dotenv.get("OPENROUTER_API_KEY"))
                .cloned()
                .filter(|v| !v.trim().is_empty());
            let dot_url = dotenv
                .get("JEV_API_URL")
                .or_else(|| dotenv.get("TYPESAFE_API_URL"))
                .or_else(|| dotenv.get("SYSTEMONE_API_URL"))
                .cloned()
                .filter(|v| !v.trim().is_empty());
            if let (Some(k), Some(u)) = (dot_key, dot_url) {
                self.jev_api_key = Some(k);
                self.jev_api_url = Some(u);
                self.jev_credential_source = dotenv_source.map(|s| s.to_string());
            }
        }

        if let Some(s) = get_any("JEV_MODEL").or_else(|| get_any("TYPESAFE_DEFAULT_MODEL")) {
            self.jev_model = s;
        }
        if get_any("SWARM_OFFLINE").as_deref() == Some("1")
            || env::var("HF_HUB_OFFLINE").ok().as_deref() == Some("1")
        {
            self.offline_only = true;
        }
    }

    pub(crate) fn attempt_limit(&self) -> usize {
        if self.policies.clean_retry {
            self.max_repairs.min(3)
        } else {
            self.max_repairs
        }
    }

    pub fn temperature_for_worker(&self, idx: usize) -> f32 {
        if self.temperatures.is_empty() {
            return 0.2 + (idx as f32) * 0.25;
        }
        self.temperatures[idx % self.temperatures.len()]
    }
}

/// Loads key=value pairs strictly from a SINGLE trusted `.env` file (F8):
///   1. Explicit `--env-file <PATH>` if supplied
///   2. Otherwise the first `.env` found in ancestor directories of the `mlx-swarm` executable
///
/// Never reads `cwd/.env` or `cwd/../.env`, preventing untrusted target repositories from
/// hijacking `JEV_API_URL` or injecting settings.
pub fn load_trusted_dotenv(
    explicit_env_file: Option<&Path>,
) -> Result<(BTreeMap<String, String>, Option<String>), String> {
    if let Some(path) = explicit_env_file {
        let text = fs::read_to_string(path)
            .map_err(|e| format!("failed to read --env-file {}: {e}", path.display()))?;
        return Ok((parse_dotenv(&text), Some(path.display().to_string())));
    }

    if let Ok(exe) = env::current_exe() {
        let mut cur = exe.parent();
        for _ in 0..5 {
            if let Some(dir) = cur {
                let candidate = dir.join(".env");
                if let Ok(text) = fs::read_to_string(&candidate) {
                    return Ok((parse_dotenv(&text), Some(candidate.display().to_string())));
                }
                cur = dir.parent();
            } else {
                break;
            }
        }
    }

    Ok((BTreeMap::new(), None))
}

pub fn parse_dotenv(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let stripped = line.strip_prefix("export ").unwrap_or(line).trim();
        if let Some((k, v)) = stripped.split_once('=') {
            let key = k.trim();
            if key.is_empty() {
                continue;
            }
            let val = unquote_dotenv_val(v.trim());
            map.entry(key.to_string()).or_insert(val);
        }
    }
    map
}

fn unquote_dotenv_val(raw: &str) -> String {
    if raw.len() >= 2
        && ((raw.starts_with('"') && raw.ends_with('"'))
            || (raw.starts_with('\'') && raw.ends_with('\'')))
    {
        raw[1..raw.len() - 1].to_string()
    } else {
        raw.to_string()
    }
}
