//! Pluggable deterministic compiler, linter, sanitizer, and test oracle.
//! Auto-detects Rust (cargo), C++ (CMake/clang++ ASan+UBSan), Python (pytest/ruff),
//! TypeScript (tsc), or runs any explicit custom command with strict process-group
//! timeout, concurrent bounded pipe draining (no 64KB deadlock), and diagnostic extraction.

use crate::cartographer::Language;
use crate::finalize::OracleKind;
use std::io::Read;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const MAX_PIPE_BYTES: usize = 256 * 1024;

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

const SIGKILL: i32 = 9;

#[derive(Debug, Clone)]
pub struct OracleResult {
    pub passed: bool,
    pub exit_code: i32,
    pub duration_ms: u64,
    pub warning_count: usize,
    pub error_count: usize,
    pub test_count: Option<usize>,
    pub oracle_kind: OracleKind,
    pub raw_output: String,
    pub summary: String,
    pub command: String,
}

/// Classifies an oracle command's verification strength.
pub fn classify_oracle_kind(cmd: &str) -> OracleKind {
    let lower = cmd.to_ascii_lowercase();
    let trimmed = lower.trim();
    if trimmed.is_empty() || trimmed == "true" || trimmed == ":" {
        return OracleKind::Unchecked;
    }
    if lower.contains("pytest")
        || lower.contains("unittest")
        || lower.contains("cargo test")
        || lower.contains("ctest")
        || lower.contains("go test")
        || lower.contains("make test")
        || lower.contains("npm test")
        || lower.contains("test_")
        || lower.contains("verify")
        || lower.contains("./test")
    {
        return OracleKind::TestsPassed;
    }
    if lower.contains("py_compile")
        || lower.contains("fsyntax-only")
        || lower.contains("tsc --noemit")
        || lower.contains("cargo check")
    {
        return OracleKind::SyntaxOnly;
    }
    OracleKind::BuildOnly
}

/// Auto-detects an appropriate verification command when the user doesn't specify `--oracle`.
/// Never silently falls back to `true` (F7); returns Err if no real oracle can be detected.
pub fn detect_default_oracle(
    repo_root: &Path,
    dominant_lang: Option<Language>,
) -> Result<(String, OracleKind), String> {
    if repo_root.join("Cargo.toml").exists() {
        return Ok((
            "cargo test --no-fail-fast".to_string(),
            OracleKind::TestsPassed,
        ));
    }
    if repo_root.join("CMakeLists.txt").exists() {
        return Ok((
            "cmake -B build && cmake --build build -j && ctest --test-dir build --output-on-failure"
                .to_string(),
            OracleKind::TestsPassed,
        ));
    }
    if repo_root.join("Makefile").exists() && dominant_lang == Some(Language::Cpp) {
        let mk = std::fs::read_to_string(repo_root.join("Makefile")).unwrap_or_default();
        if mk.lines().any(|l| l.starts_with("test:")) {
            return Ok(("make test".to_string(), OracleKind::TestsPassed));
        }
        return Ok(("make".to_string(), OracleKind::BuildOnly));
    }
    if repo_root.join("pyproject.toml").exists() || repo_root.join("pytest.ini").exists() {
        return Ok(("pytest -q".to_string(), OracleKind::TestsPassed));
    }
    if repo_root.join("tsconfig.json").exists() {
        return Ok(("npx tsc --noEmit".to_string(), OracleKind::SyntaxOnly));
    }
    if repo_root.join("go.mod").exists() {
        return Ok(("go test ./...".to_string(), OracleKind::TestsPassed));
    }

    match dominant_lang {
        Some(Language::Rust) => Ok(("cargo check".to_string(), OracleKind::SyntaxOnly)),
        Some(Language::Cpp) => Ok((
            "clang++ -std=c++23 -Wall -Wextra -Werror -fsanitize=address,undefined -fsyntax-only *.cpp"
                .to_string(),
            OracleKind::SyntaxOnly,
        )),
        Some(Language::Python) => Ok((
            "python3 -m py_compile *.py".to_string(),
            OracleKind::SyntaxOnly,
        )),
        _ => Err(
            "no verification oracle detected for this repository; pass --oracle <CMD> explicitly"
                .to_string(),
        ),
    }
}

fn read_bounded<R: Read>(mut reader: R, limit: usize) -> Vec<u8> {
    // Keep draining both pipes through EOF. Retain the first and last bytes
    // without allowing verbose output to allocate unbounded storage.
    let mut head = Vec::new();
    let mut tail = std::collections::VecDeque::<u8>::new();
    let mut chunk = [0; 8192];
    let mut truncated = false;
    while let Ok(n) = reader.read(&mut chunk) {
        if n == 0 {
            break;
        }
        let take = (limit / 2 - head.len()).min(n);
        head.extend_from_slice(&chunk[..take]);
        tail.extend(&chunk[take..n]);
        let over = tail.len().saturating_sub(limit - head.len());
        if over > 0 {
            tail.drain(..over);
            truncated = true;
        }
    }
    if truncated {
        let marker = b"\n...[oracle output capped]...\n";
        let size = marker.len().min(tail.len());
        head.extend_from_slice(&marker[..size]);
        tail.drain(..size);
    }
    head.extend(tail);
    head
}

