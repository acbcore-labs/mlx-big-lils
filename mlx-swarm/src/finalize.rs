//! Unified Type-State Finalizer & Mechanical Pins for mlx-swarm (v0.4.0 drop-in).
//!
//! Enforces the trust-boundary invariant in Rust's type system:
//!   `ProposedPatch` -> `VerifiedPatch` (oracle + mechanical pins) -> `ApprovedPatch` (fail-closed audit)
//!
//! Both single-stage and `--deep` milestone flows MUST pass through `finalize_patch(...)`
//! so `--apply`, `stats`, and `.mlx-swarm/lessons.jsonl` all obey the exact same law.

use std::collections::BTreeSet;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OracleKind {
    Unchecked,
    SyntaxOnly,
    BuildOnly,
    TestsPassed,
}

#[derive(Debug, Clone)]
pub struct AuditVerdict {
    pub approved: bool,
    pub risk_level: String,
    pub findings: Vec<String>,
}

/// Fail-closed audit state: only `Approved` (or explicit `Disabled`) may proceed to `--apply`.
#[derive(Debug, Clone)]
pub enum AuditOutcome {
    Disabled,
    Approved(AuditVerdict),
    Vetoed(AuditVerdict),
    Unavailable(String),
}

impl AuditOutcome {
    pub fn allows_apply(&self) -> bool {
        matches!(self, AuditOutcome::Approved(_) | AuditOutcome::Disabled)
    }

    pub fn allows_lesson_capture(&self) -> bool {
        matches!(self, AuditOutcome::Approved(_))
    }

    pub fn label(&self) -> &'static str {
        match self {
            AuditOutcome::Disabled => "disabled",
            AuditOutcome::Approved(_) => "approved",
            AuditOutcome::Vetoed(_) => "vetoed",
            AuditOutcome::Unavailable(_) => "unavailable",
        }
    }
}

#[derive(Debug, Clone)]
pub struct PinViolation {
    pub pin: &'static str,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct ProposedPatch {
    pub base_tree_hash: String,
    pub diff: String,
    pub changed_paths: Vec<String>,
    pub oracle_kind: OracleKind,
    pub oracle_passed: bool,
    pub tests_before: Option<usize>,
    pub tests_after: Option<usize>,
}

/// Proof token that a patch passed a real oracle AND all mechanical pins.
#[derive(Debug, Clone)]
pub struct VerifiedPatch {
    pub base_tree_hash: String,
    pub diff: String,
    pub changed_paths: Vec<String>,
    pub oracle_kind: OracleKind,
}

/// Proof token that a `VerifiedPatch` also cleared the fail-closed audit policy.
/// Only `ApprovedPatch` is accepted by automatic `--apply`.
#[derive(Debug, Clone)]
pub struct ApprovedPatch {
    pub verified: VerifiedPatch,
    pub audit: AuditOutcome,
}

const PROTECTED_PREFIXES: &[&str] = &[".git/", ".github/", ".mlx-swarm/", ".cargo/config", ".env"];

pub(crate) fn is_test(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let mut parts = lower.rsplit('/');
    let name = parts.next().unwrap_or("");
    parts.any(|dir| matches!(dir, "tests" | "test" | "__tests__"))
        || name.starts_with("test_")
        || name.starts_with("tests.")
        || name.starts_with("test.")
        || name.contains("_test.")
        || name.contains(".test.")
        || name.contains(".spec.")
}

pub(crate) fn protected_path(path: &str, allow_test_edits: bool) -> bool {
    let lower = path.to_ascii_lowercase();
    PROTECTED_PREFIXES
        .iter()
        .any(|p| lower.starts_with(p) || lower == p.trim_end_matches('/'))
        || (!allow_test_edits && is_test(path))
}

/// Runs all 4 mechanical pins against a `ProposedPatch`:
///   1. Real oracle required (never `Unchecked` or failed)
///   2. Scope pin: every changed path must be inside the nonempty resolved target set
///   3. Protected paths pin: never touch `.git/`, `.github/`, `.mlx-swarm/`, `.cargo/config*`, `.env*`
///   4. Text-only & test-preservation pin: reject binary diffs and test-count regressions
pub fn verify_mechanical_pins(
    proposed: ProposedPatch,
    allowed_targets: &[String],
) -> Result<VerifiedPatch, Vec<PinViolation>> {
    verify_with_test_policy(proposed, allowed_targets, false)
}

