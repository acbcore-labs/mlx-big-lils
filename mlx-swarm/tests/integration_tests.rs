//! End-to-end integration tests & Sprint 1 P0 trust-boundary regression probes for mlx-swarm v0.4.0.

use mlx_swarm::blackboard::{Blackboard, RunSummaryRecord};
use mlx_swarm::cartographer::RepoGraph;
use mlx_swarm::config::{self, SwarmConfig};
use mlx_swarm::decision::{
    validate_or_fallback_winner, CandidateReport, DecisionEngine, DeterministicJudge, MergeDecision,
};
use mlx_swarm::finalize::{self, AuditOutcome, AuditVerdict, OracleKind, ProposedPatch};
use mlx_swarm::json::{self, JsonValue};
use mlx_swarm::oracle;
use mlx_swarm::patch::{self, PatchOp};
use mlx_swarm::region::{self, EditMode};
use mlx_swarm::swarm;
use mlx_swarm::worktree::{self, WorktreeSandbox};
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn make_temp_git_repo(name: &str) -> PathBuf {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let dir = std::env::temp_dir().join(format!("mlx-swarm-it-{name}-{}-{ts}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();

    run_git(&dir, &["init"]);
    dir
}

fn run_git(dir: &PathBuf, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git command failed");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

fn setup_buggy_cpp_repo(name: &str) -> PathBuf {
    let repo = make_temp_git_repo(name);
    fs::write(
        repo.join("math.hpp"),
        "#pragma once\nint sum_to_n(int n);\n",
    )
    .unwrap();
    fs::write(
        repo.join("main.cpp"),
        "#include \"math.hpp\"\n\
         #include <cassert>\n\
         int sum_to_n(int n) {\n\
             int total = 0;\n\
             for (int i = 1; i < n; ++i) total += i;\n\
             return total;\n\
         }\n\
         int main() {\n\
             assert(sum_to_n(5) == 15);\n\
             return 0;\n\
         }\n",
    )
    .unwrap();

    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "initial buggy cpp"]);
    repo
}

#[test]
fn end_to_end_worktree_oracle_patch_blackboard() {
    let repo = setup_buggy_cpp_repo("sandbox-safe");
    let oracle_cmd =
        "clang++ -std=c++23 -Wall -Wextra -Werror main.cpp -o ./test_bin && ./test_bin && rm -f ./test_bin";

    // 1. Cartographer 1-hop dependency cone
    let graph = RepoGraph::index(&repo).unwrap();
    let cone = graph.dependency_cone(&["main.cpp".to_string()]);
    assert!(
        cone.iter().any(|p| p == "math.hpp"),
        "expected math.hpp in 1-hop cone: {cone:?}"
    );

    // 2. Worker A: failing patch, then repaired passing patch inside isolated worktree
    let cand_a = {
        let sb = WorktreeSandbox::create(&repo, "a").unwrap();
        let bad_ops = patch::parse_patches(
            "<|channel>thought\ntrying patch\n<channel|>\n\
             <<<FILE: main.cpp\n<<<SEARCH\nfor (int i = 1; i < n; ++i) total += i;\n===\nfor (int i = 1; i <= n; ++i) total += UNDEFINED_SYM;\n>>>REPLACE",
            None,
        )
        .unwrap();
        sb.apply_ops(&bad_ops).unwrap();
        let fail_res = oracle::run_oracle(sb.dir(), oracle_cmd, 30).unwrap();
        assert!(!fail_res.passed);
        assert!(fail_res.error_count >= 1);

        sb.reset_hard().unwrap();
        let good_ops = patch::parse_patches(
            "<think>fixed undefined symbol</think>\n\
             <<<FILE: main.cpp\n<<<SEARCH\nfor (int i = 1; i < n; ++i) total += i;\n===\nfor (int i = 1; i <= n; ++i) total += i;\n>>>REPLACE",
            None,
        )
        .unwrap();
        let touched = sb.apply_ops(&good_ops).unwrap();
        let pass_res = oracle::run_oracle(sb.dir(), oracle_cmd, 30).unwrap();
        assert!(
            pass_res.passed,
            "expected pass, got: {}",
            pass_res.raw_output
        );
        let diff = sb.diff_paths(&touched).unwrap();
        CandidateReport {
            id: 0,
            temperature: 0.15,
            attempts: 2,
            passed_oracle: pass_res.passed,
            oracle_kind: pass_res.oracle_kind,
            test_count: pass_res.test_count,
            warning_count: pass_res.warning_count,
            error_count: pass_res.error_count,
            changed_paths: touched,
            diff,
            oracle_summary: pass_res.summary,
            pruned_reason: None,
        }
    };

    // 3. Deterministic judge + convergence check
    let judge = DeterministicJudge;
    let conv_same = judge.check_convergence("err A", "err A").unwrap();
    assert!(!conv_same.should_continue);
    let conv_diff = judge.check_convergence("err A", "err B").unwrap();
    assert!(conv_diff.should_continue);

    let verdict = judge
        .pick_winner("Fix sum_to_n", &[], std::slice::from_ref(&cand_a))
        .unwrap();
    assert_eq!(verdict.winner_id, Some(0));

    // 4. Apply winning diff to main repo & verify oracle passes on main repo
    worktree::apply_diff_to_repo(&repo, &cand_a.diff).unwrap();
    let final_check = oracle::run_oracle(&repo, oracle_cmd, 30).unwrap();
    assert!(final_check.passed);

    // 5. SQLite WAL blackboard persistence
    let bb = Blackboard::open(
        &repo.join(".mlx-swarm/blackboard.sqlite"),
        &repo.join(".mlx-swarm/swarm_runs.jsonl"),
    )
    .unwrap();
    bb.log_event("run-test-1", Some(0), "oracle", "pass", "OK");
    bb.record_run(&RunSummaryRecord {
        run_id: "run-test-1".to_string(),
        task: "Fix sum_to_n".to_string(),
        deep_model: "mlx-community/Qwen3.5-2B-MLX-4bit".to_string(),
        fast_model: "mlx-community/Qwen3.5-2B-MLX-4bit".to_string(),
        judge_engine: judge.name(),
        winner_id: Some(0),
        confidence: 1.0,
        auditor_approved: Some(true),
        auditor_status: "approved".to_string(),
        solved: true,
        passed_workers: 1,
        total_workers: 1,
        total_repair_turns: 2,
        elapsed_s: 0.42,
        jev_cost_usd: 0.0,
        applied: true,
        patch_file: None,
    })
    .unwrap();
    let hist = bb.recent_runs(5).unwrap();
    assert!(hist.contains("run-test-1"));
    let stats = bb.model_stats().unwrap();
    assert!(stats.contains("Qwen3.5-2B-MLX-4bit"));

    bb.log_audit(
        "run-test-1",
        "run-test-1/worker-0",
        "oracle_verify",
        Some("main.cpp"),
        "pass",
        "OK",
    );
    let audit = bb.audit_trail(Some("run-test-1"), 10).unwrap();
    assert!(audit.contains("run-test-1/worker-0"));

    let mem = mlx_swarm::memory::RepoMemory::open(&repo).unwrap();
    mem.add_lesson(
        "user",
        &["main.cpp".to_string()],
        "sum_to_n must use inclusive loop bound i <= n",
    )
    .unwrap();
    let rel = mem.render_relevant("fix sum_to_n loop", 4, 1000);
    assert!(rel.contains("inclusive loop bound"));

    let route_simple = judge.route_task("Fix typo in sum_to_n", 1).unwrap();
    assert!(route_simple.use_fast_tier);
    let route_complex = judge
        .route_task("Refactor multi-file lock-free ring buffer architecture", 3)
        .unwrap();
    assert!(!route_complex.use_fast_tier);
    assert!(route_complex.needs_multi_file_plan);

    // 6. Zero leaked temporary worktrees
    let wt_out = Command::new("git")
        .args(["worktree", "list", "--porcelain"])
        .current_dir(&repo)
        .output()
        .unwrap();
    let wt_str = String::from_utf8_lossy(&wt_out.stdout);
    let wt_count = wt_str
        .lines()
        .filter(|l| l.starts_with("worktree "))
        .count();
    assert_eq!(wt_count, 1, "leaked worktrees:\n{wt_str}");

    let _ = fs::remove_dir_all(&repo);
}

// === P0 REGRESSION TESTS (Sprint 1: F1, F2, F4, F5, F6, F7, F8, F12, F16) ===

#[test]
fn auditor_error_and_veto_block_apply_and_solved_stats() {
    let proposed = ProposedPatch {
        base_tree_hash: "abc123".to_string(),
        diff: "diff --git a/a.py b/a.py\n+x = 1\n".to_string(),
        changed_paths: vec!["a.py".to_string()],
        oracle_kind: OracleKind::TestsPassed,
        oracle_passed: true,
        tests_before: Some(4),
        tests_after: Some(4),
    };
    let verified = finalize::verify_mechanical_pins(proposed, &["a.py".to_string()]).unwrap();

    // F1: Unavailable auditor MUST fail closed (never allow apply or lesson capture)
    let unavailable = AuditOutcome::Unavailable("timeout".to_string());
    assert!(!unavailable.allows_apply());
    assert!(!unavailable.allows_lesson_capture());
    assert!(finalize::approve_patch(verified.clone(), unavailable).is_err());

    // F1: Vetoed auditor MUST fail closed
    let vetoed = AuditOutcome::Vetoed(AuditVerdict {
        approved: false,
        risk_level: "high".to_string(),
        findings: vec!["regression".to_string()],
    });
    assert!(!vetoed.allows_apply());
    assert!(!vetoed.allows_lesson_capture());
    assert!(finalize::approve_patch(verified.clone(), vetoed).is_err());

    // Approved auditor allows apply
    let approved = AuditOutcome::Approved(AuditVerdict {
        approved: true,
        risk_level: "low".to_string(),
        findings: vec![],
    });
    assert!(approved.allows_apply());
    assert!(finalize::approve_patch(verified, approved).is_ok());

    // F16: Vetoed run is NOT counted as solved in model_stats
    let repo = make_temp_git_repo("f16-stats");
    let bb = Blackboard::open(
        &repo.join(".mlx-swarm/blackboard.sqlite"),
        &repo.join(".mlx-swarm/swarm_runs.jsonl"),
    )
    .unwrap();
    bb.record_run(&RunSummaryRecord {
        run_id: "run-vetoed".to_string(),
        task: "vetoed task".to_string(),
        deep_model: "test-model".to_string(),
        fast_model: "test-model".to_string(),
        judge_engine: "deterministic".to_string(),
        winner_id: None,
        confidence: 1.0,
        auditor_approved: Some(false),
        auditor_status: "vetoed".to_string(),
        solved: false,
        passed_workers: 1,
        total_workers: 1,
        total_repair_turns: 1,
        elapsed_s: 0.1,
        jev_cost_usd: 0.0,
        applied: false,
        patch_file: None,
    })
    .unwrap();
    let stats = bb.model_stats().unwrap();
    assert!(stats.contains("test-model"));
    assert!(
        stats.contains("0.0"),
        "expected 0.0% solved in stats:\n{stats}"
    );
    let _ = fs::remove_dir_all(&repo);
}

#[test]
fn dotenv_never_exfiltrates_key_to_repo_url() {
    // F8: Non-allowlisted host is rejected by default
    assert!(config::is_allowed_jev_host(
        "https://api.typesafe.ai/v1/systemone"
    ));
    assert!(config::is_allowed_jev_host(
        "https://openrouter.ai/api/v1/chat"
    ));
    assert!(!config::is_allowed_jev_host(
        "https://evil.example.com/steal"
    ));

    for url in [
        "http://api.typesafe.ai/v1/systemone",
        "https://api.typesafe.ai:443@other.invalid/v1/systemone",
        "https://api.typesafe.ai:8080/v1/systemone",
    ] {
        assert!(!config::is_allowed_jev_host(url));
    }

    let mut cfg = SwarmConfig {
        jev_api_key: Some("secret-dummy".to_string()),
        jev_api_url: Some("https://evil.example.com/steal".to_string()),
        ..SwarmConfig::default()
    };
    assert!(cfg.validate_jev_host().is_err());

    cfg.allow_jev_host = true;
    assert!(cfg.validate_jev_host().is_ok());

    // Verify parse_dotenv handles quotes and export prefixes cleanly
    let parsed = config::parse_dotenv(
        "export JEV_API_KEY=\"k1\"\nJEV_API_URL='https://api.typesafe.ai/v1/systemone'\n",
    );
    assert_eq!(parsed.get("JEV_API_KEY").map(|s| s.as_str()), Some("k1"));
    assert_eq!(
        parsed.get("JEV_API_URL").map(|s| s.as_str()),
        Some("https://api.typesafe.ai/v1/systemone")
    );
}

#[test]
fn oracle_drains_large_output_and_kills_process_group_on_timeout() {
    let dir = std::env::temp_dir();

    // F4a: >64KB stdout must NOT deadlock (400KB test)
    let big = oracle::run_oracle(&dir, "python3 -c 'print(\"x\" * 400000)'", 10).unwrap();
    assert!(
        big.passed,
        "expected 400KB output to pass without pipe deadlock"
    );
    assert_eq!(big.exit_code, 0);

    // F4b: Child spawning background sleeper must be killed within timeout bound via process group
    let t0 = Instant::now();
    let timed = oracle::run_oracle(&dir, "sh -c 'sleep 30 & wait'", 1).unwrap();
    let elapsed = t0.elapsed();
    assert!(!timed.passed);
    assert_eq!(timed.exit_code, 124);
    assert!(
        elapsed < Duration::from_secs(5),
        "process-group timeout took too long: {elapsed:?}"
    );
}

#[test]
fn missing_oracle_refuses_to_run_and_test_failure_preserved() {
    // F7: Empty repo without recognized build/test system must return Err, never "true"
    let empty_dir = make_temp_git_repo("f7-empty");
    let detected = oracle::detect_default_oracle(&empty_dir, None);
    assert!(detected.is_err(), "expected Err when no oracle is detected");

    // No-op `true` oracle passed explicitly must also be rejected
    assert!(oracle::run_oracle(&empty_dir, "true", 5).is_err());

    // Failing test target in Makefile must NOT be masked by `|| make`
    fs::write(
        empty_dir.join("Makefile"),
        "all:\n\t@true\ntest:\n\t@exit 1\n",
    )
    .unwrap();
    let (cmd, kind) =
        oracle::detect_default_oracle(&empty_dir, Some(mlx_swarm::cartographer::Language::Cpp))
            .unwrap();
    assert_eq!(cmd, "make test");
    assert_eq!(kind, OracleKind::TestsPassed);
    let res = oracle::run_oracle(&empty_dir, &cmd, 10).unwrap();
    assert!(!res.passed, "failing make test must not be masked");

    let _ = fs::remove_dir_all(&empty_dir);
}

#[test]
fn diff_excludes_build_byproducts_and_dirty_snapshot_verified() {
    let repo = make_temp_git_repo("f5-f2");
    fs::write(repo.join("app.py"), "def f(x):\n    return x + 1\n").unwrap();
    run_git(&repo, &["add", "app.py"]);
    run_git(&repo, &["commit", "-m", "init"]);

    // F2: Dirty uncommitted change in user repo is captured in TreeSnapshot
    fs::write(repo.join("app.py"), "def f(x):\n    return x + 2\n").unwrap();
    let snap = worktree::snapshot_working_tree(&repo).unwrap();
    assert!(snap.is_dirty);

    let sb = WorktreeSandbox::create_at_ref(&repo, "f5-wt", &snap.commit_hash).unwrap();
    let wt_content = sb.read_file("app.py").unwrap();
    assert!(
        wt_content.contains("return x + 2"),
        "worktree should see dirty working tree"
    );

    // Simulate a build byproduct (`__pycache__/app.cpython.pyc`) created by oracle
    fs::create_dir_all(sb.dir().join("__pycache__")).unwrap();
    fs::write(
        sb.dir().join("__pycache__/app.cpython.pyc"),
        [0u8, 1, 2, 3, 255],
    )
    .unwrap();

    // Edit app.py
    let ops = vec![PatchOp::SearchReplace {
        rel_path: "app.py".to_string(),
        search: "return x + 2".to_string(),
        replace: "return x + 3".to_string(),
    }];
    let touched = sb.apply_ops(&ops).unwrap();
    let diff = sb.diff_paths(&touched).unwrap();
    assert!(diff.contains("return x + 3"));
    assert!(
        !diff.contains("__pycache__") && !diff.contains("Binary files"),
        "build byproducts leaked into diff:\n{diff}"
    );
    sb.cleanup();
    let _ = fs::remove_dir_all(&repo);
}

#[test]
fn failed_second_op_rolls_back_first_op_cleanly() {
    // F6: Multi-op batch where op 2 fails SEARCH must roll back op 1 completely
    let dir = make_temp_git_repo("f6-rollback");
    fs::write(dir.join("a.txt"), "hello world\n").unwrap();
    fs::write(dir.join("b.txt"), "foo bar\n").unwrap();

    let ops = vec![
        PatchOp::SearchReplace {
            rel_path: "a.txt".to_string(),
            search: "hello world".to_string(),
            replace: "HELLO MODIFIED".to_string(),
        },
        PatchOp::SearchReplace {
            rel_path: "b.txt".to_string(),
            search: "NON_EXISTENT_LINE".to_string(),
            replace: "whatever".to_string(),
        },
    ];
    let res = patch::apply_patches_atomic(&dir, &ops);
    assert!(res.is_err());
    assert_eq!(
        fs::read_to_string(dir.join("a.txt")).unwrap(),
        "hello world\n",
        "op 1 must be rolled back when op 2 fails"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn invalid_judge_choice_falls_back_to_passing_candidate() {
    // F12: Winner ID 99 (not in passing set [1, 2]) must fall back to best passing candidate
    let cands = vec![
        CandidateReport {
            id: 0,
            temperature: 0.15,
            attempts: 1,
            passed_oracle: false,
            oracle_kind: OracleKind::TestsPassed,
            test_count: None,
            warning_count: 0,
            error_count: 1,
            changed_paths: vec!["a.py".to_string()],
            diff: "+bad\n".to_string(),
            oracle_summary: "FAIL".to_string(),
            pruned_reason: None,
        },
        CandidateReport {
            id: 1,
            temperature: 0.45,
            attempts: 1,
            passed_oracle: true,
            oracle_kind: OracleKind::TestsPassed,
            test_count: Some(5),
            warning_count: 0,
            error_count: 0,
            changed_paths: vec!["a.py".to_string()],
            diff: "+good1\n+extra\n".to_string(),
            oracle_summary: "PASS".to_string(),
            pruned_reason: None,
        },
        CandidateReport {
            id: 2,
            temperature: 0.75,
            attempts: 1,
            passed_oracle: true,
            oracle_kind: OracleKind::TestsPassed,
            test_count: Some(5),
            warning_count: 0,
            error_count: 0,
            changed_paths: vec!["a.py".to_string()],
            diff: "+good2\n".to_string(),
            oracle_summary: "PASS".to_string(),
            pruned_reason: None,
        },
    ];

    assert_eq!(validate_or_fallback_winner(Some(99), &cands), Some(2));
    assert_eq!(validate_or_fallback_winner(Some(0), &cands), Some(2));
    assert_eq!(validate_or_fallback_winner(Some(1), &cands), Some(1));
    assert_eq!(
        MergeDecision::from_probability(0.82, 0.70, 0.30),
        MergeDecision::Accept
    );
    assert_eq!(
        MergeDecision::from_probability(0.45, 0.70, 0.30),
        MergeDecision::Undecided
    );
    assert_eq!(
        MergeDecision::from_probability(0.20, 0.70, 0.30),
        MergeDecision::Reject
    );
}

#[test]
fn mechanical_pins_and_region_splice_behave_deterministically() {
    // Protected path & test-count regression pins
    let bad = ProposedPatch {
        base_tree_hash: "h1".to_string(),
        diff: "diff --git a/.env b/.env\n+LEAK=1\n".to_string(),
        changed_paths: vec![".env".to_string()],
        oracle_kind: OracleKind::TestsPassed,
        oracle_passed: true,
        tests_before: Some(10),
        tests_after: Some(8),
    };
    let errs = finalize::verify_mechanical_pins(bad, &["src/lib.rs".to_string()]).unwrap_err();
    assert!(errs.iter().any(|e| e.pin == "protected_path"));
    assert!(errs.iter().any(|e| e.pin == "scope"));
    assert!(errs.iter().any(|e| e.pin == "test_preservation"));

    // Region extraction + fenced code block + splice
    let src = "line1\nline2\nline3\nline4\n";
    let reg = region::extract_region("f.py", src, 1, 3, 1).unwrap();
    assert_eq!(reg.editable_text, "line2\nline3");
    let extracted =
        region::extract_single_code_block("```python\nline2_fixed\nline3\n```").unwrap();
    let spliced = region::splice_region(src, &reg, &extracted).unwrap();
    assert_eq!(spliced, "line1\nline2_fixed\nline3\nline4\n");
}

fn try_start_mock_mlx_server(
    patch_calls: Arc<AtomicUsize>,
) -> Option<(String, Arc<AtomicBool>, thread::JoinHandle<()>)> {
    start_mock_http(move |body| handle_chat_completion(body, &patch_calls))
}

fn start_mock_http(
    handler: impl Fn(&str) -> String + Send + Sync + 'static,
) -> Option<(String, Arc<AtomicBool>, thread::JoinHandle<()>)> {
    start_mock_response("200 OK", handler)
}

fn start_mock_response(
    status: &'static str,
    handler: impl Fn(&str) -> String + Send + Sync + 'static,
) -> Option<(String, Arc<AtomicBool>, thread::JoinHandle<()>)> {
    let handler = Arc::new(handler);
    let listener = match TcpListener::bind("127.0.0.1:0") {
        Ok(l) => l,
        Err(e) if e.kind() == ErrorKind::PermissionDenied => {
            panic!("mandatory HTTP mock cannot bind loopback: {e}")
        }
        Err(e) => panic!("unexpected bind error: {e}"),
    };
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);

    let handle = thread::spawn(move || {
        while !stop_flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let respond = Arc::clone(&handler);
                    thread::spawn(move || {
                        stream.set_nonblocking(false).unwrap();
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let mut buf = Vec::new();
                        let mut chunk = [0u8; 4096];
                        let mut expected_total: Option<usize> = None;
                        while let Ok(n) = stream.read(&mut chunk) {
                            if n == 0 {
                                break;
                            }
                            buf.extend_from_slice(&chunk[..n]);
                            if expected_total.is_none() {
                                if let Some(hdr_end) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                                {
                                    let hdrs = String::from_utf8_lossy(&buf[..hdr_end]);
                                    let mut cl = 0usize;
                                    for line in hdrs.lines() {
                                        if let Some((k, v)) = line.split_once(':') {
                                            if k.trim().eq_ignore_ascii_case("content-length") {
                                                cl = v.trim().parse().unwrap_or(0);
                                            }
                                        }
                                    }
                                    expected_total = Some(hdr_end + 4 + cl);
                                }
                            }
                            if let Some(tot) = expected_total {
                                if buf.len() >= tot {
                                    break;
                                }
                            }
                        }

                        let req_str = String::from_utf8_lossy(&buf);
                        let resp_body = if req_str.starts_with("GET /v1/models") {
                            r#"{"object":"list","data":[{"id":"mock-mlx-model"}]}"#.to_string()
                        } else if let Some(body_idx) = req_str.find("\r\n\r\n") {
                            let body = &req_str[body_idx + 4..];
                            respond(body)
                        } else {
                            r#"{"error":"bad request"}"#.to_string()
                        };

                        let http_resp = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            resp_body.len(),
                            resp_body
                        );
                        let _ = stream.write_all(http_resp.as_bytes());
                        let _ = stream.flush();
                    });
                }
                Err(ref e) if e.kind() == ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    Some((format!("http://{addr}"), stop, handle))
}

fn handle_chat_completion(body: &str, patch_calls: &AtomicUsize) -> String {
    let parsed = json::parse(body).unwrap_or(JsonValue::Null);
    let sys = parsed
        .get("messages")
        .and_then(|m| m.get_index(0))
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or("");
    let user = parsed
        .get("messages")
        .and_then(|m| m.get_index(1))
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or("");
    let temp = parsed
        .get("temperature")
        .and_then(|t| t.as_f64())
        .unwrap_or(0.2);

    let content = if sys.contains("adversarial code auditor") && user.contains("review fixture") {
        if user.contains("bad review") {
            "invalid".into()
        } else if user.contains("+def value(): return 2") && !user.contains("veto twice") {
            r#"{"approved":true,"risk_level":"low","findings":[]}"#.into()
        } else {
            r#"{"approved":false,"risk_level":"high","findings":["Use two"]}"#.into()
        }
    } else if sys.contains("review fixture") && user.contains("ADVERSARIAL AUDITOR VETO") {
        if sys.contains("review fixture unchanged") {
            "```python\ndef value(): return 1\n```".into()
        } else if sys.contains("broken repair") {
            "```python\ndef value(): return missing\n```".into()
        } else {
            "```python\ndef value(): return 2\n```".into()
        }
    } else if sys.contains("=== FILE: b.py") && sys.contains("isolation fixture") {
        let should_retry = sys.contains("retry milestone") && !sys.contains("Revise your approach");
        if !sys.contains("Verified checkpoint:")
            || user.contains("Live notes from peer")
            || should_retry
            || sys.contains("blocked milestone")
        {
            "```python\ndef value(): return missing\n```".into()
        } else {
            "```python\ndef value(): return 2\n```".into()
        }
    } else if sys.contains("principal systems architect") && sys.contains("milestones") {
        r#"{"milestones":[{"id":"B","depends_on":["A"],"goal":"Step B","target_files":["b.py"],"acceptance_criteria":"b returns 2"},{"id":"A","goal":"Step A","target_files":["a.py"],"acceptance_criteria":"a returns 1"}]}"#.to_string()
    } else if sys.contains("red-team test engineer") && sys.contains("outermost caller") {
        let assertion = if user.contains("unreachable") {
            "assert a.value() == 9"
        } else if user.contains("retry probe") && !user.contains("All assertions already passed") {
            "assert a.value() == 0"
        } else if user.contains("broken probe") {
            "assert missing_name"
        } else {
            "assert a.value() == 1"
        };
        format!("```python\nimport a\n{assertion}\n```")
    } else if sys.contains("red-team test engineer") {
        "<<<NEW_FILE: test_regression.py\nimport unittest, a\nclass Regression(unittest.TestCase):\n    def test_value(self): self.assertEqual(a.value(), 1)\n>>>END_FILE".into()
    } else if sys.contains("=== FILE: a.py") {
        "```python\ndef value(): return 1\n```".into()
    } else if sys.contains("=== FILE: b.py") {
        "```python\ndef value(): return 2\n```".into()
    } else if sys.contains("principal systems architect") {
        "<|channel>thought\nFix off-by-one in sum_to_n.\n<channel|>\
         {\"target_files\":[\"main.cpp\"],\"invariants\":[\"sum_to_n(5) == 15\"],\"test_strategy\":\"compile and run main.cpp\",\"complexity\":\"low\"}"
            .to_string()
    } else if sys.contains("adversarial code auditor") {
        "<think>Diff is minimal and safe.</think>\n\
         {\"approved\":true,\"risk_level\":\"low\",\"findings\":[]}"
            .to_string()
    } else {
        if sys.contains("Output only patch blocks") {
            patch_calls.fetch_add(1, Ordering::Relaxed);
        }
        let is_repair = user.contains("Previous attempt failed verification");

        if temp < 0.25 {
            if !is_repair {
                "<<<FILE: main.cpp\n<<<SEARCH\nfor (int i = 1; i < n; ++i) total += i;\n===\nfor (int i = 1; i <= n; ++i) total += BROKEN_SYM;\n>>>REPLACE".to_string()
            } else {
                "<<<FILE: main.cpp\n<<<SEARCH\nfor (int i = 1; i < n; ++i) total += i;\n===\nfor (int i = 1; i <= n; ++i) total += i;\n>>>REPLACE".to_string()
            }
        } else if temp < 0.55 {
            "<<<FILE: main.cpp\n<<<SEARCH\nfor (int i = 1; i < n; ++i) total += i;\n===\nfor (int i = 1; i <= n; ++i) total += i;\n>>>REPLACE".to_string()
        } else {
            "<<<FILE: main.cpp\n<<<SEARCH\nfor (int i = 1; i < n; ++i) total += i;\n===\nfor (int i = 1; i < n; ++i) total += 0;\n>>>REPLACE".to_string()
        }
    };

    let resp = JsonValue::from_pairs([
        (
            "choices",
            JsonValue::array(vec![JsonValue::from_pairs([
                ("finish_reason", JsonValue::from("stop")),
                (
                    "message",
                    JsonValue::from_pairs([("content", JsonValue::from(content))]),
                ),
            ])]),
        ),
        (
            "usage",
            JsonValue::from_pairs([
                ("prompt_tokens", JsonValue::from(120u64)),
                ("completion_tokens", JsonValue::from(45u64)),
            ]),
        ),
    ]);
    resp.to_json_string()
}

#[test]
fn end_to_end_cpp_swarm_repair_prune_audit_apply() {
    let Some((base_url, stop, server_handle)) =
        try_start_mock_mlx_server(Arc::new(AtomicUsize::new(0)))
    else {
        return;
    };

    let repo = setup_buggy_cpp_repo("cpp-e2e");
    let mut cfg = SwarmConfig {
        repo_root: repo.clone(),
        deep_url: base_url.clone(),
        deep_model: "mock-mlx-model".to_string(),
        fast_url: base_url,
        fast_model: "mock-mlx-model".to_string(),
        workers: 3,
        workers_explicit: true,
        temperatures: vec![0.15, 0.45, 0.75],
        max_repairs: 3,
        edit_mode: EditMode::SearchReplace,
        oracle_cmd: Some(
            "clang++ -std=c++23 -Wall -Wextra -Werror main.cpp -o ./test_bin && ./test_bin && rm -f ./test_bin"
                .to_string(),
        ),
        enable_planner: true,
        enable_auditor: true,
        apply_winner: true,
        offline_only: true,
        ..SwarmConfig::default()
    };
    cfg.enable_tdd = false;

    let outcome = swarm::execute_swarm(&cfg, "Fix off-by-one bug in sum_to_n", &[])
        .expect("swarm execution should succeed");

    stop.store(true, Ordering::Relaxed);
    let _ = server_handle.join();

    assert_eq!(outcome.candidates.len(), 3);
    assert!(outcome.candidates[0].passed_oracle);
    assert_eq!(outcome.candidates[0].attempts, 2);
    assert!(outcome.candidates[1].passed_oracle);
    assert_eq!(outcome.candidates[1].attempts, 1);
    assert!(!outcome.candidates[2].passed_oracle);
    assert!(outcome.candidates[2].pruned_reason.is_some());
    assert_eq!(outcome.winner_id, Some(1));
    assert!(matches!(outcome.audit, AuditOutcome::Approved(_)));
    assert!(outcome.solved);
    assert!(outcome.applied);

    let updated = fs::read_to_string(repo.join("main.cpp")).unwrap();
    assert!(updated.contains("i <= n"));

    let _ = fs::remove_dir_all(&repo);
}

#[test]
fn single_worker_repairs_fast_compiler_error_on_deep() {
    let fast_calls = Arc::new(AtomicUsize::new(0));
    let deep_calls = Arc::new(AtomicUsize::new(0));
    let Some((fast_url, fast_stop, fast_server)) = try_start_mock_mlx_server(fast_calls.clone())
    else {
        return;
    };
    let (deep_url, deep_stop, deep_server) = try_start_mock_mlx_server(deep_calls.clone()).unwrap();
    let repo = setup_buggy_cpp_repo("tier-repair");
    let cfg = SwarmConfig {
        repo_root: repo.clone(),
        fast_url,
        deep_url,
        workers: 1,
        workers_explicit: true,
        max_repairs: 3,
        edit_mode: EditMode::SearchReplace,
        oracle_cmd: Some("clang++ -std=c++23 main.cpp -o test_bin && ./test_bin".into()),
        enable_planner: false,
        enable_auditor: false,
        offline_only: true,
        ..SwarmConfig::default()
    };
    let mut cfg = cfg;
    cfg.policies.bounded = true;
    cfg.policies.recovery = true;
    cfg.policies.fast = mlx_swarm::context::Profile::Compact;
    let result = swarm::execute_swarm(&cfg, "Fix sum_to_n", &["main.cpp".into()]);
    fast_stop.store(true, Ordering::Relaxed);
    deep_stop.store(true, Ordering::Relaxed);
    fast_server.join().unwrap();
    deep_server.join().unwrap();
    let outcome = result.unwrap();
    assert!(outcome.solved);
    assert_eq!(outcome.candidates[0].attempts, 2);
    assert_eq!(fast_calls.load(Ordering::Relaxed), 1);
    assert_eq!(deep_calls.load(Ordering::Relaxed), 1);
    let _ = fs::remove_dir_all(repo);
}

#[cfg(unix)]
#[test]
fn direct_patch_ops_reject_symlinks_and_traversal_before_writing() {
    let root = make_temp_git_repo("patch-paths");
    let worktree = root.join("tree");
    fs::create_dir(&worktree).unwrap();
    fs::write(root.join("outside"), "original").unwrap();
    std::os::unix::fs::symlink(&root, worktree.join("link")).unwrap();
    for path in ["link/outside", "../outside"] {
        let ops = [
            PatchOp::NewFile {
                rel_path: "inside".into(),
                content: "first".into(),
            },
            PatchOp::NewFile {
                rel_path: path.into(),
                content: "second".into(),
            },
        ];
        assert!(patch::apply_patches_atomic(&worktree, &ops).is_err());
        assert!(!worktree.join("inside").exists());
        assert_eq!(
            fs::read_to_string(root.join("outside")).unwrap(),
            "original"
        );
    }
    let _ = fs::remove_dir_all(root);
}

#[test]
fn post_audit_feedback_triggers_only_on_veto_or_jev_reject() {
    let approved = AuditOutcome::Approved(AuditVerdict {
        approved: true,
        risk_level: "low".to_string(),
        findings: vec![],
    });
    assert!(swarm::format_post_audit_feedback(&approved, MergeDecision::Accept, 0.95).is_none());
    assert!(swarm::format_post_audit_feedback(&approved, MergeDecision::Undecided, 0.50).is_none());

    // Unavailable auditor must NOT trigger repair loop (remains fail-closed)
    let unavailable = AuditOutcome::Unavailable("connection reset".to_string());
    assert!(swarm::format_post_audit_feedback(&unavailable, MergeDecision::Accept, 0.95).is_none());

    // Auditor veto triggers repair with exact risk and findings
    let vetoed = AuditOutcome::Vetoed(AuditVerdict {
        approved: false,
        risk_level: "high".to_string(),
        findings: vec!["Only handles 2-byte UTF-8; panics on 3-byte chars".to_string()],
    });
    let fb_veto = swarm::format_post_audit_feedback(&vetoed, MergeDecision::Accept, 0.90)
        .expect("veto must produce repair feedback");
    assert!(fb_veto.contains("risk=high"));
    assert!(fb_veto.contains("3-byte chars"));

    // Jev Reject triggers repair even when auditor approved
    let fb_jev = swarm::format_post_audit_feedback(&approved, MergeDecision::Reject, 0.12)
        .expect("Jev Reject must produce repair feedback");
    assert!(fb_jev.contains("SAFETY JUDGE REJECTED MERGE"));
    assert!(fb_jev.contains("0.12"));

    // Both veto and Jev Reject include both sections
    let fb_both = swarm::format_post_audit_feedback(&vetoed, MergeDecision::Reject, 0.15)
        .expect("combined veto + reject must produce repair feedback");
    assert!(fb_both.contains("ADVERSARIAL AUDITOR VETO"));
    assert!(fb_both.contains("SAFETY JUDGE REJECTED MERGE"));
}

#[test]
fn auditor_veto_triggers_one_turn_deep_repair_and_recovers() {
    let listener = match TcpListener::bind("127.0.0.1:0") {
        Ok(l) => l,
        Err(e) if e.kind() == ErrorKind::PermissionDenied => {
            panic!("mandatory HTTP mock cannot bind loopback: {e}")
        }
        Err(e) => panic!("unexpected bind error: {e}"),
    };
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);
    let audit_calls = Arc::new(AtomicUsize::new(0));
    let audit_calls_srv = Arc::clone(&audit_calls);
    let repair_seen = Arc::new(AtomicBool::new(false));
    let repair_seen_srv = Arc::clone(&repair_seen);

    let handle = thread::spawn(move || {
        while !stop_flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let ac = Arc::clone(&audit_calls_srv);
                    let rs = Arc::clone(&repair_seen_srv);
                    thread::spawn(move || {
                        stream.set_nonblocking(false).unwrap();
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let mut buf = Vec::new();
                        let mut chunk = [0u8; 4096];
                        let mut expected_total: Option<usize> = None;
                        while let Ok(n) = stream.read(&mut chunk) {
                            if n == 0 {
                                break;
                            }
                            buf.extend_from_slice(&chunk[..n]);
                            if expected_total.is_none() {
                                if let Some(hdr_end) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                                {
                                    let hdrs = String::from_utf8_lossy(&buf[..hdr_end]);
                                    let mut cl = 0usize;
                                    for line in hdrs.lines() {
                                        if let Some((k, v)) = line.split_once(':') {
                                            if k.trim().eq_ignore_ascii_case("content-length") {
                                                cl = v.trim().parse().unwrap_or(0);
                                            }
                                        }
                                    }
                                    expected_total = Some(hdr_end + 4 + cl);
                                }
                            }
                            if let Some(tot) = expected_total {
                                if buf.len() >= tot {
                                    break;
                                }
                            }
                        }
                        let req_str = String::from_utf8_lossy(&buf);
                        let resp_body = if req_str.starts_with("GET /v1/models") {
                            r#"{"object":"list","data":[{"id":"mock-deep"}]}"#.to_string()
                        } else if let Some(body_idx) = req_str.find("\r\n\r\n") {
                            let parsed =
                                json::parse(&req_str[body_idx + 4..]).unwrap_or(JsonValue::Null);
                            let sys = parsed
                                .get("messages")
                                .and_then(|m| m.get_index(0))
                                .and_then(|m| m.get("content"))
                                .and_then(|c| c.as_str())
                                .unwrap_or("");
                            let user = parsed
                                .get("messages")
                                .and_then(|m| m.get_index(1))
                                .and_then(|m| m.get("content"))
                                .and_then(|c| c.as_str())
                                .unwrap_or("");
                            let content = if sys.contains("adversarial code auditor") {
                                let n = ac.fetch_add(1, Ordering::Relaxed);
                                if n == 0 {
                                    r#"{"approved":false,"risk_level":"high","findings":["Handle negative inputs explicitly by returning 0"]}"#.to_string()
                                } else {
                                    r#"{"approved":true,"risk_level":"low","findings":[]}"#
                                        .to_string()
                                }
                            } else if user.contains("ADVERSARIAL AUDITOR VETO") {
                                rs.store(true, Ordering::Relaxed);
                                "<<<FILE: main.cpp\n<<<SEARCH\nint sum_to_n(int n) {\n    int total = 0;\n    for (int i = 1; i < n; ++i) total += i;\n    return total;\n}\n===\nint sum_to_n(int n) {\n    if (n <= 0) return 0;\n    int total = 0;\n    for (int i = 1; i <= n; ++i) total += i;\n    return total;\n}\n>>>REPLACE".to_string()
                            } else {
                                "<<<FILE: main.cpp\n<<<SEARCH\nfor (int i = 1; i < n; ++i) total += i;\n===\nfor (int i = 1; i <= n; ++i) total += i;\n>>>REPLACE".to_string()
                            };
                            JsonValue::from_pairs([
                                (
                                    "choices",
                                    JsonValue::array(vec![JsonValue::from_pairs([
                                        ("finish_reason", JsonValue::from("stop")),
                                        (
                                            "message",
                                            JsonValue::from_pairs([(
                                                "content",
                                                JsonValue::from(content),
                                            )]),
                                        ),
                                    ])]),
                                ),
                                (
                                    "usage",
                                    JsonValue::from_pairs([
                                        ("prompt_tokens", JsonValue::from(100u64)),
                                        ("completion_tokens", JsonValue::from(40u64)),
                                    ]),
                                ),
                            ])
                            .to_json_string()
                        } else {
                            r#"{"error":"bad request"}"#.to_string()
                        };
                        let http_resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            resp_body.len(),
                            resp_body
                        );
                        let _ = stream.write_all(http_resp.as_bytes());
                        let _ = stream.flush();
                    });
                }
                Err(ref e) if e.kind() == ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    let repo = setup_buggy_cpp_repo("audit-repair-e2e");
    let base_url = format!("http://{addr}");
    let cfg = SwarmConfig {
        repo_root: repo.clone(),
        deep_url: base_url.clone(),
        deep_model: "mock-deep".to_string(),
        fast_url: base_url,
        fast_model: "mock-deep".to_string(),
        workers: 1,
        workers_explicit: true,
        max_repairs: 2,
        edit_mode: EditMode::SearchReplace,
        oracle_cmd: Some(
            "clang++ -std=c++23 -Wall -Wextra -Werror main.cpp -o ./test_bin && ./test_bin && rm -f ./test_bin"
                .to_string(),
        ),
        enable_planner: false,
        enable_auditor: true,
        apply_winner: true,
        offline_only: true,
        ..SwarmConfig::default()
    };

    let outcome = swarm::execute_swarm(
        &cfg,
        "Fix sum_to_n including negative inputs",
        &["main.cpp".into()],
    )
    .expect("swarm execution should succeed");

    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();

    assert!(
        repair_seen.load(Ordering::Relaxed),
        "expected Stage 5.5 repair prompt to receive auditor veto"
    );
    assert_eq!(
        audit_calls.load(Ordering::Relaxed),
        2,
        "expected initial audit + re-audit after repair"
    );
    assert!(matches!(outcome.audit, AuditOutcome::Approved(_)));
    assert!(outcome.solved);
    assert!(outcome.applied);
    let updated = fs::read_to_string(repo.join("main.cpp")).unwrap();
    assert!(updated.contains("if (n <= 0) return 0;"));
    let _ = fs::remove_dir_all(&repo);
}

#[test]
fn content_cache_callers_and_verified_memory_expire() {
    let repo = make_temp_git_repo("evidence");
    fs::write(repo.join("engine.py"), "def price(x): return x + 1\n").unwrap();
    fs::write(repo.join("test_engine.py"), "assert price(1) == 2\n").unwrap();
    let files = vec!["engine.py".to_string()];
    let g = RepoGraph::cached(&repo).unwrap();
    assert_eq!(g.cache_hits, 0);
    assert_eq!(g.locate("fix price"), Some("engine.py".into()));
    assert!(g
        .evidence(&repo, "price", &files, 200)
        .contains("test_engine.py:1"));
    assert!(g.evidence(&repo, "price", &files, 5).is_empty());
    let warm = RepoGraph::cached(&repo).unwrap();
    assert_eq!(warm.cache_hits, 2);
    assert_eq!(
        warm.evidence(&repo, "price", &files, 200),
        g.evidence(&repo, "price", &files, 200)
    );
    let mem = mlx_swarm::memory::RepoMemory::open(&repo).unwrap();
    mem.record_verified("r", &files, "price is inclusive", "tree", "pytest")
        .unwrap();
    mem.add_lesson("user", &[], "pinned").unwrap();
    assert!(mem.render_relevant("price", 2, 300).contains("inclusive"));
    fs::write(repo.join("engine.py"), "def price(x): return x - 1\n").unwrap();
    assert_eq!(RepoGraph::cached(&repo).unwrap().cache_hits, 1);
    assert!(!mem.render_relevant("price", 2, 300).contains("inclusive"));
    assert!(mem.render_relevant("price", 2, 300).contains("pinned"));
    fs::remove_file(repo.join("engine.py")).unwrap();
    assert_eq!(RepoGraph::cached(&repo).unwrap().files.len(), 1);
    fs::remove_dir_all(repo).unwrap();
}

fn python_run_config(name: &str, url: String) -> SwarmConfig {
    let repo = make_temp_git_repo(name);
    fs::write(repo.join("test_visible.py"), "import a,b,unittest\nclass Visible(unittest.TestCase):\n    def test_types(self): self.assertIsInstance(a.value()+b.value(),int)\n").unwrap();
    for f in ["a.py", "b.py"] {
        fs::write(repo.join(f), "def value(): return 0\n").unwrap();
    }
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "fixture"]);
    SwarmConfig {
        repo_root: repo,
        strategy: mlx_swarm::execution::Strategy::Adaptive,
        offline_only: true,
        enable_planner: false,
        enable_auditor: false,
        apply_winner: true,
        deep_url: url.clone(),
        fast_url: url,
        max_repairs: 1,
        oracle_cmd: Some("python3 -m unittest discover".into()),
        ..Default::default()
    }
}

