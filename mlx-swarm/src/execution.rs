//! One run-wide budget and evidence stream shared by every role, tier and milestone.
use crate::{custody, json::JsonValue as J, swarm::SwarmOutcome};
use std::{path::Path, sync::Mutex, time::Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Strategy {
    #[default]
    Legacy,
    Single,
    Fixed,
    Adaptive,
}

impl std::str::FromStr for Strategy {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "legacy" => Ok(Self::Legacy),
            "single" => Ok(Self::Single),
            "fixed" => Ok(Self::Fixed),
            "adaptive" => Ok(Self::Adaptive),
            _ => Err(format!(
                "unknown strategy {s} (legacy|single|fixed|adaptive)"
            )),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Limits {
    pub seconds: u64,
    pub tokens: usize,
    pub memory_mb: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CandidateLineage {
    pub candidate_rev: String,
    pub parent_rev: Option<String>,
    pub base_tree: String,
    pub patch_sha256: String,
}

impl CandidateLineage {
    pub fn stamp(&self, fields: &mut J) {
        fields.insert("candidate_rev", self.candidate_rev.as_str().into());
        if let Some(ref parent) = self.parent_rev {
            fields.insert("parent_rev", parent.as_str().into());
        }
        fields.insert("base_tree", self.base_tree.as_str().into());
        fields.insert("patch_sha256", self.patch_sha256.as_str().into());
    }
}

#[derive(Debug, Default)]
struct Usage {
    charged: usize,
    completion: u64,
    prompt: u64,
    cached: u64,
    peak_mb: Option<u64>,
    next_rev: usize,
    events: Vec<J>,
}

/// One row of the run's stage report (`stage | ran | fell back | reason`). Reasons are
/// fixed identifiers, never free text, so a run's degradation is machine-readable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageRow {
    pub name: &'static str,
    pub ran: bool,
    pub fell_back: bool,
    pub reason: &'static str,
}

#[derive(Debug)]
pub struct Execution {
    start: Instant,
    limits: Limits,
    usage: Mutex<Usage>,
    stages: Mutex<Vec<StageRow>>,
}

impl Default for Execution {
    fn default() -> Self {
        Self::new(Limits::default())
    }
}

impl Execution {
    pub fn new(limits: Limits) -> Self {
        Self {
            start: Instant::now(),
            limits,
            usage: Default::default(),
            stages: Mutex::new(Vec::new()),
        }
    }

    /// Record how a pipeline stage went. One row per stage name: recording a stage
    /// again replaces its row, keeping first-recorded order stable.
    pub fn stage(&self, name: &'static str, ran: bool, fell_back: bool, reason: &'static str) {
        let mut stages = self.stages.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(row) = stages.iter_mut().find(|row| row.name == name) {
            *row = StageRow {
                name,
                ran,
                fell_back,
                reason,
            };
            return;
        }
        stages.push(StageRow {
            name,
            ran,
            fell_back,
            reason,
        });
    }

    pub fn stages(&self) -> Vec<StageRow> {
        self.stages
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// The stage report as a compact JSON array string, for the blackboard runs row.
    pub fn stages_json(&self) -> String {
        self.stages_field().to_json_string()
    }

    fn stages_field(&self) -> J {
        J::array(
            self.stages()
                .iter()
                .map(|row| {
                    J::from_pairs([
                        ("stage", row.name.into()),
                        ("ran", row.ran.into()),
                        ("fell_back", row.fell_back.into()),
                        ("reason", row.reason.into()),
                    ])
                })
                .collect(),
        )
    }

    pub fn next_candidate_rev(&self) -> String {
        let mut u = self.usage.lock().unwrap();
        u.next_rev += 1;
        format!("c{}", u.next_rev)
    }

    pub fn event(&self, kind: &str, mut fields: J) {
        fields.insert("event", kind.into());
        fields.insert("ms", (self.start.elapsed().as_millis() as u64).into());
        self.usage.lock().unwrap().events.push(fields);
    }

    /// The run-relative instant now, for recording when something actually started.
    pub fn now_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    // A scheduling boundary, not a machine-wide allocation limit. Recheck after waiting
    // for the MLX endpoint lock and before applying any approved patch.
    pub fn timeout(&self, requested: u64) -> Result<u64, String> {
        let used = host_memory_mb();
        let mut u = self.usage.lock().unwrap();
        u.peak_mb = u.peak_mb.max(used);
        if self.limits.memory_mb > 0 {
            let used = used.ok_or("cannot measure host memory for --memory-mb")?;
            if used >= self.limits.memory_mb {
                return Err(format!("memory budget reached ({used} MiB in use)"));
            }
        }
        if self.limits.seconds == 0 {
            return Ok(requested);
        }
        let left = self
            .limits
            .seconds
            .saturating_sub(self.start.elapsed().as_secs());
        if left == 0 {
            return Err("wall-clock budget exhausted".into());
        }
        Ok(requested.min(left))
    }

    /// Near a user-selected ceiling avoid overlapping compiler worktrees.
    pub fn under_pressure(&self) -> bool {
        self.limits.memory_mb > 0
            && host_memory_mb().is_none_or(|mb| mb.saturating_add(1024) >= self.limits.memory_mb)
    }

    pub fn reserve(&self, requested: usize) -> Result<usize, String> {
        let mut u = self.usage.lock().unwrap();
        let allowed = if self.limits.tokens == 0 {
            requested
        } else {
            requested.min(self.limits.tokens.saturating_sub(u.charged))
        };
        if allowed == 0 {
            return Err("completion token budget exhausted".into());
        }
        u.charged += allowed;
        Ok(allowed)
    }

    // Unknown usage (including failed requests) retains the entire reservation.
    pub fn settle(&self, reserved: usize, usage: Option<&J>) -> Result<(), String> {
        let read = |key| usage?.get(key)?.as_u64();
        let mut u = self.usage.lock().unwrap();
        u.prompt += read("prompt_tokens").unwrap_or(0);
        u.cached += usage
            .and_then(|v| {
                v.get("prompt_tokens_details")?
                    .get("cached_tokens")?
                    .as_u64()
            })
            .unwrap_or(0);
        if let Some(n) = read("completion_tokens") {
            u.completion += n;
            u.charged = u.charged - reserved + n as usize;
            if self.limits.tokens > 0 && n > reserved as u64 {
                return Err("MLX exceeded completion reservation".into());
            }
        }
        Ok(())
    }

    pub fn report(
        &self,
        root: &Path,
        id: &str,
        strategy: Strategy,
        result: &Result<SwarmOutcome, String>,
    ) -> Result<(), String> {
        let u = self.usage.lock().unwrap();
        let mut obj = J::from_pairs([
            ("id", id.into()),
            ("strategy", format!("{strategy:?}").into()),
            ("seconds", self.start.elapsed().as_secs_f64().into()),
            (
                "limits",
                J::from_pairs([
                    ("seconds", self.limits.seconds.into()),
                    ("tokens", self.limits.tokens.into()),
                    ("memory_mb", self.limits.memory_mb.into()),
                ]),
            ),
            ("prompt_tokens", u.prompt.into()),
            ("cached_tokens", u.cached.into()),
            ("completion_tokens", u.completion.into()),
            ("charged_tokens", u.charged.into()),
            (
                "peak_host_used_mb",
                u.peak_mb.map(J::from).unwrap_or(J::Null),
            ),
            ("solved", result.as_ref().is_ok_and(|o| o.solved).into()),
            ("applied", result.as_ref().is_ok_and(|o| o.applied).into()),
            ("events", J::array(u.events.clone())),
            ("stages", self.stages_field()),
        ]);
        match result {
            Ok(out) => {
                obj.insert("base_tree", out.base_tree_hash.clone().into());
                if let Some(ref rev) = out.candidate_rev {
                    obj.insert("candidate_rev", rev.as_str().into());
                }
                if let Some(ref sha) = out.patch_sha256 {
                    obj.insert("patch_sha256", sha.as_str().into());
                }
                obj.insert("audit", out.audit.label().into());
                obj.insert("winner", out.winner_id.map(J::from).unwrap_or(J::Null));
                obj.insert("merge", format!("{:?}", out.merge_decision).into());
                obj.insert(
                    "pins",
                    J::array(out.pin_violations.iter().cloned().map(J::from).collect()),
                );
            }
            Err(e) => obj.insert("error", e.clone().into()),
        }
        custody::atomic_write(
            &root.join(format!(".mlx-swarm/reports/{id}.json")),
            obj.to_json_pretty().as_bytes(),
        )
    }
}

#[cfg(target_os = "macos")]
fn host_memory_mb() -> Option<u64> {
    let output = std::process::Command::new("/usr/bin/vm_stat")
        .output()
        .ok()?;
    let s = std::str::from_utf8(&output.stdout).ok()?;
    let size: u64 = s
        .split_once("page size of ")?
        .1
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let pages = |name: &str| {
        s.lines()
            .find_map(|l| l.strip_prefix(name))?
            .trim()
            .trim_end_matches('.')
            .parse::<u64>()
            .ok()
    };
    Some(
        (pages("Pages wired down:")?
            + pages("Pages occupied by compressor:")?
            + pages("Anonymous pages:")?)
            * size
            / 1048576,
    )
}

#[cfg(not(target_os = "macos"))]
fn host_memory_mb() -> Option<u64> {
    let s = std::fs::read_to_string("/proc/meminfo").ok()?;
    let kb = |name: &str| {
        s.lines()
            .find_map(|l| l.strip_prefix(name))?
            .split_whitespace()
            .next()?
            .parse::<u64>()
            .ok()
    };
    Some((kb("MemTotal:")? - kb("MemAvailable:")?) / 1024)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deadline_cannot_restart_with_a_new_stage() {
        let mut e = Execution::new(Limits {
            seconds: 2,
            ..Default::default()
        });
        assert_eq!(e.timeout(60), Ok(2));
        e.start -= std::time::Duration::from_secs(3);
        assert!(e.timeout(1).is_err());
    }

    #[test]
    fn overlapping_reservations_refund_only_known_usage() {
        let e = Execution::new(Limits {
            tokens: 100,
            ..Default::default()
        });
        assert_eq!(e.reserve(60), Ok(60));
        assert_eq!(e.reserve(60), Ok(40));
        assert!(e.reserve(1).is_err());
        e.settle(40, None).unwrap();
        e.settle(
            60,
            Some(&J::from_pairs([("completion_tokens", 20usize.into())])),
        )
        .unwrap();
        assert_eq!(e.reserve(100), Ok(40));
        assert!(e.reserve(1).is_err());
    }

    #[test]
    fn stage_rows_replace_by_name_and_keep_first_recorded_order() {
        let e = Execution::default();
        e.stage("auditor", true, false, "ok");
        e.stage("planner", false, false, "disabled");
        e.stage("auditor", true, true, "unavailable");
        assert_eq!(
            e.stages(),
            vec![
                StageRow {
                    name: "auditor",
                    ran: true,
                    fell_back: true,
                    reason: "unavailable"
                },
                StageRow {
                    name: "planner",
                    ran: false,
                    fell_back: false,
                    reason: "disabled"
                },
            ]
        );
    }
}
