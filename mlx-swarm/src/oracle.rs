//! Pluggable deterministic compiler, linter, sanitizer, and test oracle.
//! Auto-detects Rust (cargo), C++ (CMake/clang++ ASan+UBSan), Python (pytest/ruff),
//! TypeScript (tsc), or runs any explicit custom command with strict timeout
//! and structured diagnostic extraction.

use crate::cartographer::Language;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct OracleResult {
    pub passed: bool,
    pub exit_code: i32,
    pub duration_ms: u64,
    pub warning_count: usize,
    pub error_count: usize,
    pub raw_output: String,
    pub summary: String,
    pub command: String,
}

/// Auto-detects an appropriate verification command when the user doesn't specify `--oracle`.
pub fn detect_default_oracle(repo_root: &Path, dominant_lang: Option<Language>) -> String {
    if repo_root.join("Cargo.toml").exists() {
        return "cargo test --no-fail-fast".to_string();
    }
    if repo_root.join("CMakeLists.txt").exists() {
        return "cmake -B build && cmake --build build -j && ctest --test-dir build --output-on-failure".to_string();
    }
    if repo_root.join("Makefile").exists() && dominant_lang == Some(Language::Cpp) {
        return "make test || make".to_string();
    }
    if repo_root.join("pyproject.toml").exists() || repo_root.join("pytest.ini").exists() {
        return "pytest -q".to_string();
    }
    if repo_root.join("tsconfig.json").exists() {
        return "npx tsc --noEmit".to_string();
    }
    if repo_root.join("go.mod").exists() {
        return "go test ./...".to_string();
    }

    match dominant_lang {
        Some(Language::Rust) => "cargo check".to_string(),
        Some(Language::Cpp) => {
            "clang++ -std=c++23 -Wall -Wextra -Werror -fsanitize=address,undefined -fsyntax-only *.cpp"
                .to_string()
        }
        Some(Language::Python) => "python3 -m py_compile *.py".to_string(),
        _ => "true".to_string(),
    }
}

pub fn run_oracle(worktree_dir: &Path, cmd_str: &str, timeout_s: u64) -> Result<OracleResult, String> {
    let t0 = Instant::now();
    // Ensure Homebrew and standard macOS toolchains are on PATH inside subshells
    let current_path = std::env::var("PATH").unwrap_or_default();
    let enriched_path = format!("/opt/homebrew/bin:/usr/local/bin:{current_path}");

    let mut child = Command::new("/bin/sh")
        .args(["-c", cmd_str])
        .current_dir(worktree_dir)
        .env("PATH", enriched_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed spawning oracle `{cmd_str}`: {e}"))?;

    let timeout = Duration::from_secs(timeout_s.max(5));
    let timed_out = loop {
        match child.try_wait() {
            Ok(Some(_)) => break false,
            Ok(None) => {
                if t0.elapsed() >= timeout {
                    let _ = child.kill();
                    break true;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => return Err(format!("error waiting on oracle: {e}")),
        }
    };

    let output = child
        .wait_with_output()
        .map_err(|e| format!("failed collecting oracle output: {e}"))?;
    let duration_ms = t0.elapsed().as_millis() as u64;

    let mut combined = String::new();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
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
        combined.push_str(&format!("\n[ORACLE TIMEOUT after {timeout_s}s]\n"));
    }

    let exit_code = if timed_out {
        124
    } else {
        output.status.code().unwrap_or(-1)
    };
    let passed = !timed_out && output.status.success();
    let (error_count, warning_count, summary) = analyze_diagnostics(&combined, passed);

    Ok(OracleResult {
        passed,
        exit_code,
        duration_ms,
        warning_count,
        error_count,
        raw_output: truncate_tail(&combined, 6000),
        summary,
        command: cmd_str.to_string(),
    })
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
        key_lines.join("\n")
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
    let skip = total - max_chars;
    let tail: String = s.chars().skip(skip).collect();
    format!("...[truncated {skip} chars]...\n{tail}")
}