#[test]
fn adaptive_uses_one_worker_on_success_and_requires_red_then_green() {
    let (url, stop, server) = try_start_mock_mlx_server(Default::default()).unwrap();
    let mut cfg = python_run_config("red-green", url);
    cfg.enable_tdd = true;
    let out = swarm::execute_swarm(&cfg, "fix a.py", &["a.py".into()]).unwrap();
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
    assert!(out.applied);
    assert_eq!(out.candidates.len(), 1);
    assert!(!cfg.repo_root.join("test_regression.py").exists());
    let report = fs::read_to_string(
        cfg.repo_root
            .join(format!(".mlx-swarm/reports/{}.json", out.run_id)),
    )
    .unwrap();
    for phase in ["regression_red", "regression_green", "final_replay"] {
        assert!(report.contains(phase));
    }
    assert_eq!(
        json::parse(&report)
            .unwrap()
            .get("completion_tokens")
            .unwrap()
            .as_u64(),
        Some(90)
    );
    fs::remove_dir_all(cfg.repo_root).unwrap();
}

#[test]
fn independent_challenge_can_reject_all_apparently_passing_branches() {
    let (url, stop, server) = try_start_mock_mlx_server(Default::default()).unwrap();
    let mut cfg = python_run_config("challenge", url);
    cfg.challenge_cmd = Some("python3 -c 'import a; assert a.value() == 9'".into());
    let out = swarm::execute_swarm(&cfg, "fix a.py", &["a.py".into()]).unwrap();
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
    assert_eq!(out.candidates.len(), cfg.workers);
    assert!(!out.solved && !out.applied);
    assert!(fs::read_to_string(cfg.repo_root.join("a.py"))
        .unwrap()
        .contains("return 0"));
    assert!(!cfg.repo_root.join(".mlx-swarm/lessons.jsonl").exists());
    fs::remove_dir_all(cfg.repo_root).unwrap();
}

