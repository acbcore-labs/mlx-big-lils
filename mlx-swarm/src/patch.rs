//! Surgical multi-file patch parser & atomic applicator.
//! Supports:
//!   - `<<<FILE: rel/path` + `<<<SEARCH ... === ... >>>REPLACE`
//!   - `<<<NEW_FILE: rel/path` + content + `>>>END_FILE`
//!   - Single-file fallback (`<<<SEARCH ... === ... >>>REPLACE`) when `default_file` is given
//!   - Automatic stripping of reasoning tags (`<think>`, `<|channel>thought`)
//!   - Exact match first, then unique line-trimmed whitespace fallback
//!   - True atomic rollback if ANY operation in a multi-file batch fails (F6)

use crate::thinking;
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

pub fn parse_patches(raw: &str, default_file: Option<&str>) -> Result<Vec<PatchOp>, String> {
    let cleaned = thinking::split_thinking(raw).content;
    let mut ops = Vec::new();
    let mut cursor = 0usize;

    while cursor < cleaned.len() {
        let rest = &cleaned[cursor..];
        let next_file = rest.find("<<<FILE:");
        let next_new = rest.find("<<<NEW_FILE:");

        let is_file_op = match (next_file, next_new) {
            (None, None) => break,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (Some(fi), Some(ni)) => fi < ni,
        };

        if is_file_op {
            let fi = next_file.unwrap();
            let abs_start = cursor + fi;
            let after_tag = &cleaned[abs_start + "<<<FILE:".len()..];
            let nl = after_tag
                .find('\n')
                .ok_or_else(|| "missing newline after <<<FILE:".to_string())?;
            let rel_path = sanitize_rel_path(after_tag[..nl].trim())?;
            let body = &after_tag[nl + 1..];

            let s_idx = body
                .find("<<<SEARCH")
                .ok_or_else(|| format!("missing <<<SEARCH for {rel_path}"))?;
            let after_search = &body[s_idx + "<<<SEARCH".len()..];
            let mid = find_separator(after_search)
                .ok_or_else(|| format!("missing === separator for {rel_path}"))?;
            let search = trim_one_leading_newline(&after_search[..mid]).to_string();

            let after_sep = &after_search[mid..];
            let sep_len = separator_len(after_sep);
            let replace_zone = &after_sep[sep_len..];
            let end = replace_zone
                .find("\n>>>REPLACE")
                .or_else(|| replace_zone.find(">>>REPLACE"))
                .ok_or_else(|| format!("missing >>>REPLACE for {rel_path}"))?;
            let replace = replace_zone[..end].to_string();

            let consumed_in_body = s_idx
                + "<<<SEARCH".len()
                + mid
                + sep_len
                + end
                + if replace_zone[end..].starts_with('\n') {
                    "\n>>>REPLACE".len()
                } else {
                    ">>>REPLACE".len()
                };

            ops.push(PatchOp::SearchReplace {
                rel_path,
                search,
                replace,
            });
            cursor = abs_start + "<<<FILE:".len() + nl + 1 + consumed_in_body;
        } else {
            let ni = next_new.unwrap();
            let abs_start = cursor + ni;
            let after_tag = &cleaned[abs_start + "<<<NEW_FILE:".len()..];
            let nl = after_tag
                .find('\n')
                .ok_or_else(|| "missing newline after <<<NEW_FILE:".to_string())?;
            let rel_path = sanitize_rel_path(after_tag[..nl].trim())?;
            let body = &after_tag[nl + 1..];
            let end = body
                .find("\n>>>END_FILE")
                .or_else(|| body.find(">>>END_FILE"))
                .ok_or_else(|| format!("missing >>>END_FILE for {rel_path}"))?;
            let content = format!("{}\n", body[..end].trim_end_matches('\n'));

            let end_len = if body[end..].starts_with('\n') {
                "\n>>>END_FILE".len()
            } else {
                ">>>END_FILE".len()
            };
            ops.push(PatchOp::NewFile { rel_path, content });
            cursor = abs_start + "<<<NEW_FILE:".len() + nl + 1 + end + end_len;
        }
    }

    // Fallback: single-file <<<SEARCH ... === ... >>>REPLACE without <<<FILE:
    if ops.is_empty() {
        if let (Some(def_file), Some(s_idx)) = (default_file, cleaned.find("<<<SEARCH")) {
            let rel_path = sanitize_rel_path(def_file)?;
            let after_search = &cleaned[s_idx + "<<<SEARCH".len()..];
            let mid = find_separator(after_search)
                .ok_or_else(|| format!("missing === separator for {rel_path}"))?;
            let search = trim_one_leading_newline(&after_search[..mid]).to_string();
            let after_sep = &after_search[mid..];
            let sep_len = separator_len(after_sep);
            let replace_zone = &after_sep[sep_len..];
            let end = replace_zone
                .find("\n>>>REPLACE")
                .or_else(|| replace_zone.find(">>>REPLACE"))
                .ok_or_else(|| format!("missing >>>REPLACE for {rel_path}"))?;
            let replace = replace_zone[..end].to_string();
            ops.push(PatchOp::SearchReplace {
                rel_path,
                search,
                replace,
            });
        }
    }

    if ops.is_empty() {
        return Err("no <<<FILE:/<<<SEARCH or <<<NEW_FILE: patch blocks found in model output".to_string());
    }

    // Deduplicate consecutive identical blocks (common small-model repetition artifact)
    ops.dedup();

    Ok(ops)
}

fn find_separator(s: &str) -> Option<usize> {
    s.find("\n===\n").or_else(|| s.find("\n===\r\n"))
}

fn separator_len(s: &str) -> usize {
    if s.starts_with("\n===\r\n") {
        6
    } else {
        5
    }
}

fn trim_one_leading_newline(s: &str) -> &str {
    if let Some(r) = s.strip_prefix("\r\n") {
        r
    } else if let Some(r) = s.strip_prefix('\n') {
        r
    } else {
        s
    }
}

pub fn sanitize_rel_path(raw: &str) -> Result<String, String> {
    let cleaned = raw.trim().trim_matches('`').trim_matches('"').trim_start_matches("./");
    if cleaned.is_empty() {
        return Err("empty file path in patch".to_string());
    }
    if cleaned.starts_with('/') || cleaned.contains("..") {
        return Err(format!("unsafe path traversal rejected in patch: {cleaned}"));
    }
    Ok(cleaned.to_string())
}

/// Atomically applies all patch operations to `worktree_dir`.
/// Every failure path (missing file, SEARCH mismatch, I/O error) rolls back all prior
/// modifications in reverse order so no partial state is ever left on disk (F6).
pub fn apply_patches_atomic(worktree_dir: &Path, ops: &[PatchOp]) -> Result<Vec<String>, String> {
    let mut backups: Vec<(PathBuf, Option<String>)> = Vec::new();
    let mut touched: Vec<String> = Vec::new();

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
                fs::write(&full, updated)
                    .map_err(|e| format!("writing {rel_path} failed: {e}"))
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
    // 1. Exact match (preferred; must be unambiguous or first exact hit)
    if let Some(pos) = content.find(search) {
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
    fn rejects_path_traversal() {
        let raw = "<<<FILE: ../../etc/passwd\n<<<SEARCH\na\n===\nb\n>>>REPLACE";
        assert!(parse_patches(raw, None).is_err());
    }
}
