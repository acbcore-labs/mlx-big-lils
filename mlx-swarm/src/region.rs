//! Bounded Region-Scoped & Whole-File Edit Engine for 2B–12B Local Models (v0.4.0 drop-in).
//!
//! Empirical motivation (REVIEW.md on Qwen3.5-2B):
//!   - SEARCH/REPLACE reached verification: 1/9 attempts
//!   - Single fenced whole-file replacement: 9/9 attempts
//!
//! Strategy (`--edit-mode auto|whole|region|patch`):
//!   - `WholeFile`: for small files (<= 120 lines), ask the model for ONE fenced code block
//!     containing the updated file; Rust validates non-empty & changed and produces a clean replacement.
//!   - `Region`: for larger files, Rust extracts the target symbol/line span with read-only
//!     context lines above/below, asks the model for ONE fenced block replacing ONLY the editable
//!     region, and Rust splices it back deterministically.
//!   - `SearchReplace`: kept for 9B/12B+ models or multi-hunk edits across large files.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditMode {
    Auto,
    WholeFile,
    Region,
    SearchReplace,
}

impl EditMode {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(EditMode::Auto),
            "whole" | "whole-file" => Ok(EditMode::WholeFile),
            "region" => Ok(EditMode::Region),
            "patch" | "search-replace" => Ok(EditMode::SearchReplace),
            other => Err(format!("invalid --edit-mode `{other}` (use auto|whole|region|patch)")),
        }
    }

    /// Auto-selects the highest-reliability format for the target file size.
    pub fn resolve(self, file_line_count: usize, is_small_model: bool) -> Self {
        match self {
            EditMode::Auto => {
                if file_line_count <= 120 {
                    EditMode::WholeFile
                } else if is_small_model {
                    EditMode::Region
                } else {
                    EditMode::SearchReplace
                }
            }
            explicit => explicit,
        }
    }
}

#[derive(Debug, Clone)]
pub struct EditableRegion {
    pub file_path: String,
    /// 0-based inclusive start line of the editable slice
    pub start_line: usize,
    /// 0-based exclusive end line of the editable slice
    pub end_line: usize,
    pub context_before: String,
    pub editable_text: String,
    pub context_after: String,
}

/// Extracts a bounded editable region `[start_line..end_line)` plus up to `ctx_lines`
/// of read-only context before and after.
pub fn extract_region(
    file_path: &str,
    content: &str,
    start_line: usize,
    end_line: usize,
    ctx_lines: usize,
) -> Result<EditableRegion, String> {
    let lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() {
        return Err(format!("cannot extract region from empty file `{file_path}`"));
    }
    let s = start_line.min(lines.len().saturating_sub(1));
    let e = end_line.clamp(s + 1, lines.len());
    let ctx_s = s.saturating_sub(ctx_lines);
    let ctx_e = (e + ctx_lines).min(lines.len());

    Ok(EditableRegion {
        file_path: file_path.to_string(),
        start_line: s,
        end_line: e,
        context_before: lines[ctx_s..s].join("\n"),
        editable_text: lines[s..e].join("\n"),
        context_after: lines[e..ctx_e].join("\n"),
    })
}

/// Extracts the first fenced code block (` ```lang ... ``` `) from a model response.
/// Falls back to trimmed raw output only if no fence exists and the output looks like code.
pub fn extract_single_code_block(raw: &str) -> Result<String, String> {
    let mut in_fence = false;
    let mut buf = Vec::new();

    for line in raw.lines() {
        let trimmed = line.trim_start();
        if !in_fence {
            if trimmed.starts_with("```") {
                in_fence = true;
            }
        } else if trimmed.starts_with("```") {
            let body = buf.join("\n");
            if body.trim().is_empty() {
                return Err("fenced code block was empty".to_string());
            }
            return Ok(body);
        } else {
            buf.push(line);
        }
    }

    if in_fence && !buf.is_empty() {
        return Err("unclosed fenced code block (likely truncated at max_tokens)".to_string());
    }

    Err("model response did not contain a fenced code block".to_string())
}

/// Splices a model's replacement block back into the base file at `[region.start_line..region.end_line)`,
/// preserving trailing newline and rejecting unchanged outputs.
pub fn splice_region(
    base_content: &str,
    region: &EditableRegion,
    replacement: &str,
) -> Result<String, String> {
    let had_trailing_nl = base_content.ends_with('\n');
    let lines: Vec<&str> = base_content.lines().collect();
    if region.end_line > lines.len() || region.start_line >= region.end_line {
        return Err("editable region bounds out of range".to_string());
    }

    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    for l in &lines[..region.start_line] {
        out.push((*l).to_string());
    }
    for l in replacement.lines() {
        out.push(l.to_string());
    }
    for l in &lines[region.end_line..] {
        out.push((*l).to_string());
    }

    let mut joined = out.join("\n");
    if had_trailing_nl {
        joined.push('\n');
    }
    if joined == base_content {
        return Err("replacement made no changes to the file".to_string());
    }
    Ok(joined)
}
