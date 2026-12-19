//! Layered configuration for mlx-swarm:
//! CLI flags > Environment variables > Config JSON file > Safe 16GB M1 Pro defaults.

use crate::json::{self, JsonValue};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct SwarmConfig {
    pub repo_root: PathBuf,
    pub deep_url: String,
    pub deep_model: String,
    pub fast_url: String,
    pub fast_model: String,
    pub workers: usize,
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
    pub enable_tdd: bool,
    pub enable_auditor: bool,
    pub enable_lsp: bool,
    pub auto_tier: bool,
    pub deep_decompose: bool,
    pub lsp_bin: Option<String>,
    pub apply_winner: bool,
    pub patch_out_dir: PathBuf,
    pub blackboard_db: PathBuf,
    pub telemetry_jsonl: PathBuf,
    // Jev 1.16 Decision Engine settings (set JEV_API_KEY and JEV_API_URL to enable)
    pub jev_api_key: Option<String>,
    pub jev_api_url: Option<String>,
    pub jev_model: String,
    pub jev_convergence_threshold: f64,
    pub jev_merge_threshold: f64,
    pub jev_max_state_bytes: usize,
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

impl Default for SwarmConfig {
    fn default() -> Self {
        Self {
            repo_root: PathBuf::from("."),
            deep_url: normalize_endpoint("127.0.0.1:8080"),
            deep_model: "mlx-community/Qwen3.5-2B-MLX-4bit".to_string(),
            fast_url: normalize_endpoint("127.0.0.1:8081"),
            fast_model: "mlx-community/Qwen3.5-2B-MLX-4bit".to_string(),
            workers: 3,
            quorum: 0,
            temperatures: vec![0.15, 0.45, 0.75],
            max_repairs: 3,
            max_tokens_plan: 512,
            max_tokens_patch: 1536,
            max_tokens_audit: 512,
            repo_map_chars: 6000,
            oracle_cmd: None,
            oracle_timeout_s: 120,
            http_timeout_s: 180,
            enable_planner: true,
            enable_tdd: false,
            enable_auditor: true,
            enable_lsp: false,
            auto_tier: true,
            deep_decompose: false,
            lsp_bin: None,
            apply_winner: false,
            patch_out_dir: PathBuf::from(".mlx-swarm/patches"),
            blackboard_db: PathBuf::from(".mlx-swarm/blackboard.sqlite"),
            telemetry_jsonl: PathBuf::from(".mlx-swarm/swarm_runs.jsonl"),
            jev_api_key: None,
            jev_api_url: None,
            jev_model: "typesafe/jev-1.16".to_string(),
            jev_convergence_threshold: 0.45,
            jev_merge_threshold: 0.75,
            // TypeSafe docs: keep state < 32,000 bytes for fast default mode
            jev_max_state_bytes: 28_000,
            offline_only: false,
        }
    }
}

impl SwarmConfig {
    pub fn load(config_file: Option<&Path>) -> Result<Self, String> {
        let mut cfg = Self::default();
        let dotenv_map = load_dotenv_chain(None);

        if let Some(path) = config_file {
            let text = fs::read_to_string(path)
                .map_err(|e| format!("failed to read config {}: {e}", path.display()))?;
            let val = json::parse(&text)
                .map_err(|e| format!("invalid JSON in {}: {e}", path.display()))?;
            cfg.apply_json(&val);
        }

        cfg.apply_env(&dotenv_map);
        cfg.normalize_jev_model();
        Ok(cfg)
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
        }
        if let Some(n) = v.get("quorum").and_then(|x| x.as_usize()) {
            self.quorum = n;
        }
        if let Some(b) = v.get("auto_tier").and_then(|x| x.as_bool()) {
            self.auto_tier = b;
        }
        if let Some(b) = v.get("deep_decompose").and_then(|x| x.as_bool()) {
            self.deep_decompose = b;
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
        if let Some(b) = v.get("enable_tdd").and_then(|x| x.as_bool()) {
            self.enable_tdd = b;
        }
        if let Some(b) = v.get("enable_auditor").and_then(|x| x.as_bool()) {
            self.enable_auditor = b;
        }
        if let Some(b) = v.get("enable_lsp").and_then(|x| x.as_bool()) {
            self.enable_lsp = b;
        }
        if let Some(s) = v.get("jev_api_url").and_then(|x| x.as_str()) {
            if !s.trim().is_empty() {
                self.jev_api_url = Some(s.trim().to_string());
            }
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

    fn apply_env(&mut self, dotenv: &std::collections::BTreeMap<String, String>) {
        let get = |k: &str| -> Option<String> {
            env::var(k)
                .ok()
                .filter(|v| !v.trim().is_empty())
                .or_else(|| dotenv.get(k).cloned().filter(|v| !v.trim().is_empty()))
        };

        if let Some(s) = get("SWARM_REPO") {
            self.repo_root = PathBuf::from(s);
        }
        if let Some(s) = get("MLX_DEEP_URL").or_else(|| get("MLX_URL")) {
            self.deep_url = normalize_endpoint(&s);
        }
        if let Some(s) = get("MLX_DEEP_MODEL").or_else(|| get("MLX_MODEL")) {
            self.deep_model = s;
        }
        if let Some(s) = get("MLX_FAST_URL") {
            self.fast_url = normalize_endpoint(&s);
        }
        if let Some(s) = get("MLX_FAST_MODEL") {
            self.fast_model = s;
        }
        if let Some(s) = get("SWARM_ORACLE") {
            self.oracle_cmd = Some(s);
        }
        if let Some(s) = get("SWARM_WORKERS") {
            if let Ok(n) = s.parse::<usize>() {
                self.workers = n.max(1);
            }
        }
        if let Some(s) = get("SWARM_QUORUM") {
            if let Ok(n) = s.parse::<usize>() {
                self.quorum = n;
            }
        }
        if get("SWARM_DEEP").as_deref() == Some("1") {
            self.deep_decompose = true;
        }
        if let Some(s) = get("SWARM_MAX_REPAIRS") {
            if let Ok(n) = s.parse::<usize>() {
                self.max_repairs = n.max(1);
            }
        }
        if let Some(s) = get("JEV_API_KEY")
            .or_else(|| get("TYPESAFE_API_KEY"))
            .or_else(|| get("OPENROUTER_API_KEY"))
        {
            self.jev_api_key = Some(s);
        }
        if let Some(s) = get("JEV_API_URL")
            .or_else(|| get("TYPESAFE_API_URL"))
            .or_else(|| get("SYSTEMONE_API_URL"))
        {
            self.jev_api_url = Some(s);
        }
        if let Some(s) = get("JEV_MODEL").or_else(|| get("TYPESAFE_DEFAULT_MODEL")) {
            self.jev_model = s;
        }
        if get("SWARM_OFFLINE").as_deref() == Some("1")
            || env::var("HF_HUB_OFFLINE").ok().as_deref() == Some("1")
        {
            self.offline_only = true;
        }
    }

    pub fn temperature_for_worker(&self, idx: usize) -> f32 {
        if self.temperatures.is_empty() {
            return 0.2 + (idx as f32) * 0.25;
        }
        self.temperatures[idx % self.temperatures.len()]
    }
}

/// Loads key=value pairs from `.env` files in priority order (never overriding process env):
/// 1. Current working directory `.env`
/// 2. Explicit extra directory `.env` (if any)
/// 3. Ancestor directories of the `mlx-swarm` executable
pub fn load_dotenv_chain(extra_dir: Option<&Path>) -> std::collections::BTreeMap<String, String> {
    let mut map = std::collections::BTreeMap::new();
    let mut candidates: Vec<PathBuf> = Vec::new();

    if let Ok(cwd) = env::current_dir() {
        candidates.push(cwd.join(".env"));
        if let Some(parent) = cwd.parent() {
            candidates.push(parent.join(".env"));
        }
    }
    if let Some(d) = extra_dir {
        candidates.push(d.join(".env"));
    }
    if let Ok(exe) = env::current_exe() {
        let mut cur = exe.parent();
        for _ in 0..5 {
            if let Some(dir) = cur {
                candidates.push(dir.join(".env"));
                cur = dir.parent();
            } else {
                break;
            }
        }
    }

    for path in candidates {
        if let Ok(text) = fs::read_to_string(&path) {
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
