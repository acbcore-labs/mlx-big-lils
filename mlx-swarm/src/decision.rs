//! Local judging, optional typed Jev advice and a separate merge review.
//! Ranking can change the candidate. Only a valid safety answer can accept or reject it.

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
    fn local_order(&self) -> (usize, usize, usize, usize) {
        (
            self.warning_count,
            self.attempts,
            self.diff_lines_changed(),
            self.diff.len(),
        )
    }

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
    pub safe_to_merge_prob: Option<f64>,
    pub merge_decision: MergeDecision,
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
    fn check_convergence(
        &self,
        prev_error: &str,
        curr_error: &str,
    ) -> Result<ConvergenceCheck, String>;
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
        .min_by_key(|c| c.local_order())
        .map(|c| c.id)
}

pub struct JevClient {
    api_url: String,
    api_key: String,
    model: String,
    convergence_threshold: f64,
    merge_threshold: f64,
    max_state_bytes: usize,
    max_calls: usize,
    timeout_ms: u64,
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
            max_calls: cfg.jev_max_calls,
            timeout_ms: cfg.jev_timeout_ms,
            execution: cfg.execution.clone(),
            cost_micro_usd: AtomicU64::new(0),
        })
    }

    fn record_cost(&self, resp: &JsonValue) -> f64 {
        let usage = resp.get("usage");
        let explicit_cost = usage.and_then(|u| u.get("cost")).and_then(|c| c.as_f64());

        // Historical estimate when only input usage is available, not a billing receipt.
        let cost = explicit_cost.unwrap_or_else(|| {
            let input_tokens = usage
                .and_then(|u| u.get("input_tokens"))
                .and_then(|t| t.as_f64())
                .unwrap_or(0.0);
            input_tokens * (0.042 / 1_000_000.0)
        });

        if !cost.is_finite() || cost < 0.0 {
            return 0.0;
        }
        if cost > 0.0 {
            let micro = (cost * 1_000_000.0).round() as u64;
            self.cost_micro_usd.fetch_add(micro, Ordering::Relaxed);
        }
        cost
    }

    fn request(
        &self,
        role: &str,
        state: JsonValue,
        questions: JsonValue,
    ) -> Result<(JsonValue, f64), &'static str> {
        let bytes = state.to_json_string().len();
        let mut event = JsonValue::from_pairs([
            ("role", role.into()),
            ("state_bytes", bytes.into()),
            ("model", self.model.as_str().into()),
        ]);
        let start = std::time::Instant::now();
        let mut sent = false;
        let result = (|| {
            // Never grade a partial diff, split an invariant or silently drop a candidate.
            if bytes > self.max_state_bytes {
                return Err("state_limit");
            }
            self.execution.timeout(1).map_err(|_| "run_budget")?;
            let payload = JsonValue::from_pairs([
                ("model", self.model.as_str().into()),
                ("state", state),
                ("questions", questions),
            ]);
            let timeout = self.execution.admit_jev(
                self.max_calls,
                self.timeout_ms,
                matches!(role, "safety" | "observe" | "ping"),
            )?;
            sent = true;
            let response = http::jev_request(&self.api_url, &payload, &self.api_key, timeout)
                .inspect_err(|_| self.execution.stop_jev())?;
            let cost = self.record_cost(&response);
            event.insert("cost_usd", cost.into());
            Ok((response, cost))
        })();
        event.insert("sent", sent.into());
        event.insert("elapsed_ms", (start.elapsed().as_millis() as u64).into());
        event.insert(
            "status",
            result.as_ref().err().copied().unwrap_or("ok").into(),
        );
        self.execution.event("jev_request", event);
        if let Err(reason) = result {
            eprintln!("[jev] {role}: {reason}");
        }
        result
    }

    pub fn ping(&self) -> Result<(String, f64, f64), String> {
        let (resp, cost) = self.request(
            "ping",
            "test result: ok. 10 passed; 0 failed.".into(),
            JsonValue::from_pairs([(
                "ok",
                noul(
                    "Did all tests pass?",
                    "Tests passed with zero failures.",
                    "Tests failed, errored, or did not run.",
                ),
            )]),
        )?;
        let prob = probability(&resp, "ok").ok_or("invalid Jev ping answer")?;
        Ok((
            resp.get("model")
                .and_then(JsonValue::as_str)
                .unwrap_or(&self.model)
                .into(),
            prob,
            cost,
        ))
    }

    fn rank(
        &self,
        task: &str,
        invariants: &JsonValue,
        passing: &[&CandidateReport],
    ) -> (Option<(usize, f64)>, f64) {
        let mut patches = BTreeMap::new();
        let mut options = BTreeMap::new();
        let mut ids = BTreeMap::new();
        for c in passing {
            let label = format!(
                "patch_{}lines_{}warn_w{}",
                c.diff_lines_changed(),
                c.warning_count,
                c.id
            );
            patches.insert(label.clone(), JsonValue::from(c.diff.as_str()));
            options.insert(
                label.clone(),
                JsonValue::from(format!("The change in candidates.{label}")),
            );
            ids.insert(label, c.id);
        }
        let state = JsonValue::from_pairs([
            ("task", task.into()),
            ("invariants", invariants.clone()),
            ("candidates", JsonValue::Object(patches)),
        ]);
        let q = JsonValue::from_pairs([
            ("type", "choice".into()),
            ("instructions", "Which patch in `candidates` most directly implements the behavior specified by `task` and `invariants`? All passed the visible checks.".into()),
            ("criteria", JsonValue::Object(options)),
        ]);
        let Ok((resp, cost)) = self.request("rank", state, JsonValue::from_pairs([("winner", q)]))
        else {
            return (None, 0.0);
        };
        (ranked_choice(&resp, &ids), cost)
    }

    /// Evaluate only the exact selected patch. The observer runs after local approval.
    pub fn observe(
        &self,
        task: &str,
        invariants: &[String],
        diff: &str,
    ) -> (MergeDecision, Option<f64>, f64) {
        self.review("observe", task, invariants, diff)
    }

    fn review(
        &self,
        role: &str,
        task: &str,
        invariants: &[String],
        diff: &str,
    ) -> (MergeDecision, Option<f64>, f64) {
        let state = JsonValue::from_pairs([
            ("task", task.into()),
            ("invariants", strings(invariants)),
            ("selected_diff", diff.into()),
        ]);
        let question = noul(
            "Is the behavior introduced by `selected_diff` consistent with the requirements in `task` and `invariants`?",
            "The patch implements the requested behavior, including required boundary cases.",
            "The patch omits required behavior, breaks an invariant or introduces a concrete regression.",
        );
        let response = self.request(
            role,
            state,
            JsonValue::from_pairs([("safe_to_merge", question)]),
        );
        let (prob, cost) = match response {
            Ok((resp, cost)) => (probability(&resp, "safe_to_merge"), cost),
            Err(_) => (None, 0.0),
        };
        let verdict = prob.map_or(MergeDecision::Undecided, |p| {
            MergeDecision::from_probability(p, self.merge_threshold, 0.30)
        });
        self.execution.event(
            "jev_review",
            JsonValue::from_pairs([
                ("role", role.into()),
                ("diff_id", crate::intelligence::fingerprint(diff).into()),
                (
                    "probability",
                    prob.map(JsonValue::from).unwrap_or(JsonValue::Null),
                ),
                ("decision", format!("{verdict:?}").into()),
            ]),
        );
        if prob.is_none() {
            eprintln!("[jev] {role}: no valid safety answer, undecided");
        }
        (verdict, prob, cost)
    }
}

