//! Keep generated test evidence separate from production edits and the trusted oracle.
use crate::{
    cartographer::RepoGraph,
    config::SwarmConfig,
    execution::CandidateLineage,
    finalize,
    json::JsonValue as J,
    oracle::{self, OracleResult},
    patch::PatchOp,
    worktree::{self, WorktreeSandbox},
};
use std::path::Path;

pub fn check(
    cfg: &SwarmConfig,
    dir: &Path,
    cmd: &str,
    phase: &str,
) -> Result<OracleResult, String> {
    check_with_lineage(cfg, dir, cmd, phase, None)
}

pub fn check_with_lineage(
    cfg: &SwarmConfig,
    dir: &Path,
    cmd: &str,
    phase: &str,
    lineage: Option<&CandidateLineage>,
) -> Result<OracleResult, String> {
    let result = oracle::run_oracle(dir, cmd, cfg.execution.timeout(cfg.oracle_timeout_s)?)?;
    let mut fields = J::from_pairs([
        ("phase", phase.into()),
        ("exit", (result.exit_code as i64).into()),
        ("kind", format!("{:?}", result.oracle_kind).into()),
        ("tests", result.test_count.map(J::from).unwrap_or(J::Null)),
        ("duration_ms", result.duration_ms.into()),
        ("passed", result.passed.into()),
        ("cmd_id", crate::intelligence::fingerprint(cmd).into()),
        (
            "summary",
            result.summary.chars().take(512).collect::<String>().into(),
        ),
    ]);
    if let Some(lin) = lineage {
        lin.stamp(&mut fields);
    }
    cfg.execution.event("verification", fields);
    Ok(result)
}

pub enum RedEvidence {
    Assertion,
    Inconclusive(String),
}

impl RedEvidence {
    pub fn require(self) -> Result<(), String> {
        match self {
            Self::Assertion => Ok(()),
            Self::Inconclusive(reason) => Err(reason),
        }
    }
}

/// Only an inconclusive base check may be waived. Generation transport,
/// sandbox and budget errors propagate, as do subsequent candidate failures.
pub fn prepare_caller(
    cfg: &SwarmConfig,
    fixed_input: bool,
    generate: impl Fn(Option<&str>) -> Result<Vec<PatchOp>, String>,
    validate: impl Fn(&[PatchOp]) -> Result<RedEvidence, String>,
) -> Result<Option<Vec<PatchOp>>, String> {
    let initial = generate(None)?;
    let mut reason = match validate(&initial)? {
        RedEvidence::Assertion => return Ok(Some(initial)),
        RedEvidence::Inconclusive(reason) => reason,
    };
    // For a fixed Boolean query the only different answer would invert
    // the expected result after seeing the base implementation.
    if !fixed_input {
        let [PatchOp::NewFile { content, .. }] = initial.as_slice() else {
            return Err("expected one standalone caller test".into());
        };
        cfg.execution.event(
            "caller_retry",
            J::from_pairs([("reason", reason.as_str().into())]),
        );
        let revised = generate(Some(&format!("{content}\n{reason}")))?;
        match validate(&revised)? {
            RedEvidence::Assertion => return Ok(Some(revised)),
            RedEvidence::Inconclusive(err) => reason = err,
        }
    }
    if cfg.caller_mode() != "advisory" {
        return Err(reason);
    }
    cfg.execution.event(
        "caller_inconclusive",
        J::from_pairs([("reason", reason.as_str().into())]),
    );
    eprintln!("Warning: no caller regression will be enforced: {reason}");
    Ok(None)
}

