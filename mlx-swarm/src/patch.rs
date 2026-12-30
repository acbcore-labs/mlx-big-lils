//! Surgical multi-file patch parser & atomic applicator.
//! Supports:
//!   - `<<<FILE: rel/path` + `<<<SEARCH ... === ... >>>REPLACE`
//!   - `<<<NEW_FILE: rel/path` + content + `>>>END_FILE`
//!   - Single-file fallback (`<<<SEARCH ... === ... >>>REPLACE`) when `default_file` is given
//!   - Exact match first, then unique line-trimmed whitespace fallback
//!   - True atomic rollback if ANY operation in a multi-file batch fails (F6)

use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchOp {
    SearchReplace {
        rel_path: String,
        search: String,
        replace: String,
    },
    NewFile {
        rel_path: String,
        content: String,
    },
}

impl PatchOp {
    pub fn rel_path(&self) -> &str {
        match self {
            PatchOp::SearchReplace { rel_path, .. } => rel_path,
            PatchOp::NewFile { rel_path, .. } => rel_path,
        }
    }
}

/// Read a complete block or reject it. A later file's markers must never
/// terminate an earlier, truncated hunk.
fn read_section<'a>(
    lines: &mut std::str::Lines<'a>,
    ends: &[&str],
    path: &str,
) -> Result<(String, &'a str), String> {
    let mut body = Vec::new();
    for line in lines {
        let marker = line.trim();
        if ends.contains(&marker) {
            return Ok((body.join("\n"), marker));
        }
        if marker.starts_with("<<<") || marker.starts_with(">>>") {
            break;
        }
        body.push(line);
    }
    Err(format!(
        "expected {} on its own line for {path}",
        ends.join(" or ")
    ))
}

pub fn parse_patches(raw: &str, default_file: Option<&str>) -> Result<Vec<PatchOp>, String> {
    // Public adapter for callers that supply a raw model response.
    parse_patch_content(&crate::thinking::split_thinking(raw).content, default_file)
}

/// The MLX client has already separated any leading reasoning block.
pub(crate) fn parse_patch_content(
    raw: &str,
    default_file: Option<&str>,
) -> Result<Vec<PatchOp>, String> {
    let mut lines = raw.lines();
    let mut ops = Vec::new();
    let mut current_file = default_file;
    while let Some(line) = lines.next() {
        let mut marker = line.trim();
        if marker.is_empty() || marker.starts_with("```") {
            continue;
        }
        if let Some(path) = marker.strip_prefix("<<<NEW_FILE:") {
            let rel_path = sanitize_rel_path(path)?;
            let (body, _) = read_section(&mut lines, &[">>>END_FILE"], &rel_path)?;
            ops.push(PatchOp::NewFile {
                rel_path,
                content: format!("{body}\n"),
            });
            current_file = None;
            continue;
        }
        if let Some(path) = marker.strip_prefix("<<<FILE:") {
            current_file = Some(path);
            marker = lines.find(|l| !l.trim().is_empty()).unwrap_or("").trim();
        }
        if marker != "<<<SEARCH" {
            return Err("expected <<<FILE: path followed by <<<SEARCH on its own line".into());
        }
        let rel_path =
            sanitize_rel_path(current_file.ok_or("missing <<<FILE: path before <<<SEARCH")?)?;
        // Qwen also emits >>>REPLACE as the separator and >>>END_FILE
        // as the terminator. Match the pair, never guess at EOF.
        let (search, sep) =
            read_section(&mut lines, &["===", ">>>REPLACE", "<<<REPLACE"], &rel_path)?;
        if search.trim().is_empty() {
            return Err(format!("empty SEARCH for {rel_path}"));
        }
        let ends: &[&str] = if sep == "===" {
            &[">>>REPLACE", ">>>REPL"]
        } else {
            &[">>>END_FILE"]
        };
        let (replace, _) = read_section(&mut lines, ends, &rel_path)?;
        ops.push(PatchOp::SearchReplace {
            rel_path,
            search,
            replace,
        });
    }
    if ops.is_empty() {
        return Err("no patch blocks found in model output".into());
    }
    ops.dedup();
    Ok(ops)
}

