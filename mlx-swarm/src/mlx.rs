//! OpenAI-compatible MLX worker client (`mlx_lm.server` / `oMLX`).
//! Implements the four generative swarm roles with isolated clean contexts:
//!   1. Architect Planner (emits strict JSON contract, thinking disabled)
//!   2. Red-Team Test Engineer (writes failing tests first when --tdd enabled)
//!   3. Surgical Implementer (WholeFile / Region / SEARCH-REPLACE with system-message KV prefix)
//!   4. Adversarial Auditor (reviews passing git diff against invariants with veto power)

use crate::finalize::AuditVerdict;
use crate::http;
use crate::json::{self, JsonValue};
use crate::patch::{self, PatchOp};
use crate::region::{self, EditableRegion};
use crate::thinking;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Which pipeline role and stage a model call serves, recorded on its `inference`
/// event so a run's calls are attributable without parsing prompts.
#[derive(Debug, Clone)]
pub struct CallContext {
    pub role: &'static str,
    pub stage: &'static str,
    /// Opaque fingerprint of the target under repair (stable across retries and
    /// repairs of the same target; empty when the call has no file target).
    pub target_id: String,
}

impl CallContext {
    pub fn new(role: &'static str, stage: &'static str) -> Self {
        Self {
            role,
            stage,
            target_id: String::new(),
        }
    }

    pub fn with_target(mut self, target_id: String) -> Self {
        self.target_id = target_id;
        self
    }
}

impl Default for CallContext {
    fn default() -> Self {
        Self::new("unspecified", "unspecified")
    }
}

#[derive(Debug, Clone)]
pub struct ChatCompletion {
    pub content: String,
    pub reasoning: String,
    pub finish_reason: String,
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
    pub completion_tokens: u64,
    pub elapsed_ms: u64,
}

/// Fixed transport-failure classes for the inference event; never free text.
fn error_class(err: &str) -> &'static str {
    let lower = err.to_lowercase();
    if lower.contains("timed out") || lower.contains("timeout") {
        "timeout"
    } else if lower.contains("budget") {
        "budget"
    } else if lower.contains("memory") {
        "memory"
    } else {
        "transport"
    }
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
    pub depends_on: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct MlxClient {
    pub base_url: String,
    pub model: String,
    pub timeout_s: u64,
    pub(crate) execution: Arc<crate::execution::Execution>,
    /// Serialize HTTP inference calls per MLX server endpoint.
    request_lock: Arc<Mutex<()>>,
}