pub fn run_oracle(
    worktree_dir: &Path,
    cmd_str: &str,
    timeout_s: u64,
) -> Result<OracleResult, String> {
    run_bounded(worktree_dir, cmd_str, Duration::from_secs(timeout_s.max(1)))
}

pub(crate) fn run_bounded(
    worktree_dir: &Path,
    cmd_str: &str,
    timeout: Duration,
) -> Result<OracleResult, String> {
    let oracle_kind = classify_oracle_kind(cmd_str);
    if oracle_kind == OracleKind::Unchecked {
        return Err(format!(
            "refusing no-op oracle command `{cmd_str}`; pass a real build or test command"
        ));
    }

    let t0 = Instant::now();
    // Ensure Homebrew and standard macOS toolchains are on PATH inside subshells
    let current_path = std::env::var("PATH").unwrap_or_default();
    let enriched_path = format!("/opt/homebrew/bin:/usr/local/bin:{current_path}");

    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", cmd_str])
        .current_dir(worktree_dir)
        .env("PATH", enriched_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed spawning oracle `{cmd_str}`: {e}"))?;

    let pgid = child.id() as i32;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    // Drain stdout and stderr concurrently on dedicated threads to avoid 64KB pipe deadlock (F4)
    let out_handle = thread::spawn(move || {
        stdout_pipe
            .map(|r| read_bounded(r, MAX_PIPE_BYTES))
            .unwrap_or_default()
    });
    let err_handle = thread::spawn(move || {
        stderr_pipe
            .map(|r| read_bounded(r, MAX_PIPE_BYTES))
            .unwrap_or_default()
    });

    let mut exit_status = None;
    let timed_out = loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                exit_status = Some(st);
                // An exited shell may leave descendants holding both pipe ends.
                // Deadline still applies until the readers have observed EOF.
                while !out_handle.is_finished() || !err_handle.is_finished() {
                    if t0.elapsed() >= timeout {
                        unsafe {
                            let _ = kill(-pgid, SIGKILL);
                        }
                        break;
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                break t0.elapsed() >= timeout;
            }
            Ok(None) => {
                if t0.elapsed() >= timeout {
                    // Kill entire process group so spawned children/grandchildren cannot hold pipes open (F4)
                    unsafe {
                        let _ = kill(-pgid, SIGKILL);
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    break true;
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                unsafe {
                    let _ = kill(-pgid, SIGKILL);
                }
                let _ = child.kill();
                return Err(format!("error waiting on oracle: {e}"));
            }
        }
    };

    let stdout_bytes = out_handle.join().unwrap_or_default();
    let stderr_bytes = err_handle.join().unwrap_or_default();
    let duration_ms = t0.elapsed().as_millis() as u64;

    let mut combined = String::new();
    let stdout = String::from_utf8_lossy(&stdout_bytes);
    let stderr = String::from_utf8_lossy(&stderr_bytes);
    if !stdout.is_empty() {
        combined.push_str(&stdout);
    }
    if !stderr.is_empty() {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&stderr);
    }
    if timed_out {
        combined.push_str(&format!(
            "\n[ORACLE TIMEOUT after {}s]\n",
            timeout.as_secs_f64()
        ));
    }

    let exit_code = if timed_out {
        124
    } else {
        // Match the shell's exit convention even when sh execs the final
        // command directly. Only SIGABRT can indicate a C assertion failure.
        exit_status
            .and_then(|s| s.code().or_else(|| s.signal().map(|sig| 128 + sig)))
            .unwrap_or(-1)
    };
    let passed = !timed_out && exit_status.is_some_and(|s| s.success());
    let (error_count, warning_count, summary) = analyze_diagnostics(&combined, passed);
    let test_count = extract_test_count(&combined);

    Ok(OracleResult {
        passed,
        exit_code,
        duration_ms,
        warning_count,
        error_count,
        test_count,
        oracle_kind,
        raw_output: combined,
        summary,
        command: cmd_str.to_string(),
    })
}

/// Extracts reported passed test count from common test runners (cargo test, pytest, unittest, ctest).
pub fn extract_test_count(text: &str) -> Option<usize> {
    let mut total = 0usize;
    let mut found = false;
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        // cargo test: "test result: ok. 13 passed; 0 failed; ..."
        if let Some(idx) = lower.find(" passed") {
            let prefix = &lower[..idx];
            if let Some(num_str) = prefix.split_whitespace().last() {
                if let Ok(n) = num_str
                    .trim_matches(|c: char| !c.is_ascii_digit())
                    .parse::<usize>()
                {
                    total += n;
                    found = true;
                }
            }
        } else if lower.starts_with("ran ") && lower.contains(" test") {
            // python unittest: "Ran 5 tests in 0.001s"
            if let Some(num_str) = lower.split_whitespace().nth(1) {
                if let Ok(n) = num_str.parse::<usize>() {
                    total += n;
                    found = true;
                }
            }
        }
    }
    if found {
        Some(total)
    } else {
        None
    }
}