pub fn validate_red(
    cfg: &SwarmConfig,
    root: &Path,
    base: &str,
    cmd: &str,
    ops: &[PatchOp],
) -> Result<RedEvidence, String> {
    let wt = WorktreeSandbox::create_at_ref(root, "red", base)?;
    for op in ops {
        let path = Path::new(op.rel_path());
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let is_test = name.starts_with("test_")
            || name.contains("_test.")
            || name.contains(".test.")
            || path.starts_with("tests");
        if !is_test
            || !matches!(op, PatchOp::NewFile { .. })
            || wt.dir().join(path).exists()
            || op.rel_path().starts_with('.')
        {
            return Err("TDD requires new, separate test files only".into());
        }
    }
    wt.apply_ops(ops)?;
    let red = check(
        cfg,
        wt.dir(),
        regression_command(cfg, ops, cmd)?,
        "regression_red",
    )?;
    if cfg.caller_check && matches!(red.exit_code, -1 | 124..=127 | 137 | 143) {
        return Err(format!(
            "caller check infrastructure failure (exit {}): {}",
            red.exit_code, red.summary
        ));
    }
    let out = red.raw_output.to_lowercase();
    let assertion = if cfg.caller_check {
        match ops[0].rel_path() {
            "test_regression.py" => {
                red.exit_code == 1 && out.lines().any(|s| s.starts_with("assertionerror"))
            }
            "test_regression.rs" => {
                red.exit_code == 101
                    && out.contains("panicked at test_regression.rs:")
                    && out.contains("assertion")
            }
            "test_regression.cpp" => {
                red.exit_code == 134 && out.contains("assertion") && out.contains("failed")
            }
            _ => false,
        }
    } else {
        matches!(red.exit_code, 1 | 101)
            && ["assertion", "assert ", "panicked", "failed:"]
                .iter()
                .any(|s| out.contains(s))
    };
    if red.passed
        || !assertion
        || !ops.iter().all(|op| {
            Path::new(op.rel_path())
                .file_stem()
                .and_then(|n| n.to_str())
                .is_some_and(|name| out.contains(&name.to_lowercase()))
        })
    {
        let diagnostic = if red.passed {
            "All assertions already passed. Choose a different boundary case whose expected value changes under the task. For a threshold, cross it by a meaningful amount.".into()
        } else {
            red.summary.chars().take(800).collect::<String>()
        };
        return Ok(RedEvidence::Inconclusive(format!(
            "no attributable failing test on the original snapshot: {diagnostic}"
        )));
    }
    Ok(RedEvidence::Assertion)
}

// Tests generated by the model never replace or modify the original suite. Run
// them and each optional independent check on fresh copies of the exact diff.
pub fn challenge(
    cfg: &SwarmConfig,
    root: &Path,
    base: &str,
    diff: &str,
    cmd: &str,
    ops: Option<&Vec<PatchOp>>,
    lineage: Option<&CandidateLineage>,
) -> Result<Option<OracleResult>, String> {
    let regression = ops.map(|o| regression_command(cfg, o, cmd)).transpose()?;
    for (phase, command, tests) in [
        ("challenge", cfg.challenge_cmd.as_deref(), None),
        ("regression_green", regression, ops),
    ] {
        if let Some(command) = command {
            let wt = WorktreeSandbox::create_at_ref(root, phase, base)?;
            worktree::apply_diff_to_repo(wt.dir(), diff)?;
            if let Some(tests) = tests {
                if tests.iter().any(|op| wt.dir().join(op.rel_path()).exists()) {
                    return Err("test file collides with candidate".into());
                }
                wt.apply_ops(tests)?;
            }
            let result = check_with_lineage(cfg, wt.dir(), command, phase, lineage)?;
            if !result.passed {
                return Ok(Some(result));
            }
        }
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)]
pub fn candidate(
    cfg: &SwarmConfig,
    wt: &WorktreeSandbox,
    root: &Path,
    base: &str,
    base_tree: &str,
    cmd: &str,
    paths: &[String],
    tests: Option<&Vec<PatchOp>>,
    explicit_rev: Option<(&str, Option<&str>)>,
) -> Result<(String, OracleResult, CandidateLineage), String> {
    let diff = wt.diff_paths(paths)?;
    if diff.trim().is_empty() {
        return Err("no source change".into());
    }
    let (candidate_rev, parent_rev) = match explicit_rev {
        Some((rev, parent)) => (rev.to_string(), parent.map(str::to_string)),
        None => (cfg.execution.next_candidate_rev(), None),
    };
    let lineage = CandidateLineage {
        candidate_rev,
        parent_rev,
        base_tree: base_tree.to_string(),
        patch_sha256: finalize::pinned_patch_sha256(base_tree, &diff),
    };
    let mut result = check_with_lineage(cfg, wt.dir(), cmd, "candidate", Some(&lineage))?;
    if result.passed {
        if let Some(failed) = challenge(cfg, root, base, &diff, cmd, tests, Some(&lineage))? {
            result = failed;
        }
    }
    Ok((diff, result, lineage))
}

