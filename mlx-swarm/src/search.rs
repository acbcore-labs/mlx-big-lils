//! Adaptive branches share evidence, never unverified working trees.
use crate::decision::CandidateReport;
use crate::region::EditMode;

pub fn failure(text: &str) -> &'static str {
    let s = text.to_lowercase();
    if [
        "budget",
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

#[cfg(test)]
mod tests {
    use super::*;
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
