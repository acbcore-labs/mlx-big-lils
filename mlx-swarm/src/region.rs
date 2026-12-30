//! Bounded Region-Scoped & Whole-File Edit Engine for 2B–12B Local Models (v0.4.0 drop-in).
//!
//! Empirical motivation (REVIEW.md on Qwen3.5-2B):
//!   - SEARCH/REPLACE reached verification: 1/9 attempts
//!   - Single fenced whole-file replacement: 9/9 attempts
//!
//! Strategy (`--edit-mode auto|whole|function|region|patch`):
//!   - `WholeFile`: for small files (<= 120 lines), ask the model for ONE fenced code block
//!     containing the updated file. Small target sets use one labeled block per file.
//!   - `Region`: for larger files, Rust extracts the target symbol/line span with read-only
//!     context lines above/below, asks the model for ONE fenced block replacing ONLY the editable
//!     region, and Rust splices it back deterministically.
//!   - `SearchReplace`: kept for 9B/12B+ models or multi-hunk edits across large files.

use crate::patch::{sanitize_rel_path, PatchOp};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditMode {
    Auto,
    WholeFile,
    Function,
    Region,
    SearchReplace,
}

impl EditMode {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(EditMode::Auto),
            "whole" | "whole-file" => Ok(EditMode::WholeFile),
            "function" => Ok(EditMode::Function),
            "region" => Ok(EditMode::Region),
            "patch" | "search-replace" => Ok(EditMode::SearchReplace),
            other => Err(format!(
                "invalid --edit-mode `{other}` (use auto|whole|function|region|patch)"
            )),
        }
    }

    /// Keep room for labels and edits within the configured completion budget.
    pub fn for_targets(self, snapshots: &[(String, String)], max_tokens: usize) -> Self {
        if let [(_, body)] = snapshots {
            if self == Self::Auto && body.len() > max_tokens.saturating_mul(3) {
                return Self::Region;
            }
            return self.resolve(body.lines().count(), true);
        }
        let lines: usize = snapshots.iter().map(|(_, body)| body.lines().count()).sum();
        let bytes: usize = snapshots
            .iter()
            .map(|(p, body)| p.len() + body.len() + 32)
            .sum();
        match self {
            Self::Function | Self::WholeFile => self,
            Self::Auto if lines <= 250 && bytes <= max_tokens.saturating_mul(3) => Self::WholeFile,
            _ => Self::SearchReplace,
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
        return Err(format!(
            "cannot extract region from empty file `{file_path}`"
        ));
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

fn parse_whole_file_label(line: &str) -> Option<&str> {
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix("### FILE:") {
        return Some(rest.trim());
    }
    if let Some(rest) = trimmed.strip_prefix("<<<FILE:") {
        return Some(rest.trim());
    }
    if let Some(rest) = trimmed.strip_prefix("=== FILE:") {
        return Some(rest.trim().trim_end_matches("===").trim());
    }
    None
}

/// Multi-file responses must cover the complete target set. Never infer
/// a filename from block order, or apply a prefix of a malformed response.
pub fn parse_whole_files(
    raw: &str,
    snapshots: &[(String, String)],
) -> Result<Vec<PatchOp>, String> {
    let mut remaining = std::collections::BTreeMap::new();
    for (path, body) in snapshots {
        let path = sanitize_rel_path(path)?;
        if remaining.insert(path, body).is_some() {
            return Err("duplicate target path".into());
        }
    }

    let mut ops = Vec::new();
    let mut lines = raw.lines().peekable();
    while let Some(line) = lines.find(|line| !line.trim().is_empty()) {
        let label = parse_whole_file_label(line).ok_or("expected ### FILE: path")?;
        let rel_path = sanitize_rel_path(label)?;
        let base = remaining
            .remove(&rel_path)
            .ok_or_else(|| format!("unexpected or repeated file: {rel_path}"))?;
        // Models commonly emit the label and raw source or a fenced code block.
        // Only an explicit next label (or a complete response) ends a raw file.
        let mut body = Vec::new();
        while let Some(line) = lines.next_if(|l| parse_whole_file_label(l).is_none()) {
            if line.trim().starts_with("<<<") || line.trim().starts_with(">>>") {
                return Err(format!("unexpected edit marker for {rel_path}"));
            }
            body.push(line);
        }
        while body.last().is_some_and(|l| l.trim().is_empty()) {
            body.pop();
        }
        if body.first().is_some_and(|l| l.trim().starts_with("```")) {
            body.remove(0);
            if body.pop().map(str::trim) != Some("```") {
                return Err(format!("unclosed fence for {rel_path}"));
            }
        }
        if body.iter().any(|l| l.trim().starts_with("```")) {
            return Err(format!("unexpected nested block for {rel_path}"));
        }
        let mut content = body.join("\n");
        if content.trim().is_empty() {
            return Err(format!("empty file: {rel_path}"));
        }
        if base.ends_with('\n') {
            content.push('\n');
        }
        if content != *base {
            ops.push(PatchOp::NewFile { rel_path, content });
        }
    }
    if !remaining.is_empty() {
        return Err(format!("missing file blocks for {:?}", remaining.keys()));
    }
    if ops.is_empty() {
        return Err("whole-file output made no changes".into());
    }
    Ok(ops)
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

    if lines[region.start_line..region.end_line].join("\n") != region.editable_text {
        return Err("editable region no longer matches the source".into());
    }
    let start: usize = base_content
        .split_inclusive('\n')
        .take(region.start_line)
        .map(str::len)
        .sum();
    let end: usize = base_content
        .split_inclusive('\n')
        .take(region.end_line)
        .map(str::len)
        .sum();
    let sep = if base_content[start..end].contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut joined = base_content[..start].to_owned();
    joined.push_str(&replacement.lines().collect::<Vec<_>>().join(sep));
    if region.end_line < lines.len() || had_trailing_nl {
        joined.push_str(sep);
    }
    joined.push_str(&base_content[end..]);
    if joined == base_content {
        return Err("replacement made no changes to the file".to_string());
    }
    Ok(joined)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_file_whole_is_bounded_and_explicit_patch_stays_patch() {
        let mut files = vec![
            ("a".into(), "x\n".repeat(125)),
            ("b".into(), "y\n".repeat(125)),
        ];
        assert_eq!(
            EditMode::Auto.for_targets(&files, 1536),
            EditMode::WholeFile
        );
        assert_eq!(
            EditMode::SearchReplace.for_targets(&files, 1536),
            EditMode::SearchReplace
        );
        assert_eq!(
            EditMode::Auto.for_targets(&files, 64),
            EditMode::SearchReplace
        );
        files[1].1.push('z');
        assert_eq!(
            EditMode::Auto.for_targets(&files, 1536),
            EditMode::SearchReplace
        );
    }

    #[test]
    fn labeled_files_are_validated_as_a_set_and_preserve_final_newlines() {
        let files = [("a".into(), "old\n".into()), ("b".into(), "same".into())];
        let raw = "<<<FILE: b\n```rust\nsame\n```\n\n<<<FILE: a\n```\nnew\n```";
        assert_eq!(
            parse_whole_files(raw, &files).unwrap(),
            vec![PatchOp::NewFile {
                rel_path: "a".into(),
                content: "new\n".into()
            }]
        );
        let unfenced = "<<<FILE: b\nsame\n\n<<<FILE: a\nnew";
        assert_eq!(
            parse_whole_files(unfenced, &files),
            parse_whole_files(raw, &files)
        );
        let markdown_labeled = "### FILE: b\n```rust\nsame\n```\n\n### FILE: a\n```rust\nnew\n```";
        assert_eq!(
            parse_whole_files(markdown_labeled, &files),
            parse_whole_files(raw, &files)
        );
        let eq_labeled = "=== FILE: b ===\nsame\n\n=== FILE: a ===\nnew";
        assert_eq!(
            parse_whole_files(eq_labeled, &files),
            parse_whole_files(raw, &files)
        );
        for invalid in [
            unfenced.replace("new", "<<<SEARCH"),
            unfenced.replace("FILE: a", "FILE: ../a"),
            raw.replace("FILE: a", "FILE: b"),
            raw.replace("FILE: a", "FILE: c"),
            raw.replace("FILE: a", "FILE: ../a"),
            raw.replace("new", "old"),
            raw.replace("new", ""),
            raw.trim_end_matches('`').to_string(),
            raw.split("\n\n").next().unwrap().to_string(),
        ] {
            assert!(parse_whole_files(&invalid, &files).is_err(), "{invalid}");
        }
    }
}

/// Prefer a named declaration. When a whole function won't fit, center the
/// editable window on the diagnostic or most distinctive task identifier.
pub fn task_region(
    path: &str,
    body: &str,
    task: &str,
    diagnostic: Option<&str>,
    max_tokens: usize,
) -> Result<EditableRegion, String> {
    use crate::cartographer::{extract_structure, Language};
    use crate::intelligence::{rank_symbols, symbol_name};
    let lines: Vec<_> = body.lines().collect();
    let limit = (max_tokens / 12).clamp(8, 120);
    let diag = diagnostic.unwrap_or_default();
    let reported = diag.lines().find_map(|l| {
        let suffix = l.split_once(&format!("{path}:"))?.1;
        let n = suffix
            .split(|c: char| !c.is_ascii_digit())
            .next()?
            .parse::<usize>()
            .ok()?;
        (n > 0 && n <= lines.len()).then(|| n - 1)
    });
    let tokens: Vec<_> = task
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
        .collect();
    let lang = Language::from_path(std::path::Path::new(path));
    let mut anchor = reported;
    if let Some(lang) = lang {
        let (symbols, _) = extract_structure(body, lang);
        let named = rank_symbols(&symbols, task)
            .into_iter()
            .find(|s| symbol_name(s).is_some_and(|n| tokens.contains(&n)));
        if let Some(sym) = named {
            let start = sym.line - 1;
            let end = if lang == Language::Python {
                let indent = lines[start].len() - lines[start].trim_start().len();
                (start + 1..lines.len())
                    .find(|&i| {
                        !lines[i].trim().is_empty()
                            && lines[i].len() - lines[i].trim_start().len() <= indent
                    })
                    .unwrap_or(lines.len())
            } else {
                let mut depth = 0i64;
                let mut opened = false;
                let mut end = lines.len() + 1;
                for (i, l) in lines.iter().enumerate().skip(start).take(limit) {
                    let code = l.split("//").next().unwrap_or_default();
                    opened |= code.contains('{');
                    depth += code.matches('{').count() as i64 - code.matches('}').count() as i64;
                    if opened && depth == 0 || !opened && code.ends_with(';') {
                        end = i + 1;
                        break;
                    }
                }
                end
            };
            if end <= lines.len()
                && end - start <= limit
                && reported.is_none_or(|n| n >= start && n < end)
            {
                return extract_region(path, body, start, end, 16);
            }
            anchor = anchor.or(Some(start));
        }
    }
    let center = anchor
        .or_else(|| {
            lines
                .iter()
                .enumerate()
                .filter_map(|(i, l)| {
                    let score = tokens
                        .iter()
                        .filter(|t| t.len() >= 4 && l.contains(**t))
                        .map(|t| t.len())
                        .sum::<usize>();
                    (score > 0).then_some((score, i))
                })
                .max_by_key(|x| x.0)
                .map(|x| x.1)
        })
        .unwrap_or(0);
    let start = center
        .saturating_sub(limit / 3)
        .min(lines.len().saturating_sub(limit));
    extract_region(path, body, start, start + limit, 16)
}

#[cfg(test)]
mod task_tests {
    use super::*;
    #[test]
    fn late_function_and_exact_splice() {
        let body = format!(
            "{}def correct(x):\r\n    return 0\r\ndef unrelated(x):\r\n    return x",
            "\r\n".repeat(180)
        );
        let r = task_region("a.py", &body, "fix correct", None, 1000).unwrap();
        assert_eq!((r.start_line, r.end_line), (180, 182));
        assert_eq!(
            splice_region(&body, &r, "def correct(x):\n    return x").unwrap(),
            body.replace("return 0", "return x")
        );
        assert!(splice_region(&body.replace("return 0", "return 1"), &r, "wrong").is_err());
    }
    #[test]
    fn compiler_line_beats_unrelated_declaration() {
        let body = format!("fn f() {{}}\n{}", "// filler\n".repeat(300));
        let r = task_region("lib.rs", &body, "fix f", Some(" --> lib.rs:269:7"), 600).unwrap();
        assert!((r.start_line..r.end_line).contains(&268));
    }
}