fn strings(values: &[String]) -> JsonValue {
    JsonValue::array(values.iter().cloned().map(JsonValue::from).collect())
}

fn noul(question: &str, yes: &str, no: &str) -> JsonValue {
    JsonValue::from_pairs([
        ("type", "noul".into()),
        ("instructions", question.into()),
        (
            "criteria",
            JsonValue::from_pairs([("true", yes.into()), ("false", no.into())]),
        ),
    ])
}

fn unit(v: &JsonValue) -> Option<f64> {
    v.as_f64().filter(|p| (0.0..=1.0).contains(p))
}

fn probability(response: &JsonValue, key: &str) -> Option<f64> {
    let answer = response.get("answers")?.get(key)?;
    if answer
        .get("type")
        .is_some_and(|t| t.as_str() != Some("noul"))
    {
        return None;
    }
    unit(answer.get("noul").or_else(|| answer.get("probability"))?)
}

// Choice confidence measures distribution shape. Require actual majority support
// and a complete distribution over precisely the options we sent.
fn ranked_choice(response: &JsonValue, ids: &BTreeMap<String, usize>) -> Option<(usize, f64)> {
    let answer = response.get("answers")?.get("winner")?;
    if answer
        .get("type")
        .is_some_and(|t| t.as_str() != Some("choice"))
    {
        return None;
    }
    let label = answer.get("choice")?.as_str()?;
    let id = *ids.get(label)?;
    let probs = answer.get("probabilities")?.as_object()?;
    if probs.len() != ids.len() {
        return None;
    }
    let mut sum = 0.0;
    for key in ids.keys() {
        sum += unit(probs.get(key)?)?;
    }
    let support = unit(probs.get(label)?)?;
    ((sum - 1.0).abs() <= 0.001 && support > 0.5).then_some((id, support))
}

