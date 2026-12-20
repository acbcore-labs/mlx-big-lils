//! DecisionEngine trait for fast, calibrated swarm control (Jev 1.16 v2 wire contract):
//!   1. `JevClient`: TypeSafe Jev 1.16 System One decision model (`choice`, `noul`, `score`)
//!      - Uses `"true"` / `"false"` NoulCriteria keys per OpenAPI v0.2.0
//!      - Uses descriptive non-positional choice labels mapped back to worker IDs
//!      - Splits Choice (Call 1, skipped when 1 candidate passes) and Noul+Score (Call 2)
//!        because questions in a single Jev call cannot see each other's answers
//!      - Applies an explicit 3-way truth table: >=0.70 Accept, 0.30..0.70 Undecided, <=0.30 Reject
//!      - Validates winner_id strictly against passing candidate IDs (F12)
//!   2. `DeterministicJudge`: Zero-network, zero-LLM deterministic fallback scoring
//!      `(oracle_passed, zero_warnings, diff_minimality)` + duplicate-error thrash detection.

use crate::config::SwarmConfig;
use crate::finalize::OracleKind;
use crate::http;
use crate::json::JsonValue;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeDecision {
    Accept,
    Undecided,
    Reject,
}

impl MergeDecision {
    pub fn from_probability(prob: f64, accept_threshold: f64, reject_threshold: f64) -> Self {
        if prob >= accept_threshold {
            MergeDecision::Accept
        } else if prob <= reject_threshold {
            MergeDecision::Reject
        } else {
            MergeDecision::Undecided
        }
    }
}

#[derive(Debug, Clone)]
pub struct CandidateReport {
    pub id: usize,
    pub temperature: f32,
    pub attempts: usize,
    pub passed_oracle: bool,
    pub oracle_kind: OracleKind,
    pub test_count: Option<usize>,
    pub warning_count: usize,
    pub error_count: usize,
    pub changed_paths: Vec<String>,
    pub diff: String,
    pub oracle_summary: String,
    pub pruned_reason: Option<String>,
}

impl CandidateReport {
    pub fn diff_lines_changed(&self) -> usize {
        self.diff
            .lines()
            .filter(|l| {
                (l.starts_with('+') && !l.starts_with("+++"))
                    || (l.starts_with('-') && !l.starts_with("---"))
            })
            .count()
    }
}

#[derive(Debug, Clone)]
pub struct Verdict {
    pub winner_id: Option<usize>,
    pub confidence: f64,
    pub safe_to_merge_prob: f64,
    pub merge_decision: MergeDecision,
    pub quality_score: Option<f64>,
    pub engine: String,
    pub cost_usd: f64,
}

