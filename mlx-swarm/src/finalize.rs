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

/// Returns true if `rel_path` is a dedicated test file or lives under a `tests/` directory.
pub fn is_test_path(rel_path: &str) -> bool {
    let norm = rel_path.trim_start_matches("./");
    if norm.starts_with("tests/") || norm.contains("/tests/") {
        return true;
    }
    let name = Path::new(norm)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    name.starts_with("test_")
        || name.contains("_test.")
        || name.contains(".test.")
        || name == "tests.rs"
        || name == "tests.py"
}

/// Parses the 1-indexed `old_start` line number from a unified diff hunk header (`@@ -old[,len] +new[,len] @@`).
fn parse_hunk_old_start(header: &str) -> Option<usize> {
    let rest = header.strip_prefix("@@ -")?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<usize>().ok()
}

/// Returns true if a trimmed Rust line starts with a test attribute
/// (`#[cfg(test)]`, `#[test]`, `#[tokio::test]`, `#[async_std::test]`, etc.).
fn is_rust_test_attr(trimmed: &str) -> bool {
    let Some(rest) = trimmed.strip_prefix("#[") else {
        return false;
    };
    let Some(inner) = rest.split(']').next() else {
        return false;
    };
    let inner = inner.trim();
    if inner == "cfg(test)" || inner == "test" {
        return true;
    }
    let path = inner.split('(').next().unwrap_or(inner).trim();
    path == "test" || path.ends_with("::test") || path == "test_case" || path.ends_with("::test_case")
}

/// Counts `#` characters starting at `pos` in `bytes`.
fn count_hashes(bytes: &[u8], mut pos: usize) -> usize {
    let start = pos;
    while pos < bytes.len() && bytes[pos] == b'#' {
        pos += 1;
    }
    pos - start
}

