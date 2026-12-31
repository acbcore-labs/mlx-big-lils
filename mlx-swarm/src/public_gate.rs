//! Opt-in public-example review. Runs after a visible pass and clean replay.
//! The generation checkout is never modified, hidden files are refused, and
//! probe output is not fed back into generation.

use crate::{
    config::SwarmConfig,
    finalize::VerifiedPatch,
    intelligence::fingerprint,
    json::JsonValue as J,
    oracle,
    worktree::{self, WorktreeSandbox},
};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::Instant,
};

const PROBE_TIMEOUT_S: u64 = 5;

fn hidden_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(|n| {
            let lower = n.to_ascii_lowercase();
            lower.contains("hidden") || lower.contains("holdout") || lower.contains("reference")
        })
        .unwrap_or(false)
}

fn tree_has_hidden(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return true;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if hidden_name(&path) {
            return true;
        }
        if path.is_dir() {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if matches!(name, ".git" | ".mlx-swarm" | "target" | "__pycache__") {
                continue;
            }
            if tree_has_hidden(&path) {
                return true;
            }
        }
    }
    false
}

fn examples_target(dir: &Path) -> Option<PathBuf> {
    let visible = dir.join("test_visible.py");
    if visible.is_file() && !visible.is_symlink() {
        return Some(visible);
    }
    let rust = dir.join("lib.rs");
    if rust.is_file() && !rust.is_symlink() {
        return Some(rust);
    }
    None
}

fn install_examples(cfg: &SwarmConfig, root: &Path, dir: &Path) -> Result<(), &'static str> {
    let Some(path) = cfg.public_examples.as_ref() else {
        return Ok(());
    };
    if path.is_symlink() || !path.is_file() {
        return Err("public_unavailable");
    }
    let canonical = path.canonicalize().map_err(|_| "public_unavailable")?;
    if let Ok(repo) = root.canonicalize() {
        if canonical.starts_with(&repo) {
            return Err("public_unavailable");
        }
    }
    let body = fs::read_to_string(&canonical).map_err(|_| "public_unavailable")?;
    if body.to_ascii_lowercase().contains("test_hidden")
        || body.to_ascii_lowercase().contains("holdout")
    {
        return Err("public_unavailable");
    }
    let target = examples_target(dir).ok_or("public_unavailable")?;
    OpenOptions::new()
        .append(true)
        .open(&target)
        .and_then(|mut f| f.write_all(format!("\n{body}").as_bytes()))
        .map_err(|_| "public_unavailable")?;
    Ok(())
}

fn probe_command<'a>(cfg: &'a SwarmConfig, visible: &'a str) -> Result<&'a str, &'static str> {
    if let Some(cmd) = cfg.public_probe.as_deref() {
        let lower = cmd.to_ascii_lowercase();
        if cmd.trim().is_empty() || lower.contains("test_hidden") || lower.contains("holdout") {
            return Err("public_unavailable");
        }
        return Ok(cmd);
    }
    if visible.trim().is_empty() {
        return Err("public_unavailable");
    }
    Ok(visible)
}

fn classify(result: &oracle::OracleResult) -> Result<(), &'static str> {
    if result.passed {
        Ok(())
    } else if result.exit_code == 1 {
        Err("public_mismatch")
    } else {
        Err("public_unavailable")
    }
}

/// Returns `Some(reason)` when the gate abstains. `None` means the public
/// examples passed, or the gate is off.
pub fn review(
    cfg: &SwarmConfig,
    root: &Path,
    base: &str,
    cmd: &str,
    winner: &VerifiedPatch,
) -> Option<&'static str> {
    if !cfg.public_gate {
        return None;
    }
    let started = Instant::now();
    let assess = || -> Result<(), &'static str> {
        if cfg.public_examples.is_none() && cfg.public_probe.is_none() {
            return Err("public_unavailable");
        }
        if tree_has_hidden(root) {
            return Err("public_unavailable");
        }
        cfg.execution
            .timeout(cfg.oracle_timeout_s)
            .map_err(|_| "public_unavailable")?;
        let wt = WorktreeSandbox::create_at_ref(root, "public-gate", base)
            .map_err(|_| "public_unavailable")?;
        if wt.dir() == root {
            return Err("public_unavailable");
        }
        worktree::apply_diff_to_repo(wt.dir(), &winner.diff).map_err(|_| "public_unavailable")?;
        if tree_has_hidden(wt.dir()) {
            return Err("public_unavailable");
        }
        install_examples(cfg, root, wt.dir())?;
        let command = probe_command(cfg, cmd)?;
        let timeout = cfg
            .execution
            .timeout(cfg.oracle_timeout_s.min(PROBE_TIMEOUT_S))
            .map_err(|_| "public_unavailable")?;
        let result =
            oracle::run_oracle(wt.dir(), command, timeout).map_err(|_| "public_unavailable")?;
        classify(&result)
    };
    let reason = assess().err();
    cfg.execution.event(
        "public_gate",
        J::from_pairs([
            ("diff_id", fingerprint(&winner.diff).into()),
            ("reason", reason.unwrap_or("passed").into()),
            ("duration_ms", (started.elapsed().as_millis() as u64).into()),
            ("examples", cfg.public_examples.is_some().into()),
            ("probe", cfg.public_probe.is_some().into()),
        ]),
    );
    reason
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SwarmConfig;

    #[test]
    fn default_config_leaves_the_public_gate_off() {
        let cfg = SwarmConfig::default();
        assert!(!cfg.public_gate);
        assert!(cfg.public_examples.is_none());
        assert!(cfg.public_probe.is_none());
    }

    #[test]
    fn classify_maps_exit_codes() {
        let pass = oracle::OracleResult {
            passed: true,
            exit_code: 0,
            duration_ms: 1,
            warning_count: 0,
            error_count: 0,
            test_count: None,
            oracle_kind: crate::finalize::OracleKind::TestsPassed,
            raw_output: String::new(),
            summary: String::new(),
            command: "python3 -B test_visible.py".into(),
        };
        assert!(classify(&pass).is_ok());
        let mut fail = pass.clone();
        fail.passed = false;
        fail.exit_code = 1;
        assert_eq!(classify(&fail), Err("public_mismatch"));
        fail.exit_code = 124;
        assert_eq!(classify(&fail), Err("public_unavailable"));
        fail.exit_code = 127;
        assert_eq!(classify(&fail), Err("public_unavailable"));
    }
}
