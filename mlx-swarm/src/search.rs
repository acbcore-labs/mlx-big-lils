//! Adaptive branches share evidence, never unverified working trees.
use crate::decision::CandidateReport;
use crate::region::EditMode;

pub fn failure(text: &str) -> &'static str {
    let s = text.to_lowercase();
    if s.starts_with("behavioral failure.") {
        return "behavior";
    }
    if s.starts_with("compiler error: ") {
        return "compile";
    }
    if s.starts_with("context_exhausted") || s.starts_with("unsupported_profile") {
        return "capacity";
    }
    if [
        "budget",
        "server reported context window overflow",
        "connection refused",
        "connect failed",
        "http timeout",
        "timed out",
        "oracle timeout",
    ]
    .iter()
    .any(|x| s.contains(x))
    {
        "infrastructure"
    } else if [
        "truncated",
        "patch format mismatch",
        "parse error",
        "fenced",
        "search",
        "no source change",
        "unchanged",
        "made no changes",
    ]
    .iter()
    .any(|x| s.contains(x))
    {
        "format"
    } else if [
        "not found",
        "undefined",
        "undeclared",
        "importerror",
        "cannot find",
        "no attribute",
        "no such file",
    ]
    .iter()
    .any(|x| s.contains(x))
    {
        "context"
    } else if ["error[", "syntaxerror", "error:", "does not compile"]
        .iter()
        .any(|x| s.contains(x))
    {
        "compile"
    } else {
        "behavior"
    }
}

/// Use compiler output only when it clearly identifies a compiler failure.
/// Python AssertionError and ValueError also contain "error:".
pub fn clean_diagnostic(raw: &str) -> String {
    let lines = || raw.lines().map(str::trim);
    let compile = lines().any(|l| {
        l.starts_with("SyntaxError:")
            || l.starts_with("IndentationError:")
            || l.starts_with("error[E")
            || l.starts_with("error:")
            || l.contains(": error: ")
            || l.contains(": fatal error: ")
    });
    let runtime = lines().any(|l| {
        l.starts_with("Traceback ")
            || l.contains("panicked at")
            || l.starts_with("AssertionError")
            || l.contains("test result: FAILED")
    });
    if compile
        && (!runtime
            || lines().any(|l| l.starts_with("SyntaxError:") || l.starts_with("IndentationError:")))
    {
        return format!(
            "Compiler error: {}",
            crate::oracle::extract_repair_diagnostic(raw, 1200)
        );
    }
    // Keep runtime comparisons and frames reported by the trusted oracle.
    // Drop the draft, quoted implementation lines and unrelated stdout.
    let values = lines()
        .filter(|l| {
            [
                "left:",
                "right:",
                "expected:",
                "actual:",
                "AssertionError",
                "E   assert ",
                "File \"",
                "assertion failed",
                "assertion `",
                "FAIL:",
                "FAILED ",
            ]
            .iter()
            .any(|prefix| l.starts_with(prefix))
                || l.contains("panicked at")
                || l.ends_with("Error")
                || l.split_once("Error: ")
                    .is_some_and(|(name, _)| name.chars().all(|c| c.is_ascii_alphabetic()))
        })
        .take(12)
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "Behavioral failure. Derive a fresh solution from the original task and tests.\n{}",
        values.chars().take(1200).collect::<String>()
    )
}

pub fn keep_draft(diff: &str, diagnostic: &str) -> bool {
    diagnostic.starts_with("Compiler error: ") && diff.lines().count() <= 30
}

pub fn hypothesis(reason: &str, branch: usize) -> &'static str {
    match (reason, branch%3) {
        ("format",_) => "Return a complete edit matching the required format. Use the exact source and omit unrelated changes.",
        ("compile",_) => "Resolve the first compiler error at its source. Check types, lifetimes and signatures against declarations.",
        ("context",_) => "Trace the failing caller to its definition, check imports and preserve the public interface.",
        (_,1) => "Identify a counterexample to the prior solution. Trace the root cause across all callers before implementing a different fix.",
        (_,2) => "Check empty, missing and boundary inputs. Derive the implementation from the invariant and preserve valid behavior.",
        _ => "Use a different algorithm that satisfies the observed failures. Keep the existing API.",
    }
}

pub fn retry_mode(mode: EditMode, files: usize, reason: &str) -> EditMode {
    if reason != "format" {
        return mode;
    }
    match (mode, files) {
        (EditMode::WholeFile, 1) => EditMode::Region,
        (EditMode::SearchReplace, 1) => EditMode::Region,
        _ => EditMode::SearchReplace,
    }
}

#[derive(Default)]
pub struct Progress {
    seen: Vec<(String, String)>,
    best: Option<((u8, usize, usize), usize)>,
}

impl Progress {
    pub fn record(&mut self, diff: &str, diagnostic: &str, errors: usize) -> bool {
        let signature = diagnostic
            .split_whitespace()
            .take(64)
            .collect::<Vec<_>>()
            .join(" ");
        if self.seen.iter().any(|(d, s)| d == diff && s == &signature) {
            return false;
        }
        let phase = match failure(diagnostic) {
            "behavior" => 0,
            "compile" | "context" => 1,
            _ => 2,
        };
        let score = (phase, errors, diff.len());
        if self.best.is_none_or(|(s, _)| score <= s) {
            self.best = Some((score, self.seen.len()));
        }
        self.seen.push((diff.into(), signature));
        true
    }

    pub fn backtrack(&self) -> Option<(String, String)> {
        let (_, i) = self.best?;
        self.seen.get(i).cloned()
    }
}