pub fn sanitize_rel_path(raw: &str) -> Result<String, String> {
    let cleaned = raw
        .trim()
        .trim_matches('`')
        .trim_matches('"')
        .trim_start_matches("./");
    if cleaned.is_empty() {
        return Err("empty file path in patch".to_string());
    }
    if cleaned.starts_with('/') || cleaned.contains("..") {
        return Err(format!(
            "unsafe path traversal rejected in patch: {cleaned}"
        ));
    }
    Ok(cleaned.to_string())
}

/// Atomically applies all patch operations to `worktree_dir`.
/// Every failure path (missing file, SEARCH mismatch, I/O error) rolls back all prior
/// modifications in reverse order so no partial state is ever left on disk (F6).
pub fn apply_patches_atomic(worktree_dir: &Path, ops: &[PatchOp]) -> Result<Vec<String>, String> {
    let mut backups: Vec<(PathBuf, Option<String>)> = Vec::new();
    let mut touched: Vec<String> = Vec::new();

    // Validate the entire batch before the first write, including direct callers.
    for op in ops {
        let path = op.rel_path();
        if sanitize_rel_path(path)? != path {
            return Err(format!("noncanonical patch path: {path}"));
        }
        let mut full = worktree_dir.to_path_buf();
        for part in Path::new(path).components() {
            full.push(part);
            if full.is_symlink() {
                return Err(format!("refusing symlink in patch path: {path}"));
            }
        }
    }
    for op in ops {
        let full = worktree_dir.join(op.rel_path());
        let prev = fs::read_to_string(&full).ok();
        backups.push((full.clone(), prev));

        let res: Result<(), String> = (|| match op {
            PatchOp::NewFile { content, .. } => {
                if let Some(parent) = full.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("failed creating dir {}: {e}", parent.display()))?;
                }
                fs::write(&full, content)
                    .map_err(|e| format!("failed writing {}: {e}", full.display()))
            }
            PatchOp::SearchReplace {
                rel_path,
                search,
                replace,
            } => {
                let current = fs::read_to_string(&full)
                    .map_err(|e| format!("reading {rel_path} failed: {e}"))?;
                let updated = apply_single_search_replace(&current, search, replace, rel_path)?;
                fs::write(&full, updated).map_err(|e| format!("writing {rel_path} failed: {e}"))
            }
        })();

        if let Err(err) = res {
            // Rollback all prior changes in reverse order
            for (path, old_content) in backups.into_iter().rev() {
                match old_content {
                    Some(text) => {
                        let _ = fs::write(path, text);
                    }
                    None => {
                        let _ = fs::remove_file(path);
                    }
                }
            }
            return Err(err);
        }

        if !touched.iter().any(|p| p == op.rel_path()) {
            touched.push(op.rel_path().to_string());
        }
    }

    Ok(touched)
}