/// Attempts to consume a Rust string, raw string, char literal, or comment starting at `pos`.
/// Returns `Some(new_pos)` if one was consumed (advancing `line` for any newlines inside),
/// or `None` if `bytes[pos]` is normal code.
fn skip_rust_non_code(bytes: &[u8], pos: usize, line: &mut usize) -> Option<usize> {
    let b = bytes[pos];
    // Line comment `// ...`
    if b == b'/' && bytes.get(pos + 1) == Some(&b'/') {
        let mut i = pos + 2;
        while i < bytes.len() {
            if bytes[i] == b'\n' {
                *line += 1;
                return Some(i + 1);
            }
            i += 1;
        }
        return Some(bytes.len());
    }
    // Nested block comment `/* ... */`
    if b == b'/' && bytes.get(pos + 1) == Some(&b'*') {
        let mut i = pos + 2;
        let mut depth = 1usize;
        while i < bytes.len() && depth > 0 {
            if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                depth += 1;
                i += 2;
            } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                depth -= 1;
                i += 2;
            } else {
                if bytes[i] == b'\n' {
                    *line += 1;
                }
                i += 1;
            }
        }
        return Some(i);
    }
    // Raw string literal: `r"..."`, `r#"..."#`, `br"..."`, `br#"..."#`, `cr"..."`, `cr#"..."#`
    let raw_start = if b == b'r' {
        Some(pos + 1)
    } else if matches!(b, b'b' | b'c') && bytes.get(pos + 1) == Some(&b'r') {
        Some(pos + 2)
    } else {
        None
    };
    if let Some(after_r) = raw_start {
        // Avoid matching identifier suffixes like `for"..."` or `bar"..."`.
        let prev_is_ident = pos > 0 && {
            let p = bytes[pos - 1];
            p.is_ascii_alphanumeric() || p == b'_'
        };
        if !prev_is_ident {
            let hashes = count_hashes(bytes, after_r);
            if bytes.get(after_r + hashes) == Some(&b'"') {
                let mut i = after_r + hashes + 1;
                while i < bytes.len() {
                    if bytes[i] == b'\n' {
                        *line += 1;
                    } else if bytes[i] == b'"' && count_hashes(bytes, i + 1) >= hashes {
                        return Some(i + 1 + hashes);
                    }
                    i += 1;
                }
                return Some(bytes.len());
            }
        }
    }
    // Normal string literal `"..."` or byte/c string `b"..."` / `c"..."`
    let str_start = if b == b'"' {
        Some(pos + 1)
    } else if matches!(b, b'b' | b'c') && bytes.get(pos + 1) == Some(&b'"') {
        let prev_is_ident = pos > 0 && {
            let p = bytes[pos - 1];
            p.is_ascii_alphanumeric() || p == b'_'
        };
        if !prev_is_ident {
            Some(pos + 2)
        } else {
            None
        }
    } else {
        None
    };
    if let Some(mut i) = str_start {
        while i < bytes.len() {
            match bytes[i] {
                b'\\' => {
                    if bytes.get(i + 1) == Some(&b'\n') {
                        *line += 1;
                    }
                    i += 2;
                }
                b'"' => return Some(i + 1),
                b'\n' => {
                    *line += 1;
                    i += 1;
                }
                _ => i += 1,
            }
        }
        return Some(bytes.len());
    }
    // Char literal `'a'`, `'\n'`, `'\x41'`, `'\u{...}'` (must not swallow lifetimes like `'a`).
    if b == b'\'' {
        let mut i = pos + 1;
        if bytes.get(i) == Some(&b'\\') {
            i += 1;
            if bytes.get(i) == Some(&b'u') && bytes.get(i + 1) == Some(&b'{') {
                i += 2;
                while i < bytes.len() && bytes[i] != b'}' && bytes[i] != b'\n' {
                    i += 1;
                }
                if bytes.get(i) == Some(&b'}') && bytes.get(i + 1) == Some(&b'\'') {
                    return Some(i + 2);
                }
            } else if bytes.get(i) == Some(&b'x')
                && i + 3 < bytes.len()
                && bytes[i + 3] == b'\''
            {
                return Some(i + 4);
            } else if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                return Some(i + 2);
            }
        } else if i < bytes.len() && bytes[i] != b'\n' {
            // Handle single UTF-8 scalar char literal (e.g. `'🦀'`, `'{'`).
            if let Ok(rest_str) = std::str::from_utf8(&bytes[i..]) {
                if let Some(ch) = rest_str.chars().next() {
                    let after_ch = i + ch.len_utf8();
                    if bytes.get(after_ch) == Some(&b'\'') {
                        return Some(after_ch + 1);
                    }
                }
            }
        }
        // Lifetime (e.g. `&'a str`), not a char literal — leave as code.
        return None;
    }
    None
}