#[derive(Debug, Clone)]
pub struct ConvergenceCheck {
    pub should_continue: bool,
    pub probability: f64,
    pub cost_usd: f64,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct TaskRoute {
    pub use_fast_tier: bool,
    pub needs_multi_file_plan: bool,
    pub confidence: f64,
    pub cost_usd: f64,
}

pub trait DecisionEngine: Send + Sync {
    fn name(&self) -> String;
    fn route_task(&self, task: &str, file_count: usize) -> Result<TaskRoute, String>;
    fn pick_winner(
        &self,
        task: &str,
        invariants: &[String],
        candidates: &[CandidateReport],
    ) -> Result<Verdict, String>;
    fn check_convergence(&self, prev_error: &str, curr_error: &str) -> Result<ConvergenceCheck, String>;
    fn total_cost_usd(&self) -> f64;
}

/// Validates that a judge-selected winner ID actually belongs to the passing non-empty set (F12).
/// If invalid or missing, deterministically selects the best passing candidate.
pub fn validate_or_fallback_winner(
    proposed_id: Option<usize>,
    candidates: &[CandidateReport],
) -> Option<usize> {
    let passing: Vec<&CandidateReport> = candidates
        .iter()
        .filter(|c| c.passed_oracle && !c.diff.trim().is_empty())
        .collect();
    if passing.is_empty() {
        return None;
    }
    if let Some(pid) = proposed_id {
        if passing.iter().any(|c| c.id == pid) {
            return Some(pid);
        }
        eprintln!(
            "[judge] ignoring invalid winner_id={pid} (not in passing set {:?}); falling back to deterministic winner",
            passing.iter().map(|c| c.id).collect::<Vec<_>>()
        );
    }
    passing
        .into_iter()
        .min_by_key(|c| (c.warning_count, c.attempts, c.diff_lines_changed(), c.diff.len()))
        .map(|c| c.id)
}

pub struct JevClient {
    api_url: String,
    api_key: String,
    model: String,
    convergence_threshold: f64,
    merge_threshold: f64,
    max_state_bytes: usize,
    execution: std::sync::Arc<crate::execution::Execution>,
    cost_micro_usd: AtomicU64,
}

impl JevClient {
    pub fn from_config(cfg: &SwarmConfig) -> Option<Self> {
        if cfg.offline_only {
            return None;
        }
        if let Err(e) = cfg.validate_jev_host() {
            eprintln!("[jev] {e}");
            return None;
        }
        let api_key = cfg.jev_api_key.clone()?;
        let api_url = cfg.jev_api_url.clone()?;
        Some(Self {
            api_url,
            api_key,
            model: cfg.jev_model.clone(),
            convergence_threshold: cfg.jev_convergence_threshold,
            merge_threshold: cfg.jev_merge_threshold,
            max_state_bytes: cfg.jev_max_state_bytes,
            execution: cfg.execution.clone(),
            cost_micro_usd: AtomicU64::new(0),
        })
    }

    fn record_cost(&self, resp: &JsonValue) -> f64 {
        let usage = resp.get("usage");
        let explicit_cost = usage.and_then(|u| u.get("cost")).and_then(|c| c.as_f64());

        // TypeSafe direct API returns input_tokens ($0.042/1M input, $0 output)
        let cost = explicit_cost.unwrap_or_else(|| {
            let input_tokens = usage
                .and_then(|u| u.get("input_tokens"))
                .and_then(|t| t.as_f64())
                .unwrap_or(0.0);
            input_tokens * (0.042 / 1_000_000.0)
        });

        if cost > 0.0 {
            let micro = (cost * 1_000_000.0).round() as u64;
            self.cost_micro_usd.fetch_add(micro, Ordering::Relaxed);
        }
        cost
    }

    /// Sends a minimal ~15-token `noul` test call to verify API key, URL, and model ID.
    pub fn ping(&self) -> Result<(String, f64, f64), String> {
        let q = JsonValue::from_pairs([
            ("type", JsonValue::from("noul")),
            (
                "instructions",
                JsonValue::from("Does the text confirm that all unit tests passed?"),
            ),
            (
                "criteria",
                JsonValue::from_pairs([
                    ("true", JsonValue::from("Tests passed with zero failures.")),
                    ("false", JsonValue::from("Tests failed, errored, or did not run.")),
                ]),
            ),
        ]);
        let payload = JsonValue::from_pairs([
            ("model", JsonValue::from(self.model.as_str())),
            ("state", JsonValue::from("test result: ok. 10 passed; 0 failed.")),
            ("questions", JsonValue::from_pairs([("ok", q)])),
        ]);
        let resp = http::post_json(&self.api_url, &payload, Some(&self.api_key), self.execution.timeout(30)?)?;
        let cost = self.record_cost(&resp);
        let served_model = resp
            .get("model")
            .and_then(|m| m.as_str())
            .unwrap_or(&self.model)
            .to_string();
        let prob = resp
            .get("answers")
            .and_then(|a| a.get("ok"))
            .and_then(|o| o.get("noul").or_else(|| o.get("probability")))
            .and_then(|p| p.as_f64())
            .unwrap_or(0.0);
        Ok((served_model, prob, cost))
    }
}

impl DecisionEngine for JevClient {
    fn name(&self) -> String {
        format!("jev ({})", self.model)
    }

