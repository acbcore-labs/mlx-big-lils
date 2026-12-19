//! Isolated `git worktree` sandbox manager with RAII Drop cleanup.
//! Guarantees temporary worktrees are pruned even on panic or early error.

use crate::patch::{self, PatchOp};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static SANDBOX_SEQ: AtomicU64 = AtomicU64::new(1);

pub struct WorktreeSandbox {
    repo_root: PathBuf,
    worktree_dir: PathBuf,
    cleaned: bool,
}

impl WorktreeSandbox {
    pub fn create(repo_root: &Path, label: &str) -> Result<Self, String> {
        let seq = SANDBOX_SEQ.fetch_add(1, Ordering::Relaxed);
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("mlx-swarm-{label}-{pid}-{ts}-{seq}"));

        let output = Command::new("git")
            .args([
                "worktree",
                "add",
                "--detach",
                dir.to_str().ok_or("invalid temp path")?,
                "HEAD",
            ])
            .current_dir(repo_root)
            .output()
            .map_err(|e| format!("failed executing git worktree add: {e}"))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!("git worktree add failed: {}", stderr.trim()));
        }

        Ok(Self {
            repo_root: repo_root.to_path_buf(),
            worktree_dir: dir,
            cleaned: false,
        })
    }

    pub fn dir(&self) -> &Path {
        &self.worktree_dir
    }

    pub fn read_file(&self, rel_path: &str) -> Result<String, String> {
        let full = self.worktree_dir.join(rel_path);
        fs::read_to_string(&full)
            .map_err(|e| format!("reading {} in worktree failed: {e}", rel_path))
    }

    pub fn apply_ops(&self, ops: &[PatchOp]) -> Result<Vec<String>, String> {
        patch::apply_patches_atomic(&self.worktree_dir, ops)
    }

    /// Resets worktree back to clean HEAD (used before applying a fresh candidate patch
    /// when a previous repair attempt left partial state).
    pub fn reset_hard(&self) -> Result<(), String> {
        let out = Command::new("git")
            .args(["reset", "--hard", "HEAD"])
            .current_dir(&self.worktree_dir)
            .output()
            .map_err(|e| format!("git reset failed: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "git reset --hard failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        let _ = Command::new("git")
            .args(["clean", "-fd"])
            .current_dir(&self.worktree_dir)
            .output();
        Ok(())
    }

    /// Returns unified diff including any newly created untracked files (staged with `-N`).
    pub fn diff(&self) -> Result<String, String> {
        // Mark untracked files with intent-to-add so `git diff` captures new test/source files too
        let _ = Command::new("git")
            .args(["add", "-N", "."])
            .current_dir(&self.worktree_dir)
            .output();

        let out = Command::new("git")
            .args(["diff", "HEAD"])
            .current_dir(&self.worktree_dir)
            .output()
            .map_err(|e| format!("git diff failed: {e}"))?;

        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    }

    pub fn cleanup(mut self) {
        self.cleanup_inner();
    }

    fn cleanup_inner(&mut self) {
        if self.cleaned {
            return;
        }
        self.cleaned = true;
        if let Some(dir_str) = self.worktree_dir.to_str() {
            let _ = Command::new("git")
                .args(["worktree", "remove", "--force", dir_str])
                .current_dir(&self.repo_root)
                .output();
        }
        if self.worktree_dir.exists() {
            let _ = fs::remove_dir_all(&self.worktree_dir);
        }
        let _ = Command::new("git")
            .args(["worktree", "prune"])
            .current_dir(&self.repo_root)
            .output();
    }
}

impl Drop for WorktreeSandbox {
    fn drop(&mut self) {
        self.cleanup_inner();
    }
}

/// Applies a unified diff patch cleanly to `repo_root` via `git apply`,
/// guarded by an OS-kernel `flock` so concurrent swarms can never overwrite each other.
pub fn apply_diff_to_repo(repo_root: &Path, diff_text: &str) -> Result<(), String> {
    use crate::custody::FileLock;
    use std::io::Write;
    use std::process::Stdio;

    let lock_path = repo_root.join(".mlx-swarm/locks/repo-apply.lock");
    let _repo_lock = FileLock::exclusive(&lock_path, "git-apply")?;

    let mut check = Command::new("git")
        .args(["apply", "--check", "-"])
        .current_dir(repo_root)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed spawning git apply --check: {e}"))?;

    if let Some(mut stdin) = check.stdin.take() {
        stdin
            .write_all(diff_text.as_bytes())
            .map_err(|e| format!("failed writing diff to git apply: {e}"))?;
    }
    let check_out = check
        .wait_with_output()
        .map_err(|e| format!("git apply --check wait failed: {e}"))?;
    if !check_out.status.success() {
        return Err(format!(
            "git apply --check failed: {}",
            String::from_utf8_lossy(&check_out.stderr).trim()
        ));
    }

    let mut apply = Command::new("git")
        .args(["apply", "-"])
        .current_dir(repo_root)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed spawning git apply: {e}"))?;

    if let Some(mut stdin) = apply.stdin.take() {
        stdin
            .write_all(diff_text.as_bytes())
            .map_err(|e| format!("failed writing diff to git apply: {e}"))?;
    }
    let apply_out = apply
        .wait_with_output()
        .map_err(|e| format!("git apply wait failed: {e}"))?;
    if !apply_out.status.success() {
        return Err(format!(
            "git apply failed: {}",
            String::from_utf8_lossy(&apply_out.stderr).trim()
        ));
    }
    Ok(())
}