impl MlxClient {
    pub fn new(base_url: impl Into<String>, model: impl Into<String>, timeout_s: u64) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            model: model.into(),
            timeout_s,
            execution: Default::default(),
            request_lock: Arc::new(Mutex::new(())),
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
        self.chat_with_thinking(system, user, temperature, max_tokens, None, &CallContext::default())
    }

    pub fn chat_with_thinking(
        &self,
        system: &str,
        user: &str,
        temperature: f32,
        max_tokens: usize,
        enable_thinking: Option<bool>,
        ctx: &CallContext,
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

        let mut payload = JsonValue::from_pairs([
            ("model", JsonValue::from(self.model.as_str())),
            ("temperature", JsonValue::from(temperature)),
            ("max_tokens", JsonValue::from(max_tokens)),
            ("messages", messages),
        ]);
        if let Some(think) = enable_thinking {
            payload.insert(
                "chat_template_kwargs",
                JsonValue::from_pairs([("enable_thinking", JsonValue::from(think))]),
            );
        }

        let max_tokens_reserved;
        let resp = {
            let _guard = self
                .request_lock
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let timeout = self.execution.timeout(self.timeout_s)?;
            max_tokens_reserved = self.execution.reserve(max_tokens)?;
            payload.insert("max_tokens", max_tokens_reserved.into());
            let start_ms = self.execution.now_ms();
            let result = http::post_json(&url, &payload, None, timeout);
            let usage = result.as_ref().ok().and_then(|v| v.get("usage"));
            let finish_reason = result.as_ref().ok().and_then(|v| {
                v.get("choices")
                    .and_then(|c| c.get_index(0))
                    .and_then(|c0| c0.get("finish_reason"))
                    .and_then(|v| v.as_str())
            });
            // Unknown usage (failed or usage-less calls) retains the whole reservation.
            let settled = usage
                .and_then(|u| u.get("completion_tokens"))
                .and_then(|v| v.as_u64())
                .map(|n| n as usize)
                .unwrap_or(max_tokens_reserved);
            let mut event = JsonValue::from_pairs([
                ("model", self.model.as_str().into()),
                ("reserved", max_tokens_reserved.into()),
                ("temperature", temperature.into()),
                ("system_id", crate::intelligence::fingerprint(system).into()),
                ("user_id", crate::intelligence::fingerprint(user).into()),
                ("ok", result.is_ok().into()),
                ("usage", usage.cloned().unwrap_or(JsonValue::Null)),
                ("elapsed_ms", (t0.elapsed().as_millis() as u64).into()),
                ("role", ctx.role.into()),
                ("stage", ctx.stage.into()),
                ("target_id", ctx.target_id.as_str().into()),
                ("start_ms", start_ms.into()),
                ("settled", settled.into()),
            ]);
            if let Some(reason) = finish_reason {
                event.insert("finish_reason", reason.into());
            }
            if let Err(e) = &result {
                event.insert("error_class", error_class(e).into());
            }
            self.execution.event("inference", event);
            self.execution.settle(max_tokens_reserved, usage)?;
            result?
        };
        let max_tokens = max_tokens_reserved;
        let choice0 = resp
            .get("choices")
            .and_then(|c| c.get_index(0))
            .ok_or_else(|| "MLX response missing choices[0]".to_string())?;
        let finish_reason = choice0
            .get("finish_reason")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();
        let message = choice0
            .get("message")
            .ok_or_else(|| "MLX response missing choices[0].message".to_string())?;

        let raw_content = message
            .get("content")
            .and_then(|t| t.as_str())
            .unwrap_or("");
        let separate_reasoning = message
            .get("reasoning")
            .or_else(|| message.get("reasoning_content"))
            .and_then(|t| t.as_str())
            .unwrap_or("");

        let usage = resp.get("usage");
        let prompt_tokens = usage
            .and_then(|u| u.get("prompt_tokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let cached_tokens = usage
            .and_then(|u| u.get("prompt_tokens_details"))
            .and_then(|d| d.get("cached_tokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let completion_tokens = usage
            .and_then(|u| u.get("completion_tokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);

        // Opt-in only: model output may contain source code.
        if std::env::var("MLX_SWARM_TRACE_OUTPUT").as_deref() == Ok("1") {
            eprintln!(
                "[mlx port={}] finish={finish_reason} tokens={completion_tokens}/{max_tokens} cached={cached_tokens} reasoning_bytes={} content={raw_content:?}",
                self.base_url.rsplit_once(':').and_then(|(_, p)| p.parse::<u16>().ok()).unwrap_or_default(),
                separate_reasoning.len()
            );
        }
        let split = thinking::split_thinking(raw_content);
        let combined_reasoning = if !separate_reasoning.is_empty() {
            separate_reasoning.to_string()
        } else {
            split.reasoning
        };

        // F10: Distinguish reasoning-budget exhaustion (`content: null` + `finish_reason: "length"`)
        if split.content.trim().is_empty() {
            if finish_reason == "length" {
                return Err(format!(
                    "model exhausted max_tokens={max_tokens} on reasoning (completion_tokens={completion_tokens}, reasoning_chars={}, finish_reason=length); pass --thinking off or increase max_tokens",
                    combined_reasoning.len()
                ));
            }
            return Err(format!(
                "MLX response returned empty content (finish_reason={finish_reason}, completion_tokens={completion_tokens})"
            ));
        }

        Ok(ChatCompletion {
            content: split.content,
            reasoning: combined_reasoning,
            finish_reason,
            prompt_tokens,
            cached_tokens,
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
                   - \"depends_on\": array of milestone IDs required before this one\n\
                   - \"goal\": concrete engineering sub-task\n\
                   - \"target_files\": array of relative file paths for this milestone\n\
                   - \"acceptance_criteria\": concise check that proves this milestone succeeded\n\
                   If the task is already atomic, output a 1-element array. Output ONLY JSON.";

        let mut user = format!("Overall task:\n{task}\n");
        if !explicit_files.is_empty() {
            user.push_str(&format!("\nFocus files: {}\n", explicit_files.join(", ")));
        }
        if let Some(lessons) = repo_lessons {
            if !lessons.trim().is_empty() {
                user.push_str(&format!("\nRepository institutional memory:\n{lessons}\n"));
            }
        }
        user.push_str(&format!("\nRepository symbol map:\n{repo_map}"));

        let comp = self.chat_with_thinking(
            sys,
            &user,
            0.1,
            max_tokens,
            Some(false),
            &CallContext::new("decomposer", "decompose"),
        )?;
        let parsed = json::parse_first_object(&comp.content)
            .map_err(|e| format!("Meso decomposer did not return valid JSON: {e}"))?;

        let arr = parsed
            .get("milestones")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "Meso decomposer JSON missing `milestones` array".to_string())?;

        if arr.len() > 4 {
            return Err("too many milestones".into());
        }
        let mut out = Vec::new();
        for (i, item) in arr.iter().enumerate() {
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
            let depends_on = match item.get("depends_on") {
                Some(v) => v
                    .as_array()
                    .ok_or("invalid milestone dependencies")?
                    .iter()
                    .map(|x| x.as_str().map(String::from).ok_or("invalid dependency ID"))
                    .collect::<Result<Vec<_>, _>>()?,
                None => Vec::new(),
            };
            out.push(Milestone {
                depends_on,
                id,
                goal,
                target_files,
                acceptance_criteria,
            });
        }
        if out.is_empty() {
            return Err("Meso decomposer returned zero valid milestones".to_string());
        }
        order_milestones(out)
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

        let comp = self.chat_with_thinking(
            sys,
            &user,
            0.1,
            max_tokens,
            Some(false),
            &CallContext::new("planner", "plan"),
        )?;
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

    pub(crate) fn write_caller_check(
        &self,
        task: &str,
        snapshots: &[(String, String)],
        probe: &crate::verification::CallerProbe,
        max_tokens: usize,
        feedback: Option<&str>,
    ) -> Result<Vec<PatchOp>, String> {
        let sys = "You are a red-team test engineer. Return ONE fenced code block of at most 12 lines. No comments, explanations or source changes. Test the outermost caller directly. The first assertion must fail on the given code and pass after the requested fix. Use only existing names and arguments. Pick an input that exposes the exact change in behavior. Cross numeric thresholds. For optional inputs check absence. Do not invent namespaces or use newly proposed variants.";
        let frame = crate::verification::AssertionFrame::infer(snapshots);
        let sys = match &frame {
            Some(crate::verification::AssertionFrame::OptionalBool { .. }) =>
                "Predict the boolean required by the specification, even if the existing code is wrong. Answer with exactly one lowercase token: true or false. No program, explanation or markdown.",
            Some(crate::verification::AssertionFrame::Python { .. }) =>
                "Write only one Python assertion testing the caller after the requested change. Use a simple boundary input for which the old implementation gives a different answer. Trace the return expression and check the arithmetic. The expected value is the caller's final return value, not an intermediate quantity. No explanation.",
            None => sys,
        };
        let mut user = format!("Task: {task}\n");
        let entry = crate::verification::caller_entry(snapshots);
        for (path, body) in snapshots {
            if entry.is_some_and(|e| e != path) {
                continue;
            }
            let body = if path.ends_with(".rs") {
                body.split("#[cfg(test)]").next().unwrap_or(body)
            } else {
                body
            };
            user.push_str(&format!("\n--- {path} ---\n```\n{body}\n```\n"));
        }
        if let Some(frame) = &frame {
            user.push_str(&frame.instruction());
        } else {
            user.push_str(probe.prompt);
            user.push('\n');
        }
        if let Some(import) = entry
            .filter(|_| frame.is_none())
            .and_then(crate::verification::caller_import)
        {
            user.push_str(&format!("Start your code with:\n{import}\nCall the function defined above, directly and without a module prefix.\n"));
        }
        if let Some(detail) = feedback {
            user.push_str(&format!("Previous test and base result:\n{detail}\nCorrect the test so it runs and fails by assertion alone. Repeat the required answer format."));
        }
        let comp = self.chat_with_thinking(
            sys,
            &user,
            0.0,
            max_tokens.min(384),
            Some(false),
            &CallContext::new("caller", "caller_check").with_target(crate::intelligence::fingerprint(
                &snapshots
                    .iter()
                    .map(|(path, _)| path.as_str())
                    .collect::<Vec<_>>()
                    .join(","),
            )),
        )?;
        if comp.finish_reason == "length" {
            return Err("caller check generation truncated".into());
        }
        let content = if let Some(frame) = frame {
            let answer = region::extract_single_code_block(&comp.content).unwrap_or(comp.content);
            frame.wrap(&answer)?
        } else {
            region::extract_single_code_block(&comp.content)?
        };
        Ok(vec![PatchOp::NewFile {
            rel_path: probe.file.into(),
            content,
        }])
    }

    /// Role 2 (optional TDD): Red-Team Test Engineer — generates failing tests first.
    pub fn write_red_team_tests(
        &self,
        task: &str,
        plan: &TaskPlan,
        file_snapshots: &[(String, String)],
        max_tokens: usize,
    ) -> Result<Vec<PatchOp>, String> {
        let sys = "You are a red-team test engineer. Write boundary and invariant regression tests in NEW discoverable test files only. Include concrete assertions that fail on the old implementation. Do not modify existing files.\n\
                   Output ONLY new test files using:\n\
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

        let comp = self.chat_with_thinking(
            sys,
            &user,
            0.2,
            max_tokens,
            Some(false),
            &CallContext::new("red_team", "tdd"),
        )?;
        let default_file = file_snapshots.first().map(|(p, _)| p.as_str());
        patch::parse_patches(&comp.content, default_file)
    }

    /// Builds the static KV-cache-aligned system prompt (F13):
    /// Keeping task + invariants + lessons + repo_map + lsp + file snapshots inside `system`
    /// allows `mlx_lm.server` to reuse the KV cache across all N workers and repair turns
    /// (empirically verified 6.16 s -> 0.16 s).
    fn build_static_system_prompt(
        role_header: &str,
        task: &str,
        plan: &TaskPlan,
        file_snapshots: &[(String, String)],
        repo_map: &str,
        repo_lessons: Option<&str>,
        lsp_context: Option<&str>,
    ) -> String {
        let mut sys = format!("{role_header}\n\nTask:\n{task}\n");
        if file_snapshots.len() > 1 {
            sys.push_str(
                "\nWhen updating callers, change their implementation. Preserve their signatures unless explicitly requested. \
                 Pass specified literals directly at call sites. Propagate the new behavior through every caller, \
                 including missing inputs and error paths. Fail-closed checks must reject missing evidence.\n",
            );
        }
        if !plan.invariants.is_empty() {
            sys.push_str("\nMandatory invariants:\n");
            for inv in &plan.invariants {
                sys.push_str(&format!("- {inv}\n"));
            }
        }
        if let Some(lessons) = repo_lessons {
            if !lessons.trim().is_empty() {
                sys.push_str(&format!("\nRepository institutional memory:\n{lessons}\n"));
            }
        }
        if !repo_map.trim().is_empty() {
            sys.push_str(&format!("\nRepository dependency map:\n{repo_map}\n"));
        }
        if let Some(lsp) = lsp_context {
            if !lsp.trim().is_empty() {
                sys.push_str(&format!("\nLSP type grounding:\n{lsp}\n"));
            }
        }
        sys.push_str("\nCurrent target files:\n");
        for (path, body) in file_snapshots {
            sys.push_str(&format!("\n=== FILE: {path} ===\n```\n{body}\n```\n"));
        }
        sys
    }

    fn build_dynamic_user_prompt(
        strategy_hint: &str,
        peer_notes: Option<&str>,
        prior_diff: Option<&str>,
        prior_error: Option<&str>,
        closing_instruction: &str,
    ) -> String {
        let mut user = format!("Strategy focus: {strategy_hint}\n");
        if let Some(notes) = peer_notes {
            if !notes.trim().is_empty() {
                user.push_str(&format!(
                    "\nLive notes from peer workers (avoid these dead-ends & use these discoveries):\n{notes}\n"
                ));
            }
        }
        if let Some(diff) = prior_diff {
            if !diff.trim().is_empty() {
                let clipped: String = diff.chars().take(1800).collect();
                user.push_str(&format!(
                    "\nYour previous patch attempt (which was reverted):\n```diff\n{clipped}\n```\n"
                ));
            }
        }
        if let Some(err) = prior_error {
            user.push_str(&format!(
                "\nPrevious attempt failed verification:\n```\n{err}\n```\nFix the failure against the original files above. Include all necessary changes again. Preserve tests.\n"
            ));
        }
        user.push_str(closing_instruction);
        user
    }

    /// Role 3a: Whole-File Edit Mode (9/9 verification-reach on Qwen3.5-2B for small files).
    #[allow(clippy::too_many_arguments)]
    pub fn generate_whole_file(
        &self,
        task: &str,
        plan: &TaskPlan,
        file_snapshots: &[(String, String)],
        repo_map: &str,
        repo_lessons: Option<&str>,
        lsp_context: Option<&str>,
        peer_notes: Option<&str>,
        prior_diff: Option<&str>,
        prior_error: Option<&str>,
        strategy_hint: &str,
        temperature: f32,
        max_tokens: usize,
        enable_thinking: Option<bool>,
    ) -> Result<(Vec<PatchOp>, ChatCompletion), String> {
        let (target_rel_path, base_content) = file_snapshots.first().ok_or("no target files")?;
        let multi = file_snapshots.len() > 1;
        let (role_header, closing) = if multi {
            let labels = file_snapshots
                .iter()
                .map(|(path, _)| format!("### FILE: {path}"))
                .collect::<Vec<_>>()
                .join("\n");
            (
                format!("Update the implementation AND its callers as requested. Include necessary imports, preserve tests and unrelated code. Output every complete file exactly once. Put each label on its own line followed by a fenced code block (or raw source code). No prose. Labels in order:\n{labels}"),
                format!("\n{task}\nReturn all labeled files using `### FILE: <path>` headers. Check caller behavior for missing and boundary values."),
            )
        } else {
            (
                format!("You are a surgical systems programmer. Update `{target_rel_path}` to satisfy the task and all invariants.\n\
                    Output ONLY ONE fenced code block containing the COMPLETE updated content of `{target_rel_path}`.\n\
                    Do not omit any unchanged functions or imports. Do not output prose outside the code block."),
                format!("\nOutput the complete updated `{target_rel_path}` inside a single fenced code block."),
            )
        };
        let sys = Self::build_static_system_prompt(
            &role_header,
            task,
            plan,
            file_snapshots,
            repo_map,
            repo_lessons,
            lsp_context,
        );
        let user = Self::build_dynamic_user_prompt(
            strategy_hint,
            peer_notes,
            prior_diff,
            prior_error,
            &closing,
        );

        let comp = self.chat_with_thinking(
            &sys,
            &user,
            temperature,
            max_tokens,
            enable_thinking,
            &CallContext::new("implementer", "implement").with_target(
                crate::intelligence::fingerprint(
                    &file_snapshots
                        .iter()
                        .map(|(path, _)| path.as_str())
                        .collect::<Vec<_>>()
                        .join(","),
                ),
            ),
        )?;
        if comp.finish_reason == "length" {
            return Err(
                "truncated whole-file output: return complete files without commentary".into(),
            );
        }
        if multi {
            let ops = region::parse_whole_files(&comp.content, file_snapshots)
                .map_err(|e| format!("parse error: {e}"))?;
            return Ok((ops, comp));
        }
        let mut updated = region::extract_single_code_block(&comp.content)
            .map_err(|e| format!("parse error: {e}"))?;
        if base_content.ends_with('\n') && !updated.ends_with('\n') {
            updated.push('\n');
        }
        if updated == *base_content {
            return Err(format!(
                "whole-file output made no changes to `{target_rel_path}`"
            ));
        }
        let rel = patch::sanitize_rel_path(target_rel_path)?;
        Ok((
            vec![PatchOp::NewFile {
                rel_path: rel,
                content: updated,
            }],
            comp,
        ))
    }

    /// Role 3b: Bounded Region-Scoped Edit Mode for larger files on 2B–4B models.
    #[allow(clippy::too_many_arguments)]
    pub fn generate_region_edit(
        &self,
        base_content: &str,
        reg: &EditableRegion,
        task: &str,
        plan: &TaskPlan,
        repo_map: &str,
        repo_lessons: Option<&str>,
        lsp_context: Option<&str>,
        peer_notes: Option<&str>,
        prior_diff: Option<&str>,
        prior_error: Option<&str>,
        strategy_hint: &str,
        temperature: f32,
        max_tokens: usize,
        enable_thinking: Option<bool>,
    ) -> Result<(Vec<PatchOp>, ChatCompletion), String> {
        let role_header = format!(
            "You are a surgical systems programmer. Modify ONLY the editable region of `{}` (lines {}..{}).\n\
             Output ONLY ONE fenced code block containing the replacement lines for the EDITABLE REGION only.\n\
             Do NOT repeat the read-only context lines before or after.",
            reg.file_path,
            reg.start_line + 1,
            reg.end_line
        );
        let region_view = format!(
            "--- READ-ONLY CONTEXT BEFORE ---\n{}\n--- EDITABLE REGION (REPLACE ONLY THIS) ---\n{}\n--- READ-ONLY CONTEXT AFTER ---\n{}",
            reg.context_before, reg.editable_text, reg.context_after
        );
        let snapshots = vec![(reg.file_path.clone(), region_view)];
        let sys = Self::build_static_system_prompt(
            &role_header,
            task,
            plan,
            &snapshots,
            repo_map,
            repo_lessons,
            lsp_context,
        );
        let user = Self::build_dynamic_user_prompt(
            strategy_hint,
            peer_notes,
            prior_diff,
            prior_error,
            "\nOutput ONLY the updated editable region inside a single fenced code block.",
        );

        let comp = self.chat_with_thinking(
            &sys,
            &user,
            temperature,
            max_tokens,
            enable_thinking,
            &CallContext::new("implementer", "implement")
                .with_target(crate::intelligence::fingerprint(&reg.file_path)),
        )?;
        if comp.finish_reason == "length" {
            return Err("truncated region".into());
        }
        let replacement = region::extract_single_code_block(&comp.content)
            .map_err(|e| format!("parse error: {e}"))?;
        let spliced = region::splice_region(base_content, reg, &replacement)?;
        let rel = patch::sanitize_rel_path(&reg.file_path)?;
        Ok((
            vec![PatchOp::NewFile {
                rel_path: rel,
                content: spliced,
            }],
            comp,
        ))
    }

    /// Role 3c: Surgical Implementer — emits multi-file SEARCH/REPLACE or NEW_FILE patches.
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
        prior_diff: Option<&str>,
        prior_error: Option<&str>,
        strategy_hint: &str,
        temperature: f32,
        max_tokens: usize,
        enable_thinking: Option<bool>,
    ) -> Result<(Vec<PatchOp>, ChatCompletion), String> {
        let mut role_header = String::from(
            "Fix the task in the listed target files. Preserve unrelated code and tests. Update callers and imports when types change.
Output only patch blocks. For each change copy unique, complete original lines including indentation, then their replacement. Example:
<<<FILE: example.py
<<<SEARCH
    return old_value
>>>REPLACE
    return new_value
>>>END_FILE
Repeat the full block for every change. Use only paths from the target files.",
        );
        if file_snapshots.iter().any(|(_, body)| body.is_empty()) {
            role_header.push_str("\nFor an empty or new target only, use:\n<<<NEW_FILE: path\n<full content>\n>>>END_FILE");
        }

        // F13: Static context in `system`, dynamic worker/repair state in `user`
        let sys = Self::build_static_system_prompt(
            &role_header,
            task,
            plan,
            file_snapshots,
            repo_map,
            repo_lessons,
            lsp_context,
        );
        let mut closing = format!("\n{task}\nProduce minimal patches. Include every requested caller change and check boundary cases.");
        if let Some((path, _)) = file_snapshots.iter().find(|(_, body)| !body.is_empty()) {
            closing.push_str(&format!(
                "\nUse <<<SEARCH for original lines, >>>REPLACE for corrected lines and >>>END_FILE to close each change. \
                 Example opening for `{path}`:\n<<<FILE: {path}\n<<<SEARCH"
            ));
        }
        let user = Self::build_dynamic_user_prompt(
            strategy_hint,
            peer_notes,
            prior_diff,
            prior_error,
            &closing,
        );

        let comp = self.chat_with_thinking(
            &sys,
            &user,
            temperature,
            max_tokens,
            enable_thinking,
            &CallContext::new("implementer", "implement").with_target(
                crate::intelligence::fingerprint(
                    &file_snapshots
                        .iter()
                        .map(|(path, _)| path.as_str())
                        .collect::<Vec<_>>()
                        .join(","),
                ),
            ),
        )?;
        if comp.finish_reason == "length" {
            return Err("truncated patch: use fewer unchanged context lines".into());
        }
        let default_file = match file_snapshots {
            [(path, _)] => Some(path.as_str()),
            _ => None,
        };
        let ops = patch::parse_patches(&comp.content, default_file)
            .map_err(|e| format!("parse error: {e}"))?;
        for op in &ops {
            let (_, base) = file_snapshots
                .iter()
                .find(|(path, _)| path.trim_start_matches("./") == op.rel_path())
                .ok_or_else(|| {
                    format!(
                        "out-of-scope patch for {}: edit listed targets only",
                        op.rel_path()
                    )
                })?;
            if matches!(op, PatchOp::NewFile { .. }) && !base.is_empty() {
                return Err(format!(
                    "use SEARCH to edit existing file {}",
                    op.rel_path()
                ));
            }
        }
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
        let sys = "You are a strict adversarial code auditor. For each veto give a concrete input, expected and actual behavior or a specific affected line and broken contract. Inspect the git diff against the task and invariants for bugs, race conditions, undefined behavior, regressions, or incomplete fixes.\n\
                   Output ONLY valid RFC 8259 JSON with exact keys:\n\
                   - \"approved\": boolean (true only if safe to merge)\n\
                   - \"risk_level\": \"low\" | \"medium\" | \"high\"\n\
                   - \"findings\": array of concise strings (empty if clean; use single quotes for code snippets, never unescaped double quotes)";

        let mut user = format!("Task: {task}\nOracle status: {oracle_summary}\n");
        if !invariants.is_empty() {
            user.push_str("\nInvariants:\n");
            for inv in invariants {
                user.push_str(&format!("- {inv}\n"));
            }
        }
        user.push_str(&format!("\nUnified diff to audit:\n```diff\n{diff}\n```"));

        let comp = self.chat_with_thinking(
            sys,
            &user,
            0.0,
            max_tokens,
            Some(false),
            &CallContext::new("auditor", "audit").with_target(crate::intelligence::fingerprint(diff)),
        )?;
        parse_audit_completion(&comp)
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
        let comp = self.chat_with_thinking(
            sys,
            &user,
            0.0,
            128,
            Some(false),
            &CallContext::new("lesson", "lesson"),
        )?;
        let trimmed = comp.content.trim().trim_matches('"').to_string();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("NONE") || trimmed.len() < 12 {
            return Ok(None);
        }
        Ok(Some(trimmed.chars().take(240).collect()))
    }
}

fn parse_audit_completion(comp: &ChatCompletion) -> Result<AuditVerdict, String> {
    if comp.finish_reason == "length" {
        return Err(format!(
            "Adversarial auditor output truncated (finish_reason=length, completion_tokens={})",
            comp.completion_tokens
        ));
    }
    let parsed = match json::parse_single_object(&comp.content) {
        Ok(v) => v,
        Err(orig_err) => json::parse_single_object(&escape_backtick_quotes_in_json(&comp.content))
            .map_err(|_| format!("Adversarial auditor did not return valid JSON: {orig_err}"))?,
    };

    let approved = parsed
        .get("approved")
        .and_then(|v| v.as_bool())
        .ok_or_else(|| {
            "Adversarial auditor JSON missing required boolean `approved` key".to_string()
        })?;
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

/// Escapes unescaped double quotes inside single-backtick inline code spans (e.g. `` `part == "."` ``)
/// while ignoring multi-backtick markdown fences (```), so local 9B–12B auditor JSON findings parse
/// cleanly without weakening fail-closed behavior.
fn escape_backtick_quotes_in_json(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 16);
    let mut chars = raw.chars().peekable();
    let mut in_backtick = false;
    let mut prev_backslash = false;

    while let Some(ch) = chars.next() {
        if ch == '`' {
            let mut count = 1usize;
            while chars.peek() == Some(&'`') {
                chars.next();
                count += 1;
            }
            for _ in 0..count {
                out.push('`');
            }
            if count == 1 {
                in_backtick = !in_backtick;
            }
            prev_backslash = false;
            continue;
        }
        if ch == '"' && in_backtick && !prev_backslash {
            out.push('\\');
            out.push('"');
            prev_backslash = false;
            continue;
        }
        prev_backslash = ch == '\\' && !prev_backslash;
        out.push(ch);
    }
    out
}

pub fn order_milestones(mut pending: Vec<Milestone>) -> Result<Vec<Milestone>, String> {
    let mut ids = std::collections::BTreeSet::new();
    for m in &pending {
        if m.id.is_empty()
            || !m
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            || !ids.insert(&m.id)
        {
            return Err("invalid or duplicate milestone ID".into());
        }
    }
    let mut done: Vec<Milestone> = Vec::new();
    while !pending.is_empty() {
        let next = pending
            .iter()
            .position(|m| {
                m.depends_on
                    .iter()
                    .all(|id| done.iter().any(|d| d.id == *id))
            })
            .ok_or("unknown or cyclic milestone dependency")?;
        done.push(pending.remove(next));
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mock_completion(content: &str, finish_reason: &str) -> ChatCompletion {
        ChatCompletion {
            content: content.to_string(),
            reasoning: String::new(),
            finish_reason: finish_reason.to_string(),
            prompt_tokens: 100,
            cached_tokens: 0,
            completion_tokens: 512,
            elapsed_ms: 10,
        }
    }

    #[test]
    fn auditor_json_sanitizer_fixes_backticked_quotes_and_preserves_fail_closed() {
        let malformed_from_gemma = r#"```json
{
  "approved": false,
  "risk_level": "high",
  "findings": [
    "The check `part == "."` is inconsistent with the task description."
  ]
}
```"#;
        assert!(json::parse_first_object(malformed_from_gemma).is_err());
        let fixed = escape_backtick_quotes_in_json(malformed_from_gemma);
        let parsed = json::parse_first_object(&fixed).expect("sanitized auditor JSON should parse");
        assert_eq!(
            parsed.get("approved").and_then(|v| v.as_bool()),
            Some(false)
        );
        assert_eq!(
            parsed.get("risk_level").and_then(|v| v.as_str()),
            Some("high")
        );

        // Genuinely broken / truncated JSON must still fail closed
        let broken = r#"{"approved": true, "risk_level": "low", "findings": ["unterminated"#;
        assert!(json::parse_first_object(&escape_backtick_quotes_in_json(broken)).is_err());
    }

    #[test]
    fn auditor_rejects_truncated_and_missing_approved_salvage() {
        // Truncated reply containing `{}` inside a finding must become Err (Unavailable),
        // never silently salvaged as VETOED or APPROVED.
        let truncated_with_braces = r#"{"approved": false, "risk_level": "high", "findings": ["empty dict `{}` is mishandled"#;
        let err_len =
            parse_audit_completion(&mock_completion(truncated_with_braces, "length")).unwrap_err();
        assert!(err_len.contains("truncated"), "{err_len}");

        // Even with finish_reason="stop", an unterminated outer object containing `{}` must fail
        // closed with the real JSON error instead of salvaging `{}`.
        let err_nested_unterm =
            parse_audit_completion(&mock_completion(truncated_with_braces, "stop")).unwrap_err();
        assert!(
            err_nested_unterm.contains("unterminated string") && err_nested_unterm.contains("valid JSON"),
            "{err_nested_unterm}"
        );

        // Complete valid JSON object missing an explicit boolean `approved` key must error.
        let err_missing = parse_audit_completion(&mock_completion("{}", "stop")).unwrap_err();
        assert!(err_missing.contains("approved"), "{err_missing}");

        // Even valid JSON with finish_reason="length" must be rejected as truncated.
        let valid_but_length = r#"{"approved": true, "risk_level": "low", "findings": []}"#;
        assert!(parse_audit_completion(&mock_completion(valid_but_length, "length")).is_err());

        // Complete valid reply parses cleanly.
        let verdict = parse_audit_completion(&mock_completion(valid_but_length, "stop")).unwrap();
        assert!(verdict.approved);
        assert_eq!(verdict.risk_level, "low");
        assert!(verdict.findings.is_empty());

        // Malformed outer object containing a nested {"approved": true} must NEVER recover
        // the nested object as an approval verdict.
        let nested_approval_trap = r#"{"approved": false, "risk_level": "high", "findings": ["saw bad input "{\"approved\": true, \"risk_level\": \"low\", \"findings\": []}" and failed"]}"#;
        let err_nested =
            parse_audit_completion(&mock_completion(nested_approval_trap, "stop")).unwrap_err();
        assert!(err_nested.contains("valid JSON"), "{err_nested}");
        // Also test unescaped nested object inside a broken string.
        let nested_raw_trap = "{\"approved\": false, \"risk_level\": \"high\", \"findings\": [\"broken \" {\"approved\": true, \"risk_level\": \"low\", \"findings\": []}]}";
        let err_raw = parse_audit_completion(&mock_completion(nested_raw_trap, "stop")).unwrap_err();
        assert!(err_raw.contains("valid JSON"), "{err_raw}");

        // Fenced reply with backtick-quoted double quotes still parses as a single complete object.
        let fenced_backtick = "```json\n{\"approved\": false, \"risk_level\": \"high\", \"findings\": [\"The check `part == \".\"` is wrong.\"]}\n```";
        let v_bt = parse_audit_completion(&mock_completion(fenced_backtick, "stop")).unwrap();
        assert!(!v_bt.approved);
        assert_eq!(v_bt.risk_level, "high");

        // Prose around a JSON object must be rejected for auditor verdicts.
        let prose_wrapped = "Here is my verdict: {\"approved\": true, \"risk_level\": \"low\", \"findings\": []} thanks!";
        assert!(parse_audit_completion(&mock_completion(prose_wrapped, "stop")).is_err());
    }
}