/// Computes brace-balanced 1-indexed inclusive `(start_line, end_line)` spans for every
/// Rust `#[cfg(test)]` item and standalone `#[test]` / `#[<path>::test]` item in `source`.
/// Respects strings, raw strings, char literals (without breaking on lifetimes), line comments,
/// and nested block comments.
pub fn rust_test_spans(source: &str) -> Vec<(usize, usize)> {
    let bytes = source.as_bytes();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut at_line_start = true;

    while i < bytes.len() {
        if let Some(next) = skip_rust_non_code(bytes, i, &mut line) {
            at_line_start = bytes[next.saturating_sub(1)] == b'\n';
            i = next;
            continue;
        }
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            at_line_start = true;
            i += 1;
            continue;
        }
        if at_line_start && matches!(b, b' ' | b'\t' | b'\r') {
            i += 1;
            continue;
        }
        if at_line_start && b == b'#' {
            let line_end = source[i..]
                .find('\n')
                .map(|off| i + off)
                .unwrap_or(bytes.len());
            let trimmed = source[i..line_end].trim_start();
            if is_rust_test_attr(trimmed) {
                let start_line = line;
                // Advance past the attribute itself (handles `#[test] fn foo() { ... }` on one line
                // as well as multi-line stacked attributes).
                let mut j = i;
                let mut bracket_depth = 0usize;
                while j < bytes.len() {
                    if let Some(next) = skip_rust_non_code(bytes, j, &mut line) {
                        j = next;
                        continue;
                    }
                    match bytes[j] {
                        b'[' => bracket_depth += 1,
                        b']' => {
                            bracket_depth = bracket_depth.saturating_sub(1);
                            if bracket_depth == 0 {
                                j += 1;
                                break;
                            }
                        }
                        b'\n' => line += 1,
                        _ => {}
                    }
                    j += 1;
                }
                // Now scan forward skipping any stacked attributes/headers until the item's
                // brace-balanced `{ ... }` block closes or a `;` terminates a decl item.
                let mut brace_depth = 0usize;
                let mut entered_brace = false;
                let mut attr_bracket_depth = 0usize;
                while j < bytes.len() {
                    if let Some(next) = skip_rust_non_code(bytes, j, &mut line) {
                        j = next;
                        continue;
                    }
                    match bytes[j] {
                        b'\n' => line += 1,
                        b'#' if !entered_brace && attr_bracket_depth == 0 => {
                            if bytes.get(j + 1) == Some(&b'[') {
                                attr_bracket_depth = 1;
                                j += 2;
                                continue;
                            }
                        }
                        b'[' if !entered_brace && attr_bracket_depth > 0 => {
                            attr_bracket_depth += 1;
                        }
                        b']' if !entered_brace && attr_bracket_depth > 0 => {
                            attr_bracket_depth -= 1;
                        }
                        b'{' if attr_bracket_depth == 0 => {
                            brace_depth += 1;
                            entered_brace = true;
                        }
                        b'}' if entered_brace => {
                            brace_depth -= 1;
                            if brace_depth == 0 {
                                spans.push((start_line, line));
                                j += 1;
                                break;
                            }
                        }
                        b';' if !entered_brace && attr_bracket_depth == 0 => {
                            spans.push((start_line, line));
                            j += 1;
                            break;
                        }
                        _ => {}
                    }
                    j += 1;
                }
                // Unterminated test block extends through EOF so edits inside it stay blocked.
                if entered_brace && brace_depth > 0 {
                    spans.push((start_line, line));
                }
                at_line_start = j > 0 && bytes[j - 1] == b'\n';
                i = j;
                continue;
            }
        }
        at_line_start = false;
        i += 1;
    }

    spans
}

