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
        let mut deep = MlxClient::new(&cfg.deep_url, &cfg.deep_model, cfg.http_timeout_s);
        let mut fast_candidate = MlxClient::new(&cfg.fast_url, &cfg.fast_model, cfg.http_timeout_s);

        deep.policy = cfg.policies.policy(false, &cfg.deep_model);
        fast_candidate.policy = cfg.policies.policy(true, &cfg.fast_model);
        fast_candidate.tier = "fast";
        deep.execution = cfg.execution.clone();
        fast_candidate.execution = cfg.execution.clone();
        let same_endpoint =
            cfg.fast_url.trim_end_matches('/') == cfg.deep_url.trim_end_matches('/');
        let fast_available = if same_endpoint || cfg.strategy == crate::execution::Strategy::Single
        {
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

    /// Tier selection is per attempt, independent of parallel worker waves.
    /// Reserve at least one Deep repair whenever there is a repair budget.
    pub fn implementer(
        &self,
        routed_fast: bool,
        fast_attempts: usize,
        max_attempts: usize,
        attempt: usize,
    ) -> (&MlxClient, bool) {
        let limit = fast_attempts.min(max_attempts.saturating_sub(1).max(1));
        if routed_fast && self.fast_available && attempt <= limit {
            (&self.fast, true)
        } else {
            (&self.deep, false)
        }
    }

    /// Deterministic diagnostic extractor for repair turns (zero extra LLM round-trip).
    pub fn compress_diagnostic(&self, raw_error: &str) -> String {
        oracle::extract_repair_diagnostic(raw_error, 1600)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_worker_reserves_deep_repairs_after_fast_start() {
        let mut cfg = SwarmConfig {
            workers: 1,
            workers_explicit: true,
            ..Default::default()
        };
        let router = SwarmRouter {
            fast: MlxClient::new("fast", "2B", 1),
            deep: MlxClient::new("deep", "9B", 1),
            fast_available: true,
        };
        let tiers = |cfg: &SwarmConfig, routed_fast| {
            (1..=cfg.max_repairs)
                .map(|attempt| {
                    router
                        .implementer(routed_fast, cfg.fast_attempts, cfg.max_repairs, attempt)
                        .0
                        .model
                        .as_str()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(tiers(&cfg, true), ["2B", "9B", "9B"]);
        assert_eq!(tiers(&cfg, false), ["9B", "9B", "9B"]);
        cfg.fast_attempts = 3;
        assert_eq!(tiers(&cfg, true), ["2B", "2B", "9B"]);
        cfg.max_repairs = 1;
        assert_eq!(tiers(&cfg, true), ["2B"]);
    }
}
