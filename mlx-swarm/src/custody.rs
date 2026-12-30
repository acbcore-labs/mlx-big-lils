//! Agent Identity, Audit Custody & Concurrency Locks (Zero-Dependency):
//!   1. `AgentId`: Deterministic, human-readable agent identity (`run-123/M1/worker-0`,
//!      `run-123/architect`, `run-123/auditor`) carried on every event, note, lesson, and lock.
//!   2. `FileLock`: OS-kernel advisory lock via macOS `flock(2)` with RAII `Drop` release.
//!      Because the kernel releases `flock` automatically on process exit or crash,
//!      stale lockfiles can NEVER deadlock the system. Writes holder metadata (`agent_id`,
//!      `pid`, `ts`) for instant observability.
//!   3. `atomic_write`: Crash-safe temp-file + `sync_all()` + atomic `rename(2)` so shared
//!      artifacts or patches can never be half-written or torn.
//!   4. `LeaseManager` + `ResourceLease`: In-process Read/Write path lease table preventing
//!      in-run agent write/overwrite races and reporting the exact conflicting `AgentId`.

use crate::blackboard::unix_now;
use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

// macOS / BSD flock(2) constants
const LOCK_SH: i32 = 1;
const LOCK_EX: i32 = 2;
const LOCK_NB: i32 = 4;
const LOCK_UN: i32 = 8;

unsafe extern "C" {
    fn flock(fd: i32, operation: i32) -> i32;
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AgentId {
    pub run_id: String,
    pub role: String,
    pub milestone: Option<String>,
    pub worker_id: Option<usize>,
}

impl AgentId {
    pub fn role(run_id: impl Into<String>, role: impl Into<String>) -> Self {
        Self {
            run_id: run_id.into(),
            role: role.into(),
            milestone: None,
            worker_id: None,
        }
    }

    pub fn worker(run_id: impl Into<String>, worker_id: usize, milestone: Option<&str>) -> Self {
        Self {
            run_id: run_id.into(),
            role: "worker".to_string(),
            milestone: milestone.map(|m| m.to_string()),
            worker_id: Some(worker_id),
        }
    }

    pub fn canonical(&self) -> String {
        match (&self.milestone, self.worker_id) {
            (Some(m), Some(w)) => format!("{}/{}/{}-{}", self.run_id, m, self.role, w),
            (Some(m), None) => format!("{}/{}/{}", self.run_id, m, self.role),
            (None, Some(w)) => format!("{}/{}-{}", self.run_id, self.role, w),
            (None, None) => format!("{}/{}", self.run_id, self.role),
        }
    }
}

impl fmt::Display for AgentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.canonical())
    }
}

/// Cross-process OS-kernel advisory file lock (`flock(2)`) with RAII `Drop` release.
pub struct FileLock {
    file: File,
    path: PathBuf,
}

impl FileLock {
    /// Blocks until an exclusive lock is acquired on `lock_path`.
    pub fn exclusive(lock_path: &Path, holder: &str) -> Result<Self, String> {
        Self::acquire(lock_path, LOCK_EX, holder)
    }

    /// Non-blocking exclusive lock attempt; returns `Err` naming the current holder if busy.
    pub fn try_exclusive(lock_path: &Path, holder: &str) -> Result<Self, String> {
        Self::acquire(lock_path, LOCK_EX | LOCK_NB, holder)
    }

    /// Blocks until a shared (reader) lock is acquired on `lock_path`.
    pub fn shared(lock_path: &Path) -> Result<Self, String> {
        Self::acquire(lock_path, LOCK_SH, "")
    }

    fn acquire(lock_path: &Path, op: i32, holder: &str) -> Result<Self, String> {
        if let Some(parent) = lock_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed creating lock dir {}: {e}", parent.display()))?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(lock_path)
            .map_err(|e| format!("failed opening lock {}: {e}", lock_path.display()))?;

        let rc = unsafe { flock(file.as_raw_fd(), op) };
        if rc != 0 {
            let current = fs::read_to_string(lock_path).unwrap_or_default();
            let owner = current.trim();
            return Err(format!(
                "lock busy on {} (held by: {})",
                lock_path.display(),
                if owner.is_empty() {
                    "another process"
                } else {
                    owner
                }
            ));
        }

        if (op & LOCK_EX) != 0 && !holder.is_empty() {
            let _ = file.set_len(0);
            let _ = writeln!(
                file,
                "holder={} pid={} ts={}",
                holder,
                std::process::id(),
                unix_now()
            );
            let _ = file.flush();
        }

        Ok(Self {
            file,
            path: lock_path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = unsafe { flock(self.file.as_raw_fd(), LOCK_UN) };
    }
}

/// Crash-safe atomic write: writes to a unique sibling temp file, fsyncs, and atomically renames.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed creating parent dir {}: {e}", parent.display()))?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("artifact");
    let tmp_path = path.with_file_name(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));