pub fn replay(
    cfg: &SwarmConfig,
    root: &Path,
    base: &str,
    diff: &str,
    cmd: &str,
    lineage: Option<&CandidateLineage>,
) -> Result<OracleResult, String> {
    let wt = WorktreeSandbox::create_at_ref(root, "replay", base)?;
    worktree::apply_diff_to_repo(wt.dir(), diff)?;
    let result = check_with_lineage(cfg, wt.dir(), cmd, "final_replay", lineage)?;
    if !result.passed {
        return Err(format!("clean replay failed: {}", result.summary));
    }
    Ok(result)
}

/// Match indexed reverse imports or calls, including a sibling target calling
/// another target. A file's own inline tests must never count as its caller.
pub fn has_non_test_caller(graph: &RepoGraph, targets: &[String]) -> bool {
    targets.iter().any(|target| {
        let Some(file) = graph.files.get(target) else {
            return false;
        };
        let stem = Path::new(target).file_stem().and_then(|s| s.to_str());
        let names: Vec<_> = file
            .symbols
            .iter()
            .filter_map(crate::intelligence::symbol_name)
            .collect();
        graph.files.iter().any(|(path, other)| {
            path != target
                && other.language == file.language
                && !finalize::is_test_path(path)
                && (other
                    .imports
                    .iter()
                    .any(|i| Some(i.as_str()) == stem || i == target)
                    || names.iter().any(|name| other.calls.contains_key(*name)))
        })
    })
}

// A file importing a sibling that no other target imports is a likely entry point.
// Ambiguous or cyclic dependencies should leave the choice to the model.
pub fn caller_entry(snapshots: &[(String, String)]) -> Option<&str> {
    let imports = |body: &str, path: &str| {
        let Some(name) = Path::new(path).file_stem().and_then(|s| s.to_str()) else {
            return false;
        };
        body.lines().map(str::trim).any(|line| {
            [
                "#include ",
                "from ",
                "import ",
                "mod ",
                "pub mod ",
                "use ",
                "#[path",
            ]
            .iter()
            .any(|prefix| line.starts_with(prefix))
                && line
                    .split(|c: char| !c.is_alphanumeric() && c != '_')
                    .any(|word| word == name)
        })
    };
    let mut entries = snapshots.iter().filter(|(path, body)| {
        snapshots
            .iter()
            .any(|(other, _)| other != path && imports(body, other))
            && !snapshots
                .iter()
                .any(|(other, source)| other != path && imports(source, path))
    });
    let entry = entries.next()?;
    entries.next().is_none().then_some(entry.0.as_str())
}

// Give the generator an exact import for an unambiguous file. Avoid interpolating
// paths that need escaping into the example.
pub fn caller_import(entry: &str) -> Option<String> {
    if !entry
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "_./-".contains(c))
    {
        return None;
    }
    match Path::new(entry).extension()?.to_str()? {
        "rs" => Some(format!(
            "#[path = \"{entry}\"] mod subject;\nuse subject::*;"
        )),
        "py" => Some(format!(
            "from {} import *",
            entry.strip_suffix(".py")?.replace('/', ".")
        )),
        "hpp" | "hh" | "h" => Some(format!("#include <cassert>\n#include \"{entry}\"")),
        _ => None,
    }
}

/// Narrow the model's job when a module exposes one simple callable.
/// Keep the original program generator for ambiguous signatures.
pub enum AssertionFrame {
    OptionalBool {
        import: String,
        function: String,
    },
    Python {
        import: String,
        function: String,
        signature: String,
    },
}