pub fn verify_with_test_policy(
    proposed: ProposedPatch,
    allowed_targets: &[String],
    allow_test_edits: bool,
) -> Result<VerifiedPatch, Vec<PinViolation>> {
    let mut violations = Vec::new();
    if allowed_targets.is_empty() || proposed.changed_paths.is_empty() {
        violations.push(PinViolation {
            pin: "scope",
            detail: if allowed_targets.is_empty() {
                "empty allowed_targets"
            } else {
                "empty changed_paths"
            }
            .into(),
        });
    }

    if !proposed.oracle_passed || proposed.oracle_kind == OracleKind::Unchecked {
        violations.push(PinViolation {
            pin: "oracle",
            detail: format!(
                "oracle did not produce a verified pass (passed={}, kind={:?})",
                proposed.oracle_passed, proposed.oracle_kind
            ),
        });
    }

    if proposed.diff.trim().is_empty() {
        violations.push(PinViolation {
            pin: "non_empty",
            detail: "candidate diff is empty".to_string(),
        });
    }

    if proposed.diff.contains("GIT binary patch") || proposed.diff.contains("Binary files ") {
        violations.push(PinViolation {
            pin: "text_only",
            detail: "candidate diff contains binary files".to_string(),
        });
    }

    let allowed: BTreeSet<&str> = allowed_targets.iter().map(|s| s.as_str()).collect();
    for path in &proposed.changed_paths {
        let norm = path.trim_start_matches("./");
        if protected_path(norm, allow_test_edits) {
            violations.push(PinViolation {
                pin: "protected_path",
                detail: format!("disallowed edit to protected path `{norm}`"),
            });
        }
        if !allowed.contains(norm) || norm.split('/').any(|s| matches!(s, "" | "." | "..")) {
            violations.push(PinViolation {
                pin: "scope",
                detail: format!("out-of-scope edit to `{norm}` (allowed: {allowed_targets:?})"),
            });
        }
    }

    if let (Some(before), Some(after)) = (proposed.tests_before, proposed.tests_after) {
        if after < before {
            violations.push(PinViolation {
                pin: "test_preservation",
                detail: format!("test count dropped from {before} to {after}"),
            });
        }
    }

    if violations.is_empty() {
        Ok(VerifiedPatch {
            base_tree_hash: proposed.base_tree_hash,
            diff: proposed.diff,
            changed_paths: proposed.changed_paths,
            oracle_kind: proposed.oracle_kind,
        })
    } else {
        Err(violations)
    }
}

/// Issues an `ApprovedPatch` ONLY when `audit.allows_apply()` is true.
#[allow(clippy::result_large_err)]
pub fn approve_patch(
    verified: VerifiedPatch,
    audit: AuditOutcome,
) -> Result<ApprovedPatch, (VerifiedPatch, AuditOutcome)> {
    if audit.allows_apply() {
        Ok(ApprovedPatch { verified, audit })
    } else {
        Err((verified, audit))
    }
}

/// Only the Approved variant carries the capability to apply a patch.
#[derive(Debug, Clone)]
pub enum FinalVerdict {
    Approved(ApprovedPatch),
    Abstained(&'static str),
    Rejected(&'static str),
}

impl FinalVerdict {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Approved(_) => "approved",
            Self::Abstained(_) => "abstained",
            Self::Rejected(_) => "rejected",
        }
    }

    pub fn reason(&self) -> &'static str {
        match self {
            Self::Approved(_) => "passed",
            Self::Abstained(reason) | Self::Rejected(reason) => reason,
        }
    }

    pub fn suffix(&self) -> &'static str {
        if matches!(self, Self::Abstained(_)) {
            ".abstained.patch"
        } else {
            ".patch"
        }
    }
}

pub struct Review<'a> {
    pub audit: AuditOutcome,
    pub blocked: bool,
    pub probe: Option<crate::probe::SpecProbe<'a>>,
}

