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
        matches!(self, AuditOutcome::Approved(_) | AuditOutcome::Disabled)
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

const PROTECTED_PREFIXES: &[&str] = &[
    ".git/",
    ".github/",
    ".mlx-swarm/",
    ".cargo/config",
    ".env",
];

/// Runs all 4 mechanical pins against a `ProposedPatch`:
///   1. Real oracle required (never `Unchecked` or failed)
///   2. Scope pin: every changed path must be inside `allowed_targets` (if non-empty)
///   3. Protected paths pin: never touch `.git/`, `.github/`, `.mlx-swarm/`, `.cargo/config*`, `.env*`
///   4. Text-only & test-preservation pin: reject binary diffs and test-count regressions
pub fn verify_mechanical_pins(
    proposed: ProposedPatch,
    allowed_targets: &[String],
) -> Result<VerifiedPatch, Vec<PinViolation>> {
    let mut violations = Vec::new();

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
        if PROTECTED_PREFIXES.iter().any(|p| norm.starts_with(p) || norm == p.trim_end_matches('/')) {
            violations.push(PinViolation {
                pin: "protected_path",
                detail: format!("disallowed edit to protected path `{norm}`"),
            });
        }
        if !allowed.is_empty() && !allowed.contains(norm) {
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
    if existing.lines().any(|l| l.trim() == ".mlx-swarm/" || l.trim() == ".mlx-swarm") {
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