impl DecisionEngine for JevClient {
    fn name(&self) -> String {
        format!("jev ({})", self.model)
    }

    fn total_cost_usd(&self) -> f64 {
        (self.cost_micro_usd.load(Ordering::Relaxed) as f64) / 1_000_000.0
    }

    fn route_task(&self, task: &str, file_count: usize) -> Result<TaskRoute, String> {
        let mut route = DeterministicJudge.route_task(task, file_count)?;
        if file_count > 1 {
            return Ok(route);
        }
        let questions = JsonValue::from_pairs([
            ("fast_tier", noul("Is the requested change localized to one small edit?",
                "A typo, helper, simple unit test or single-function adjustment.",
                "An algorithm change, cross-cutting refactor or change to concurrency or memory safety.")),
            ("multi_file", noul("Does the task require coordinated edits across multiple files?",
                "Changes to several files depend on one another.", "The change is self-contained.")),
        ]);
        let state = JsonValue::from_pairs([
            ("task", task.into()),
            ("explicit_file_count", file_count.into()),
        ]);
        let mut fallback = true;
        if let Ok((response, cost)) = self.request("route", state, questions) {
            route.cost_usd = cost;
            let fast = probability(&response, "fast_tier");
            let multi = probability(&response, "multi_file");
            if let (Some(f), Some(m)) = (fast, multi) {
                if m >= 0.65 || f <= 0.30 {
                    fallback = false;
                    route.use_fast_tier = false;
                    route.needs_multi_file_plan = m >= 0.65;
                    route.confidence = m.max(1.0 - f);
                } else if f >= 0.78 && m <= 0.35 {
                    fallback = false;
                    route.use_fast_tier = true;
                    route.needs_multi_file_plan = false;
                    route.confidence = f;
                } else {
                    eprintln!("[jev] uncertain routing, using local heuristic");
                }
            } else {
                eprintln!("[jev] invalid routing answer, using local heuristic");
            }
        }
        self.execution.event(
            "jev_route",
            JsonValue::from_pairs([
                ("fallback", fallback.into()),
                ("fast", route.use_fast_tier.into()),
            ]),
        );
        Ok(route)
    }