/// Bound baseline evidence separately from the repository map.
pub fn baseline_tail(raw: &str) -> String {
    let mut tail: Vec<_> = raw.trim_end().lines().rev().take(60).collect();
    tail.reverse();
    truncate_tail(&tail.join("\n"), 2400)
}

pub fn extract_repair_diagnostic(raw: &str, max_chars: usize) -> String {
    // Short diagnostics already fit. Filtering them can drop the actual
    // assertion values, compiler source lines and suggested fixes.
    if raw.chars().count() <= max_chars {
        return raw.trim().to_string();
    }
    let mut picked: Vec<&str> = Vec::new();
    let mut source_lines = 0usize;
    for line in raw.lines() {
        let lower = line.to_ascii_lowercase();
        if lower.contains("error")
            || lower.contains("failed")
            || lower.contains("assert")
            || lower.contains("panicked")
            || lower.contains("traceback")
            || lower.trim_start().starts_with("left:")
            || lower.trim_start().starts_with("right:")
            || lower.trim_start().starts_with("help:")
            || lower.contains("timeout")
            || lower.contains("undefinedbehavior")
            || lower.contains("addresssanitizer")
            || (source_lines > 0 && line.contains('|'))
            || line.trim_start().starts_with("-->")
            || line.trim_start().starts_with("File \"")
        {
            if lower.contains("error") || line.trim_start().starts_with("-->") {
                source_lines = 3;
            }
            picked.push(line.trim_end());
        }
        source_lines = source_lines.saturating_sub(1usize);
    }
    if picked.is_empty() {
        truncate_tail(raw, max_chars)
    } else {
        let selected = picked.join("\n");
        if selected.chars().count() <= max_chars {
            return selected;
        }
        let marker = "\n...[reduced]...\n";
        let remaining = max_chars.saturating_sub(marker.len());
        let head = selected.chars().take(remaining / 2).collect::<String>();
        let end = selected
            .chars()
            .rev()
            .take(remaining - remaining / 2)
            .collect::<String>();
        format!("{head}{marker}{}", end.chars().rev().collect::<String>())
            .chars()
            .take(max_chars)
            .collect()
    }
}

fn analyze_diagnostics(text: &str, passed: bool) -> (usize, usize, String) {
    let mut errors = 0usize;
    let mut warnings = 0usize;
    let mut key_lines: Vec<String> = Vec::new();

    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        let is_err = lower.contains("error:")
            || lower.contains("error[e")
            || lower.contains("undefinedbehavior")
            || lower.contains("addresssanitizer")
            || lower.contains("failed")
            || lower.contains("assertion")
            || lower.contains("panicked at");
        let is_warn = lower.contains("warning:") || lower.contains("warning[");

        if is_err {
            errors += 1;
            if key_lines.len() < 18 {
                key_lines.push(line.trim_end().to_string());
            }
        } else if is_warn {
            warnings += 1;
        }
    }

    let summary = if passed {
        format!("PASS (warnings={warnings})")
    } else if !key_lines.is_empty() {
        extract_repair_diagnostic(&key_lines.join("\n"), 1600)
    } else {
        truncate_tail(text, 1200)
    };

    (errors, warnings, summary)
}

fn truncate_tail(s: &str, max_chars: usize) -> String {
    let total = s.chars().count();
    if total <= max_chars {
        return s.to_string();
    }
    let marker = "...[truncated]...\n";
    let skip = total - max_chars.saturating_sub(marker.len());
    marker
        .chars()
        .take(max_chars)
        .chain(s.chars().skip(skip))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baseline_preserves_the_tail_and_bounds_unicode() {
        let raw = format!("{}last failure", "line\n".repeat(100));
        assert_eq!(baseline_tail(&raw).lines().count(), 60);
        let raw = format!("{}error", "字".repeat(5000));
        assert_eq!(baseline_tail(&raw).chars().count(), 2400);
        assert!(baseline_tail(&raw).ends_with("error"));
    }

    #[test]
    fn preserves_both_ends_and_caps_markers() {
        let noisy = format!(
            "error: start\n{}left: 90\nright: 10",
            "💡".repeat(200000) + "\n"
        );
        let capture = read_bounded(noisy.as_bytes(), 256);
        assert_eq!(capture.len(), 256);
        let diag = extract_repair_diagnostic(&String::from_utf8_lossy(&capture), 80);
        assert!(diag.contains("error: start") && diag.contains("right: 10"));
        for n in 0..30 {
            assert!(extract_repair_diagnostic(&noisy[..13], n).chars().count() <= n);
        }
    }
    #[test]
    fn repair_feedback_keeps_source_and_assertion_values() {
        let cpp = "a.hpp:4: error: invalid conversion\n  4 | return v;\n    |        ^";
        assert_eq!(extract_repair_diagnostic(cpp, 1600), cpp);
        let rust = format!(
            "{}\nassertion failed\n left: 10\n right: 5",
            "noise\n".repeat(500)
        );
        assert_eq!(
            extract_repair_diagnostic(&rust, 1600),
            "assertion failed\n left: 10\n right: 5"
        );
    }
}
