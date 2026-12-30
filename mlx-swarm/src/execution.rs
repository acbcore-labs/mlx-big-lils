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

#[derive(Debug, Default)]
struct Usage {
    charged: usize,
    completion: u64,
    prompt: u64,
    cached: u64,
    peak_mb: Option<u64>,
    start_swap_mb: Option<u64>,
    events: Vec<J>,
    jev_calls: usize,
    jev_stopped: bool,
    missing_prompt: bool,
    missing_cached: bool,
    missing_completion: bool,
}

#[derive(Debug)]
pub struct Execution {
    start: Instant,
    limits: Limits,
    usage: Mutex<Usage>,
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
        }
    }

    pub fn event(&self, kind: &str, mut fields: J) {
        fields.insert("event", kind.into());
        fields.insert("ms", (self.start.elapsed().as_millis() as u64).into());
        self.usage.lock().unwrap().events.push(fields);
    }

    pub fn preflight_swap(&self, limit: Option<u64>) -> Result<(), String> {
        let used = swap_used_mb();
        self.usage.lock().unwrap().start_swap_mb = used;
        if let Some(mb) = used.filter(|mb| *mb >= 4096) {
            eprintln!("Warning: {mb} MiB of swap in use. Close memory-heavy applications before running MLX.");
        }
        check_swap(used, limit)
    }

    /// Shared by every worker, replan and milestone. Leave the last two calls
    /// for the selected patch and a possible post-veto repair.
    pub(crate) fn admit_jev(
        &self,
        max: usize,
        timeout_ms: u64,
        safety: bool,
    ) -> Result<u64, &'static str> {
        let mut u = self.usage.lock().unwrap();
        if u.jev_stopped {
            return Err("circuit_open");
        }
        if u.jev_calls >= if safety { max } else { max.saturating_sub(2) } {
            return Err("call_limit");
        }
        if self.limits.seconds != 0 {
            let remaining = self
                .limits
                .seconds
                .saturating_mul(1000)
                .saturating_sub(self.start.elapsed().as_millis() as u64);
            if remaining < timeout_ms.saturating_add(1000) {
                return Err("deadline");
            }
        }
        u.jev_calls += 1;
        Ok(timeout_ms)
    }

    pub(crate) fn stop_jev(&self) {
        self.usage.lock().unwrap().jev_stopped = true;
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
        u.missing_prompt |= read("prompt_tokens").is_none();
        u.missing_cached |= usage
            .and_then(|v| {
                v.get("prompt_tokens_details")?
                    .get("cached_tokens")?
                    .as_u64()
            })
            .is_none();
        u.missing_completion |= read("completion_tokens").is_none();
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
        let end_swap_mb = swap_used_mb();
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
            ("schema", 2usize.into()),
            // Keep integration_review and decision adjacent at the end of the receipt.
            (
                "swap_used_mb",
                J::from_pairs([
                    ("start", u.start_swap_mb.map(J::from).unwrap_or(J::Null)),
                    ("end", end_swap_mb.map(J::from).unwrap_or(J::Null)),
                ]),
            ),
            ("jev_calls", u.jev_calls.into()),
            ("jev_circuit_open", u.jev_stopped.into()),
            ("prompt_complete", (!u.missing_prompt).into()),
            ("cache_complete", (!u.missing_cached).into()),
            ("completion_complete", (!u.missing_completion).into()),
            ("prompt_tokens", u.prompt.into()),
            ("cached_tokens", u.cached.into()),
            ("completion_tokens", u.completion.into()),
            ("charged_tokens", u.charged.into()),
            (
                "peak_host_used_mb",
                u.peak_mb.map(J::from).unwrap_or(J::Null),
            ),
            (
                "verdict",
                result
                    .as_ref()
                    .map_or("rejected", |o| o.verdict.label())
                    .into(),
            ),
            ("solved", result.as_ref().is_ok_and(|o| o.solved).into()),
            ("applied", result.as_ref().is_ok_and(|o| o.applied).into()),
            ("events", J::array(u.events.clone())),
        ]);
        match result {
            Ok(out) => {
                obj.insert("base_tree", out.base_tree_hash.clone().into());
                obj.insert("audit", out.audit.label().into());
                obj.insert("jev_cost_usd", out.jev_cost_usd.into());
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

fn check_swap(used: Option<u64>, limit: Option<u64>) -> Result<(), String> {
    if let Some(max) = limit {
        let used = used.ok_or("cannot measure swap for --max-swap-mb")?;
        if used >= max {
            return Err(format!(
                "swap limit reached ({used} MiB used, limit {max} MiB)"
            ));
        }
    }
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
fn parse_swap(raw: &str) -> Option<u64> {
    let value = raw
        .split_once("used")?
        .1
        .trim_start()
        .strip_prefix('=')?
        .split_whitespace()
        .next()?;
    let scale = match value.as_bytes().last()? {
        b'K' => 1.0 / 1024.0,
        b'M' => 1.0,
        b'G' => 1024.0,
        _ => return None,
    };
    let mb = value[..value.len() - 1].parse::<f64>().ok()? * scale;
    (mb.is_finite() && mb >= 0.0).then_some(mb as u64)
}

#[cfg(target_os = "macos")]
fn swap_used_mb() -> Option<u64> {
    let output = std::process::Command::new("/usr/sbin/sysctl")
        .arg("vm.swapusage")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_swap(std::str::from_utf8(&output.stdout).ok()?)
}

#[cfg(not(target_os = "macos"))]
fn swap_used_mb() -> Option<u64> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    let kb = |name: &str| {
        info.lines()
            .find_map(|s| s.strip_prefix(name))?
            .split_whitespace()
            .next()?
            .parse::<u64>()
            .ok()
    };
    Some(kb("SwapTotal:")?.checked_sub(kb("SwapFree:")?)? / 1024)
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
    fn swap_is_used_memory_and_explicit_guards_fail_closed() {
        let used = parse_swap(
            "vm.swapusage: total = 8192.00M  used = 4096.75M  free = 4095.25M  (encrypted)",
        );
        assert_eq!(used, Some(4096));
        assert_eq!(parse_swap("used = 1.5G"), Some(1536));
        assert_eq!(parse_swap("used = NaNM"), None);
        assert!(check_swap(used, Some(4096)).is_err());
        assert!(check_swap(None, Some(4096)).is_err());
        assert!(check_swap(used, Some(4097)).is_ok());
        assert!(check_swap(None, None).is_ok());
    }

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
}