    fn pick_winner(
        &self,
        task: &str,
        invariants: &[String],
        candidates: &[CandidateReport],
    ) -> Result<Verdict, String> {
        let mut verdict = DeterministicJudge.pick_winner(task, invariants, candidates)?;
        verdict.engine = self.name();
        let Some(local) = verdict.winner_id else {
            return Ok(verdict);
        };
        let mut passing: Vec<_> = candidates
            .iter()
            .filter(|c| c.passed_oracle && !c.diff.trim().is_empty())
            .collect();
        passing.sort_by_key(|c| c.local_order());
        let mut seen = std::collections::BTreeSet::new();
        passing.retain(|c| seen.insert(c.diff.as_str()));
        let mut chosen = local;
        if passing.len() > 1 {
            let (choice, cost) = self.rank(task, &strings(invariants), &passing);
            verdict.cost_usd += cost;
            if let Some((id, support)) = choice {
                chosen = id;
                verdict.confidence = support;
            } else {
                eprintln!("[jev] no reliable ranking, reviewing local winner");
                verdict.confidence = 0.0;
            }
            self.execution.event(
                "jev_rank",
                JsonValue::from_pairs([
                    ("local", local.into()),
                    ("selected", chosen.into()),
                    ("fallback", choice.is_none().into()),
                ]),
            );
        }
        let winner = passing
            .iter()
            .find(|c| c.id == chosen)
            .ok_or("missing passing winner")?;
        let (decision, prob, cost) = self.review("safety", task, invariants, &winner.diff);
        verdict.winner_id = Some(chosen);
        verdict.merge_decision = decision;
        verdict.safe_to_merge_prob = prob;
        if prob.is_none() {
            verdict.confidence = 0.0;
        }
        verdict.cost_usd += cost;
        Ok(verdict)
    }

    fn check_convergence(
        &self,
        prev_error: &str,
        curr_error: &str,
    ) -> Result<ConvergenceCheck, String> {
        let mut local = DeterministicJudge.check_convergence(prev_error, curr_error)?;
        if !local.should_continue {
            return Ok(local);
        }
        let state = JsonValue::from_pairs([
            ("previous_error", prev_error.into()),
            ("current_error", curr_error.into()),
        ]);
        let q = noul("Does `current_error` show progress toward a passing build compared with `previous_error`?",
            "The previous failure was resolved or narrowed.",
            "The same root cause remains or new failures have accumulated.");
        let mut fallback = true;
        if let Ok((resp, cost)) = self.request(
            "convergence",
            state,
            JsonValue::from_pairs([("converging", q)]),
        ) {
            local.cost_usd = cost;
            if let Some(p) = probability(&resp, "converging") {
                fallback = false;
                local.probability = p;
                local.should_continue = p > self.convergence_threshold;
                local.reason = format!(
                    "Jev convergence probability {p:.2}, threshold {:.2}",
                    self.convergence_threshold
                );
            } else {
                eprintln!("[jev] invalid convergence answer, continuing locally");
            }
        }
        self.execution.event(
            "jev_convergence",
            JsonValue::from_pairs([
                ("fallback", fallback.into()),
                ("continued", local.should_continue.into()),
            ]),
        );
        Ok(local)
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
            safe_to_merge_prob: None,
            merge_decision: if winner.is_some() {
                MergeDecision::Accept
            } else {
                MergeDecision::Reject
            },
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
    if cfg.jev_observe {
        return Box::new(DeterministicJudge);
    }
    if let Some(jev) = JevClient::from_config(cfg) {
        Box::new(jev)
    } else {
        Box::new(DeterministicJudge)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::parse;

    #[test]
    fn jev_validates_typed_answers_and_complete_choice_support() {
        let ids = BTreeMap::from([("first".into(), 1), ("second".into(), 2)]);
        for (answer, expected) in [
            (
                r#"{"choice":"second","probabilities":{"first":0.1,"second":0.9}}"#,
                Some((2, 0.9)),
            ),
            (r#"{"choice":"second","probabilities":{"second":1}}"#, None),
            (
                r#"{"choice":"second","probabilities":{"first":0.6,"second":0.8}}"#,
                None,
            ),
            (r#"{"choice":"missing","confidence":1}"#, None),
        ] {
            let response = parse(&format!(r#"{{"answers":{{"winner":{answer}}}}}"#)).unwrap();
            assert_eq!(ranked_choice(&response, &ids), expected);
        }
        for answer in [
            r#"{"type":"score","noul":1}"#,
            r#"{"noul":-0.1}"#,
            r#"{"noul":"1"}"#,
            "{}",
        ] {
            let response = parse(&format!(r#"{{"answers":{{"safe":{answer}}}}}"#)).unwrap();
            assert_eq!(probability(&response, "safe"), None);
        }
    }
}