impl AssertionFrame {
    pub fn infer(snapshots: &[(String, String)]) -> Option<Self> {
        let path = caller_entry(snapshots)?;
        let import = caller_import(path)?;
        let body = &snapshots.iter().find(|(p, _)| p == path)?.1;
        let prefix = if path.ends_with(".py") {
            "def "
        } else if path.ends_with(".rs") {
            "pub fn "
        } else {
            return None;
        };
        let mut declarations = body.lines().filter_map(|l| l.strip_prefix(prefix));
        let signature = declarations.next()?;
        if declarations.next().is_some() {
            return None;
        }
        let (name, rest) = signature.split_once('(')?;
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return None;
        }
        let function = name.to_owned();
        if path.ends_with(".py") && rest.contains(')') {
            return Some(Self::Python {
                import,
                function,
                signature: signature.into(),
            });
        }
        let (arg, result) = rest.split_once(')')?;
        if !arg.contains(',')
            && arg.split_once(':')?.1.trim().starts_with("Option<")
            && result.trim().starts_with("-> bool")
        {
            return Some(Self::OptionalBool { import, function });
        }
        None
    }

    pub fn instruction(&self) -> String {
        match self {
            Self::OptionalBool{function,..} => format!("The harness calls {function}(None) on the existing optional argument. Infer the correct result for missing input from the task. Return only true or false."),
            Self::Python{function,signature,..} => format!("The ONLY available function is {signature} Write exactly one Python assertion of the form assert {function}(...) == expected. No imports. Use literal arguments with the existing signature. Choose inputs that force the changed behavior, well beyond any threshold. Compute the exact expected result."),
        }
    }

    pub fn wrap(&self, answer: &str) -> Result<String, String> {
        let answer = answer.trim();
        match self {
            Self::OptionalBool { import, function } if matches!(answer, "true" | "false") => Ok(
                format!("{import}\nfn main() {{ assert_eq!({function}(None), {answer}); }}\n"),
            ),
            Self::Python {
                import, function, ..
            } if answer.lines().count() == 1
                && answer.starts_with(&format!("assert {function}("))
                && answer.contains("==")
                && !answer.contains(';') =>
            {
                Ok(format!("{import}\n{answer}\n"))
            }
            _ => Err("expected one answer matching the caller signature".into()),
        }
    }
}

pub struct CallerProbe {
    pub file: &'static str,
    pub prompt: &'static str,
    command: &'static str,
}

pub fn caller_probe(paths: &[String]) -> Result<CallerProbe, String> {
    let first = paths.first().ok_or("caller check requires target files")?;
    let family = |path: &str| match Path::new(path).extension().and_then(|s| s.to_str()) {
        Some("rs") => "rust",
        Some("py") => "python",
        Some("cpp" | "cc" | "h" | "hpp" | "cxx" | "hh") => "cpp",
        _ => "unknown",
    };
    if paths.iter().any(|p| family(p) != family(first)) {
        return Err("caller check requires a single language".into());
    }
    match family(first) {
        "python" => Ok(CallerProbe {
            file: "test_regression.py",
            prompt: "Use Python imports and top-level assert statements.",
            command: "python3 -E -B test_regression.py",
        }),
        "rust" => Ok(CallerProbe {
            file: "test_regression.rs",
            prompt: r#"Use Rust fn main() and assert! or assert_eq!. Import the outer module via #[path = "relative/path.rs"] mod subject; and call subject:: functions. Do not use #[test]."#,
            command: "mkdir .caller-bin && rustc --edition=2021 test_regression.rs -o .caller-bin/check && .caller-bin/check",
        }),
        "cpp" => Ok(CallerProbe {
            file: "test_regression.cpp",
            prompt: "Use C++ with the caller header, <cassert> and int main() using assert().",
            command: "mkdir .caller-bin && c++ -std=c++20 test_regression.cpp -o .caller-bin/check && .caller-bin/check; exit $?",
        }),
        _ => Err("caller check supports Python, Rust and C++".into()),
    }
}