fn apply_single_search_replace(
    content: &str,
    search: &str,
    replace: &str,
    rel_path: &str,
) -> Result<String, String> {
    if search.trim().is_empty() {
        return Err(format!("empty SEARCH for {rel_path}"));
    }
    // Never silently choose the first of several identical anchors.
    if let Some(pos) = content.find(search) {
        if content.rfind(search) != Some(pos) {
            return Err(format!(
                "ambiguous SEARCH in {rel_path}, include unique surrounding lines"
            ));
        }
        let mut out = String::with_capacity(content.len() + replace.len());
        out.push_str(&content[..pos]);
        out.push_str(replace);
        out.push_str(&content[pos + search.len()..]);
        return Ok(out);
    }

    // 2. Fallback: unique line-trimmed match (handles trailing-space drift from small models)
    let file_lines: Vec<&str> = content.lines().collect();
    let search_lines: Vec<&str> = search.lines().collect();
    if search_lines.is_empty() || search_lines.len() > file_lines.len() {
        return Err(format!(
            "SEARCH block did not match {rel_path} (exact or trimmed)"
        ));
    }

    let mut matches = Vec::new();
    for start in 0..=file_lines.len() - search_lines.len() {
        let all_match = search_lines
            .iter()
            .enumerate()
            .all(|(i, sl)| file_lines[start + i].trim() == sl.trim());
        if all_match {
            matches.push(start);
        }
    }

    if matches.len() == 1 {
        let start = matches[0];
        let mut new_lines: Vec<String> = Vec::with_capacity(file_lines.len());
        for l in &file_lines[..start] {
            new_lines.push((*l).to_string());
        }
        for l in replace.lines() {
            new_lines.push(l.to_string());
        }
        for l in &file_lines[start + search_lines.len()..] {
            new_lines.push((*l).to_string());
        }
        let mut out = new_lines.join("\n");
        if content.ends_with('\n') {
            out.push('\n');
        }
        return Ok(out);
    }

    if matches.len() > 1 {
        return Err(format!(
            "SEARCH block matched {} ambiguous locations in {rel_path}; include more surrounding context lines",
            matches.len()
        ));
    }

    Err(format!(
        "SEARCH block did not match {rel_path}; make sure lines match the current file verbatim"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multi_file_and_thinking_blocks() {
        let raw = "<think>Plan: update header and impl</think>\n\
                   <<<FILE: include/math.hpp\n\
                   <<<SEARCH\n\
                   int add(int a, int b);\n\
                   ===\n\
                   int add(int a, int b) noexcept;\n\
                   >>>REPLACE\n\
                   <<<NEW_FILE: tests/test_math.cpp\n\
                   int main() { return 0; }\n\
                   >>>END_FILE";
        let ops = parse_patches(raw, None).unwrap();
        assert_eq!(ops.len(), 2);
        assert_eq!(ops[0].rel_path(), "include/math.hpp");
        assert_eq!(ops[1].rel_path(), "tests/test_math.cpp");
    }

    #[test]
    fn preserves_reasoning_literals_in_patches() {
        let raw = "<<<SEARCH\n'<think>old</think>'\n===\n'<think>'\n>>>REPLACE";
        assert_eq!(
            parse_patches(raw, Some("a.py")).unwrap(),
            [PatchOp::SearchReplace {
                rel_path: "a.py".into(),
                search: "'<think>old</think>'".into(),
                replace: "'<think>'".into()
            }]
        );
    }

    #[test]
    fn rejects_path_traversal() {
        let raw = "<<<FILE: ../../etc/passwd\n<<<SEARCH\na\n===\nb\n>>>REPLACE";
        assert!(parse_patches(raw, None).is_err());
    }

    #[test]
    fn parses_qwen_markers_and_fenced_crlf_without_final_newline() {
        let raw = "```diff\r\n<<<FILE: a\r\n<<<SEARCH\r\n  x\r\n>>>REPLACE\r\n  y\r\n>>>END_FILE\r\n```\n<<<FILE: b\n<<<SEARCH\na\n===\nb\n>>>REPL";
        let ops = parse_patches(raw, None).unwrap();
        assert_eq!(ops.len(), 2);
        assert_eq!(
            ops[0],
            PatchOp::SearchReplace {
                rel_path: "a".into(),
                search: "  x".into(),
                replace: "  y".into(),
            }
        );
        assert_eq!(ops[1].rel_path(), "b");
        assert_eq!(
            parse_patches(&raw.replace(">>>REPLACE", "<<<REPLACE"), None).unwrap(),
            ops
        );
    }

    #[test]
    fn rejects_incomplete_cross_file_and_ambiguous_edits() {
        let good = "<<<FILE: b\n<<<SEARCH\na\n===\nb\n>>>REPLACE";
        for bad in [
            "<<<FILE: a\n<<<SEARCH\nx\n>>>REPLACE\ny",
            "<<<FILE: a\n<<<SEARCH\nx\n===\n<<<NEW_FILE: a",
            "<<<FILE: a\n<<<SEARCH\n\n===\ny\n>>>REPLACE",
        ] {
            assert!(parse_patches(&format!("{bad}\n{good}"), None).is_err());
            assert!(parse_patches(&format!("{good}\n{bad}"), None).is_err());
        }
        assert!(apply_single_search_replace("a\na", "a", "b", "f").is_err());
        assert!(apply_single_search_replace("abc", "", "b", "f").is_err());
        assert_eq!(
            apply_single_search_replace("a\n  b", "  b ", "  c", "f").unwrap(),
            "a\n  c"
        );
    }
}