    {
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp_path)
            .map_err(|e| format!("failed creating temp file {}: {e}", tmp_path.display()))?;
        f.write_all(bytes)
            .map_err(|e| format!("failed writing temp file {}: {e}", tmp_path.display()))?;
        f.sync_all()
            .map_err(|e| format!("failed syncing temp file {}: {e}", tmp_path.display()))?;
    }

    fs::rename(&tmp_path, path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        format!(
            "atomic rename {} -> {} failed: {e}",
            tmp_path.display(),
            path.display()
        )
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseMode {
    Read,
    Write,
}

#[derive(Debug, Clone)]
struct LeaseEntry {
    mode: LeaseMode,
    holders: Vec<String>,
}

/// In-process path-level Read/Write lease table with RAII release.
/// Prevents two agents from concurrently writing/overwriting the same shared resource.
#[derive(Default)]
pub struct LeaseManager {
    table: Mutex<HashMap<String, LeaseEntry>>,
}

pub struct ResourceLease {
    manager: Arc<LeaseManager>,
    resource: String,
    holder: String,
}

impl LeaseManager {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn acquire(
        self: &Arc<Self>,
        resource: impl Into<String>,
        agent: &AgentId,
        mode: LeaseMode,
    ) -> Result<ResourceLease, String> {
        let res = resource.into();
        let holder = agent.canonical();
        let mut guard = self
            .table
            .lock()
            .map_err(|_| "lease table mutex poisoned".to_string())?;

        match guard.get_mut(&res) {
            None => {
                guard.insert(
                    res.clone(),
                    LeaseEntry {
                        mode,
                        holders: vec![holder.clone()],
                    },
                );
            }
            Some(entry) => match (entry.mode, mode) {
                (LeaseMode::Read, LeaseMode::Read) => {
                    entry.holders.push(holder.clone());
                }
                _ => {
                    return Err(format!(
                        "custody conflict on `{res}`: requested {:?} by `{holder}`, currently {:?}-leased by {:?}",
                        mode, entry.mode, entry.holders
                    ));
                }
            },
        }

        Ok(ResourceLease {
            manager: Arc::clone(self),
            resource: res,
            holder,
        })
    }

    pub fn active_leases(&self) -> Vec<(String, LeaseMode, Vec<String>)> {
        let Ok(guard) = self.table.lock() else {
            return Vec::new();
        };
        guard
            .iter()
            .map(|(k, v)| (k.clone(), v.mode, v.holders.clone()))
            .collect()
    }

    fn release(&self, resource: &str, holder: &str) {
        if let Ok(mut guard) = self.table.lock() {
            if let Some(entry) = guard.get_mut(resource) {
                if let Some(pos) = entry.holders.iter().position(|h| h == holder) {
                    entry.holders.remove(pos);
                }
                if entry.holders.is_empty() {
                    guard.remove(resource);
                }
            }
        }
    }
}

impl Drop for ResourceLease {
    fn drop(&mut self) {
        self.manager.release(&self.resource, &self.holder);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_id_formats_cleanly() {
        let a = AgentId::role("run-42", "architect");
        assert_eq!(a.canonical(), "run-42/architect");
        let w = AgentId::worker("run-42", 2, Some("M1"));
        assert_eq!(w.canonical(), "run-42/M1/worker-2");
    }

    #[test]
    fn lease_manager_enforces_rw_exclusivity_and_raii_release() {
        let mgr = LeaseManager::new();
        let w0 = AgentId::worker("run-1", 0, None);
        let w1 = AgentId::worker("run-1", 1, None);

        {
            let _r0 = mgr.acquire("src/math.cpp", &w0, LeaseMode::Read).unwrap();
            let _r1 = mgr.acquire("src/math.cpp", &w1, LeaseMode::Read).unwrap();
            assert!(mgr.acquire("src/math.cpp", &w0, LeaseMode::Write).is_err());
        }
        // After readers drop, write lease succeeds
        {
            let _w = mgr.acquire("src/math.cpp", &w0, LeaseMode::Write).unwrap();
            let err = mgr
                .acquire("src/math.cpp", &w1, LeaseMode::Write)
                .err()
                .unwrap();
            assert!(err.contains("run-1/worker-0"));
        }
        assert!(mgr.active_leases().is_empty());
    }

    #[test]
    fn flock_prevents_concurrent_exclusive_access_and_releases_on_drop() {
        let path =
            std::env::temp_dir().join(format!("mlx-swarm-test-lock-{}.lock", std::process::id()));
        {
            let _g1 = FileLock::try_exclusive(&path, "run-1/worker-0").unwrap();
            let err = FileLock::try_exclusive(&path, "run-1/worker-1")
                .err()
                .unwrap();
            assert!(err.contains("lock busy"));
        }
        let _g2 = FileLock::try_exclusive(&path, "run-1/worker-1").unwrap();
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn atomic_write_creates_and_replaces_cleanly() {
        let path =
            std::env::temp_dir().join(format!("mlx-swarm-atomic-{}.txt", std::process::id()));
        atomic_write(&path, b"v1").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "v1");
        atomic_write(&path, b"v2-updated").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "v2-updated");
        let _ = fs::remove_file(&path);
    }
}