    fn total_cost_usd(&self) -> f64 {
        (self.cost_micro_usd.load(Ordering::Relaxed) as f64) / 1_000_000.0
    }

    fn route_task(&self, task: &str, file_count: usize) -> Result<TaskRoute, String> {
        let state = JsonValue::from_pairs([
            ("task", JsonValue::from(task)),
            ("explicit_file_count", JsonValue::from(file_count)),
        ]);
        let fast_q = JsonValue::from_pairs([
            ("type", JsonValue::from("noul")),
            (
                "instructions",
                JsonValue::from(
                    "Can a small 2B-parameter fast coding model safely handle this task in 1-2 edits without needing a larger deep-reasoning model?",
                ),
            ),
            (
                "criteria",
                JsonValue::from_pairs([
                    ("true", JsonValue::from("Localized bugfix, small helper, typo, simple unit test, or single-function tweak.")),
                    ("false", JsonValue::from("Multi-file refactor, concurrency/memory-safety design, complex algorithm, or architectural change.")),
                ]),
            ),
        ]);
        let plan_q = JsonValue::from_pairs([
            ("type", JsonValue::from("noul")),
            (
                "instructions",
                JsonValue::from(
                    "Does this task require multi-file milestone decomposition before editing?",
                ),
            ),
            (
                "criteria",
                JsonValue::from_pairs([
                    ("true", JsonValue::from("Requires coordinated edits across multiple files or sequential milestones.")),
                    ("false", JsonValue::from("Self-contained change achievable in a single pass.")),
                ]),
            ),
        ]);
        let payload = JsonValue::from_pairs([
            ("model", JsonValue::from(self.model.as_str())),
            ("state", state),
            (
                "questions",
                JsonValue::from_pairs([("fast_tier", fast_q), ("multi_file", plan_q)]),
            ),
        ]);
        let resp = match http::post_json(&self.api_url, &payload, Some(&self.api_key), self.execution.timeout(30)?) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("[jev] route_task fallback ({e})");
                return DeterministicJudge.route_task(task, file_count);
            }
        };
        let cost = self.record_cost(&resp);
        let answers = resp.get("answers");
        let fast_prob = answers
            .and_then(|a| a.get("fast_tier"))
            .and_then(|q| q.get("noul").or_else(|| q.get("probability")))
            .and_then(|p| p.as_f64())
            .unwrap_or(0.0);
        let multi_prob = answers
            .and_then(|a| a.get("multi_file"))
            .and_then(|q| q.get("noul").or_else(|| q.get("probability")))
            .and_then(|p| p.as_f64())
            .unwrap_or(0.5);
        Ok(TaskRoute {
            use_fast_tier: fast_prob >= 0.78 && file_count <= 1,
            needs_multi_file_plan: multi_prob >= 0.65 || file_count > 1,
            confidence: fast_prob.max(1.0 - fast_prob),
            cost_usd: cost,
        })
    }

    /// 2-Step Jev 1.16 Judging:
    ///   Call 1 (`Choice`, only if >= 2 passing): picks the best diff using descriptive non-positional labels.
    ///   Call 2 (`Noul safe_to_merge` + `Score quality`): evaluates ONLY the chosen diff.
    fn pick_winner(
        &self,
        task: &str,
        invariants: &[String],
        candidates: &[CandidateReport],
    ) -> Result<Verdict, String> {
        let passing: Vec<&CandidateReport> = candidates
            .iter()
            .filter(|c| c.passed_oracle && !c.diff.trim().is_empty())
            .collect();

        if passing.is_empty() {
            return Ok(Verdict {
                winner_id: None,
                confidence: 0.0,
                safe_to_merge_prob: 0.0,
                merge_decision: MergeDecision::Reject,
                quality_score: None,
                engine: self.name(),
                cost_usd: 0.0,
            });
        }

        let inv_arr = JsonValue::array(
            invariants
                .iter()
                .map(|s| JsonValue::from(s.as_str()))
                .collect(),
        );

        let mut total_cost = 0.0;
        let (chosen_id, choice_conf) = if passing.len() == 1 {
            (passing[0].id, 1.0)
        } else {
            // Step 1: Choice across >= 2 passing candidates with descriptive non-positional labels
            let per_diff_budget = (self.max_state_bytes.saturating_sub(4000)) / passing.len();
            let mut cand_json = Vec::new();
            let mut choice_criteria = BTreeMap::new();
            let mut label_to_id: BTreeMap<String, usize> = BTreeMap::new();

            for c in &passing {
                let lines = c.diff_lines_changed();
                let label = format!(
                    "patch_{lines}lines_{}warn_{}try_w{}",
                    c.warning_count, c.attempts, c.id
                );
                label_to_id.insert(label.clone(), c.id);
                let clipped_diff: String = c.diff.chars().take(per_diff_budget).collect();
                cand_json.push(JsonValue::from_pairs([
                    ("label", JsonValue::from(label.as_str())),
                    ("attempts", JsonValue::from(c.attempts)),
                    ("warnings", JsonValue::from(c.warning_count)),
                    ("lines_changed", JsonValue::from(lines)),
                    ("oracle_summary", JsonValue::from(c.oracle_summary.as_str())),
                    ("diff", JsonValue::from(clipped_diff)),
                ]));
                choice_criteria.insert(
                    label.clone(),
                    JsonValue::from(format!(
                        "Option `{label}` ({lines} changed lines, {} warnings) best satisfies the task and invariants with clean, minimal code.",
                        c.warning_count
                    )),
                );
            }

            let state1 = JsonValue::from_pairs([
                ("task", JsonValue::from(task)),
                ("invariants", inv_arr.clone()),
                ("candidates", JsonValue::array(cand_json)),
            ]);
            let winner_q = JsonValue::from_pairs([
                ("type", JsonValue::from("choice")),
                (
                    "instructions",
                    JsonValue::from(
                        "Select the single candidate patch from `candidates` that best satisfies `task` and all `invariants` with minimal, bug-free changes.",
                    ),
                ),
                ("criteria", JsonValue::Object(choice_criteria)),
            ]);
            let payload1 = JsonValue::from_pairs([
                ("model", JsonValue::from(self.model.as_str())),
                ("state", state1),
                ("questions", JsonValue::from_pairs([("winner", winner_q)])),
            ]);

            match http::post_json(&self.api_url, &payload1, Some(&self.api_key), self.execution.timeout(30)?) {
                Ok(resp1) => {
                    total_cost += self.record_cost(&resp1);
                    let raw_label = resp1
                        .get("answers")
                        .and_then(|a| a.get("winner"))
                        .and_then(|w| w.get("choice"))
                        .and_then(|c| c.as_str());
                    let proposed = raw_label.and_then(|l| label_to_id.get(l).copied());
                    let conf = resp1
                        .get("answers")
                        .and_then(|a| a.get("winner"))
                        .and_then(|w| w.get("confidence"))
                        .and_then(|c| c.as_f64())
                        .unwrap_or(0.5);
                    let valid = validate_or_fallback_winner(proposed, candidates)
                        .unwrap_or(passing[0].id);
                    (valid, conf)
                }
                Err(e) => {
                    eprintln!("[jev] step-1 choice fallback to deterministic judge ({e})");
                    return DeterministicJudge.pick_winner(task, invariants, candidates);
                }
            }
        };

        let chosen = passing
            .iter()
            .find(|c| c.id == chosen_id)
            .copied()
            .unwrap_or(passing[0]);

        // Step 2: Evaluate ONLY the chosen diff for safe_to_merge (Noul true/false) + quality (Score)
        let clipped_chosen: String = chosen
            .diff
            .chars()
            .take(self.max_state_bytes.saturating_sub(4000))
            .collect();
        let state2 = JsonValue::from_pairs([
            ("task", JsonValue::from(task)),
            ("invariants", inv_arr),
            ("oracle_summary", JsonValue::from(chosen.oracle_summary.as_str())),
            ("selected_diff", JsonValue::from(clipped_chosen)),
        ]);
        let safe_q = JsonValue::from_pairs([
            ("type", JsonValue::from("noul")),
            (
                "instructions",
                JsonValue::from(
                    "Does `selected_diff` cleanly satisfy `task` and all `invariants` without introducing regressions, panics, or undefined behavior?",
                ),
            ),
            (
                "criteria",
                JsonValue::from_pairs([
                    ("true", JsonValue::from("Clean, minimal, safe to merge directly.")),
                    ("false", JsonValue::from("Contains subtle bugs, regressions, or violates invariants.")),
                ]),
            ),
        ]);
        let quality_q = JsonValue::from_pairs([
            ("type", JsonValue::from("score")),
            (
                "instructions",
                JsonValue::from("Rate the overall engineering quality of `selected_diff`."),
            ),
            (
                "criteria",
                JsonValue::array(vec![
                    JsonValue::from("Flawed or incomplete fix"),
                    JsonValue::from("Acceptable fix with minor style or edge-case gaps"),
                    JsonValue::from("Production-grade, idiomatic, minimal fix"),
                ]),
            ),
        ]);
        let payload2 = JsonValue::from_pairs([
            ("model", JsonValue::from(self.model.as_str())),
            ("state", state2),
            (
                "questions",
                JsonValue::from_pairs([
                    ("safe_to_merge", safe_q),
                    ("quality", quality_q),
                ]),
            ),
        ]);

        let (safe_prob, quality_score) =
            match http::post_json(&self.api_url, &payload2, Some(&self.api_key), self.execution.timeout(30)?) {
                Ok(resp2) => {
                    total_cost += self.record_cost(&resp2);
                    let answers = resp2.get("answers");
                    let sp = answers
                        .and_then(|a| a.get("safe_to_merge"))
                        .and_then(|n| n.get("noul").or_else(|| n.get("probability")))
                        .and_then(|p| p.as_f64())
                        .unwrap_or(0.5);
                    let qs = answers
                        .and_then(|a| a.get("quality"))
                        .and_then(|q| q.get("score"))
                        .and_then(|s| s.as_f64());
                    (sp, qs)
                }
                Err(e) => {
                    eprintln!("[jev] step-2 safety eval failed ({e}); marking Undecided");
                    (0.5, None)
                }
            };

        let merge_decision =
            MergeDecision::from_probability(safe_prob, self.merge_threshold, 0.30);

        Ok(Verdict {
            winner_id: Some(chosen.id),
            confidence: choice_conf,
            safe_to_merge_prob: safe_prob,
            merge_decision,
            quality_score,
            engine: self.name(),
            cost_usd: total_cost,
        })
    }

    fn check_convergence(
        &self,
        prev_error: &str,
        curr_error: &str,
    ) -> Result<ConvergenceCheck, String> {
        if prev_error.trim() == curr_error.trim() {
            return Ok(ConvergenceCheck {
                should_continue: false,
                probability: 0.0,
                cost_usd: 0.0,
                reason: "identical compiler diagnostic repeated (deterministic prune)".to_string(),
            });
        }

        let prev_clip: String = prev_error.chars().take(3000).collect();
        let curr_clip: String = curr_error.chars().take(3000).collect();

        let state = JsonValue::from_pairs([
            ("previous_error", JsonValue::from(prev_clip)),
            ("current_error", JsonValue::from(curr_clip)),
        ]);

        let conv_q = JsonValue::from_pairs([
            ("type", JsonValue::from("noul")),
            (
                "instructions",
                JsonValue::from(
                    "Is `current_error` making meaningful progress toward a passing build compared to `previous_error`, rather than looping or thrashing?",
                ),
            ),
            (
                "criteria",
                JsonValue::from_pairs([
                    ("true", JsonValue::from("Earlier errors resolved or narrowed; repair is converging.")),
                    ("false", JsonValue::from("Same root error recurring, oscillating, or exploding with new syntax errors.")),
                ]),
            ),
        ]);

        let payload = JsonValue::from_pairs([
            ("model", JsonValue::from(self.model.as_str())),
            ("state", state),
            ("questions", JsonValue::from_pairs([("converging", conv_q)])),
        ]);

        let resp = match http::post_json(&self.api_url, &payload, Some(&self.api_key), self.execution.timeout(30)?) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("[jev] convergence check fallback ({e})");
                return DeterministicJudge.check_convergence(prev_error, curr_error);
            }
        };
        let cost = self.record_cost(&resp);

        let prob = resp
            .get("answers")
            .and_then(|a| a.get("converging"))
            .and_then(|c| c.get("noul").or_else(|| c.get("probability")))
            .and_then(|p| p.as_f64())
            .unwrap_or(0.5);

        // 3-way band: prune ONLY when clearly not converging (<= convergence_threshold, default 0.30)
        let should_continue = prob > self.convergence_threshold;
        Ok(ConvergenceCheck {
            should_continue,
            probability: prob,
            cost_usd: cost,
            reason: if should_continue {
                format!(
                    "Jev convergence prob {:.2} > {:.2} (continuing)",
                    prob, self.convergence_threshold
                )
            } else {
                format!(
                    "Jev pruned thrashing branch (prob {:.2} <= {:.2})",
                    prob, self.convergence_threshold
                )
            },
        })
    }
}

