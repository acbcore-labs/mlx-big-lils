//! Prompt admission is separate from run-wide completion accounting.
//! One token per UTF-8 byte is a conservative content estimate for validated
//! byte-fallback profiles. Chat framing has a separate safety reserve.
use crate::json::JsonValue as J;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Profile {
    #[default]
    Auto,
    Legacy,
    Compact,
    Standard,
}
impl std::str::FromStr for Profile {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "legacy" => Ok(Self::Legacy),
            "compact" => Ok(Self::Compact),
            "standard" => Ok(Self::Standard),
            "auto" => Ok(Self::Auto),
            _ => Err(format!("unknown profile {s}")),
        }
    }
}
impl Profile {
    pub fn resolve(self, model: &str) -> Self {
        if self != Self::Auto {
            return self;
        }
        match model
            .rsplit('/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str()
        {
            "qwen3.5-2b-mlx-4bit" => Self::Compact,
            "qwen3.5-9b-mlx-4bit" | "gemma-4-12b-it-4bit" => Self::Standard,
            _ => Self::Legacy,
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct Policies {
    pub evidence: &'static str,
    pub planning: &'static str,
    pub bounded: bool,
    pub recovery: bool,
    pub clean_retry: bool,
    pub verified: bool,
    pub fast: Profile,
    pub deep: Profile,
    pub fast_window: usize,
    pub deep_window: usize,
}
impl Default for Policies {
    fn default() -> Self {
        Self {
            evidence: "default",
            planning: "auto",
            bounded: true,
            recovery: false,
            clean_retry: false,
            verified: false,
            fast: Profile::Auto,
            deep: Profile::Auto,
            fast_window: 8192,
            deep_window: 16384,
        }
    }
}
impl Policies {
    pub const KEYS: [&'static str; 9] = [
        "evidence_policy",
        "planning_policy",
        "context_policy",
        "recovery_policy",
        "handoff_policy",
        "fast_profile",
        "deep_profile",
        "fast_context_tokens",
        "deep_context_tokens",
    ];
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        let toggle = |active: &str| {
            if value == active {
                Ok(true)
            } else if value == "legacy" {
                Ok(false)
            } else {
                Err(format!("invalid {key}: {value}"))
            }
        };
        let window = || {
            value
                .parse::<usize>()
                .ok()
                .filter(|n| *n > 512)
                .ok_or_else(|| format!("{key} must be an integer above 512"))
        };
        match key {
            "evidence_policy" => {
                self.evidence = ["default", "map", "diagnostic", "repository"]
                    .into_iter()
                    .find(|v| *v == value)
                    .ok_or("invalid evidence policy")?
            }
            "planning_policy" => {
                self.planning = ["auto", "direct", "existing", "grounded"]
                    .into_iter()
                    .find(|v| *v == value)
                    .ok_or("invalid planning policy")?
            }
            "context_policy" => self.bounded = toggle("bounded")?,
            "recovery_policy" => {
                self.recovery = value == "clean" || toggle("bounded")?;
                self.clean_retry = value == "clean";
            }
            "handoff_policy" => self.verified = toggle("verified")?,
            "fast_profile" => self.fast = value.parse()?,
            "deep_profile" => self.deep = value.parse()?,
            "fast_context_tokens" => self.fast_window = window()?,
            "deep_context_tokens" => self.deep_window = window()?,
            _ => return Err(format!("unknown policy {key}")),
        }
        Ok(())
    }
    pub fn report(self) -> J {
        J::from_pairs([
            ("evidence_policy", self.evidence.into()),
            ("planning_policy", self.planning.into()),
            (
                "context_policy",
                if self.bounded { "bounded" } else { "legacy" }.into(),
            ),
            (
                "recovery_policy",
                if self.clean_retry {
                    "clean"
                } else if self.recovery {
                    "bounded"
                } else {
                    "legacy"
                }
                .into(),
            ),
            (
                "handoff_policy",
                if self.verified { "verified" } else { "legacy" }.into(),
            ),
            (
                "fast_profile",
                format!("{:?}", self.fast).to_lowercase().into(),
            ),
            (
                "deep_profile",
                format!("{:?}", self.deep).to_lowercase().into(),
            ),
            ("fast_context_tokens", self.fast_window.into()),
            ("deep_context_tokens", self.deep_window.into()),
        ])
    }
    pub fn policy(self, fast: bool, model: &str) -> ContextPolicy {
        let (profile, window) = if fast {
            (self.fast, self.fast_window)
        } else {
            (self.deep, self.deep_window)
        };
        let resolved = if profile == Profile::Auto && !self.bounded {
            Profile::Legacy
        } else {
            profile.resolve(model)
        };
        ContextPolicy {
            profile: resolved,
            window: self.bounded.then_some(window),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ContextPolicy {
    pub profile: Profile,
    pub window: Option<usize>,
}
#[derive(Clone, Copy, Debug)]
pub struct ContextBudget {
    pub window: usize,
    pub reserve: usize,
    pub output: usize,
    pub available: usize,
}
impl ContextBudget {
    pub fn new(window: usize, output: usize) -> Self {
        let reserve = window.div_ceil(10).max(512);
        Self {
            window,
            reserve,
            output,
            available: window.saturating_sub(output).saturating_sub(reserve),
        }
    }
}
pub struct ContextSection {
    name: &'static str,
    text: String,
    system: bool,
    priority: u8,
    required: bool,
}
impl ContextSection {
    pub fn system(name: &'static str, text: impl Into<String>, priority: u8) -> Self {
        Self {
            name,
            text: text.into(),
            system: true,
            priority,
            required: priority <= 2,
        }
    }
    /// Prefer test evidence over maps, but leave the task, target and
    /// current repair diagnostic intact under a small window.
    pub fn evidence(name: &'static str, text: String) -> Self {
        Self {
            required: false,
            ..Self::system(name, text, 1)
        }
    }
    pub fn user(name: &'static str, text: impl Into<String>, priority: u8) -> Self {
        Self {
            name,
            text: text.into(),
            system: false,
            priority,
            required: priority <= 2,
        }
    }
}
#[derive(Default)]
pub struct PreparedPrompt {
    pub system: String,
    pub user: String,
    pub sections: Vec<J>,
    pub budget: Option<ContextBudget>,
}
impl ContextPolicy {
    pub fn prepare(self, parts: Vec<ContextSection>, output: usize) -> PreparedPrompt {
        let budget = self.window.map(|w| ContextBudget::new(w, output));
        let mut prompt = PreparedPrompt {
            budget,
            ..Default::default()
        };
        let mandatory = |system| {
            parts
                .iter()
                .filter(|s| s.required && s.system == system)
                .map(|s| s.text.len())
                .sum::<usize>()
        };
        let required_user = mandatory(false);
        // Leave stable room for the next diagnostic and prior diff, where possible.
        let dynamic = if parts.iter().any(|p| p.name == "strategy") {
            required_user.max(3584)
        } else {
            required_user
        };
        let available = budget.map_or(usize::MAX, |b| b.available);
        let optional = available.saturating_sub(mandatory(true) + required_user);
        let mut left = optional;
        let mut sizes = vec![0; parts.len()];
        let mut reasons = vec!["none"; parts.len()];
        for priority in [1, 3, 4, 5] {
            if priority == 3 {
                left = left.saturating_sub(dynamic - required_user);
            }
            if priority == 5 {
                left = optional - sizes.iter().sum::<usize>();
            }
            for (i, s) in parts
                .iter()
                .enumerate()
                .filter(|(_, s)| !s.required && s.priority == priority)
            {
                let cap = match (self.profile, s.name) {
                    (Profile::Compact, "map") => 1200,
                    (Profile::Compact, "lsp") => 384,
                    (Profile::Compact, "peers") => 240,
                    (_, "lsp") if budget.is_some() => 2048,
                    _ => usize::MAX,
                };
                let bytes = s.text.len().min(left).min(cap);
                // Optional evidence is already relevance ordered. Keep whole lines.
                sizes[i] = if bytes == s.text.len() {
                    bytes
                } else {
                    s.text.as_bytes()[..bytes]
                        .iter()
                        .rposition(|b| *b == b'\n')
                        .map_or(0, |p| p + 1)
                };
                if sizes[i] < s.text.len() {
                    reasons[i] = if cap < left {
                        "profile_limit"
                    } else {
                        "input_capacity"
                    };
                }
                left -= sizes[i];
            }
        }
        for ((s, size), reason) in parts.into_iter().zip(sizes).zip(reasons) {
            let n = if s.required { s.text.len() } else { size };
            let target = if s.system {
                &mut prompt.system
            } else {
                &mut prompt.user
            };
            target.push_str(&s.text[..n]);
            prompt.sections.push(J::from_pairs([
                ("name", s.name.into()),
                ("input_bytes", s.text.len().into()),
                ("estimated_tokens", n.into()),
                ("reduction", reason.into()),
            ]));
        }
        prompt
    }
}

impl PreparedPrompt {
    pub fn estimate(&self) -> usize {
        self.system.len() + self.user.len()
    }
    pub fn fits(&self) -> bool {
        self.budget.is_none_or(|b| {
            b.output <= b.window.saturating_sub(b.reserve) && self.estimate() <= b.available
        })
    }
}

/// Prefer complete hunks in files and locations mentioned in the diagnostic.
pub fn prior_hunks(diff: &str, diagnostic: &str, limit: usize) -> String {
    if diff.len() <= limit {
        return diff.into();
    }
    let mut file = "";
    let mut hunks = Vec::new();
    let mut score = 0;
    let mut body = String::new();
    for line in diff.lines() {
        if line.starts_with("diff --git ") || line.starts_with("@@ ") {
            if !body.is_empty() {
                hunks.push((score, std::mem::take(&mut body)));
            }
            if let Some(path) = line
                .strip_prefix("diff --git a/")
                .and_then(|s| s.split_once(" b/"))
            {
                file = path.1;
            }
            score = if !file.is_empty() && diagnostic.contains(file) {
                10
            } else {
                0
            };
            body = format!("File: {file}\n");
        }
        if line.starts_with('+') || line.starts_with("@@ ") {
            score += line
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .filter(|s| s.len() > 3 && diagnostic.contains(s))
                .take(3)
                .count();
        }
        body.push_str(line);
        body.push('\n');
    }
    hunks.push((score, body));
    hunks.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
    let mut result = String::from("[prior diff reduced]\n");
    for (_, body) in hunks {
        if result.len() + body.len() <= limit {
            result.push_str(&body)
        } else if result.len() < limit / 2 {
            for line in body.lines().filter(|s| {
                s.starts_with('+')
                    || s.starts_with('-')
                    || s.starts_with("@@")
                    || s.starts_with("File:")
            }) {
                if result.len() + line.len() < limit {
                    result.push_str(line);
                    result.push('\n');
                }
            }
        }
    }
    result.truncate(limit.min(result.len()));
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use ContextSection as S;
    #[test]
    fn admission_does_not_cut_mandatory_material() {
        let p = ContextPolicy {
            window: Some(1024),
            profile: Profile::Compact,
        };
        let data = "💡".repeat(100);
        for n in 0..=220 {
            let req = p.prepare(
                vec![
                    S::system("source", &data, 1),
                    S::user("contract", "x".repeat(n), 0),
                    S::user("map", "測試\n".repeat(80), 3),
                ],
                12,
            );
            assert!(req.system == data && req.user.starts_with(&"x".repeat(n)));
            assert_eq!(req.fits(), n <= 100);
            assert!(!req.fits() || req.estimate() + 512 + 12 <= 1024);
        }
        assert!(!p.prepare(vec![], 513).fits());
    }
    #[test]
    fn preserve_prefix_and_prefer_dependencies_over_notes() {
        let p = ContextPolicy {
            window: Some(8192),
            profile: Profile::Standard,
        };
        let build = |n| {
            p.prepare(
                vec![
                    S::system("lessons", "optional\n".repeat(1000), 4),
                    S::system("map", "dependency\n".repeat(900), 3),
                    S::system("source", "fn important(){}", 1),
                    S::user("strategy", "retry", 0),
                    S::user("peers", "peers\n".repeat(500), 5),
                    S::user("diagnostic", "x".repeat(n), 2),
                ],
                1500,
            )
        };
        let one = build(0);
        let two = build(1500);
        assert!(one.fits() && two.fits());
        assert_eq!(one.system, two.system);
        assert!(two.system.contains("dependency") && !two.system.contains("optional"));
        assert!(two.user.ends_with(&"x".repeat(1500)));
    }
    #[test]
    fn explicit_profiles_work_on_either_endpoint() {
        let mut p = Policies::default();
        let name = "mlx-community/Qwen3.5-2B-MLX-4bit";
        assert_eq!(p.policy(false, name).window, Some(16384));
        p.set("context_policy", "legacy").unwrap();
        assert_eq!(p.policy(false, name).profile, Profile::Legacy);
        p.set("context_policy", "bounded").unwrap();
        assert_eq!(p.policy(false, name).profile, Profile::Compact);
        assert_eq!(p.policy(true, "other").profile, Profile::Legacy);
        p.set("deep_profile", "compact").unwrap();
        let cfg = p.policy(false, "default_model");
        let req = cfg.prepare(
            vec![
                S::system("map", "x\n".repeat(4000), 3),
                S::user("peers", "y\n".repeat(900), 5),
            ],
            512,
        );
        assert_eq!(req.system.len(), 1200);
        assert_eq!(req.user.len(), 240);
        assert!(p.set("deep_context_tokens", "0").is_err());
        assert!(p.set("fast_profile", "fake").is_err());
    }
    #[test]
    fn tests_displace_maps_but_never_the_original_task_or_source() {
        let p = ContextPolicy {
            window: Some(1024),
            profile: Profile::Standard,
        };
        let req = p.prepare(
            vec![
                S::system("contract", "unaltered", 0),
                S::system("map", "map\n".repeat(100), 3),
                S::evidence("visible_tests", "check\n".repeat(100)),
                S::system("source", "字".repeat(100), 1),
            ],
            128,
        );
        assert!(req.fits() && req.system.starts_with("unalteredcheck\n"));
        assert!(req.system.ends_with(&"字".repeat(100)));
        assert!(!req.system.contains("map"));
    }

    #[test]
    fn evidence_and_planning_policies_are_validated_and_reported() {
        let mut p = Policies::default();
        assert_eq!(p.evidence, "default");
        assert_eq!(p.planning, "auto");
        assert!(Policies::KEYS.contains(&"evidence_policy"));
        assert!(Policies::KEYS.contains(&"planning_policy"));
        assert_eq!(
            p.report().get("evidence_policy").and_then(J::as_str),
            Some("default")
        );
        assert_eq!(
            p.report().get("planning_policy").and_then(J::as_str),
            Some("auto")
        );
        for value in ["default", "map", "diagnostic", "repository"] {
            p.set("evidence_policy", value).unwrap();
            assert_eq!(p.evidence, value);
            assert_eq!(
                p.report().get("evidence_policy").and_then(J::as_str),
                Some(value)
            );
        }
        assert!(p.set("evidence_policy", "full").is_err());
        for value in ["auto", "direct", "existing", "grounded"] {
            p.set("planning_policy", value).unwrap();
            assert_eq!(p.planning, value);
            assert_eq!(
                p.report().get("planning_policy").and_then(J::as_str),
                Some(value)
            );
        }
        assert!(p.set("planning_policy", "planner").is_err());
    }

    #[test]
    fn diff_selection_prefers_later_relevant_file() {
        let diff=format!("diff --git a/a b/a\n@@ old\n{}diff --git a/b.rs b/b.rs\n@@ caller\n+reject_absent();\n","+noise\n".repeat(500));
        let result = prior_hunks(&diff, "b.rs:4 reject_absent", 140);
        assert!(result.contains("+reject_absent();") && result.len() <= 140);
    }
}
