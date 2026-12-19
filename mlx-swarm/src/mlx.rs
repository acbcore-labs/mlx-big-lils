//! OpenAI-compatible MLX worker client (`mlx_lm.server` / `oMLX`).
//! Implements the four generative swarm roles with isolated clean contexts:
//!   1. Architect Planner (emits strict JSON contract)
//!   2. Red-Team Test Engineer (writes failing tests first when --tdd enabled)
//!   3. Surgical Implementer (emits multi-file SEARCH/REPLACE or NEW_FILE patches)
//!   4. Adversarial Auditor (reviews passing git diff against invariants with veto power)

use crate::http;
use crate::json::{self, JsonValue};
use crate::patch::{self, PatchOp};
use crate::thinking;
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct ChatCompletion {
    pub content: String,
    pub reasoning: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone)]
pub struct TaskPlan {
    pub target_files: Vec<String>,
    pub invariants: Vec<String>,
    pub test_strategy: String,
    pub complexity: String,
}

#[derive(Debug, Clone)]
pub struct Milestone {
    pub id: String,
    pub goal: String,
    pub target_files: Vec<String>,
    pub acceptance_criteria: String,
}

#[derive(Debug, Clone)]
pub struct AuditVerdict {
    pub approved: bool,
    pub risk_level: String,
    pub findings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct MlxClient {
    pub base_url: String,
    pub model: String,
    pub timeout_s: u64,
}

impl MlxClient {
    pub fn new(base_url: impl Into<String>, model: impl Into<String>, timeout_s: u64) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            model: model.into(),
            timeout_s,
        }
    }

    pub fn is_healthy(&self) -> bool {
        http::health_check(&self.base_url, 2)
    }

    pub fn chat(
        &self,
        system: &str,
        user: &str,
        temperature: f32,
        max_tokens: usize,
    ) -> Result<ChatCompletion, String> {
        let t0 = Instant::now();
        let url = format!("{}/v1/chat/completions", self.base_url);

        let messages = JsonValue::array(vec![
            JsonValue::from_pairs([
                ("role", JsonValue::from("system")),
                ("content", JsonValue::from(system)),
            ]),
            JsonValue::from_pairs([
                ("role", JsonValue::from("user")),
                ("content", JsonValue::from(user)),
            ]),
        ]);

        let payload = JsonValue::from_pairs([
            ("model", JsonValue::from(self.model.as_str())),
            ("temperature", JsonValue::from(temperature)),
            ("max_tokens", JsonValue::from(max_tokens)),
            ("messages", messages),
        ]);

        let resp = http::post_json(&url, &payload, None, self.timeout_s)?;
        let raw_text = resp
            .get("choices")
            .and_then(|c| c.get_index(0))
            .and_then(|c| c.get("message"))
            .and_then(|m| m.get("content"))
            .and_then(|t| t.as_str())
            .ok_or_else(|| "MLX response missing choices[0].message.content".to_string())?;

        let split = thinking::split_thinking(raw_text);
        let usage = resp.get("usage");
        let prompt_tokens = usage
            .and_then(|u| u.get("prompt_tokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let completion_tokens = usage
            .and_then(|u| u.get("completion_tokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);

        Ok(ChatCompletion {
            content: split.content,
            reasoning: split.reasoning,
            prompt_tokens,
            completion_tokens,
            elapsed_ms: t0.elapsed().as_millis() as u64,
        })
    }

    /// Meso Decomposer: splits a complex multi-step task into 2-4 sequential verifiable milestones.
    pub fn decompose_milestones(
        &self,
        task: &str,
        explicit_files: &[String],
        repo_map: &str,
        repo_lessons: Option<&str>,
        max_tokens: usize,
    ) -> Result<Vec<Milestone>, String> {
        let sys = "You are a principal systems architect breaking a complex task into 2 to 4 sequential, independently verifiable milestones (each milestone must leave the repo compiling and passing tests).\n\
                   Output ONLY a single valid JSON object with exact key \"milestones\" containing an array of objects, each with:\n\
                   - \"id\": short label like \"M1\", \"M2\"\n\
                   - \"goal\": concrete engineering sub-task\n\
                   - \"target_files\": array of relative file paths for this milestone\n\
                   - \"acceptance_criteria\": concise check that proves this milestone succeeded\n\
                   If the task is already atomic, output a 1-element array. Output ONLY JSON.";

        let mut user = format!("Overall task:\n{task}\n");
        if !explicit_files.is_empty() {
            user.push_str(&format!(
                "\nFocus files: {}\n",
                explicit_files.join(", ")
            ));
        }
        if let Some(lessons) = repo_lessons {
            if !lessons.trim().is_empty() {
                user.push_str(&format!("\nRepository institutional memory:\n{lessons}\n"));
            }
        }
        user.push_str(&format!("\nRepository symbol map:\n{repo_map}"));

        let comp = self.chat(sys, &user, 0.1, max_tokens)?;
        let parsed = json::parse_first_object(&comp.content)
            .map_err(|e| format!("Meso decomposer did not return valid JSON: {e}"))?;

        let arr = parsed
            .get("milestones")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "Meso decomposer JSON missing `milestones` array".to_string())?;

        let mut out = Vec::new();
        for (i, item) in arr.iter().enumerate().take(4) {
            let id = item
                .get("id")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("M{}", i + 1));
            let goal = item
                .get("goal")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if goal.is_empty() {
                continue;
            }
            let mut target_files: Vec<String> = item
                .get("target_files")
                .and_then(|v| v.as_array())
                .map(|fs| {
                    fs.iter()
                        .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            if target_files.is_empty() {
                target_files = explicit_files.to_vec();
            }
            let acceptance_criteria = item
                .get("acceptance_criteria")
                .and_then(|v| v.as_str())
                .unwrap_or("Oracle passes with zero regressions")
                .to_string();
            out.push(Milestone {
                id,
                goal,
                target_files,
                acceptance_criteria,
            });
        }
        if out.is_empty() {
            return Err("Meso decomposer returned zero valid milestones".to_string());
        }
        Ok(out)
    }

    /// Role 1: Architect Planner — produces a strict JSON contract before any code is edited.
    pub fn plan_task(
        &self,
        task: &str,
        explicit_files: &[String],
        repo_map: &str,
        repo_lessons: Option<&str>,
        max_tokens: usize,
    ) -> Result<TaskPlan, String> {
        let sys = "You are a principal systems architect. Analyze the task and repository map, then output ONLY a single valid JSON object with exact keys:\n\
                   - \"target_files\": array of relative file paths to modify or create\n\
                   - \"invariants\": array of 2-6 strict correctness, memory-safety, or API invariants\n\
                   - \"test_strategy\": concise 1-sentence verification plan\n\
                   - \"complexity\": \"low\" | \"medium\" | \"high\"\n\
                   Do not include markdown commentary outside the JSON object.";

        let mut user = format!("Task:\n{task}\n");
        if !explicit_files.is_empty() {
            user.push_str(&format!(
                "\nUser-specified focus files: {}\n",
                explicit_files.join(", ")
            ));
        }
        if let Some(lessons) = repo_lessons {
            if !lessons.trim().is_empty() {
                user.push_str(&format!("\nRepository institutional memory:\n{lessons}\n"));
            }
        }
        user.push_str(&format!("\nRepository symbol map:\n{repo_map}"));

        let comp = self.chat(sys, &user, 0.1, max_tokens)?;
        let parsed = json::parse_first_object(&comp.content)
            .map_err(|e| format!("Architect planner did not return valid JSON: {e}"))?;

        let mut target_files: Vec<String> = parsed
            .get("target_files")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();

        if target_files.is_empty() {
            target_files = explicit_files.to_vec();
        }

        let invariants: Vec<String> = parsed
            .get("invariants")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();

        let test_strategy = parsed
            .get("test_strategy")
            .and_then(|v| v.as_str())
            .unwrap_or("Run compiler and unit test oracle")
            .to_string();

        let complexity = parsed
            .get("complexity")
            .and_then(|v| v.as_str())
            .unwrap_or("medium")
            .to_string();

        Ok(TaskPlan {
            target_files,
            invariants,
            test_strategy,
            complexity,
        })
    }

    /// Role 2 (optional TDD): Red-Team Test Engineer — generates failing tests first.
    pub fn write_red_team_tests(
        &self,
        task: &str,
        plan: &TaskPlan,
        file_snapshots: &[(String, String)],
        max_tokens: usize,
    ) -> Result<Vec<PatchOp>, String> {
        let sys = "You are a red-team test engineer. Write minimal, sharp unit/edge-case tests that verify the task requirements and invariants.\n\
                   Output ONLY surgical patch blocks using:\n\
                   <<<FILE: relative/path\n<<<SEARCH\n<exact existing lines>\n===\n<replacement lines>\n>>>REPLACE\n\
                   or for a new test file:\n\
                   <<<NEW_FILE: relative/path\n<file contents>\n>>>END_FILE\n\
                   Never output explanations outside patch blocks.";

        let mut user = format!(
            "Task: {task}\nTest strategy: {}\nInvariants:\n",
            plan.test_strategy
        );
        for inv in &plan.invariants {
            user.push_str(&format!("- {inv}\n"));
        }
        user.push_str("\nRelevant files:\n");
        for (path, body) in file_snapshots {
            user.push_str(&format!("\n--- {path} ---\n```\n{body}\n```\n"));
        }

        let comp = self.chat(sys, &user, 0.2, max_tokens)?;
        let default_file = file_snapshots.first().map(|(p, _)| p.as_str());
        patch::parse_patches(&comp.content, default_file)
    }

    /// Role 3: Surgical Implementer — emits multi-file SEARCH/REPLACE or NEW_FILE patches.
    #[allow(clippy::too_many_arguments)]
    pub fn generate_patch(
        &self,
        task: &str,
        plan: &TaskPlan,
        file_snapshots: &[(String, String)],
        repo_map: &str,
        repo_lessons: Option<&str>,
        lsp_context: Option<&str>,
        peer_notes: Option<&str>,
        prior_error: Option<&str>,
        strategy_hint: &str,
        temperature: f32,
        max_tokens: usize,
    ) -> Result<(Vec<PatchOp>, ChatCompletion), String> {
        let sys = "You are a surgical systems programmer. Modify ONLY what is necessary to satisfy the task and all invariants.\n\
                   Output ONLY one or more patch blocks in this exact format:\n\
                   <<<FILE: relative/path\n\
                   <<<SEARCH\n\
                   <exact verbatim lines from the current file>\n\
                   ===\n\
                   <replacement lines>\n\
                   >>>REPLACE\n\
                   To create a new file, use:\n\
                   <<<NEW_FILE: relative/path\n\
                   <full file content>\n\
                   >>>END_FILE\n\
                   Rules:\n\
                   - SEARCH lines must match the current file verbatim.\n\
                   - Keep diffs minimal; do not delete unrelated code.\n\
                   - Do not output explanations outside the patch blocks.";

        // KV-CACHE PREFIX ALIGNMENT:
        // Keep the entire static prefix (task + invariants + repo_lessons + repo_map + lsp_context + target files)
        // byte-for-byte identical across all N parallel workers and repair turns, placing
        // worker-specific strategy_hint, live peer scratchpad notes, and prior_error strictly at the tail!
        let mut user = format!("Task:\n{task}\n");
        if !plan.invariants.is_empty() {
            user.push_str("\nMandatory invariants:\n");
            for inv in &plan.invariants {
                user.push_str(&format!("- {inv}\n"));
            }
        }
        if let Some(lessons) = repo_lessons {
            if !lessons.trim().is_empty() {
                user.push_str(&format!("\nRepository institutional memory:\n{lessons}\n"));
            }
        }
        if !repo_map.trim().is_empty() {
            user.push_str(&format!("\nRepository dependency map:\n{repo_map}\n"));
        }
        if let Some(lsp) = lsp_context {
            if !lsp.trim().is_empty() {
                user.push_str(&format!("\nLSP type grounding:\n{lsp}\n"));
            }
        }
        user.push_str("\nCurrent target files:\n");
        for (path, body) in file_snapshots {
            user.push_str(&format!("\n=== FILE: {path} ===\n```\n{body}\n```\n"));
        }
        // Dynamic per-worker / per-turn suffix (after shared KV-cache prefix)
        user.push_str(&format!("\nStrategy focus: {strategy_hint}\n"));
        if let Some(notes) = peer_notes {
            if !notes.trim().is_empty() {
                user.push_str(&format!(
                    "\nLive notes from peer workers (avoid these dead-ends & use these discoveries):\n{notes}\n"
                ));
            }
        }
        if let Some(err) = prior_error {
            user.push_str(&format!(
                "\nPrevious attempt failed verification with this diagnostic:\n```\n{err}\n```\n\
                 Fix the exact root cause with a clean minimal patch against the current files above."
            ));
        }

        let comp = self.chat(sys, &user, temperature, max_tokens)?;
        let default_file = file_snapshots.first().map(|(p, _)| p.as_str());
        let ops = patch::parse_patches(&comp.content, default_file)?;
        Ok((ops, comp))
    }

    /// Role 4: Adversarial Auditor — reviews the passing unified diff against invariants.
    pub fn audit_diff(
        &self,
        task: &str,
        invariants: &[String],
        diff: &str,
        oracle_summary: &str,
        max_tokens: usize,
    ) -> Result<AuditVerdict, String> {
        let sys = "You are a strict adversarial code auditor. Inspect the git diff against the task and invariants for bugs, race conditions, undefined behavior, regressions, or incomplete fixes.\n\
                   Output ONLY valid JSON with exact keys:\n\
                   - \"approved\": boolean (true only if safe to merge)\n\
                   - \"risk_level\": \"low\" | \"medium\" | \"high\"\n\
                   - \"findings\": array of concise strings (empty if clean)";

        let mut user = format!("Task: {task}\nOracle status: {oracle_summary}\n");
        if !invariants.is_empty() {
            user.push_str("\nInvariants:\n");
            for inv in invariants {
                user.push_str(&format!("- {inv}\n"));
            }
        }
        user.push_str(&format!("\nUnified diff to audit:\n```diff\n{diff}\n```"));

        let comp = self.chat(sys, &user, 0.0, max_tokens)?;
        let parsed = json::parse_first_object(&comp.content)
            .map_err(|e| format!("Adversarial auditor did not return valid JSON: {e}"))?;

        let approved = parsed
            .get("approved")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let risk_level = parsed
            .get("risk_level")
            .and_then(|v| v.as_str())
            .unwrap_or("medium")
            .to_string();
        let findings = parsed
            .get("findings")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();

        Ok(AuditVerdict {
            approved,
            risk_level,
            findings,
        })
    }

    /// Macro Reflection: distills a concise 1-sentence institutional lesson from a solved run
    /// (using the fast 2B tier) so future runs avoid rediscovering the same repo gotchas.
    pub fn distill_lesson(
        &self,
        task: &str,
        winning_diff: &str,
        scratchpad_notes: &str,
    ) -> Result<Option<String>, String> {
        let sys = "You are a senior systems engineer writing a 1-sentence reusable repository note for future agents.\n\
                   Capture ONLY durable architectural constraints, API signatures, build quirks, or error->fix gotchas.\n\
                   If the change is trivial and teaches nothing durable, output NONE. Otherwise output ONE concise sentence (<= 220 chars).";
        let diff_clip: String = winning_diff.chars().take(2500).collect();
        let notes_clip: String = scratchpad_notes.chars().take(1200).collect();
        let user = format!(
            "Task: {task}\n\nPeer dead-ends/discoveries:\n{notes_clip}\n\nVerified winning diff:\n```diff\n{diff_clip}\n```"
        );
        let comp = self.chat(sys, &user, 0.0, 128)?;
        let trimmed = comp.content.trim().trim_matches('"').to_string();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("NONE") || trimmed.len() < 12 {
            return Ok(None);
        }
        Ok(Some(trimmed.chars().take(240).collect()))
    }
}