pub struct DeterministicJudge;

impl DecisionEngine for DeterministicJudge {
    fn name(&self) -> String {
        "offline-deterministic-oracle-min-diff".to_string()
    }

    fn total_cost_usd(&self) -> f64 {
        0.0
    }

    fn route_task(&self, task: &str, file_count: usize) -> Result<TaskRoute, String> {
        let lower = task.to_ascii_lowercase();
        let complex_kw = [
            "refactor",
            "architect",
            "migrate",
            "rewrite",
            "concurrent",
            "lock-free",
            "protocol",
            "multi-file",
            "across",
            "pipeline",
        ]
        .iter()
        .any(|k| lower.contains(k));
        let simple = !complex_kw && task.len() < 140 && file_count <= 1;
        Ok(TaskRoute {
            use_fast_tier: simple,
            needs_multi_file_plan: complex_kw || file_count > 1,
            confidence: 0.7,
            cost_usd: 0.0,
        })
    }

    fn pick_winner(
        &self,
        _task: &str,
        _invariants: &[String],
        candidates: &[CandidateReport],
    ) -> Result<Verdict, String> {
        let winner = validate_or_fallback_winner(None, candidates);
        Ok(Verdict {
            winner_id: winner,
            confidence: if winner.is_some() { 1.0 } else { 0.0 },
            safe_to_merge_prob: if winner.is_some() { 1.0 } else { 0.0 },
            merge_decision: if winner.is_some() {
                MergeDecision::Accept
            } else {
                MergeDecision::Reject
            },
            quality_score: None,
            engine: self.name(),
            cost_usd: 0.0,
        })
    }

    fn check_convergence(
        &self,
        prev_error: &str,
        curr_error: &str,
    ) -> Result<ConvergenceCheck, String> {
        let same = prev_error.trim() == curr_error.trim();
        Ok(ConvergenceCheck {
            should_continue: !same,
            probability: if same { 0.0 } else { 0.75 },
            cost_usd: 0.0,
            reason: if same {
                "identical diagnostic repeated (pruned)".to_string()
            } else {
                "diagnostic changed; continuing repair".to_string()
            },
        })
    }
}

pub fn build_decision_engine(cfg: &SwarmConfig) -> Box<dyn DecisionEngine> {
    if let Some(jev) = JevClient::from_config(cfg) {
        Box::new(jev)
    } else {
        Box::new(DeterministicJudge)
    }
}
