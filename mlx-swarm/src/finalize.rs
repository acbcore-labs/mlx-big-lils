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

/// Pure-std FIPS 180-4 SHA-256 digest encoded as 64 lowercase hexadecimal characters.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for chunk in msg.as_chunks::<64>().0 {
        for (i, word) in w[..16].iter_mut().enumerate() {
            let j = i * 4;
            *word = u32::from_be_bytes([chunk[j], chunk[j + 1], chunk[j + 2], chunk[j + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut hex = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{word:08x}");
    }
    hex
}

/// Computes the 64-hex SHA-256 digest of a pinned candidate patch (matching the archived `.patch` file).
pub fn pinned_patch_sha256(base_tree_hash: &str, diff: &str) -> String {
    let pinned = format_pinned_patch(base_tree_hash, diff);
    sha256_hex(pinned.as_bytes())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_fips_180_4_vectors_and_pinned_patch() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        let pinned = format_pinned_patch("0123456789abcdef0123456789abcdef01234567", "+x = 1\n");
        assert_eq!(
            pinned_patch_sha256("0123456789abcdef0123456789abcdef01234567", "+x = 1\n"),
            sha256_hex(pinned.as_bytes())
        );
    }
}
