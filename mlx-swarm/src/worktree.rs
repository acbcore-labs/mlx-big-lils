//! Isolated `git worktree` sandbox manager with RAII Drop cleanup,
//! dirty-working-tree snapshotting via temporary `GIT_INDEX_FILE` (F2),
//! and touched-path-only diff generation (F5).

use crate::finalize;
use crate::patch::{self, PatchOp};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static SANDBOX_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct TreeSnapshot {
    pub commit_hash: String,
    pub tree_hash: String,
    pub is_dirty: bool,
}

/// Captures the exact current working tree (tracked edits + untracked source files, excluding `.mlx-swarm/`)
/// into a detached git commit object using a temporary `GIT_INDEX_FILE` without touching the user's real index (F2).
pub fn snapshot_working_tree(repo_root: &Path) -> Result<TreeSnapshot, String> {
    let head_out = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(repo_root)
        .output()
        .map_err(|e| format!("git rev-parse HEAD failed: {e}"))?;
    if !head_out.status.success() {
        return Err(format!(
            "git rev-parse HEAD failed: {}",
            String::from_utf8_lossy(&head_out.stderr).trim()
        ));
    }
    let head_commit = String::from_utf8_lossy(&head_out.stdout).trim().to_string();

    let head_tree_out = Command::new("git")
        .args(["rev-parse", "HEAD^{tree}"])
        .current_dir(repo_root)
        .output()
        .map_err(|e| format!("git rev-parse HEAD^{{tree}} failed: {e}"))?;
    let head_tree = String::from_utf8_lossy(&head_tree_out.stdout)
        .trim()
        .to_string();

    let seq = SANDBOX_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_index =
        std::env::temp_dir().join(format!("mlx-swarm-idx-{}-{seq}", std::process::id()));
    let _ = fs::remove_file(&tmp_index);

    let read_res = Command::new("git")
        .args(["read-tree", "HEAD"])
        .current_dir(repo_root)
        .env("GIT_INDEX_FILE", &tmp_index)
        .output();
    if !read_res.as_ref().is_ok_and(|o| o.status.success()) {
        let _ = fs::remove_file(&tmp_index);
        return Err("cannot initialize working tree snapshot".into());
    }

    // A literal excluded directory makes git add fail when it is already ignored.
    let added = Command::new("git")
        .args(["add", "-A", "--", ".", ":!.mlx-swar[m]/**"])
        .current_dir(repo_root)
        .env("GIT_INDEX_FILE", &tmp_index)
        .output();

    if !added.is_ok_and(|out| out.status.success()) {
        let _ = fs::remove_file(&tmp_index);
        return Err("cannot stage working tree snapshot".into());
    }
    let tree_out = Command::new("git")
        .args(["write-tree"])
        .current_dir(repo_root)
        .env("GIT_INDEX_FILE", &tmp_index)
        .output();
    let _ = fs::remove_file(&tmp_index);

    let tree_out = tree_out.map_err(|e| format!("git write-tree failed: {e}"))?;
    if !tree_out.status.success() {
        return Err(format!(
            "git write-tree failed: {}",
            String::from_utf8_lossy(&tree_out.stderr).trim()
        ));
    }
    let tree_hash = String::from_utf8_lossy(&tree_out.stdout).trim().to_string();

    if tree_hash == head_tree {
        return Ok(TreeSnapshot {
            commit_hash: head_commit,
            tree_hash,
            is_dirty: false,
        });
    }

    let commit_out = Command::new("git")
        .args([
            "commit-tree",
            &tree_hash,
            "-p",
            &head_commit,
            "-m",
            "mlx-swarm dirty working-tree snapshot",
        ])
        .current_dir(repo_root)
        .output()
        .map_err(|e| format!("git commit-tree failed: {e}"))?;
    if !commit_out.status.success() {
        return Err(format!(
            "git commit-tree failed: {}",
            String::from_utf8_lossy(&commit_out.stderr).trim()
        ));
    }
    let commit_hash = String::from_utf8_lossy(&commit_out.stdout)
        .trim()
        .to_string();

    Ok(TreeSnapshot {
        commit_hash,
        tree_hash,
        is_dirty: true,
    })
}

pub struct WorktreeSandbox {
    repo_root: PathBuf,
    worktree_dir: PathBuf,
    base_ref: String,
    cleaned: bool,
}

// Git enumerates other worktrees while adding one and can observe a sibling's
// partially initialized commondir. Serialize metadata changes, never inference.
fn lock_registry(repo: &Path) -> Result<crate::custody::FileLock, String> {
    let out = Command::new("git")
        .args(["rev-parse", "--git-common-dir"])
        .current_dir(repo)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err("no git worktree registry".into());
    }
    let dir = std::str::from_utf8(&out.stdout)
        .map_err(|e| e.to_string())?
        .trim_end();
    crate::custody::FileLock::exclusive(
        &repo.join(dir).join("mlx-swarm-worktrees.lock"),
        "worktree",
    )
}