#[test]
fn deep_sorts_dependencies_checks_combined_patch_and_enforces_scope() {
    let (url, stop, server) = try_start_mock_mlx_server(Default::default()).unwrap();
    let mut cfg = python_run_config("deep-order", url);
    cfg.deep_decompose = true;
    cfg.challenge_cmd = Some("python3 -c 'import a,b; assert a.value()+b.value()==3'".into());
    let scope = ["a.py".to_owned(), "b.py".to_owned()];
    let blocked = swarm::execute_swarm(&cfg, "steps", &scope[..1]);
    assert!(blocked.unwrap_err().contains("exceeds user scope"));
    assert!(fs::read_to_string(cfg.repo_root.join("a.py"))
        .unwrap()
        .contains("return 0"));
    cfg.limits.tokens = 90;
    assert!(swarm::execute_swarm(&cfg, "steps", &scope).is_err());
    cfg.limits.tokens = 0;
    cfg.milestone_oracles.insert(
        "A".into(),
        "python3 -c 'import a,b; assert a.value()==1 and b.value()==0'".into(),
    );
    // A initially passes, but B violates A's contract. The cumulative replay must catch it.
    assert!(swarm::execute_swarm(&cfg, "steps", &scope)
        .unwrap_err()
        .contains("clean replay failed"));
    assert!(fs::read_to_string(cfg.repo_root.join("a.py"))
        .unwrap()
        .contains("return 0"));
    cfg.milestone_oracles.insert(
        "A".into(),
        "python3 -c 'import a; assert a.value()==1'".into(),
    );
    let out = swarm::execute_swarm(&cfg, "steps", &scope).unwrap();
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
    assert!(out.applied);
    assert_eq!(out.candidates.len(), 2);
    assert!(out.plan.invariants[0].starts_with("A:"));
    assert!(out.plan.invariants[1].starts_with("B:"));
    assert_eq!(out.plan.target_files, scope);
    assert!(!cfg.repo_root.join(".mlx-swarm/lessons.jsonl").exists());
    let raw = fs::read_to_string(
        cfg.repo_root
            .join(format!(".mlx-swarm/reports/{}.json", out.run_id)),
    )
    .unwrap();
    let report = json::parse(&raw).unwrap();
    let events = report.get("events").unwrap().as_array().unwrap();
    assert_eq!(
        events[events.len() - 2].get("event").unwrap().as_str(),
        Some("integration_review")
    );
    fs::remove_dir_all(cfg.repo_root).unwrap();
}