/// Rejects diffs that modify test files (`test_*`, `*_test.*`, `tests/`) or inline test regions
/// (such as brace-balanced Rust `#[cfg(test)]` items and standalone `#[test]` / `#[tokio::test]`
/// functions). Used to prevent post-audit repair from weakening or flipping existing test
/// assertions to appease a faulty audit finding.
pub fn check_no_test_edits(
    changed_paths: &[String],
    diff: &str,
    base_snapshots: &[(String, String)],
) -> Result<(), PinViolation> {
    for path in changed_paths {
        let norm = path.trim_start_matches("./");
        if is_test_path(norm) {
            return Err(PinViolation {
                pin: "no_test_edits",
                detail: format!("post-audit repair modified test file `{norm}`"),
            });
        }
    }

    // Map normalized path -> brace-balanced 1-indexed inclusive (start, end) test spans.
    let mut test_spans_by_path: std::collections::BTreeMap<&str, Vec<(usize, usize)>> =
        std::collections::BTreeMap::new();
    for (path, body) in base_snapshots {
        let norm = path.trim_start_matches("./");
        if norm.ends_with(".rs") {
            let spans = rust_test_spans(body);
            if !spans.is_empty() {
                test_spans_by_path.insert(norm, spans);
            }
        }
    }

    let mut current_path: Option<&str> = None;
    let mut current_spans: &[(usize, usize)] = &[];
    let mut old_line: usize = 0;
    let mut in_hunk = false;

    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("+++ b/") {
            let norm = rest.trim().trim_start_matches("./");
            if is_test_path(norm) {
                return Err(PinViolation {
                    pin: "no_test_edits",
                    detail: format!("post-audit repair diff modifies test file `{norm}`"),
                });
            }
            current_path = Some(norm);
            current_spans = test_spans_by_path
                .get(norm)
                .map(|v| v.as_slice())
                .unwrap_or(&[]);
            in_hunk = false;
            continue;
        }
        if line.starts_with("--- ") || line.starts_with("diff --git ") {
            in_hunk = false;
            continue;
        }
        if line.starts_with("@@ -") {
            old_line = parse_hunk_old_start(line).unwrap_or(0);
            in_hunk = old_line > 0;
            continue;
        }
        if !in_hunk {
            continue;
        }
        if let Some(removed) = line.strip_prefix('-') {
            let in_span = current_spans
                .iter()
                .any(|&(start, end)| old_line >= start && old_line <= end);
            if in_span || is_rust_test_attr(removed.trim_start()) {
                let target = current_path.unwrap_or("<unknown>");
                return Err(PinViolation {
                    pin: "no_test_edits",
                    detail: format!(
                        "post-audit repair modified test region in `{target}` at line {old_line}"
                    ),
                });
            }
            old_line += 1;
        } else if let Some(added) = line.strip_prefix('+') {
            // An insertion at `old_line == start` lands immediately *before* the test attribute;
            // insertions strictly inside `(start, end]` modify the test item itself.
            let in_span = current_spans
                .iter()
                .any(|&(start, end)| old_line > start && old_line <= end);
            if in_span || is_rust_test_attr(added.trim_start()) {
                let target = current_path.unwrap_or("<unknown>");
                return Err(PinViolation {
                    pin: "no_test_edits",
                    detail: format!(
                        "post-audit repair modified test region in `{target}` at line {old_line}"
                    ),
                });
            }
        } else if line.starts_with(' ') {
            old_line += 1;
        }
    }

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

    #[test]
    fn check_no_test_edits_blocks_test_files_and_cfg_test_mutations() {
        // 1. Dedicated test file path rejected
        let err = check_no_test_edits(
            &["tests/integration.rs".to_string()],
            "+++ b/tests/integration.rs\n@@ -1,1 +1,1 @@\n-assert!(false);\n+assert!(true);\n",
            &[],
        )
        .unwrap_err();
        assert_eq!(err.pin, "no_test_edits");

        // 2. Inline #[cfg(test)] assertion flip (like rs_05 .is_err() -> .is_ok()) rejected
        let base_rs = "pub fn safe_join(p: &str) -> Result<String, ()> {\n    Ok(p.to_string())\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n    #[test]\n    fn rejects_traversal() {\n        assert!(safe_join(\"src/../etc/passwd\").is_err());\n    }\n}\n";
        let bad_diff = "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -8,5 +8,5 @@ mod tests {\n     #[test]\n     fn rejects_traversal() {\n-        assert!(safe_join(\"src/../etc/passwd\").is_err());\n+        assert!(safe_join(\"src/../etc/passwd\").is_ok());\n     }\n }\n";
        let err2 = check_no_test_edits(
            &["src/lib.rs".to_string()],
            bad_diff,
            &[("src/lib.rs".to_string(), base_rs.to_string())],
        )
        .unwrap_err();
        assert_eq!(err2.pin, "no_test_edits");

        // 3. Production code edit above #[cfg(test)] allowed
        let good_diff = "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,3 +1,4 @@\n pub fn safe_join(p: &str) -> Result<String, ()> {\n+    if p.contains(\"..\") { return Err(()); }\n     Ok(p.to_string())\n }\n";
        assert!(check_no_test_edits(
            &["src/lib.rs".to_string()],
            good_diff,
            &[("src/lib.rs".to_string(), base_rs.to_string())],
        )
        .is_ok());
    }

    #[test]
    fn rust_test_spans_block_standalone_tests_and_allow_prod_after_closed_cfg_test() {
        // Standalone #[test] and #[tokio::test] without #[cfg(test)]
        let standalone = "\
pub fn add(a: i32, b: i32) -> i32 {
    a - b
}

