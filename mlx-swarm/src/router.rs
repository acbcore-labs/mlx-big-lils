//! 2-Tier Fast/Deep MLX Router for 16GB Apple Silicon.
//! - Deep Tier (:8080): Gemma 4 / Qwen3.5-9B / Mellum (or Qwen3.5-2B today)
//! - Fast Tier (:8081): Always-resident Qwen3.5-2B (1.16 GB, 112 tok/s)
//!
//! Gracefully falls back to single-tier routing if only the Deep server is running.

use crate::config::SwarmConfig;
use crate::mlx::MlxClient;
use crate::oracle;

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

    /// Deterministic diagnostic extractor for repair turns (zero extra LLM round-trip).
    pub fn compress_diagnostic(&self, raw_error: &str) -> String {
        oracle::extract_repair_diagnostic(raw_error, 1600)
    }
}