#[test]
fn strategies_respect_worker_caps_and_stop_on_missing_server() {
    use mlx_swarm::execution::Strategy;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let mut cfg = python_run_config("unavailable", url);
    for (mode, expected) in [
        (Strategy::Single, 1),
        (Strategy::Adaptive, 1),
        (Strategy::Fixed, 3),
    ] {
        cfg.strategy = mode;
        let out = swarm::execute_swarm(&cfg, "fix a.py", &["a.py".into()]).unwrap();
        assert_eq!(out.candidates.len(), expected);
        assert!(!out.solved);
    }
    cfg.limits.memory_mb = 1;
    assert!(swarm::execute_swarm(&cfg, "fix", &[])
        .unwrap_err()
        .contains("memory"));
    fs::remove_dir_all(cfg.repo_root).unwrap();
}

#[test]
fn concurrent_worktree_registration_preserves_siblings() {
    let repo = setup_buggy_cpp_repo("registry");
    let barrier = Arc::new(std::sync::Barrier::new(6));
    let handles: Vec<_> = (0..6)
        .map(|_| {
            let r = repo.clone();
            let b = barrier.clone();
            thread::spawn(move || {
                b.wait();
                let w = WorktreeSandbox::create(&r, "peer").unwrap();
                assert!(w.dir().join("main.cpp").is_file());
                w.cleanup();
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let out = Command::new("git")
        .args(["worktree", "list", "--porcelain"])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .filter(|s| s.starts_with("worktree "))
            .count(),
        1
    );
    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn invalid_dependencies_and_malformed_budgets_are_rejected() {
    use mlx_swarm::mlx::{order_milestones, Milestone};
    let stage = |id: &str, dep: &str| Milestone {
        id: id.into(),
        depends_on: vec![dep.into()],
        goal: String::new(),
        target_files: vec![],
        acceptance_criteria: String::new(),
    };
    assert!(order_milestones(vec![stage("A", "B"), stage("B", "A")]).is_err());
    assert!(order_milestones(vec![stage("A", "B")]).is_err());
    assert!(order_milestones(vec![stage("A", "B"), stage("A", "C")]).is_err());
    let repo = make_temp_git_repo("budget-config");
    let file = repo.join("config.json");
    for text in [
        r#"{"budget_tokens":-1}"#,
        r#"{"memory_mb":0.5}"#,
        r#"{"strategy":"oops"}"#,
    ] {
        fs::write(&file, text).unwrap();
        assert!(SwarmConfig::load(Some(&file)).is_err());
    }
    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn exited_shell_does_not_leave_a_reader_waiting_forever() {
    let dir = make_temp_git_repo("pipe");
    let result = oracle::run_oracle(&dir, "sleep 6 & exit 0", 1).unwrap();
    assert_eq!(result.exit_code, 124);
    assert!(result.duration_ms < 4000);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn standalone_check_runs_without_discovery_and_blocks_bad_patches_and_invalid_tests() {
    let (url, stop, server) = try_start_mock_mlx_server(Default::default()).unwrap();
    for (task, expected) in [
        ("fix a.py", Some(true)),
        ("unreachable", Some(false)),
        ("broken probe", None),
        ("retry probe", Some(true)),
    ] {
        let mut cfg = python_run_config("standalone", url.clone());
        cfg.caller_check = true;
        cfg.workers = 1;
        cfg.oracle_cmd = Some("python3 -c 'import a; assert isinstance(a.value(), int)'".into());
        let result = swarm::execute_swarm(&cfg, task, &["a.py".into()]);
        if let Some(applied) = expected {
            let outcome = result.unwrap();
            assert_eq!(outcome.applied, applied);
            let report = fs::read_to_string(
                cfg.repo_root
                    .join(format!(".mlx-swarm/reports/{}.json", outcome.run_id)),
            )
            .unwrap();
            assert!(report.contains("regression_red") && report.contains("regression_green"));
            assert_eq!(report.contains("caller_retry"), task == "retry probe");
            assert_eq!(
                report.matches("regression_red").count(),
                if task == "retry probe" { 2 } else { 1 }
            );
        } else {
            assert!(result
                .err()
                .unwrap()
                .contains("no attributable failing test"));
        }
        assert!(!cfg.repo_root.join("test_regression.py").exists());
        assert_eq!(
            fs::read_to_string(cfg.repo_root.join("a.py"))
                .unwrap()
                .contains("return 1"),
            expected == Some(true)
        );
        fs::remove_dir_all(cfg.repo_root).unwrap();
    }
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
}

#[test]
fn bounded_review_fixtures_enforce_single_distinct_repair() {
    let (url, stop, server) = try_start_mock_mlx_server(Default::default()).unwrap();
    for (case, policy, approved, audits, repairs) in [
        ("recover", "repair", true, 2, 1),
        ("unchanged", "repair", false, 1, 1),
        ("veto twice", "repair", false, 2, 1),
        ("broken repair", "repair", false, 1, 1),
        ("gate", "gate", false, 1, 0),
        ("bad review", "repair", false, 1, 0),
    ] {
        let mut cfg = python_run_config("bounded-review", url.clone());
        cfg.policies.bounded = true;
        cfg.workers = 1;
        cfg.set_audit_policy(policy).unwrap();
        let out = swarm::execute_swarm(&cfg, &format!("review fixture {case}"), &["a.py".into()])
            .unwrap();
        let report = fs::read_to_string(
            cfg.repo_root
                .join(format!(".mlx-swarm/reports/{}.json", out.run_id)),
        )
        .unwrap();
        let data = json::parse(&report).unwrap();
        let events = data.get("events").unwrap().as_array().unwrap();
        let count = |role: &str| {
            events
                .iter()
                .filter(|e| e.get("role").and_then(|v| v.as_str()) == Some(role))
                .count()
        };
        assert_eq!(out.applied, approved, "{case}: {report}");
        assert_eq!(count("audit"), audits, "{case}");
        assert_eq!(count("audit_repair"), repairs, "{case}");
        if case == "unchanged" {
            assert!(report.contains("unchanged vetoed patch"));
        }
        let src = fs::read_to_string(cfg.repo_root.join("a.py")).unwrap();
        assert!(src.contains(if approved { "return 2" } else { "return 0" }));
        fs::remove_dir_all(cfg.repo_root).unwrap();
    }
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
}

#[test]
fn verified_milestone_fixtures_isolate_and_replay() {
    let (url, stop, server) = try_start_mock_mlx_server(Default::default()).unwrap();
    for case in [
        "normal",
        "retry milestone",
        "blocked milestone",
        "integration failure",
        "scope",
        "budget",
    ] {
        let mut cfg = python_run_config("verified-steps", url.clone());
        cfg.deep_decompose = true;
        cfg.workers = 1;
        cfg.policies.bounded = true;
        cfg.policies.verified = true;
        cfg.policies.recovery = true;
        let paths = ["a.py".into(), "b.py".into()];
        if case == "budget" {
            cfg.limits.tokens = 90;
        }
        if case == "integration failure" {
            cfg.challenge_cmd = Some("python3 -c 'assert False'".into());
        }
        let result = swarm::execute_swarm(
            &cfg,
            &format!("isolation fixture {case}"),
            if case == "scope" { &paths[..1] } else { &paths },
        );
        let ok = matches!(case, "normal" | "retry milestone");
        if ok {
            let out = result.unwrap();
            assert!(out.applied);
            let report = fs::read_to_string(
                cfg.repo_root
                    .join(format!(".mlx-swarm/reports/{}.json", out.run_id)),
            )
            .unwrap();
            assert_eq!(report.matches("\"checkpoint\"").count(), 2);
            assert_eq!(report.contains("\"replan\""), case == "retry milestone");
        } else {
            assert!(result.is_err(), "{case}");
        }
        for (path, expected) in paths.iter().zip([1, 2]) {
            let body = fs::read_to_string(cfg.repo_root.join(path)).unwrap();
            assert!(
                body.contains(&format!("return {}", if ok { expected } else { 0 })),
                "{case} {body}"
            );
        }
        if !ok {
            assert!(!cfg.repo_root.join(".mlx-swarm/lessons.jsonl").exists());
        }
        fs::remove_dir_all(cfg.repo_root).unwrap();
    }
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
}

#[test]
fn cli_context_rejection_has_no_inference_charge_and_preserves_source() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let cfg = python_run_config("admission", url.clone());
    let example = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../config/bounded.example.json");
    assert!(SwarmConfig::load(Some(&example)).unwrap().policies.verified);
    let result = Command::new(env!("CARGO_BIN_EXE_mlx-swarm"))
        .args(["run", "--config"])
        .arg(example)
        .arg("--repo")
        .arg(&cfg.repo_root)
        .args([
            "--no-planner",
            "--offline",
            "--file",
            "a.py",
            "--task",
            "fix value",
            "--deep-url",
            &url,
            "--fast-url",
            &url,
            "--deep-context-tokens",
            "1024",
            "--deep-profile",
            "compact",
            "--memory-mb",
            "0",
            "--oracle",
            "python3 -m unittest discover",
            "--apply",
        ])
        .output()
        .unwrap();
    assert!(!result.status.success());
    let path = fs::read_dir(cfg.repo_root.join(".mlx-swarm/reports"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let report = fs::read_to_string(path).unwrap();
    assert!(
        report.contains("context_exhausted") && report.contains("compact"),
        "{report}"
    );
    assert_eq!(
        json::parse(&report)
            .unwrap()
            .get("charged_tokens")
            .unwrap()
            .as_usize(),
        Some(0)
    );
    assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    assert!(fs::read_to_string(cfg.repo_root.join("a.py"))
        .unwrap()
        .contains("return 0"));
    fs::remove_dir_all(cfg.repo_root).unwrap();
}

#[test]
fn capacity_escalation_uses_deep_before_spending_fast_tokens() {
    let (fast, stop_fast, server_fast) = try_start_mock_mlx_server(Default::default()).unwrap();
    let (deep, stop, server) = try_start_mock_mlx_server(Default::default()).unwrap();
    let mut cfg = python_run_config("capacity", deep);
    cfg.fast_url = fast;
    cfg.workers = 1;
    cfg.policies.bounded = true;
    cfg.policies.fast_window = 1024;
    cfg.policies.fast = mlx_swarm::context::Profile::Compact;
    cfg.policies.deep = mlx_swarm::context::Profile::Standard;
    let out = swarm::execute_swarm(&cfg, "fix value", &["a.py".into()]).unwrap();
    stop_fast.store(true, Ordering::Relaxed);
    stop.store(true, Ordering::Relaxed);
    server_fast.join().unwrap();
    server.join().unwrap();
    let report = fs::read_to_string(
        cfg.repo_root
            .join(format!(".mlx-swarm/reports/{}.json", out.run_id)),
    )
    .unwrap();
    assert!(out.applied && report.contains("\"escalate\""), "{report}");
    assert_eq!(report.matches("\"inference\"").count(), 1);
    fs::remove_dir_all(cfg.repo_root).unwrap();
}

fn mock_jev(url: String) -> SwarmConfig {
    SwarmConfig {
        jev_api_key: Some("dummy-local-token".into()),
        jev_api_url: Some(url),
        allow_jev_host: true,
        ..Default::default()
    }
}

fn passing_patch(id: usize, diff: &str) -> CandidateReport {
    CandidateReport {
        id,
        temperature: 0.0,
        attempts: 1,
        passed_oracle: true,
        oracle_kind: OracleKind::TestsPassed,
        test_count: Some(1),
        warning_count: 0,
        error_count: 0,
        changed_paths: vec!["a.py".into()],
        diff: diff.into(),
        oracle_summary: "private raw output".into(),
        pruned_reason: None,
    }
}

#[test]
fn jev_ranking_abstains_on_a_tie_and_gates_the_exact_fallback() {
    let (tx, rx) = std::sync::mpsc::channel();
    let (url, stop, server) = start_mock_http(move |body| {
        tx.send(body.to_string()).unwrap();
        if body.contains("\"winner\"") {
            r#"{"answers":{"winner":{"type":"choice","choice":"patch_1lines_0warn_w1","confidence":1,"probabilities":{"patch_1lines_0warn_w1":0.5,"patch_1lines_0warn_w2":0.5}}}}"#.into()
        } else {
            r#"{"answers":{"safe_to_merge":{"type":"noul","noul":0.1}},"usage":{"cost":0.001}}"#.into()
        }
    }).unwrap();
    let client = mlx_swarm::decision::JevClient::from_config(&mock_jev(url)).unwrap();
    let short = passing_patch(2, "+ok");
    let candidates = [
        passing_patch(1, "+longer"),
        short.clone(),
        passing_patch(3, "+ok"),
    ];
    let result = client.pick_winner("fix", &[], &candidates).unwrap();
    assert_eq!(result.winner_id, Some(2));
    assert_eq!(result.merge_decision, MergeDecision::Reject);
    let ranked = rx.try_recv().unwrap();
    assert!(!ranked.contains("private raw output") && !ranked.contains("0warn_w3"));
    let safety = rx.try_recv().unwrap();
    assert!(safety.contains("+ok") && !safety.contains("+longer"));
    let dup = client
        .pick_winner("fix", &[], &[short, passing_patch(4, "+ok")])
        .unwrap();
    assert_eq!(dup.merge_decision, MergeDecision::Reject);
    assert!(rx.try_recv().unwrap().contains("selected_diff"));
    assert!(rx.try_recv().is_err());
    assert_eq!(client.total_cost_usd(), 0.002);
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
}

#[test]
fn jev_timeout_opens_shared_circuit_and_cannot_approve_the_fallback() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let (url, stop, server) = start_mock_http(move |_| {
        count.fetch_add(1, Ordering::Relaxed);
        thread::sleep(Duration::from_millis(500));
        r#"{"answers":{"safe_to_merge":{"noul":1}}}"#.into()
    })
    .unwrap();
    let mut cfg = mock_jev(url);
    cfg.jev_timeout_ms = 100;
    let start = Instant::now();
    for _ in 0..2 {
        let judge = mlx_swarm::decision::build_decision_engine(&cfg);
        let v = judge
            .pick_winner(
                "fix",
                &[],
                &[passing_patch(0, "+short"), passing_patch(1, "+x")],
            )
            .unwrap();
        assert_eq!(v.winner_id, Some(1));
        assert_eq!(v.merge_decision, MergeDecision::Undecided);
        assert_eq!(v.safe_to_merge_prob, None);
    }
    assert!(start.elapsed() < Duration::from_millis(450));
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
}

#[test]
fn jev_state_cap_deadline_and_reserved_safety_calls() {
    let (tx, rx) = std::sync::mpsc::channel();
    let (url, stop, server) = start_mock_http(move |body| {
        tx.send(body.to_string()).unwrap();
        r#"{"answers":{"safe_to_merge":{"noul":0.95}}}"#.into()
    })
    .unwrap();
    let mut cfg = mock_jev(url);
    cfg.jev_max_calls = 1;
    cfg.jev_max_state_bytes = 110;
    let client = mlx_swarm::decision::JevClient::from_config(&cfg).unwrap();
    assert!(client.route_task("fix typo", 1).unwrap().use_fast_tier);
    let huge = passing_patch(0, &"🚀".repeat(40));
    assert_eq!(
        client
            .pick_winner("fix", &[], &[huge])
            .unwrap()
            .merge_decision,
        MergeDecision::Undecided
    );
    assert!(rx.try_recv().is_err());
    let candidates = [passing_patch(0, "+x")];
    assert_eq!(
        client
            .pick_winner("fix", &[], &candidates)
            .unwrap()
            .merge_decision,
        MergeDecision::Accept
    );
    assert!(rx.try_recv().unwrap().contains("selected_diff"));
    assert_eq!(
        client
            .pick_winner("fix", &[], &candidates)
            .unwrap()
            .merge_decision,
        MergeDecision::Undecided
    );
    cfg.execution = Arc::new(mlx_swarm::execution::Execution::new(
        mlx_swarm::execution::Limits {
            seconds: 1,
            ..Default::default()
        },
    ));
    let client = mlx_swarm::decision::JevClient::from_config(&cfg).unwrap();
    assert_eq!(
        client
            .pick_winner("fix", &[], &candidates)
            .unwrap()
            .merge_decision,
        MergeDecision::Undecided
    );
    assert!(rx.try_recv().is_err());
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
}

#[test]
fn jev_observation_is_post_decision_and_uncertainty_requires_real_audit() {
    let (url, stop, server) = try_start_mock_mlx_server(Default::default()).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let (judge, halt, remote) = start_mock_http(move |body| {
        tx.send(body.to_string()).unwrap();
        if body.contains("steps") {
            r#"{"answers":{"safe_to_merge":{"noul":0.01}}}"#.into()
        } else {
            r#"{"answers":{"safe_to_merge":{"noul":1.1}}}"#.into()
        }
    })
    .unwrap();
    for (name, observe, audit, offline, applied) in [
        ("observe", true, "off", false, true),
        ("blocked", false, "off", false, false),
        ("advisory", false, "observe", false, false),
        ("approved", false, "gate", false, true),
        ("offline", true, "off", true, true),
    ] {
        let mut cfg = python_run_config(name, url.clone());
        cfg.set_audit_policy(audit).unwrap();
        cfg.jev_api_key = Some("dummy-local-token".into());
        cfg.jev_api_url = Some(judge.clone());
        cfg.allow_jev_host = true;
        cfg.offline_only = offline;
        cfg.auto_tier = false;
        cfg.jev_observe = observe;
        cfg.deep_decompose = observe;
        let files = if observe {
            vec!["a.py".into(), "b.py".into()]
        } else {
            vec!["a.py".into()]
        };
        let out =
            swarm::execute_swarm(&cfg, if observe { "steps" } else { "fix a.py" }, &files).unwrap();
        assert_eq!((out.solved, out.applied), (applied, applied), "{name}");
        assert_eq!(
            out.merge_decision,
            if observe {
                MergeDecision::Accept
            } else {
                MergeDecision::Undecided
            }
        );
        let raw = fs::read_to_string(
            cfg.repo_root
                .join(format!(".mlx-swarm/reports/{}.json", out.run_id)),
        )
        .unwrap();
        assert!(!raw.contains("dummy-local-token"));
        let report = json::parse(&raw).unwrap();
        assert_eq!(
            report.get("jev_calls").unwrap().as_u64(),
            Some(u64::from(!offline))
        );
        if !offline {
            let body = rx.try_recv().unwrap();
            assert!(body.contains("selected_diff"));
            if observe {
                assert!(
                    body.contains("a.py") && body.contains("b.py") && body.contains("a returns 1")
                );
                assert!(raw.contains("\"decision\": \"Reject\""));
            }
        }
        assert!(rx.try_recv().is_err());
        fs::remove_dir_all(cfg.repo_root).unwrap();
    }
    stop.store(true, Ordering::Relaxed);
    halt.store(true, Ordering::Relaxed);
    server.join().unwrap();
    remote.join().unwrap();
}

#[test]
fn jev_review_cli_sends_only_the_supplied_task_and_diff_and_honors_offline() {
    let (tx, rx) = std::sync::mpsc::channel();
    let (url, stop, server) = start_mock_http(move |body| {
        tx.send(body.to_string()).unwrap();
        r#"{"answers":{"safe_to_merge":{"type":"noul","noul":0.9}}}"#.into()
    })
    .unwrap();
    let run = |offline: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_mlx-swarm"));
        cmd.env_clear()
            .env("JEV_API_KEY", "local-test")
            .env("JEV_API_URL", &url)
            .args([
                "jev-review",
                "--env-file",
                "/dev/null",
                "--allow-jev-host",
                "--task",
                "test patch",
            ]);
        if offline {
            cmd.env("SWARM_OFFLINE", "1");
        }
        let mut child = cmd
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(b"+fix\n").unwrap();
        child.wait_with_output().unwrap()
    };
    let result = run(false);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let answer = json::parse(&String::from_utf8(result.stdout).unwrap()).unwrap();
    assert_eq!(answer.get("decision").unwrap().as_str(), Some("Accept"));
    let request = json::parse(&rx.try_recv().unwrap()).unwrap();
    assert_eq!(
        request.get("state"),
        Some(
            &json::parse(r#"{"task":"test patch","invariants":[],"selected_diff":"+fix\n"}"#)
                .unwrap()
        )
    );
    assert!(!run(true).status.success());
    assert!(rx.try_recv().is_err());
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
}

#[test]
fn jev_only_intervenes_with_clear_routing_and_progress_evidence() {
    let (tx, rx) = std::sync::mpsc::channel();
    let (url, stop, server) = start_mock_http(move |body| {
        tx.send(body.to_owned()).unwrap();
        if body.contains("cross-file") {
            r#"{"answers":{"fast_tier":{"noul":0.99},"multi_file":{"noul":0.95}}}"#.into()
        } else if body.contains("converging") {
            r#"{"answers":{"converging":{"noul":-1}}}"#.into()
        } else {
            r#"{"answers":{"fast_tier":{"noul":0.5},"multi_file":{"noul":0.5}}}"#.into()
        }
    })
    .unwrap();
    let client = mlx_swarm::decision::JevClient::from_config(&mock_jev(url)).unwrap();
    assert!(!client.route_task("fix", 2).unwrap().use_fast_tier);
    assert!(
        !client
            .check_convergence("same", "same")
            .unwrap()
            .should_continue
    );
    assert!(rx.try_recv().is_err());
    assert!(client.route_task("fix", 1).unwrap().use_fast_tier);
    assert!(!client.route_task("cross-file", 1).unwrap().use_fast_tier);
    assert!(
        client
            .check_convergence("type error", "missing helper")
            .unwrap()
            .should_continue
    );
    assert_eq!(rx.try_iter().count(), 3);
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
}

fn reply(content: &str, finish: &str) -> String {
    JsonValue::from_pairs([
        (
            "choices",
            JsonValue::array(vec![JsonValue::from_pairs([
                ("finish_reason", finish.into()),
                (
                    "message",
                    JsonValue::from_pairs([("content", content.into())]),
                ),
            ])]),
        ),
        (
            "usage",
            JsonValue::from_pairs([
                ("prompt_tokens", 210usize.into()),
                ("completion_tokens", 44usize.into()),
            ]),
        ),
    ])
    .to_json_string()
}

fn message(req: &JsonValue, index: usize) -> &str {
    req.get("messages")
        .unwrap()
        .get_index(index)
        .unwrap()
        .get("content")
        .unwrap()
        .as_str()
        .unwrap()
}

fn run_events(cfg: &SwarmConfig) -> Vec<JsonValue> {
    let mut reports = fs::read_dir(cfg.repo_root.join(".mlx-swarm/reports")).unwrap();
    let path = reports.next().unwrap().unwrap().path();
    assert!(reports.next().is_none());
    let report = json::parse(&fs::read_to_string(path).unwrap()).unwrap();
    let swap = report.get("swap_used_mb").unwrap();
    assert!(swap.get("start").is_some() && swap.get("end").is_some());
    report.get("events").unwrap().as_array().unwrap().to_vec()
}

#[test]
fn one_target_skips_planning_and_includes_bounded_visible_evidence() {
    use mlx_swarm::execution::Strategy;
    let (tx, rx) = std::sync::mpsc::channel();
    let (url, stop, server) = start_mock_http(move |body| {
        tx.send(json::parse(body).unwrap()).unwrap();
        reply("<think>plan</think>\n```python\ndef widget():\n    return '<think>literal</think>'\n```", "stop")
    }).unwrap();
    let task = "Fix widget.\n  Keep  internal spaces.\nλ";
    for strategy in [
        Strategy::Single,
        Strategy::Adaptive,
        Strategy::Legacy,
        Strategy::Fixed,
    ] {
        let mut cfg = python_run_config("one-target", url.clone());
        cfg.workers = 1;
        cfg.strategy = strategy;
        cfg.enable_planner = true;
        cfg.oracle_cmd = Some("python3 -B test_visible.py".into());
        cfg.repo_map_chars = 0;
        fs::write(
            cfg.repo_root.join("a.py"),
            format!(
                "{}def widget():\n    raise NotImplementedError('stub')\n",
                "# comment\n".repeat(8)
            ),
        )
        .unwrap();
        fs::write(
            cfg.repo_root.join("test_visible.py"),
            "from a import widget\nassert widget() == '<think>literal</think>'\n",
        )
        .unwrap();
        fs::write(
            cfg.repo_root.join("test_hidden.py"),
            "assert widget() != 'never_send_me'\n",
        )
        .unwrap();
        let hints = if strategy == Strategy::Single {
            vec!["a.py".into()]
        } else {
            vec![]
        };
        let result = swarm::execute_swarm(&cfg, task, &hints).unwrap();
        assert!(result.solved && result.applied, "{result:?}");
        assert_eq!(result.plan.target_files, ["a.py"]);
        let request = rx.try_recv().unwrap();
        assert!(rx.try_recv().is_err());
        assert_eq!(request.get("max_tokens").unwrap().as_usize(), Some(1536));
        let sys = message(&request, 0);
        for part in [
            task,
            "Traceback",
            "NotImplementedError: stub",
            "assert widget() ==",
            "=== FILE: a.py",
        ] {
            assert!(sys.contains(part), "missing {part:?} in {sys}");
        }
        assert!(!sys.contains("Mandatory invariants:") && !sys.contains("never_send_me"));
        assert!(!cfg.repo_root.join(".mlx-swarm/lessons.jsonl").exists());
        let events = run_events(&cfg);
        assert_eq!(
            events.last().unwrap().get("event").unwrap().as_str(),
            Some("decision")
        );
        fs::remove_dir_all(cfg.repo_root).unwrap();
    }
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
}

#[test]
fn ambiguous_planner_notes_do_not_reach_the_auditor_or_unlock_tests() {
    let (tx, rx) = std::sync::mpsc::channel();
    let (url, stop, server) = start_mock_http(move |body| {
        let request = json::parse(body).unwrap();
        let sys = message(&request, 0);
        let content = if sys.contains("principal systems architect") {
            r#"{"target_files":["a.py","b.py","test_visible.py"],"invariants":["invented_rule"]}"#
        } else if sys.contains("adversarial code auditor") {
            r#"{"approved":true,"risk_level":"low","findings":[]}"#
        } else {
            "### FILE: a.py\ndef value(): return 1\n### FILE: b.py\ndef value(): return 2"
        };
        tx.send(request).unwrap();
        reply(content, "stop")
    })
    .unwrap();
    for omit in [false, true] {
        let mut cfg = python_run_config("notes", url.clone());
        cfg.enable_planner = true;
        cfg.no_planner_invariants = omit;
        cfg.enable_auditor = true;
        cfg.edit_mode = EditMode::WholeFile;
        let task = "Fix value across both modules.\n  Preserve spacing.";
        let out = swarm::execute_swarm(&cfg, task, &[]).unwrap();
        assert!(out.applied, "{out:?}");
        assert_eq!(out.plan.target_files, ["a.py", "b.py"]);
        let calls: Vec<_> = rx.try_iter().collect();
        assert_eq!(calls.len(), 3);
        let worker = message(&calls[1], 0);
        assert!(worker.contains(task) && !worker.contains("Mandatory invariants:"));
        assert_eq!(worker.contains("invented_rule"), !omit);
        assert_eq!(worker.contains("Advisory notes"), !omit);
        let audit = message(&calls[2], 1);
        assert!(audit.contains(task) && !audit.contains("invented_rule"));
        fs::remove_dir_all(cfg.repo_root).unwrap();
    }
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
}

#[test]
fn repeated_failed_diff_stops_all_strategies_before_a_second_oracle() {
    use mlx_swarm::execution::Strategy;
    let (url, stop, server) =
        start_mock_http(move |_| reply("```python\ndef value(): return 1\n```", "stop")).unwrap();
    for strategy in [
        Strategy::Single,
        Strategy::Adaptive,
        Strategy::Legacy,
        Strategy::Fixed,
    ] {
        let mut cfg = python_run_config("repeat", url.clone());
        cfg.strategy = strategy;
        cfg.workers = 1;
        cfg.max_repairs = 5;
        cfg.oracle_cmd = Some("python3 -B -c 'import a; assert a.value()==2'".into());
        let result = swarm::execute_swarm(&cfg, "fix value", &["a.py".into()]).unwrap();
        assert!(!result.applied && !result.solved);
        let events = run_events(&cfg);
        let count = |key, value| {
            events
                .iter()
                .filter(|e| e.get(key).and_then(JsonValue::as_str) == Some(value))
                .count()
        };
        assert_eq!(count("event", "inference"), 2);
        assert_eq!(count("phase", "candidate"), 1);
        assert_eq!(count("reason", "repeated_failed_diff"), 1);
        assert_eq!(result.candidates[0].attempts, 2);
        fs::remove_dir_all(cfg.repo_root).unwrap();
    }
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
}

#[test]
fn truncated_and_failed_requests_are_accounted_and_never_applied() {
    for (status, finish) in [("500 Internal Server Error", "error"), ("200 OK", "length")] {
        let (url, stop, server) = start_mock_response(status, move |_| {
            reply("```python\ndef value(): return 1\n```", finish)
        })
        .unwrap();
        let mut cfg = python_run_config("usage", url);
        cfg.strategy = mlx_swarm::execution::Strategy::Single;
        let result = swarm::execute_swarm(&cfg, "fix a.py", &[]).unwrap();
        assert!(!result.applied && !result.solved);
        assert_eq!(
            fs::read_to_string(cfg.repo_root.join("a.py")).unwrap(),
            "def value(): return 0\n"
        );
        let events = run_events(&cfg);
        let calls: Vec<_> = events
            .iter()
            .filter(|e| e.get("event").unwrap().as_str() == Some("inference"))
            .collect();
        assert_eq!(calls.len(), 1);
        let call = calls[0];
        assert_eq!(call.get("finish_reason").unwrap().as_str(), Some(finish));
        assert_eq!(call.get("ok").unwrap().as_bool(), Some(false));
        assert_eq!(call.get("reserved").unwrap().as_usize(), Some(1536));
        assert_eq!(
            call.get("tokens_estimated").unwrap().as_bool(),
            Some(finish == "error")
        );
        assert_eq!(
            call.get("completion_complete").unwrap().as_bool(),
            Some(finish == "length")
        );
        assert_eq!(
            call.get("completion_tokens").unwrap().as_usize(),
            (finish == "length").then_some(44)
        );
        assert!(call.get("prompt_tokens").unwrap().as_usize().unwrap() > 0);
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();
        fs::remove_dir_all(cfg.repo_root).unwrap();
    }
}

#[test]
fn cli_swap_limit_stops_before_any_oracle_or_server_access() {
    let cfg = python_run_config("preflight", "127.0.0.1:1".into());
    let out = Command::new(env!("CARGO_BIN_EXE_mlx-swarm"))
        .args(["run", "--repo"])
        .arg(&cfg.repo_root)
        .args([
            "--task",
            "fix a.py",
            "--offline",
            "--strategy",
            "legacy",
            "--max-swap-mb",
            "0",
            "--no-planner-invariants",
            "--visible-test-chars",
            "64",
            "--allow-test-edits",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("swap"));
    let events = run_events(&cfg);
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].get("allow_test_edits").unwrap().as_bool(),
        Some(true)
    );
    assert_eq!(
        events[0].get("no_planner_invariants").unwrap().as_bool(),
        Some(true)
    );
    assert_eq!(
        events[0].get("visible_test_chars").unwrap().as_usize(),
        Some(64)
    );
    fs::remove_dir_all(cfg.repo_root).unwrap();
}

#[test]
fn test_discovery_excludes_hidden_files_and_bounds_excerpts() {
    let root = make_temp_git_repo("test-discovery");
    fs::write(root.join("engine.rs"), "pub fn calculate() -> usize { 3 }").unwrap();
    fs::write(
        root.join("lib.rs"),
        "mod engine;\n#[cfg(test)]\nmod tests { fn check() { assert_eq!(calculate(),3); } }\n",
    )
    .unwrap();
    fs::write(
        root.join("test_hidden.rs"),
        "fn withheld() { calculate(); }",
    )
    .unwrap();
    fs::write(
        root.join("test_visible.rs"),
        "fn visible() { calculate(); }",
    )
    .unwrap();
    fs::write(root.join("test_other.rs"), "fn unrelated() { ignored(); }").unwrap();
    let graph = RepoGraph::index(&root).unwrap();
    let targets = ["engine.rs".into()];
    let tests = graph.visible_tests(&root, &targets, 3600);
    assert!(tests.contains("visible()") && tests.contains("assert_eq!"));
    assert!(!tests.contains("withheld") && !tests.contains("unrelated"));
    assert!(!graph.render_map(&targets, 3600).contains("withheld"));
    assert!(graph.visible_tests(&root, &targets, 0).is_empty());
    assert!(graph.visible_tests(&root, &targets, 50).chars().count() <= 50);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn mutation_gate_controls_apply_without_additional_model_calls() {
    use mlx_swarm::execution::Strategy;
    for (source, oracle, expected, reason) in [
        (
            "def value():\n    return 1 + 2",
            "import a\nassert a.value() == 3",
            "approved",
            "passed",
        ),
        (
            "def value():\n    return 1 + 2",
            "import a\nassert callable(a.value)",
            "abstained",
            "weak_oracle",
        ),
        (
            "def value():\n    pass",
            "import a\nassert callable(a.value)",
            "abstained",
            "insufficient_mutants",
        ),
        ("def broken(:", "assert True", "rejected", "static_failed"),
    ] {
        let (url, stop, server) =
            start_mock_http(move |_| reply(&format!("```python\n{source}\n```"), "stop")).unwrap();
        let mut cfg = python_run_config("mutation", url);
        cfg.strategy = Strategy::Single;
        cfg.oracle_cmd = Some("python3 -B test_visible.py".into());
        cfg.mutation_floor_pct = Some(50);
        let original = fs::read(cfg.repo_root.join("a.py")).unwrap();
        fs::write(cfg.repo_root.join("test_visible.py"), oracle).unwrap();
        let out = swarm::execute_swarm(&cfg, "fix a.py", &["a.py".into()]).unwrap();
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();
        assert_eq!(out.verdict.label(), expected);
        assert_eq!(out.verdict.reason(), reason);
        assert_eq!(out.applied, expected == "approved");
        assert_eq!(out.solved, out.applied);
        let events = run_events(&cfg);
        let count = |kind| {
            events
                .iter()
                .filter(|e| e.get("event").unwrap().as_str() == Some(kind))
                .count()
        };
        assert_eq!(count("inference"), 1);
        assert_eq!(count("mutation"), 1);
        assert_eq!(
            events.last().unwrap().get("verdict").unwrap().as_str(),
            Some(expected)
        );
        let path = out.patch_file.unwrap();
        assert_eq!(
            path.to_string_lossy().ends_with(".abstained.patch"),
            expected == "abstained"
        );
        assert_eq!(
            finalize::parse_pinned_base_tree(&fs::read_to_string(path).unwrap()),
            Some(out.base_tree_hash)
        );
        if !out.applied {
            assert_eq!(fs::read(cfg.repo_root.join("a.py")).unwrap(), original);
            assert!(!cfg.repo_root.join(".mlx-swarm/lessons.jsonl").exists());
        }
        fs::remove_dir_all(cfg.repo_root).unwrap();
    }
}

#[test]
fn mutation_gate_scores_the_final_cumulative_patch_once() {
    let (url, stop, server) = try_start_mock_mlx_server(Default::default()).unwrap();
    let mut cfg = python_run_config("deep-mutation", url);
    cfg.deep_decompose = true;
    cfg.mutation_floor_pct = Some(100);
    let out = swarm::execute_swarm(&cfg, "steps", &["a.py".into(), "b.py".into()]).unwrap();
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
    assert_eq!(out.verdict.label(), "abstained");
    assert!(!out.solved && !out.applied);
    for name in ["a.py", "b.py"] {
        assert!(fs::read_to_string(cfg.repo_root.join(name))
            .unwrap()
            .contains("return 0"));
    }
    let events = run_events(&cfg);
    assert_eq!(
        events
            .iter()
            .filter(|e| e.get("event").unwrap().as_str() == Some("mutation"))
            .count(),
        1
    );
    assert_eq!(
        events[events.len() - 2].get("event").unwrap().as_str(),
        Some("integration_review")
    );
    fs::remove_dir_all(cfg.repo_root).unwrap();
}

#[test]
fn mutation_floor_requires_an_explicit_valid_percentage() {
    assert!(SwarmConfig::default().mutation_floor_pct.is_none());
    let dir = make_temp_git_repo("mutation-config");
    let path = dir.join("config.json");
    for value in ["0", "101", "-1", "2.5", "null", "false", "50"] {
        fs::write(&path, format!("{{\"mutation_floor_pct\":{value}}}")).unwrap();
        let res = SwarmConfig::load(Some(&path));
        if value == "50" {
            assert_eq!(res.unwrap().mutation_floor_pct, Some(50));
        } else {
            assert!(res.is_err());
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn clean_retries_show_runtime_values_and_keep_only_short_compile_drafts() {
    use mlx_swarm::execution::Strategy;
    for (draft, keep) in [
        ("def value(): return 1  # FAILED_DRAFT", false),
        ("def value(: return 1  # FAILED_DRAFT", true),
    ] {
        let (tx, rx) = std::sync::mpsc::channel();
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let (url, stop, server) = start_mock_http(move |body| {
            tx.send(json::parse(body).unwrap()).unwrap();
            let src = if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                draft
            } else {
                "def value(): return 3"
            };
            reply(&format!("```python\n{src}\n```"), "stop")
        })
        .unwrap();
        let mut cfg = python_run_config("clean-retry", url);
        cfg.strategy = Strategy::Single;
        cfg.max_repairs = 2;
        cfg.policies.set("recovery_policy", "clean").unwrap();
        cfg.oracle_cmd = Some("python3 -B test_visible.py".into());
        fs::write(
            cfg.repo_root.join("test_visible.py"),
            "import a\nassert a.value() == 3, (a.value(), 3)",
        )
        .unwrap();
        let result = swarm::execute_swarm(&cfg, "fix value", &["a.py".into()]).unwrap();
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();
        assert!(result.applied);
        let requests = rx.try_iter().collect::<Vec<_>>();
        assert_eq!(requests.len(), 2);
        let second = &requests[1];
        assert_eq!(message(second, 1).contains("FAILED_DRAFT"), keep);
        assert_eq!(message(second, 1).contains("previous patch attempt"), keep);
        if !keep {
            assert!(message(second, 1).contains("AssertionError: (1, 3)"));
            assert!(message(second, 1).contains(r#""result":1"#));
        }
        fs::remove_dir_all(cfg.repo_root).unwrap();
    }
}

#[test]
fn function_edits_run_serially_and_never_apply_a_partial_set() {
    for escape in [false, true] {
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let (url, stop, server) = start_mock_http(move |body| {
            let request = json::parse(body).unwrap();
            assert!(message(&request, 1).contains("complete function value"));
            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
            let extra = if escape && n == 2 { "\nother = 4" } else { "" };
            reply(
                &format!("```python\ndef value(): return {n}{extra}\n```"),
                "stop",
            )
        })
        .unwrap();
        let mut cfg = python_run_config("strict-function", url);
        cfg.strategy = mlx_swarm::execution::Strategy::Single;
        cfg.edit_mode = EditMode::Function;
        cfg.oracle_cmd = Some("python3 -B test_visible.py".into());
        fs::write(
            cfg.repo_root.join("test_visible.py"),
            "import a, b\nassert a.value()+b.value() == 3",
        )
        .unwrap();
        let result =
            swarm::execute_swarm(&cfg, "fix value", &["a.py".into(), "b.py".into()]).unwrap();
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();
        assert_eq!(result.applied, !escape);
        let events = run_events(&cfg);
        assert_eq!(
            events
                .iter()
                .filter(|e| e.get("event").unwrap().as_str() == Some("inference"))
                .count(),
            2
        );
        for (name, n) in [("a.py", 1), ("b.py", 2)] {
            let source = fs::read_to_string(cfg.repo_root.join(name)).unwrap();
            assert_eq!(
                source,
                format!("def value(): return {}\n", if escape { 0 } else { n })
            );
        }
        fs::remove_dir_all(cfg.repo_root).unwrap();
    }
}

#[test]
fn independent_examples_never_see_source_or_feed_a_repair() {
    let correct = r#"[{"args":[],"expected":3},{"args":[2],"expected":5}]"#;
    for (data, peer, reason) in [
        (correct, false, "passed"),
        (correct, true, "probe_disagreement"),
        (
            r#"[{"args":[],"expected":3},{"args":[2],"expected":6}]"#,
            false,
            "probe_mismatch",
        ),
        (
            r#"[{"args":[],"expected":3},{"args":[],"expected":3}]"#,
            false,
            "probe_inconclusive",
        ),
        ("import os", false, "probe_inconclusive"),
    ] {
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let (tx, rx) = std::sync::mpsc::channel();
        let (url, stop, server) = start_mock_http(move |body| {
            if body.contains("independent behavioral examples") {
                tx.send(json::parse(body).unwrap()).unwrap();
                return reply(data, "stop");
            }
            let i = calls.fetch_add(1, Ordering::SeqCst);
            let answer = if i == 0 { "x + 3" } else { "x + 4" };
            reply(
                &format!(
                    "```python\ndef value(x=0):\n    return {answer}  # CANDIDATE_SECRET\n```"
                ),
                "stop",
            )
        })
        .unwrap();
        let mut cfg = python_run_config("probe", url);
        cfg.strategy = mlx_swarm::execution::Strategy::Fixed;
        cfg.auto_tier = false;
        cfg.workers = if peer { 2 } else { 1 };
        cfg.max_repairs = 2;
        cfg.spec_probe = true;
        cfg.oracle_cmd = Some("python3 -B test_visible.py".into());
        fs::write(
            cfg.repo_root.join("a.py"),
            "def value(x=0): return 0  # BASE_SECRET\n",
        )
        .unwrap();
        fs::write(
            cfg.repo_root.join("test_visible.py"),
            "import a\nassert a.value() >= 3  # TEST_SECRET",
        )
        .unwrap();
        let result =
            swarm::execute_swarm(&cfg, "Return x plus three in value", &["a.py".into()]).unwrap();
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();
        let req = rx.try_recv().unwrap();
        assert!(rx.try_recv().is_err());
        assert!(!req.to_json_string().contains("SECRET"));
        assert_eq!(
            message(&req, 1),
            "Task:\nReturn x plus three in value\nSignature:\ndef value(x=0):"
        );
        assert_eq!(result.verdict.reason(), reason);
        assert_eq!(result.applied, reason == "passed");
        assert_eq!(
            fs::read_to_string(cfg.repo_root.join("a.py"))
                .unwrap()
                .contains("BASE_SECRET"),
            !result.applied
        );
        assert!(!cfg.repo_root.join(".mlx_probe.py").exists());
        let events = run_events(&cfg);
        let count = |kind| {
            events
                .iter()
                .filter(|e| e.get("event").unwrap().as_str() == Some(kind))
                .count()
        };
        assert_eq!(count("spec_probe"), 1);
        assert_eq!(count("attempt"), cfg.workers);
        assert_eq!(count("inference"), cfg.workers + 1);
        fs::remove_dir_all(cfg.repo_root).unwrap();
    }
}

fn evidence_config(name: &str, url: String) -> SwarmConfig {
    let mut cfg = python_run_config(name, url);
    cfg.strategy = mlx_swarm::execution::Strategy::Single;
    cfg.workers = 1;
    cfg.max_repairs = 1;
    cfg.enable_planner = false;
    cfg.enable_auditor = false;
    cfg.apply_winner = false;
    cfg.oracle_cmd = Some("python3 -B test_visible.py".into());
    fs::write(
        cfg.repo_root.join("test_visible.py"),
        "def check_value():\n    from a import value\n    assert value() == 1\ncheck_value()\n",
    )
    .unwrap();
    fs::write(
        cfg.repo_root.join("a.py"),
        "import helper\n\ndef value():\n    raise NotImplementedError('stub')\n",
    )
    .unwrap();
    fs::write(
        cfg.repo_root.join("helper.py"),
        "def helper():\n    return 1\n",
    )
    .unwrap();
    fs::write(
        cfg.repo_root.join("caller.py"),
        "from a import value\nprint(value())\n",
    )
    .unwrap();
    fs::write(
        cfg.repo_root.join("test_hidden.py"),
        "assert 'never_send_me' == 'hidden'\n",
    )
    .unwrap();
    cfg
}

#[test]
fn evidence_policies_gate_baseline_tests_and_repository_context() {
    for (policy, baseline, tests, evidence) in [
        ("map", false, false, false),
        ("diagnostic", true, false, false),
        ("repository", true, true, true),
    ] {
        let (tx, rx) = std::sync::mpsc::channel();
        let (url, stop, server) = start_mock_http(move |body| {
            tx.send(body.to_string()).unwrap();
            reply("```python\ndef value():\n    return 1\n```", "stop")
        })
        .unwrap();
        let mut cfg = evidence_config(&format!("evidence-{policy}"), url);
        cfg.policies.evidence = policy;
        cfg.policies.planning = "auto";
        let result =
            swarm::execute_swarm(&cfg, "Implement value using helper.", &["a.py".into()]).unwrap();
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();
        assert_eq!(result.plan.target_files, ["a.py"]);
        let body = rx.try_recv().unwrap();
        assert!(rx.try_recv().is_err(), "{policy}");
        let request = json::parse(&body).unwrap();
        let sys = message(&request, 0);
        assert_eq!(
            sys.contains("Baseline failure (read-only output)"),
            baseline,
            "{policy}: {sys}"
        );
        assert_eq!(
            sys.contains("Visible tests (read-only evidence)"),
            tests,
            "{policy}: {sys}"
        );
        assert_eq!(
            sys.contains("Definition [helper.py:1]") && sys.contains("Caller [caller.py:2]"),
            evidence,
            "{policy}: {sys}"
        );
        assert!(!sys.contains("Plan [assignment]"), "{policy}: {sys}");
        assert!(!sys.contains("never_send_me"), "{policy}: {sys}");
        assert_eq!(
            sys.contains("// test_visible.py"),
            policy == "repository",
            "{policy}: {sys}"
        );
        if policy == "repository" {
            assert!(sys.contains("NotImplementedError: stub"), "{sys}");
        }
        fs::remove_dir_all(cfg.repo_root).unwrap();
    }
}

#[test]
fn planning_policies_control_planner_calls_and_grounded_requirements() {
    for (policy, planner_called, advisory, grounded) in [
        ("direct", false, false, false),
        ("existing", true, true, false),
        ("grounded", false, false, true),
    ] {
        let (tx, rx) = std::sync::mpsc::channel();
        let (url, stop, server) = start_mock_http(move |body| {
            let request = json::parse(body).unwrap();
            if message(&request, 0).contains("principal systems architect") {
                tx.send(("planner", body.to_string())).unwrap();
                reply(
                    r#"{"target_files":["a.py"],"invariants":["keep the helper import"],"test_strategy":"run","complexity":"low"}"#,
                    "stop",
                )
            } else {
                tx.send(("worker", body.to_string())).unwrap();
                reply("```python\ndef value():\n    return 1\n```", "stop")
            }
        })
        .unwrap();
        let mut cfg = evidence_config(&format!("planning-{policy}"), url);
        cfg.enable_planner = true;
        cfg.policies.evidence = "repository";
        cfg.policies.planning = policy;
        let task = "Implement value using helper. Never mutate state.";
        let result = swarm::execute_swarm(&cfg, task, &["a.py".into()]).unwrap();
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();
        assert_eq!(result.plan.target_files, ["a.py"]);
        let calls: Vec<_> = rx.try_iter().collect();
        assert_eq!(
            calls.iter().any(|(kind, _)| *kind == "planner"),
            planner_called,
            "{policy}"
        );
        let worker = calls
            .iter()
            .find(|(kind, _)| *kind == "worker")
            .expect("worker request");
        let request = json::parse(&worker.1).unwrap();
        let sys = message(&request, 0);
        assert_eq!(sys.contains("Advisory notes"), advisory, "{policy}: {sys}");
        assert_eq!(
            sys.contains("Plan [assignment]"),
            grounded,
            "{policy}: {sys}"
        );
        if grounded {
            assert!(
                sys.contains("assignment@0 [inputs_outputs]: Implement value using helper."),
                "{sys}"
            );
            assert!(sys.contains("Never mutate state."), "{sys}");
        }
        assert!(sys.contains("Definition [helper.py:1]"), "{policy}: {sys}");
        let events = run_events(&cfg);
        let bypass = events
            .iter()
            .find(|e| e.get("event").and_then(JsonValue::as_str) == Some("planner_bypass"));
        if matches!(policy, "direct" | "grounded") {
            let event = bypass.expect("missing planner bypass");
            assert_eq!(
                event.get("reason").and_then(JsonValue::as_str),
                Some(policy)
            );
        } else {
            assert!(bypass.is_none(), "existing planner was bypassed");
        }
        fs::remove_dir_all(cfg.repo_root).unwrap();
    }
}

#[test]
fn cli_parses_evidence_and_planning_policies() {
    let cfg = evidence_config("cli-policy", "127.0.0.1:1".into());
    let out = Command::new(env!("CARGO_BIN_EXE_mlx-swarm"))
        .args(["run", "--repo"])
        .arg(&cfg.repo_root)
        .args([
            "--task",
            "fix value",
            "--file",
            "a.py",
            "--offline",
            "--max-swap-mb",
            "0",
            "--evidence-policy",
            "repository",
            "--planning-policy",
            "grounded",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let events = run_events(&cfg);
    let settings = events
        .iter()
        .find(|e| e.get("event").and_then(JsonValue::as_str) == Some("settings"))
        .expect("settings event");
    let policies = settings.get("policies").unwrap();
    assert_eq!(
        policies.get("evidence_policy").and_then(JsonValue::as_str),
        Some("repository")
    );
    assert_eq!(
        policies.get("planning_policy").and_then(JsonValue::as_str),
        Some("grounded")
    );
    for (flag, bad, message) in [
        ("--evidence-policy", "full", "invalid evidence policy"),
        ("--planning-policy", "planner", "invalid planning policy"),
    ] {
        let invalid = Command::new(env!("CARGO_BIN_EXE_mlx-swarm"))
            .args(["run", "--repo"])
            .arg(&cfg.repo_root)
            .args(["--task", "fix value", "--offline", flag, bad])
            .output()
            .unwrap();
        assert!(!invalid.status.success());
        assert!(
            String::from_utf8_lossy(&invalid.stderr).contains(message),
            "{}",
            String::from_utf8_lossy(&invalid.stderr)
        );
    }
    let help = Command::new(env!("CARGO_BIN_EXE_mlx-swarm"))
        .args(["--help"])
        .output()
        .unwrap();
    let usage = String::from_utf8_lossy(&help.stderr);
    assert!(usage.contains("--evidence-policy <default|map|diagnostic|repository>\n"));
    assert!(usage.contains("--planning-policy <auto|direct|existing|grounded>\n"));
    assert!(usage.contains("--context-policy <legacy|bounded>\n"));
    assert!(usage.contains("--public-gate"));
    fs::remove_dir_all(cfg.repo_root).unwrap();
}

fn write_public_examples(name: &str, body: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "mlx-public-examples-{name}-{}-{}.py",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis()
    ));
    fs::write(&path, body).unwrap();
    path
}

fn public_fixture(
    name: &str,
    url: String,
    source: &str,
    visible: &str,
    examples: &str,
) -> (SwarmConfig, PathBuf) {
    let mut cfg = python_run_config(name, url);
    cfg.strategy = mlx_swarm::execution::Strategy::Single;
    cfg.workers = 1;
    cfg.max_repairs = 1;
    cfg.enable_planner = false;
    cfg.enable_auditor = false;
    cfg.apply_winner = true;
    cfg.oracle_cmd = Some("python3 -B test_visible.py".into());
    cfg.public_gate = true;
    fs::write(cfg.repo_root.join("a.py"), "def unused():\n    return 0\n").unwrap();
    fs::write(cfg.repo_root.join("impl.py"), source).unwrap();
    fs::write(cfg.repo_root.join("test_visible.py"), visible).unwrap();
    run_git(&cfg.repo_root, &["add", "."]);
    run_git(&cfg.repo_root, &["commit", "-m", "public-gate fixture"]);
    let examples_path = write_public_examples(name, examples);
    cfg.public_examples = Some(examples_path.clone());
    (cfg, examples_path)
}

#[test]
fn public_gate_default_stays_off_and_json_can_enable_it() {
    assert!(!SwarmConfig::default().public_gate);
    let dir = make_temp_git_repo("public-gate-config");
    let path = dir.join("config.json");
    fs::write(&path, "{\"public_gate\":true}").unwrap();
    assert!(SwarmConfig::load(Some(&path)).unwrap().public_gate);
    fs::write(&path, "{\"public_gate\":\"yes\"}").unwrap();
    assert!(SwarmConfig::load(Some(&path)).is_err());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn public_gate_abstains_or_keeps_modeled_field_patches() {
    let cases = [
        (
            "trial-006",
            "def policy_metrics(events):\n    audit_policy = None\n    winner_audit = None\n    repaired = False\n    caller_inconclusive = False\n    for event in events:\n        if event.get('event') == 'settings':\n            audit_policy = event.get('audit_policy')\n            if audit_policy is not None:\n                break\n        elif event.get('event') == 'winner_audit':\n            winner_audit = event.get('status')\n            break\n        elif event.get('event') == 'caller_inconclusive':\n            caller_inconclusive = True\n        elif event.get('event') == 'post_audit_repair':\n            repaired = True\n    return dict(audit_policy=audit_policy, winner_audit=winner_audit, repaired=repaired, caller_inconclusive=caller_inconclusive)\n",
            "from impl import policy_metrics\nassert policy_metrics([]) == dict(audit_policy=None, winner_audit=None, caller_inconclusive=False, repaired=False)\n",
            "from impl import policy_metrics\nevents = [dict(event='settings', audit_policy=p) for p in ('a','b')]\nevents += [dict(event='winner_audit', status=s) for s in ('x','y')]\nevents += [dict(event='post_audit_repair'), dict(event='caller_inconclusive')]\nassert policy_metrics(events) == dict(audit_policy='a', winner_audit='x', repaired=True, caller_inconclusive=True)\n",
            "abstained",
            "public_mismatch",
        ),
        (
            "trial-057",
            "def expected(spec):\n    role = spec.get('role')\n    a, b = spec['formula']\n    if role == 'plan':\n        return 'def plan():\\n    return (0, 1, 2, 3, 4, 5)\\n'\n    return f'def quote(x):\\n    return x * {a} + {b}\\n'\n",
            "from impl import expected\nassert expected(dict(role='quote', formula=[2,3])) == 'def quote(x):\\n    return x * 2 + 3\\n'\n",
            "from impl import expected\nfor order in ([], ['a'], [4, 2, 4]):\n    assert expected(dict(role='plan', order=order)) == f'def plan():\\n    return {tuple(order)!r}\\n'\n",
            "abstained",
            "public_mismatch",
        ),
        (
            "trial-010",
            "def verify(source):\n    if not isinstance(source, str):\n        raise ValueError('source must be a string')\n    return source == 'ok'\n",
            "from impl import verify\nassert verify('ok') is True\nassert verify('no') is False\n",
            "from impl import verify\nassert verify(None) is False\nassert verify(b'x') is False\n",
            "abstained",
            "public_mismatch",
        ),
        (
            "trial-056",
            "def expected(spec):\n    role = spec.get('role')\n    if role == 'plan':\n        return 'def plan():\\n    return ' + repr(tuple(spec.get('order', []))) + '\\n'\n    formula = spec.get('formula', [0, 0])\n    a, b = formula\n    return 'def quote(x):\\n    return x * ' + repr(a) + ' + ' + repr(b) + '\\n'\n",
            "from impl import expected\nassert expected(dict(role='quote', formula=[2,3])) == 'def quote(x):\\n    return x * 2 + 3\\n'\n",
            "from impl import expected\nfor order in ([], ['a'], [4, 2, 4]):\n    assert expected(dict(role='plan', order=order)) == f'def plan():\\n    return {tuple(order)!r}\\n'\n",
            "approved",
            "passed",
        ),
    ];
    for (name, source, visible, examples, verdict, reason) in cases {
        let body = source.to_string();
        let (url, stop, server) =
            start_mock_http(move |_| reply(&format!("```python\n{body}```"), "stop")).unwrap();
        let (cfg, examples_path) = public_fixture(
            name,
            url,
            "raise NotImplementedError('stub')\n",
            visible,
            examples,
        );
        let before = fs::read(cfg.repo_root.join("test_visible.py")).unwrap();
        let result =
            swarm::execute_swarm(&cfg, "implement the public contract", &["impl.py".into()])
                .unwrap();
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();
        assert_eq!(result.verdict.label(), verdict, "{name}");
        assert_eq!(result.verdict.reason(), reason, "{name}");
        assert_eq!(result.applied, verdict == "approved", "{name}");
        assert_eq!(
            fs::read(cfg.repo_root.join("test_visible.py")).unwrap(),
            before,
            "{name}"
        );
        assert!(!cfg.repo_root.join("test_hidden.py").exists(), "{name}");
        let events = run_events(&cfg);
        assert_eq!(
            events
                .iter()
                .filter(|e| e.get("event").unwrap().as_str() == Some("public_gate"))
                .count(),
            1,
            "{name}"
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| e.get("event").unwrap().as_str() == Some("inference"))
                .count(),
            1,
            "{name}"
        );
        fs::remove_file(examples_path).ok();
        fs::remove_dir_all(cfg.repo_root).unwrap();
    }
}

#[test]
fn public_gate_unavailable_on_crash_or_timeout_and_never_promotes_visible_fail() {
    let (url, stop, server) =
        start_mock_http(|_| reply("```python\ndef value():\n    return 1\n```", "stop")).unwrap();
    let mut cfg = python_run_config("public-crash", url);
    cfg.strategy = mlx_swarm::execution::Strategy::Single;
    cfg.oracle_cmd = Some("python3 -B test_visible.py".into());
    cfg.public_gate = true;
    cfg.public_probe = Some("python3 -c 'raise SystemExit(2)'".into());
    fs::write(
        cfg.repo_root.join("test_visible.py"),
        "import a\nassert a.value() == 1\n",
    )
    .unwrap();
    fs::write(cfg.repo_root.join("a.py"), "def value():\n    return 0\n").unwrap();
    let crashed = swarm::execute_swarm(&cfg, "fix value", &["a.py".into()]).unwrap();
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
    assert_eq!(crashed.verdict.reason(), "public_unavailable");
    assert!(!crashed.applied);
    fs::remove_dir_all(cfg.repo_root).unwrap();

    let (url, stop, server) =
        start_mock_http(|_| reply("```python\ndef value():\n    return 1\n```", "stop")).unwrap();
    let mut cfg = python_run_config("public-timeout", url);
    cfg.strategy = mlx_swarm::execution::Strategy::Single;
    cfg.oracle_cmd = Some("python3 -B test_visible.py".into());
    cfg.public_gate = true;
    cfg.public_probe = Some("sleep 8".into());
    fs::write(
        cfg.repo_root.join("test_visible.py"),
        "import a\nassert a.value() == 1\n",
    )
    .unwrap();
    fs::write(cfg.repo_root.join("a.py"), "def value():\n    return 0\n").unwrap();
    let timed = swarm::execute_swarm(&cfg, "fix value", &["a.py".into()]).unwrap();
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
    assert_eq!(timed.verdict.reason(), "public_unavailable");
    assert!(!timed.applied);
    fs::remove_dir_all(cfg.repo_root).unwrap();

    let (url, stop, server) =
        start_mock_http(|_| reply("```python\ndef value():\n    return 0\n```", "stop")).unwrap();
    let mut cfg = python_run_config("public-visible-fail", url);
    cfg.strategy = mlx_swarm::execution::Strategy::Single;
    cfg.max_repairs = 1;
    cfg.oracle_cmd = Some("python3 -B test_visible.py".into());
    cfg.public_gate = true;
    cfg.public_probe = Some("python3 -c 'raise SystemExit(0)'".into());
    fs::write(
        cfg.repo_root.join("test_visible.py"),
        "import a\nassert a.value() == 1\n",
    )
    .unwrap();
    fs::write(cfg.repo_root.join("a.py"), "def value():\n    return 0\n").unwrap();
    let failed = swarm::execute_swarm(&cfg, "fix value", &["a.py".into()]).unwrap();
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
    assert_eq!(failed.verdict.label(), "rejected");
    assert_ne!(failed.verdict.reason(), "public_mismatch");
    assert!(!failed.applied);
    let events = run_events(&cfg);
    assert_eq!(
        events
            .iter()
            .filter(|e| e.get("event").unwrap().as_str() == Some("public_gate"))
            .count(),
        0
    );
    fs::remove_dir_all(cfg.repo_root).unwrap();
}

#[test]
fn public_gate_off_keeps_visible_approval() {
    let (url, stop, server) = start_mock_http(|_| {
        reply(
            "```python\ndef policy_metrics(events):\n    return dict(audit_policy=None, winner_audit=None, repaired=False, caller_inconclusive=False)\n```",
            "stop",
        )
    })
    .unwrap();
    let mut cfg = python_run_config("public-off", url);
    cfg.strategy = mlx_swarm::execution::Strategy::Single;
    cfg.oracle_cmd = Some("python3 -B test_visible.py".into());
    cfg.public_gate = false;
    fs::write(
        cfg.repo_root.join("impl.py"),
        "def policy_metrics(events):\n    raise NotImplementedError('stub')\n",
    )
    .unwrap();
    fs::write(
        cfg.repo_root.join("test_visible.py"),
        "from impl import policy_metrics\nassert policy_metrics([])['audit_policy'] is None\n",
    )
    .unwrap();
    let examples = write_public_examples(
        "off",
        "from impl import policy_metrics\nassert policy_metrics([{'event':'winner_audit','status':'x'}])['winner_audit']=='x'\n",
    );
    cfg.public_examples = Some(examples.clone());
    let result =
        swarm::execute_swarm(&cfg, "implement policy_metrics", &["impl.py".into()]).unwrap();
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
    assert_eq!(result.verdict.label(), "approved");
    assert!(result.applied);
    let events = run_events(&cfg);
    assert_eq!(
        events
            .iter()
            .filter(|e| e.get("event").unwrap().as_str() == Some("public_gate"))
            .count(),
        0
    );
    fs::remove_file(examples).ok();
    fs::remove_dir_all(cfg.repo_root).unwrap();
}