impl WorktreeSandbox {
    pub fn create(repo_root: &Path, label: &str) -> Result<Self, String> {
        Self::create_at_ref(repo_root, label, "HEAD")
    }

    pub fn create_at_ref(repo_root: &Path, label: &str, git_ref: &str) -> Result<Self, String> {
        let seq = SANDBOX_SEQ.fetch_add(1, Ordering::Relaxed);
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("mlx-swarm-{label}-{pid}-{ts}-{seq}"));

        let _registry = lock_registry(repo_root)?;
        let output = Command::new("git")
            .args([
                "worktree",
                "add",
                "--detach",
                dir.to_str().ok_or("invalid temp path")?,
                git_ref,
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
            base_ref: git_ref.to_string(),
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

    /// Resets worktree back to its clean base commit (used before each fresh repair attempt).
    pub fn reset_hard(&self) -> Result<(), String> {
        let out = Command::new("git")
            .args(["reset", "--hard", &self.base_ref])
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

    /// Returns unified diff strictly scoped to `touched` paths (F5).
    /// Build artifacts like `__pycache__/*.pyc`, `target/`, or `build/` are never swept into the patch.
    pub fn diff_paths(&self, touched: &[String]) -> Result<String, String> {
        if touched.is_empty() {
            return Ok(String::new());
        }
        let mut add_cmd = Command::new("git");
        add_cmd
            .args(["add", "-N", "--"])
            .current_dir(&self.worktree_dir);
        for p in touched {
            add_cmd.arg(p);
        }
        if !add_cmd.output().is_ok_and(|o| o.status.success()) {
            return Err("could not stage touched paths for diff".into());
        }

        let mut diff_cmd = Command::new("git");
        diff_cmd
            .args(["diff", &self.base_ref, "--"])
            .current_dir(&self.worktree_dir);
        for p in touched {
            diff_cmd.arg(p);
        }
        let out = diff_cmd
            .output()
            .map_err(|e| format!("git diff failed: {e}"))?;

        if !out.status.success() {
            return Err("could not capture git diff".into());
        }
        String::from_utf8(out.stdout).map_err(|_| "non-UTF8 diff".into())
    }

    /// Returns unified diff of tracked files only (never runs `git add -N .`).
    pub fn diff(&self) -> Result<String, String> {
        let out = Command::new("git")
            .args(["diff", &self.base_ref])
            .current_dir(&self.worktree_dir)
            .output()
            .map_err(|e| format!("git diff failed: {e}"))?;

        if !out.status.success() {
            return Err("could not capture git diff".into());
        }
        String::from_utf8(out.stdout).map_err(|_| "non-UTF8 diff".into())
    }

    pub fn cleanup(mut self) {
        self.cleanup_inner();
    }

    fn cleanup_inner(&mut self) {
        if self.cleaned {
            return;
        }
        self.cleaned = true;
        let _registry = lock_registry(&self.repo_root);
        if let Some(dir_str) = self.worktree_dir.to_str() {
            let _ = Command::new("git")
                .args(["worktree", "remove", "--force", dir_str])
                .current_dir(&self.repo_root)
                .output();
        }
        if self.worktree_dir.exists() {
            let _ = fs::remove_dir_all(&self.worktree_dir);
        }
    }
}

impl Drop for WorktreeSandbox {
    fn drop(&mut self) {
        self.cleanup_inner();
    }
}

/// Strips optional `# mlx-swarm-base-tree: <hash>` header before handing diff to `git apply`.
fn strip_pin_header(patch_text: &str) -> &str {
    if patch_text.starts_with("# mlx-swarm-base-tree:") {
        if let Some(nl) = patch_text.find('\n') {
            return &patch_text[nl + 1..];
        }
    }
    patch_text
}

/// Applies a unified diff patch cleanly to `repo_root` via `git apply`,
/// verifying any `# mlx-swarm-base-tree:` pin against the current working tree first,
/// and guarded by an OS-kernel `flock` so concurrent swarms can never overwrite each other.
pub fn apply_diff_to_repo(repo_root: &Path, patch_text: &str) -> Result<(), String> {
    use crate::custody::FileLock;
    use std::io::Write;
    use std::process::Stdio;

    let diff_text = strip_pin_header(patch_text);
    let lock_path = repo_root.join(".mlx-swarm/locks/repo-apply.lock");
    let _repo_lock = FileLock::exclusive(&lock_path, "git-apply")?;

    if let Some(expected_tree) = finalize::parse_pinned_base_tree(patch_text) {
        let curr = snapshot_working_tree(repo_root)?;
        if curr.tree_hash != expected_tree {
            return Err(format!(
                    "working tree drifted since patch was verified (expected base tree {expected_tree}, current {})",
                    curr.tree_hash
                ));
        }
    }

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
