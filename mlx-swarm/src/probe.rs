//! Optional post-selection check. Neither a probe nor a second candidate can
//! promote a patch, provide repair feedback, or override an earlier veto.
use crate::{
    config::SwarmConfig,
    finalize::{OracleKind, VerifiedPatch},
    function::Function,
    intelligence::fingerprint,
    json::JsonValue as J,
    mlx::MlxClient,
    oracle,
    worktree::{self, WorktreeSandbox},
};
use std::{fs, io::Write, path::Path};

pub struct SpecProbe<'a> {
    pub task: &'a str,
    pub client: &'a MlxClient,
    pub peer: Option<VerifiedPatch>,
}

// Keep the Field-12 restrictions when checking the additional examples.
#[cfg(target_os = "macos")]
const CHECK: &str = r#"/usr/bin/env -i PATH=/opt/homebrew/bin:/usr/bin:/bin /usr/bin/sandbox-exec -D "WORK=$(pwd -P)" -p '(version 1)(allow default)(deny network*)(deny file-write*)(deny process-fork)(deny file-read* (subpath "/Users") (subpath "/Volumes") (subpath "/private/var/folders") (subpath "/private/tmp"))(allow file-read* (subpath (param "WORK")))' python3 -ISB .mlx_probe.py"#;
#[cfg(not(target_os = "macos"))]
const CHECK: &str = "python3 -ISB .mlx_probe.py";

fn run_python(
    cfg: &SwarmConfig,
    root: &Path,
    base: &str,
    diff: &str,
    input: &str,
    script: &str,
) -> Result<oracle::OracleResult, String> {
    cfg.execution.timeout(cfg.oracle_timeout_s)?;
    let wt = WorktreeSandbox::create_at_ref(root, "examples", base)?;
    worktree::apply_diff_to_repo(wt.dir(), diff)?;
    for (path, body) in [(".mlx_probe.py", script), (".mlx_probe.json", input)] {
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(wt.dir().join(path))
            .and_then(|mut f| f.write_all(body.as_bytes()))
            .map_err(|e| e.to_string())?;
    }
    oracle::run_oracle(
        wt.dir(),
        CHECK,
        cfg.execution.timeout(cfg.oracle_timeout_s.min(5))?,
    )
}

/// One diagnostic replay for a known standalone visible test. The result
/// cannot satisfy a check. Never substitute an arbitrary custom oracle.
pub(crate) fn trace_failure(
    cfg: &SwarmConfig,
    root: &Path,
    base: &str,
    diff: &str,
    paths: &[String],
    result: &oracle::OracleResult,
) -> Option<String> {
    let cmd = result.command.as_str();
    let restricted = CHECK.strip_suffix("python3 -ISB .mlx_probe.py")?;
    if result.exit_code != 1
        || !result
            .raw_output
            .lines()
            .any(|line| line.starts_with("AssertionError"))
        || !(matches!(
            cmd,
            "python3 -B test_visible.py" | "python3 -ESB test_visible.py"
        ) || cmd == format!("{restricted}python3 -ESB test_visible.py"))
        || paths
            .iter()
            .any(|p| !p.ends_with(".py") || crate::finalize::is_test(p))
    {
        return None;
    }
    let input = J::array(paths.iter().cloned().map(J::from).collect()).to_json_string();
    let traced = run_python(
        cfg,
        root,
        base,
        diff,
        &input,
        include_str!("retry_trace.py"),
    )
    .ok()?;
    let values = traced
        .raw_output
        .trim()
        .strip_prefix("mlx_calls=")
        .filter(|v| traced.passed && v.len() <= 768);
    cfg.execution.event(
        "retry_trace",
        J::from_pairs([
            ("diff_id", fingerprint(diff).into()),
            ("available", values.is_some().into()),
            ("duration_ms", traced.duration_ms.into()),
        ]),
    );
    values.map(|s| format!("\nRecent calls (bounded argument and return summaries): {s}"))
}

fn evaluate(
    cfg: &SwarmConfig,
    root: &Path,
    base: &str,
    diff: &str,
    input: &str,
) -> Result<bool, String> {
    let result = run_python(cfg, root, base, diff, input, include_str!("spec_probe.py"))?;
    match (result.passed, result.raw_output.trim()) {
        (true, "mlx_probe_match") => Ok(true),
        (true, "mlx_probe_mismatch") => Ok(false),
        _ => Err("inconclusive example run".into()),
    }
}

impl SpecProbe<'_> {
    pub(crate) fn review(
        &self,
        cfg: &SwarmConfig,
        root: &Path,
        base: &str,
        winner: &VerifiedPatch,
    ) -> Option<&'static str> {
        let mut peer_id = None;
        let mut examples_id = None;
        let mut assess = || -> Result<(), &'static str> {
            let [path] = winner.changed_paths.as_slice() else {
                return Err("probe_unsupported");
            };
            if !path.ends_with(".py")
                || crate::finalize::is_test(path)
                || winner.oracle_kind != OracleKind::TestsPassed
            {
                return Err("probe_unsupported");
            }
            // Extract the signature on the original tree before applying any diff.
            let site = {
                let wt = WorktreeSandbox::create_at_ref(root, "signature", base)
                    .map_err(|_| "probe_unavailable")?;
                let file = wt.dir().join(path);
                if file.is_symlink() {
                    return Err("probe_unsupported");
                }
                let source = fs::read_to_string(file).map_err(|_| "probe_unsupported")?;
                Function::locate(path, self.task, &source).map_err(|_| "probe_unsupported")?
            };
            if !site.top_level || !site.signature.starts_with("def ") {
                return Err("probe_unsupported");
            }
            let data = self
                .client
                .spec_examples(self.task, &site.signature)
                .map_err(|_| "probe_unavailable")?;
            if data.len() > 16 * 1024 {
                return Err("probe_inconclusive");
            }
            examples_id = Some(fingerprint(&data));
            let input = J::array(vec![path.as_str().into(), site.name.into(), data.into()])
                .to_json_string();
            let run = |diff: &str| {
                evaluate(cfg, root, base, diff, &input).map_err(|_| "probe_inconclusive")
            };
            let matches = run(&winner.diff)?;
            if let Some(peer) = self.peer.as_ref().filter(|p| {
                p.diff != winner.diff
                    && p.base_tree_hash == winner.base_tree_hash
                    && p.changed_paths == winner.changed_paths
                    && p.oracle_kind == OracleKind::TestsPassed
            }) {
                peer_id = Some(fingerprint(&peer.diff));
                if run(&peer.diff)? != matches {
                    return Err("probe_disagreement");
                }
            }
            if matches {
                Ok(())
            } else {
                Err("probe_mismatch")
            }
        };
        let reason = assess().err();
        cfg.execution.event(
            "spec_probe",
            J::from_pairs([
                ("diff_id", fingerprint(&winner.diff).into()),
                ("peer_diff_id", peer_id.map(J::from).unwrap_or(J::Null)),
                ("examples_id", examples_id.map(J::from).unwrap_or(J::Null)),
                ("reason", reason.unwrap_or("passed").into()),
            ]),
        );
        reason
    }
}
