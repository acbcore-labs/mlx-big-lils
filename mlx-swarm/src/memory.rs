//! Macro-Meso-Micro Deep-Agent Memory & Live Cross-Worker Scratchpad:
//!   - Macro (`RepoMemory`): Persistent `.mlx-swarm/lessons.jsonl` storing verified
//!     architectural notes, invariants, and past "error -> fix" lessons across runs.
//!     Protected by OS-kernel `FileLock` (`flock`) so concurrent swarms never interleave writes.
//!   - Micro (`SharedScratchpad`): Live thread-safe in-run noteboard shared across
//!     parallel `git worktree` workers, attributed by canonical `AgentId`.

use crate::blackboard::unix_now;
use crate::custody::FileLock;
use crate::intelligence::fingerprint;
use crate::json::{self, JsonValue};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Transient evidence from a committed, verified staging checkpoint.
/// No scratch notes or model transcript are serialized here.
pub(crate) struct MilestoneHandoff {
    pub id: String,
    pub depends_on: Vec<String>,
    pub tree: String,
    pub paths: Vec<String>,
    pub symbols: Vec<String>,
    pub criteria: String,
    pub invariants: Vec<String>,
    pub command_id: String,
    pub remaining: Vec<String>,
}
impl MilestoneHandoff {
    pub fn evidence(&self) -> JsonValue {
        let strings =
            |v: &[String]| JsonValue::array(v.iter().cloned().map(JsonValue::from).collect());
        JsonValue::from_pairs([
            ("id", self.id.as_str().into()),
            ("depends_on", strings(&self.depends_on)),
            ("tree", self.tree.as_str().into()),
            ("paths", strings(&self.paths)),
            ("symbols", strings(&self.symbols)),
            ("criteria", self.criteria.as_str().into()),
            ("invariants", strings(&self.invariants)),
            ("oracle_id", self.command_id.as_str().into()),
            ("oracle_passed", true.into()),
            ("remaining", strings(&self.remaining)),
        ])
    }
}

#[derive(Debug, Clone)]
pub struct ScratchNote {
    pub worker_id: Option<usize>,
    pub agent_id: String,
    pub kind: String, // "dead_end" | "discovery" | "milestone_handoff" | "hypothesis"
    pub text: String,
}

pub struct SharedScratchpad {
    notes: Mutex<Vec<ScratchNote>>,
}

impl Default for SharedScratchpad {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedScratchpad {
    pub fn new() -> Self {
        Self {
            notes: Mutex::new(Vec::new()),
        }
    }

    pub fn post(
        &self,
        worker_id: Option<usize>,
        agent_id: impl Into<String>,
        kind: &str,
        text: impl Into<String>,
    ) {
        let cleaned = text.into().trim().to_string();
        if cleaned.is_empty() {
            return;
        }
        if let Ok(mut guard) = self.notes.lock() {
            if !guard.iter().any(|n| n.kind == kind && n.text == cleaned) {
                guard.push(ScratchNote {
                    worker_id,
                    agent_id: agent_id.into(),
                    kind: kind.to_string(),
                    text: cleaned,
                });
            }
        }
    }

    /// Renders peer notes (excluding `for_worker` so a worker sees what *other* workers
    /// discovered or disproved, plus any global milestone handoffs).
    pub fn render_for_worker(&self, for_worker: usize, max_chars: usize) -> String {
        let Ok(guard) = self.notes.lock() else {
            return String::new();
        };
        let mut out = String::new();
        for note in guard.iter().rev() {
            if note.worker_id == Some(for_worker) {
                continue;
            }
            let line = format!("- [{}:{}] {}\n", note.agent_id, note.kind, note.text);
            if out.len() + line.len() > max_chars {
                break;
            }
            out.push_str(&line);
        }
        out
    }

    /// Renders all notes for post-run reflection or audit summary.
    pub fn render_all(&self, max_chars: usize) -> String {
        let Ok(guard) = self.notes.lock() else {
            return String::new();
        };
        let mut out = String::new();
        for note in guard.iter().rev() {
            let line = format!("- [{}:{}] {}\n", note.agent_id, note.kind, note.text);
            if out.len() + line.len() > max_chars {
                break;
            }
            out.push_str(&line);
        }
        out
    }

