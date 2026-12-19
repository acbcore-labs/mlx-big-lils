//! 2-Tier Fast/Deep MLX Router for 16GB Apple Silicon.
//! - Deep Tier (:8080): Gemma 4 12B / Qwen3.5-9B / Mellum2.1-12B-A2.5B (or Qwen3.5-2B today)
//! - Fast Tier (:8081): Always-resident Qwen3.5-2B (1.16 GB, 112 tok/s) for diagnostic compression & triage
//!
//! Gracefully falls back to single-tier routing if only the Deep server is running.

use crate::config::SwarmConfig;
use crate::mlx::MlxClient;

#[derive(Debug, Clone)]
pub struct SwarmRouter {
    pub deep: MlxClient,
    pub fast: MlxClient,
    pub fast_available: bool,
}

impl SwarmRouter {
    pub fn from_config(cfg: &SwarmConfig) -> Self {
        let deep = MlxClient::new(&cfg.deep_url, &cfg.deep_model, cfg.http_timeout_s);
        let fast_candidate = MlxClient::new(&cfg.fast_url, &cfg.fast_model, cfg.http_timeout_s);

        let same_endpoint = cfg.fast_url.trim_end_matches('/') == cfg.deep_url.trim_end_matches('/');
        let fast_available = if same_endpoint {
            false
        } else {
            fast_candidate.is_healthy()
        };

        let fast = if fast_available {
            fast_candidate
        } else {
            deep.clone()
        };

        Self {
            deep,
            fast,
            fast_available,
        }
    }

    /// Uses the 2B Fast Tier to distill noisy C++ template / ASan / Cargo compiler output
    /// down to exact root causes so the Deep Tier spends zero context on log noise.
    pub fn compress_diagnostic(&self, raw_error: &str) -> String {
        if raw_error.len() < 500 {
            return raw_error.to_string();
        }
        let sys = "Extract ONLY the exact file:line, root compiler/sanitizer/test error, and expected vs actual type or value. Max 6 concise bullet points. Zero fluff.";
        let clipped: String = raw_error.chars().take(4500).collect();

        match self.fast.chat(sys, &clipped, 0.0, 256) {
            Ok(comp) if !comp.content.trim().is_empty() => comp.content,
            _ => raw_error.chars().take(1500).collect(),
        }
    }
}
