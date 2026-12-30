//! Optional, offline test adequacy check. Mutate only the added side of a Git
//! hunk and run each variant on a fresh copy of the exact pinned snapshot.
use crate::{
    config::SwarmConfig,
    finalize::{is_test, OracleKind, VerifiedPatch},
    intelligence::fingerprint,
    json::JsonValue as J,
    oracle::{self, OracleResult},
    worktree::{self, WorktreeSandbox},
};
use std::{
    path::Path,
    time::{Duration, Instant},
};

const LIMIT: usize = 8;
const MIN_VALID: usize = 3;

#[derive(Debug, Default)]
pub struct Evidence {
    pub attempted: usize,
    pub killed: usize,
    pub survived: usize,
    pub static_passed: bool,
    pub incomplete: Option<&'static str>,
}

impl Evidence {
    pub fn abstention(&self, floor: u8) -> Option<&'static str> {
        let valid = self.killed + self.survived;
        if let Some(reason) = self.incomplete {
            Some(reason)
        } else if valid < MIN_VALID {
            Some("insufficient_mutants")
        } else if 100 * self.killed < usize::from(floor) * valid {
            Some("weak_oracle")
        } else {
            None
        }
    }
}

// Avoid shell interpolation of arbitrary filenames. A custom build layout or
// unsupported language is inconclusive. Do not silently skip any edited file.
fn static_check(dir: &Path, paths: &[String]) -> Option<String> {
    let mut checks = Vec::new();
    for path in paths {
        if !path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./-".contains(&b))
            || is_test(path)
            || !dir.join(path).is_file()
            || dir.join(path).canonicalize().ok()? != dir.canonicalize().ok()?.join(path)
        {
            return None;
        }
        let cmd = match Path::new(path).extension()?.to_str()? {
            "py" => format!("python3 -ISB -W error::SyntaxWarning -c 'import sys; p=sys.argv[1]; compile(open(p,\"rb\").read(),p,\"exec\")' ./{path}"),
            "rs" if dir.join("Cargo.toml").exists() => "cargo check --offline --tests".into(),
            "rs" if dir.join("lib.rs").exists() => "rustc --test --emit=metadata lib.rs".into(),
            "cc" | "cpp" | "cxx" | "hpp" | "h" | "hh" =>
                format!("clang++ -std=c++20 -x c++ -Wall -fsyntax-only ./{path}"),
            _ => return None,
        };
        if !checks.contains(&cmd) {
            checks.push(cmd);
        }
    }
    (!checks.is_empty()).then(|| checks.join(" && "))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Edit {
    offset: usize,
    len: usize,
    replacement: String,
}

// Each token is one site. Never use both halves of a multi-byte operator.
// Skip literals, comments, declaration lines and loop guards. This is a
// conservative rule set, not a parser for arbitrary embedded languages.
fn sites(line: &str, offset: usize, python: bool) -> Vec<Vec<Edit>> {
    let text = line.trim_start();
    if text.starts_with(['#', '/', '*'])
        || [
            "def ", "class ", "fn ", "pub fn ", "while ", "while(", "for (", "for(", "inline ",
            "import ", "from ",
        ]
        .iter()
        .any(|s| text.starts_with(s))
    {
        return vec![];
    }
    let mut result = Vec::new();
    let mut depth = 0i32;
    let mut condition_end = None;
    let mut predicate = None;
    let mut predicate_span = None;
    let mut pos = 0;
    let bytes = line.as_bytes();
    while pos < line.len() {
        let tail = &line[pos..];
        if (python && tail.starts_with('#'))
            || (!python && (tail.starts_with("//") || tail.starts_with("/*")))
        {
            break;
        }
        let start = pos;
        let b = bytes[pos];
        if matches!(b, b'"' | b'\'') {
            pos += 1;
            while pos < bytes.len() {
                let c = bytes[pos];
                pos += 1;
                if c == b {
                    break;
                }
                if c == b'\\' {
                    pos += 1;
                }
            }
            continue;
        }
        if b.is_ascii_alphanumeric() || b == b'_' {
            while pos < line.len() && (bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'_') {
                pos += 1;
            }
        } else if [
            "->", "=>", "<<", ">>", "==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "++", "--",
            "**", "::", "..",
        ]
        .iter()
        .any(|op| tail.starts_with(op))
        {
            pos += 2;
        } else {
            pos += tail.chars().next().unwrap().len_utf8();
        }
        let token = &line[start..pos];
        if !python
            && tail.starts_with("matches!(")
            && token == "matches"
            && (text.starts_with("matches!(") || line[..start].trim_end().ends_with('|'))
        {
            predicate = Some((start, depth));
        }
        let replacements: &[&str] = match token {
            "(" | "{" | "[" => {
                depth += 1;
                continue;
            }
            ")" | "}" | "]" => {
                depth -= 1;
                if token == ")" && depth == 0 && condition_end.is_none() {
                    condition_end = Some(pos);
                }
                if let Some((begin, _)) = predicate.filter(|(_, level)| *level == depth) {
                    predicate_span = Some((begin, pos));
                    predicate = None;
                }
                continue;
            }
            "==" => &["!="],
            "!=" => &["=="],
            "<=" => &["<", ">=", "=="],
            ">=" => &[">", "<=", "=="],
            "<" if python || tail.starts_with("< ") => &["<=", ">", "=="],
            ">" if python || tail.starts_with("> ") => &[">=", "<", "=="],
            "+" => &["-"],
            "-" => &["+"],
            "+=" => &["-="],
            "-=" => &["+="],
            "&&" => &["||"],
            "||" => &["&&"],
            "and" if python => &["or"],
            "or" if python => &["and"],
            "in" if python && text.starts_with("if ") && !line[..start].ends_with("not ") => {
                &["not in"]
            }
            "not" if python => &[""],
            "True" => &["False"],
            "False" => &["True"],
            "true" => &["false"],
            "false" => &["true"],
            "0" => &["1", "2"],
            "1" => &["0", "2"],
            "2" => &["1", "3"],
            "min" => &["max"],
            "max" => &["min"],
            "saturating_sub" => &["saturating_add", "wrapping_sub", "abs_diff"],
            "saturating_add" => &["saturating_sub", "wrapping_add"],
            "first" => &["last"],
            "last" => &["first"],
            "is_some_and" => &["is_none_or"],
            "is_none_or" => &["is_some_and"],
            _ => continue,
        };
        result.push(
            replacements
                .iter()
                .map(|r| Edit {
                    offset: offset + start,
                    len: token.len(),
                    replacement: (*r).into(),
                })
                .collect(),
        );
    }
    let mut replace_expr = |expr: &str, suffix: usize, alternatives: &[&str]| {
        let edits: Vec<_> = alternatives
            .iter()
            .filter(|&&r| r != expr && !expr.is_empty())
            .map(|r| Edit {
                offset: offset + line.len() - suffix - expr.len(),
                len: expr.len(),
                replacement: (*r).into(),
            })
            .collect();
        if !edits.is_empty() {
            result.push(edits);
        }
    };
    if python {
        // Never replace just the opening line of a multiline return.
        if depth != 0
            || text.trim_end().ends_with('\\')
            || text.contains("\"\"\"")
            || text.contains("'''")
        {
            return result;
        }
        if let Some(expr) = text.strip_prefix("if ").and_then(|s| s.strip_suffix(':')) {
            replace_expr(expr, 1, &["False", "True", &format!("not ({expr})")]);
        } else if let Some(expr) = text.strip_prefix("return ") {
            replace_expr(expr, 0, &["None", "False", "True"]);
        } else if text.starts_with(['\'', '"']) {
            // A simple entry of a multiline mapping can be changed without
            // destroying the surrounding expression or editing its key.
            if let Some((_, value)) = text.strip_suffix(',').and_then(|s| s.split_once(": ")) {
                if value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                {
                    replace_expr(value, 1, &["None"]);
                }
            }
        }
    } else if text.starts_with("if (") || text.starts_with("if(") {
        if let Some(end) = condition_end {
            let expr = &line[line.find('(').unwrap() + 1..end - 1];
            replace_expr(
                expr,
                line.len() - end + 1,
                &["false", "true", &format!("!({expr})")],
            );
        }
    } else if let Some(expr) = text.strip_prefix("if ").and_then(|s| s.strip_suffix(" {")) {
        if !expr.starts_with("let ") && !expr.starts_with('(') {
            replace_expr(expr, 2, &["false", "true", &format!("!({expr})")]);
        }
    } else if let Some((start, end)) = predicate_span {
        // A standalone predicate or the final expression of a closure.
        let expr = &line[start..end];
        replace_expr(
            expr,
            line.len() - end,
            &["false", "true", &format!("!{expr}")],
        );
    } else if let Some(expr) = text
        .strip_prefix("return ")
        .and_then(|s| s.strip_suffix(';'))
    {
        replace_expr(expr, 1, &["0", "1"]);
    }
    result
}

// Store byte offsets into the diff itself. This disambiguates identical lines
// in different functions and preserves context, file modes and hunk sizes.
fn mutations(patch: &VerifiedPatch) -> Vec<Edit> {
    let mut groups = Vec::new();
    let mut path = None;
    let mut hunk = false;
    let mut offset = 0;
    for raw in patch.diff.split_inclusive('\n') {
        let line = raw.trim_end_matches(['\r', '\n']);
        if line.starts_with("diff --git ") {
            path = None;
            hunk = false;
        } else if !hunk {
            if let Some(p) = line.strip_prefix("+++ b/") {
                path = patch
                    .changed_paths
                    .iter()
                    .find(|s| s.as_str() == p && !is_test(p));
            }
            hunk = line.starts_with("@@ ");
        } else if let (Some(p), Some(added)) = (path, line.strip_prefix('+')) {
            if p.ends_with(".rs") && matches!(added.trim(), "#[test]" | "#[cfg(test)]") {
                path = None;
            } else {
                groups.extend(sites(added, offset + 1, p.ends_with(".py")));
            }
        } else if path.is_some_and(|p| p.ends_with(".rs")) && line.trim() == "#[cfg(test)]" {
            path = None;
        }
        offset += raw.len();
    }
    // Spread the first pass over the whole diff. Revisit sites with additional
    // variants only after sampling all eligible sites in small patches.
    let mut picks = Vec::new();
    for round in 0..3 {
        let all: Vec<_> = groups.iter().filter_map(|g| g.get(round)).collect();
        let count = all.len().min(LIMIT - picks.len());
        for i in 0..count {
            let idx = i * (all.len() - 1) / count.saturating_sub(1).max(1);
            if !picks.contains(all[idx]) {
                picks.push(all[idx].clone());
            }
        }
    }
    picks
}

fn assertion(r: &OracleResult) -> bool {
    let output = r.raw_output.to_ascii_lowercase();
    match r.exit_code {
        1 => output.lines().any(|l| {
            l.starts_with("assertionerror") || l.starts_with("e ") && l.contains("assert ")
        }),
        101 => {
            output.contains("panicked at")
                && output.contains("assertion")
                && output.contains("test result: failed")
        }
        134 => output
            .lines()
            .any(|line| line.contains("assertion") && line.contains("failed")),
        _ => false,
    }
}

pub fn assess(
    cfg: &SwarmConfig,
    root: &Path,
    base: &str,
    patch: &VerifiedPatch,
    cmd: &str,
) -> Result<Evidence, String> {
    let mut evidence = Evidence::default();
    let start = Instant::now();
    let remaining = || -> Result<Duration, String> {
        let cap = cfg.execution.timeout(cfg.oracle_timeout_s)?;
        Ok(Duration::from_secs(10)
            .saturating_sub(start.elapsed())
            .min(Duration::from_secs(cap)))
    };
    if patch.oracle_kind != OracleKind::TestsPassed
        || oracle::classify_oracle_kind(cmd) != OracleKind::TestsPassed
    {
        evidence.incomplete = Some("no_test_oracle");
        return Ok(evidence);
    }
    {
        let wt = WorktreeSandbox::create_at_ref(root, "static", base)?;
        worktree::apply_diff_to_repo(wt.dir(), &patch.diff)?;
        let Some(check) = static_check(wt.dir(), &patch.changed_paths) else {
            evidence.incomplete = Some("unsupported_static_check");
            return Ok(evidence);
        };
        let timeout = remaining()?;
        if timeout.is_zero() {
            evidence.incomplete = Some("static_unavailable");
            return Ok(evidence);
        }
        let result = oracle::run_bounded(wt.dir(), &check, timeout)?;
        if !result.passed {
            if matches!(result.exit_code, -1 | 124..) {
                evidence.incomplete = Some("static_unavailable");
            }
            return Ok(evidence);
        }
        evidence.static_passed = true;
    }
    for edit in mutations(patch) {
        if remaining()?.is_zero() {
            evidence.incomplete = Some("mutation_timeout");
            break;
        }
        let mut diff = patch.diff.clone();
        diff.replace_range(edit.offset..edit.offset + edit.len, &edit.replacement);
        let wt = WorktreeSandbox::create_at_ref(root, "mutant", base)?;
        worktree::apply_diff_to_repo(wt.dir(), &diff)?;
        let timeout = remaining()?;
        if timeout.is_zero() {
            evidence.incomplete = Some("mutation_timeout");
            break;
        }
        let r = oracle::run_bounded(wt.dir(), cmd, timeout)?;
        evidence.attempted += 1;
        if r.passed {
            evidence.survived += 1;
        } else if assertion(&r) {
            evidence.killed += 1;
        } else if matches!(r.exit_code, -1 | 124..=127 | 137 | 143) {
            evidence.incomplete = Some("mutation_unavailable");
            break;
        }
    }
    if remaining()?.is_zero() {
        evidence.incomplete = Some("mutation_timeout");
    }
    Ok(evidence)
}

pub(crate) fn record(
    cfg: &SwarmConfig,
    patch: &VerifiedPatch,
    e: &Evidence,
    floor: u8,
    reason: &str,
) {
    cfg.execution.event(
        "mutation",
        J::from_pairs([
            ("diff_id", fingerprint(&patch.diff).into()),
            ("floor_pct", usize::from(floor).into()),
            ("static_passed", e.static_passed.into()),
            ("attempted", e.attempted.into()),
            ("killed", e.killed.into()),
            ("survived", e.survived.into()),
            ("inconclusive", (e.attempted - e.survived - e.killed).into()),
            ("reason", reason.into()),
        ]),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_three_observed_results_and_use_an_inclusive_floor() {
        let mut e = Evidence {
            static_passed: true,
            attempted: 5,
            killed: 2,
            ..Default::default()
        };
        assert_eq!(e.abstention(50), Some("insufficient_mutants"));
        e.survived = 2;
        assert_eq!(e.abstention(50), None);
        assert_eq!(e.abstention(51), Some("weak_oracle"));
        e.incomplete = Some("mutation_timeout");
        assert_eq!(e.abstention(1), Some("mutation_timeout"));
    }

    #[test]
    fn mutate_only_added_production_lines_and_keep_literal_operators() {
        let patch=VerifiedPatch{
            base_tree_hash: "base".into(),oracle_kind: OracleKind::TestsPassed,
            changed_paths:vec!["a.py".into(),"test_visible.py".into(),"b.rs".into()],
            diff:concat!(
                "diff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n@@ -1,2 +1,3 @@\n",
                " x = 1\n-y = 0\n+y = 'λ >= 1' # False\n+if x >= 2:\n",
                "diff --git a/test_visible.py b/test_visible.py\n+++ b/test_visible.py\n@@ -1 +1 @@\n+assert x == 2\n",
                "diff --git a/b.rs b/b.rs\n+++ b/b.rs\n@@ -1 +1,3 @@\n #[cfg(test)]\n+assert!(x == 1);\n").into()
        };
        let edits = mutations(&patch);
        assert!((3..=8).contains(&edits.len()));
        assert_eq!(edits, mutations(&patch));
        let target = patch.diff.find("x >= 2:").unwrap();
        for e in edits {
            assert!(e.offset >= target && e.offset + e.len <= target + 6);
        }
    }

    #[test]
    fn multiline_python_return_is_not_a_standalone_replacement() {
        assert!(sites("    return {", 0, true).is_empty());
        assert!(sites("    return some_call(", 0, true).is_empty());
        assert!(!sites("    return '{'", 0, true).is_empty());
    }

    #[test]
    fn conditional_edits_stop_at_the_matching_delimiter() {
        for (line, expected) in [
            (
                "  if (!x.has_value()) return false;",
                "  if (true) return false;",
            ),
            (
                "  xs.filter(|v| matches!(v, Some(')') | None)).count()",
                "  xs.filter(|v| true).count()",
            ),
            ("  matches!(x, A | B)", "  true"),
        ] {
            assert!(sites(line, 0, false).iter().flatten().any(|e| {
                let mut candidate = line.to_owned();
                candidate.replace_range(e.offset..e.offset + e.len, &e.replacement);
                candidate == expected
            }));
        }
        assert!(sites(r#"  let s = "matches!(x, A)";"#, 0, false).is_empty());
    }

    #[test]
    fn same_text_in_keyword_does_not_shift_expression() {
        let group = sites("    return r", 0, true);
        assert_eq!(group[0][0].offset, 11);
    }

    #[test]
    fn do_not_count_compiler_or_timeout_diagnostics_as_assertion_failures() {
        let mut r = oracle::run_oracle(
            Path::new("."),
            "echo 'error: assertion failed to compile'; exit 1",
            2,
        )
        .unwrap();
        assert!(!assertion(&r));
        r.raw_output = "AssertionError: value".into();
        assert!(assertion(&r));
        r.exit_code = 124;
        assert!(!assertion(&r));
    }
}