    pub fn snapshot(&self) -> Vec<ScratchNote> {
        self.notes.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

#[derive(Debug, Clone)]
pub struct RepoLesson {
    pub created_at: u64,
    pub source: String, // "user" | "<run_id>/reflector"
    pub tags: Vec<String>,
    pub text: String,
}

pub struct RepoMemory {
    path: PathBuf,
}

impl RepoMemory {
    pub fn open(repo_root: &Path) -> Result<Self, String> {
        let path = repo_root.join(".mlx-swarm/lessons.jsonl");
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed creating memory dir {}: {e}", parent.display()))?;
        }
        Ok(Self { path })
    }

    pub fn add_lesson(&self, source: &str, tags: &[String], text: &str) -> Result<(), String> {
        self.store(source, tags, text, None)
    }

    pub fn record_verified(
        &self,
        source: &str,
        files: &[String],
        lesson: &str,
        base: &str,
        cmd: &str,
    ) -> Result<(), String> {
        let root = self
            .path
            .parent()
            .and_then(Path::parent)
            .ok_or("missing repository root")?;
        let mut hashes = JsonValue::object();
        for file in files {
            let path = root.join(file);
            let body = fs::read_to_string(path).map_err(|e| e.to_string())?;
            hashes.insert(file, fingerprint(&body).into());
        }
        let evidence = JsonValue::from_pairs([
            ("base_tree", base.into()),
            ("oracle_id", fingerprint(cmd).into()),
            ("files", hashes),
        ]);
        self.store(source, files, lesson, Some(evidence))
    }

    fn store(
        &self,
        source: &str,
        tags: &[String],
        text: &str,
        evidence: Option<JsonValue>,
    ) -> Result<(), String> {
        let cleaned = text.trim();
        if cleaned.is_empty() {
            return Ok(());
        }
        // Cross-process flock prevents concurrent swarms from interleaving or duplicating writes
        let lock_path = self
            .path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("locks/lessons.lock");
        let _lock = FileLock::exclusive(&lock_path, source)?;

        let existing = self.load_all();
        if existing.iter().any(|l| l.text == cleaned) {
            return Ok(());
        }

        let mut obj = JsonValue::from_pairs([
            ("created_at", JsonValue::from(unix_now())),
            ("source", JsonValue::from(source)),
            (
                "tags",
                JsonValue::array(tags.iter().map(|t| JsonValue::from(t.as_str())).collect()),
            ),
            ("text", JsonValue::from(cleaned)),
        ]);

        if let Some(e) = evidence {
            obj.insert("evidence", e);
        }
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|e| format!("failed opening {}: {e}", self.path.display()))?;
        writeln!(f, "{}", obj.to_json_string())
            .map_err(|e| format!("failed writing lesson: {e}"))?;
        Ok(())
    }

    pub fn load_all(&self) -> Vec<RepoLesson> {
        let Ok(raw) = fs::read_to_string(&self.path) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for line in raw.lines() {
            if let Ok(v) = json::parse(line) {
                if let Some(e) = v.get("evidence") {
                    let Some(files) = e.get("files").and_then(JsonValue::as_object) else {
                        continue;
                    };
                    let Some(root) = self.path.parent().and_then(Path::parent) else {
                        continue;
                    };
                    if files.is_empty()
                        || !files.iter().all(|(path, hash)| {
                            if crate::patch::sanitize_rel_path(path).as_deref() != Ok(path.as_str())
                            {
                                return false;
                            }
                            let full = root.join(path);
                            full.canonicalize().is_ok_and(|p| {
                                p.starts_with(root.canonicalize().unwrap_or_default())
                            }) && fs::read_to_string(full)
                                .is_ok_and(|s| Some(fingerprint(&s).as_str()) == hash.as_str())
                        })
                    {
                        continue;
                    }
                }
                let text = v
                    .get("text")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                if text.is_empty() {
                    continue;
                }
                let created_at = v.get("created_at").and_then(|x| x.as_u64()).unwrap_or(0);
                let source = v
                    .get("source")
                    .and_then(|x| x.as_str())
                    .unwrap_or("swarm")
                    .to_string();
                let tags = v
                    .get("tags")
                    .and_then(|x| x.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|t| t.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                out.push(RepoLesson {
                    created_at,
                    source,
                    tags,
                    text,
                });
            }
        }
        out
    }

    /// Retrieves top-K persistent repo lessons relevant to `task` (always prioritizing user-pinned notes).
    pub fn render_relevant(&self, task: &str, max_lessons: usize, max_chars: usize) -> String {
        let all = self.load_all();
        if all.is_empty() {
            return String::new();
        }
        let tokens: Vec<String> = task
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .map(|s| s.to_ascii_lowercase())
            .filter(|s| s.len() >= 3)
            .collect();

        let mut scored: Vec<(usize, &RepoLesson)> = all
            .iter()
            .map(|l| {
                let mut score = if l.source == "user" { 10 } else { 1 };
                let lower = l.text.to_ascii_lowercase();
                for t in &tokens {
                    if lower.contains(t)
                        || l.tags
                            .iter()
                            .any(|tag| tag.to_ascii_lowercase().contains(t))
                    {
                        score += 4;
                    }
                }
                (score, l)
            })
            .collect();

        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.created_at.cmp(&a.1.created_at))
        });

        let mut out = String::new();
        for (_, l) in scored
            .into_iter()
            .filter(|(score, _)| *score > 1)
            .take(max_lessons)
        {
            let line = format!("- [{}] {}\n", l.source, l.text);
            if out.len() + line.len() > max_chars {
                break;
            }
            out.push_str(&line);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratchpad_shares_peer_dead_ends_without_echoing_self() {
        let pad = SharedScratchpad::new();
        pad.post(
            Some(0),
            "run-1/worker-0",
            "dead_end",
            "foo() requires 3 args, not 2",
        );
        pad.post(
            Some(1),
            "run-1/worker-1",
            "discovery",
            "math.hpp declares sum_to_n(int)",
        );
        pad.post(
            None,
            "run-1/M1",
            "milestone_handoff",
            "M1 added RingBuf struct",
        );

        let for_w0 = pad.render_for_worker(0, 1000);
        assert!(!for_w0.contains("worker-0"));
        assert!(for_w0.contains("run-1/worker-1:discovery"));
        assert!(for_w0.contains("run-1/M1:milestone_handoff"));

        let for_w1 = pad.render_for_worker(1, 1000);
        assert!(for_w1.contains("run-1/worker-0:dead_end"));
        assert!(!for_w1.contains("worker-1"));
    }
}