pub fn branch_feedback(candidates: &[CandidateReport]) -> Option<String> {
    let c = candidates.last()?;
    let err = c.oracle_summary.chars().take(400).collect::<String>();
    Some(format!(
        "Prior branch failed ({}): {err}. Avoid repeating its assumption.",
        failure(&err)
    ))
}

// Exact patch equality and normalized, full bounded evidence. Keep the original
// diagnostic for the next model (including source lines and assertion values).
pub fn normalize(text: &str) -> String {
    text.split_whitespace()
        .map(|token| {
            if let Some((_, rest)) = token.split_once("/mlx-swarm-") {
                if let Some((_, path)) = rest.split_once('/') {
                    return path;
                }
            }
            if token
                .strip_prefix("pid=")
                .is_some_and(|v| v.parse::<u32>().is_ok())
            {
                return "pid=<process>";
            }
            token
        })
        .collect::<Vec<_>>()
        .join(" ")
}

type Score = (u8, usize, std::cmp::Reverse<usize>);
#[derive(Default)]
pub struct Recovery {
    seen: Vec<(String, String)>,
    best: Option<(Score, String, String)>,
    stale: usize,
    previous: Option<Score>,
    format_retried: bool,
}

impl Recovery {
    pub fn allow_format(&mut self) -> bool {
        !std::mem::replace(&mut self.format_retried, true)
    }
    pub fn backtrack(&self) -> Option<(String, String)> {
        self.best.as_ref().map(|(_, d, s)| (d.clone(), s.clone()))
    }
    pub fn record(
        &mut self,
        diff: &str,
        diagnostic: &str,
        errors: usize,
        passed_checks: usize,
        fast: bool,
    ) -> (Option<bool>, Option<&'static str>) {
        let signature = normalize(diagnostic);
        let phase = match failure(diagnostic) {
            "behavior" => 0,
            "compile" | "context" => 1,
            _ => 2,
        };
        let score = (phase, errors, std::cmp::Reverse(passed_checks));
        let better = self.previous.replace(score).map(|prev| score < prev);
        if self.best.as_ref().is_none_or(|(b, _, _)| score <= *b) {
            self.best = Some((score, diff.into(), diagnostic.into()));
        }
        // The first Deep attempt always gets a chance after a Fast failure.
        if !fast && self.seen.iter().any(|(d, s)| d == diff && s == &signature) {
            return (better, Some("repeated diff and diagnostic"));
        }
        self.seen.push((diff.to_owned(), signature));
        if fast || better != Some(false) {
            self.stale = 0
        } else {
            self.stale += 1
        }
        (
            better,
            (self.stale >= 2).then_some("two failures without progress"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clean_retries_keep_only_short_compiler_drafts_and_runtime_values() {
        let err = clean_diagnostic(
            "Traceback (most recent call last):\n    draft_call()\nAssertionError: 1 != 3",
        );
        assert_eq!(failure(&err), "behavior");
        assert!(err.contains("1 != 3") && !err.contains("draft_call"));
        assert!(!keep_draft("one line", &err));
        let err = clean_diagnostic(
            "thread 'test' panicked at lib.rs:17\nleft: 0\nright: 5\nerror: test failed",
        );
        assert_eq!(failure(&err), "behavior");
        assert!(err.contains("right: 5"));
        for err in [
            "SyntaxError: expected ':'",
            "error[E0308]: mismatched types",
            "a.cpp:3: error: unknown type",
        ] {
            let diagnostic = clean_diagnostic(err);
            assert!(keep_draft(&"x\n".repeat(30), &diagnostic));
            assert!(!keep_draft(&"x\n".repeat(31), &diagnostic));
        }
    }

    #[test]
    fn bounded_stops_cycles_and_preserves_values() {
        let mut p = Recovery::default();
        assert_eq!(
            p.record("a", "/tmp/mlx-swarm-w0-11/src.rs:7 left: 2", 1, 0, false)
                .1,
            None
        );
        assert_eq!(p.record("b", "assert 2", 1, 0, false).1, None);
        assert_eq!(
            p.record("a", "/tmp/mlx-swarm-w0-12/src.rs:7 left: 2", 1, 0, false)
                .1,
            Some("repeated diff and diagnostic")
        );
        assert_ne!(normalize("left: 2"), normalize("left: 3"));
        let mut p = Recovery::default();
        p.record("a", "error: type", 2, 0, true);
        assert_eq!(p.record("b", "error: type", 2, 0, false).1, None);
        assert_eq!(
            p.record("c", "error: type", 1, 0, false),
            (Some(true), None)
        );
        assert_eq!(p.record("d", "error: type", 1, 0, false).1, None);
        assert_eq!(
            p.record("e", "error: type", 1, 0, false).1,
            Some("two failures without progress")
        );
        assert_eq!(p.backtrack().unwrap().0, "e");
        assert!(p.allow_format());
        assert!(!p.allow_format());
    }
    #[test]
    fn retains_behavioral_progress_and_prunes_repeats() {
        let mut p = Progress::default();
        assert!(p.record("A", "assert 2 == 3", 1));
        assert!(p.record("B", "error: compile", 1));
        assert_eq!(p.backtrack().unwrap().0, "A");
        assert!(!p.record("A", "assert  2 == 3", 1));
        assert_eq!(failure("connection refused"), "infrastructure");
        assert_eq!(
            retry_mode(EditMode::WholeFile, 1, "format"),
            EditMode::Region
        );
    }
}