/// Called only after the winning patch has been replayed. No optional check
/// can override a blocked audit, a failed pin or a routing veto.
pub fn decide(
    cfg: &crate::config::SwarmConfig,
    root: &Path,
    base: &str,
    cmd: &str,
    verified: Option<VerifiedPatch>,
    review: Review<'_>,
) -> Result<(FinalVerdict, Option<crate::mutation::Evidence>), String> {
    let Some(patch) = verified else {
        return Ok((FinalVerdict::Rejected("no_verified_patch"), None));
    };
    let Review {
        audit,
        blocked,
        probe,
    } = review;
    if blocked || !audit.allows_apply() {
        return Ok((FinalVerdict::Rejected("review_blocked"), None));
    }
    let measured = if let Some(floor) = cfg.mutation_floor_pct {
        if !(1..=100).contains(&floor) {
            return Err("mutation floor must be 1..100".into());
        }
        let evidence = crate::mutation::assess(cfg, root, base, &patch, cmd)?;
        let decision = if !evidence.static_passed && evidence.incomplete.is_none() {
            Some(FinalVerdict::Rejected("static_failed"))
        } else {
            evidence.abstention(floor).map(FinalVerdict::Abstained)
        };
        crate::mutation::record(
            cfg,
            &patch,
            &evidence,
            floor,
            decision.as_ref().map_or("passed", FinalVerdict::reason),
        );
        if let Some(v) = decision {
            return Ok((v, Some(evidence)));
        }
        Some(evidence)
    } else {
        None
    };
    if cfg.spec_probe {
        let check = probe.ok_or("missing specification probe")?;
        if let Some(reason) = check.review(cfg, root, base, &patch) {
            return Ok((FinalVerdict::Abstained(reason), measured));
        }
    }
    if let Some(reason) = crate::public_gate::review(cfg, root, base, cmd, &patch) {
        return Ok((FinalVerdict::Abstained(reason), measured));
    }
    let approved = approve_patch(patch, audit).map_err(|_| "review blocked")?;
    Ok((FinalVerdict::Approved(approved), measured))
}

/// Formats a patch with its pinned base tree header so `mlx-swarm apply` can verify
/// the target working tree hasn't drifted before applying.
pub fn format_pinned_patch(base_tree_hash: &str, diff: &str) -> String {
    format!("# mlx-swarm-base-tree: {base_tree_hash}\n{diff}")
}

/// Parses the pinned base tree hash from a saved `.patch` file if present.
pub fn parse_pinned_base_tree(patch_text: &str) -> Option<String> {
    patch_text
        .lines()
        .next()
        .and_then(|l| l.strip_prefix("# mlx-swarm-base-tree:"))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Ensures `.mlx-swarm/` is excluded locally via `.git/info/exclude` without touching `.gitignore`.
pub fn ensure_git_info_exclude(repo_root: &Path) -> Result<(), String> {
    let exclude = repo_root.join(".git/info/exclude");
    if !exclude.parent().is_some_and(|p| p.exists()) {
        return Ok(());
    }
    let existing = std::fs::read_to_string(&exclude).unwrap_or_default();
    if existing
        .lines()
        .any(|l| l.trim() == ".mlx-swarm/" || l.trim() == ".mlx-swarm")
    {
        return Ok(());
    }
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&exclude)
        .map_err(|e| format!("failed updating {}: {e}", exclude.display()))?;
    writeln!(f, "\n# Added locally by mlx-swarm\n.mlx-swarm/")
        .map_err(|e| format!("failed writing {}: {e}", exclude.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn patch(path: &str) -> ProposedPatch {
        ProposedPatch {
            base_tree_hash: "base".into(),
            diff: format!("diff --git a/{path} b/{path}\n+\n"),
            changed_paths: vec![path.into()],
            oracle_kind: OracleKind::TestsPassed,
            oracle_passed: true,
            tests_before: None,
            tests_after: None,
        }
    }
    #[test]
    fn edits_require_scope_even_without_file_hints() {
        for files in [vec![], vec!["src/lib.rs".into()]] {
            assert!(verify_mechanical_pins(patch("other.rs"), &files)
                .unwrap_err()
                .iter()
                .any(|v| v.pin == "scope"));
        }
        assert!(!AuditOutcome::Disabled.allows_lesson_capture());
    }
    #[test]
    fn test_edits_are_explicit_and_still_scoped() {
        for name in [
            "test_visible.py",
            "a_test.py",
            "sub/tests/foo.rs",
            "tests/foo_test.rs",
            "x_test.rs",
            "x_test.cpp",
            "x_test.cc",
            "test_main.cpp",
            "Tests/Other.rs",
        ] {
            let allowed = [name.to_owned()];
            assert!(verify_mechanical_pins(patch(name), &allowed)
                .unwrap_err()
                .iter()
                .any(|v| v.pin == "protected_path"));
            assert!(verify_with_test_policy(patch(name), &allowed, true).is_ok());
            assert!(verify_with_test_policy(patch(name), &["other.rs".into()], true).is_err());
        }
        assert!(verify_with_test_policy(patch(".env"), &[".env".into()], true).is_err());
    }
}