fn regression_command<'a>(
    cfg: &SwarmConfig,
    ops: &[PatchOp],
    cmd: &'a str,
) -> Result<&'a str, String> {
    if !cfg.caller_check {
        return Ok(cmd);
    }
    let [op] = ops else {
        return Err("expected one caller check".into());
    };
    let probe = caller_probe(&[op.rel_path().into()])?;
    if op.rel_path() != probe.file {
        return Err("invalid caller check path".into());
    }
    Ok(probe.command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caller_hint_requires_a_unique_outer_module() {
        let mut pair = vec![
            ("core.rs".into(), String::new()),
            ("api.rs".into(), "pub mod core;".into()),
        ];
        assert_eq!(caller_entry(&pair), Some("api.rs"));
        pair.reverse();
        assert_eq!(caller_entry(&pair), Some("api.rs"));
        pair.push(("other.rs".into(), "mod core;".into()));
        assert_eq!(caller_entry(&pair), None);
    }

    #[test]
    fn narrow_frames_fix_the_call_site_and_leave_expectations_to_the_model() {
        let mut sources = vec![
            (
                "view.rs".into(),
                "pub mod core;\npub fn valid(x: Option<u32>) -> bool { true }".into(),
            ),
            ("core.rs".into(), String::new()),
        ];
        let frame = AssertionFrame::infer(&sources).unwrap();
        assert!(frame.wrap("false").unwrap().contains("valid(None), false"));
        assert!(frame.wrap("true").unwrap().contains("valid(None), true"));
        assert!(frame.wrap("Some(1)").is_err());
        sources[0].1.push_str("\npub fn other() {}");
        assert!(AssertionFrame::infer(&sources).is_none());
        let py = vec![
            (
                "view.py".into(),
                "from engine import render\ndef show(x): return render(x)".into(),
            ),
            ("engine.py".into(), String::new()),
        ];
        let frame = AssertionFrame::infer(&py).unwrap();
        assert!(frame.wrap("assert show(2) == 3").is_ok());
        assert!(frame.wrap("assert render(2) == 3").is_err());
    }

    #[test]
    fn native_caller_programs_fail_at_runtime_and_pass_after_fix() {
        for (file, source, wrong, right, exit) in [
            (
                "test_regression.rs",
                "fn main(){assert!(!true);}",
                "!true",
                "!false",
                101,
            ),
            (
                "test_regression.cpp",
                "#include <cassert>\nint main(){assert(!true);}",
                "!true",
                "!false",
                134,
            ),
        ] {
            let probe = caller_probe(&[file.into()]).unwrap();
            for (expected, program) in [
                (exit, source.to_string()),
                (0, source.replace(wrong, right)),
            ] {
                let dir = std::env::temp_dir()
                    .join(format!("caller-{}-{file}-{expected}", std::process::id()));
                std::fs::create_dir(&dir).unwrap();
                std::fs::write(dir.join(file), program).unwrap();
                let result = oracle::run_oracle(&dir, probe.command, 30).unwrap();
                std::fs::remove_dir_all(dir).unwrap();
                assert_eq!(result.exit_code, expected, "{}", result.raw_output);
                if expected != 0 {
                    assert!(result.raw_output.contains(file), "{}", result.raw_output);
                }
            }
        }
        assert!(caller_probe(&["main.rs".into(), "module.py".into()]).is_err());
    }
}

#[cfg(test)]
mod policy_tests {
    use super::*;
    use std::cell::Cell;

    fn generate(_: Option<&str>) -> Result<Vec<PatchOp>, String> {
        Ok(vec![PatchOp::NewFile {
            rel_path: "test_regression.py".into(),
            content: "assert f(1) == 2".into(),
        }])
    }

    #[test]
    fn fixed_query_cannot_invert_and_only_advisory_can_continue() {
        let mut cfg = SwarmConfig::default();
        let calls = Cell::new(0);
        let validate = |_: &[PatchOp]| {
            calls.set(calls.get() + 1);
            Ok(RedEvidence::Inconclusive("base passed".into()))
        };
        cfg.set_caller_mode("required").unwrap();
        assert!(prepare_caller(&cfg, true, generate, validate).is_err());
        assert_eq!(calls.get(), 1);
        cfg.set_caller_mode("advisory").unwrap();
        assert!(prepare_caller(&cfg, false, generate, validate)
            .unwrap()
            .is_none());
        assert_eq!(calls.get(), 3);
        assert!(prepare_caller(&cfg, true, generate, |_| Err("sandbox".into())).is_err());
    }

    #[test]
    fn advisory_retains_a_valid_retry() {
        let mut cfg = SwarmConfig::default();
        cfg.set_caller_mode("advisory").unwrap();
        let first = Cell::new(true);
        let ops = prepare_caller(&cfg, false, generate, |_| {
            Ok(if first.replace(false) {
                RedEvidence::Inconclusive("base passed".into())
            } else {
                RedEvidence::Assertion
            })
        })
        .unwrap();
        assert_eq!(ops.unwrap().len(), 1);
    }

    #[test]
    fn audit_settings_preserve_default_and_reject_unknown_modes() {
        let mut cfg = SwarmConfig::default();
        assert_eq!(cfg.audit_policy(), "off");
        assert!(!cfg.enable_auditor);
        for mode in ["off", "observe", "gate", "repair"] {
            cfg.set_audit_policy(mode).unwrap();
            assert_eq!(cfg.audit_policy(), mode);
            assert_eq!(cfg.enable_auditor, mode != "off");
        }
        assert!(cfg.set_audit_policy("unknown").is_err());
        assert!(cfg.set_caller_mode("unknown").is_err());
    }
}