#[test]
fn checks_add() {
    assert_eq!(add(1, 2), 3);
}

#[tokio::test]
#[should_panic]
async fn checks_async() {
    assert_eq!(add(2, 2), 5);
}

pub fn prod_after() -> i32 {
    42
}
";
        assert_eq!(rust_test_spans(standalone), vec![(5, 8), (10, 14)]);

        // Editing assertion body inside standalone #[test] -> BLOCKED
        let edit_standalone = "\
diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -5,4 +5,4 @@
 #[test]
 fn checks_add() {
-    assert_eq!(add(1, 2), 3);
+    assert_eq!(add(1, 2), -1);
 }
";
        let err = check_no_test_edits(
            &["src/lib.rs".to_string()],
            edit_standalone,
            &[("src/lib.rs".to_string(), standalone.to_string())],
        )
        .unwrap_err();
        assert_eq!(err.pin, "no_test_edits");

        // Editing assertion body inside standalone #[tokio::test] -> BLOCKED
        let edit_tokio = "\
diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -11,4 +11,4 @@
 #[should_panic]
 async fn checks_async() {
-    assert_eq!(add(2, 2), 5);
+    assert_eq!(add(2, 2), 0);
 }
";
        assert!(check_no_test_edits(
            &["src/lib.rs".to_string()],
            edit_tokio,
            &[("src/lib.rs".to_string(), standalone.to_string())],
        )
        .is_err());

        // Production edit AFTER a closed #[cfg(test)] mod with tricky strings/comments/lifetimes -> ALLOWED
        let tricky = "\
#[cfg(test)]
mod tests {
    fn helper<'a>(s: &'a str) -> &'a str {
        let _brace_in_str = \"}\";
        let _brace_in_raw = r#\"}\" \"#;
        let _brace_in_char = '}';
        // }
        /* outer /* nested } */ still comment } */
        s
    }
    #[test]
    fn inside_mod() {
        assert_eq!(helper(\"x\"), \"x\");
    }
}

pub fn after_tests(x: i32) -> i32 {
    x + 1
}
";
        assert_eq!(rust_test_spans(tricky), vec![(1, 15)]);

        let edit_after = "\
diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -16,4 +16,4 @@
 
 pub fn after_tests(x: i32) -> i32 {
-    x + 1
+    x + 2
 }
";
        assert!(check_no_test_edits(
            &["src/lib.rs".to_string()],
            edit_after,
            &[("src/lib.rs".to_string(), tricky.to_string())],
        )
        .is_ok());

        // Adding a production line immediately after the closing `}` (line 15 -> insert at 16) -> ALLOWED
        let add_after = "\
diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -14,2 +14,3 @@
     }
 }
+pub fn newly_added() {}
";
        assert!(check_no_test_edits(
            &["src/lib.rs".to_string()],
            add_after,
            &[("src/lib.rs".to_string(), tricky.to_string())],
        )
        .is_ok());

        // Editing line 13 inside tricky #[cfg(test)] (after bogus `}` in strings/comments) -> BLOCKED
        let edit_inside = "\
diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -12,3 +12,3 @@
     fn inside_mod() {
-        assert_eq!(helper(\"x\"), \"x\");
+        assert_eq!(helper(\"x\"), \"y\");
     }
";
        assert!(check_no_test_edits(
            &["src/lib.rs".to_string()],
            edit_inside,
            &[("src/lib.rs".to_string(), tricky.to_string())],
        )
        .is_err());
    }
}
