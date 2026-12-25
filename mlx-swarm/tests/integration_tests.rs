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
        stages_json: r#"[{"stage":"oracle","ran":true,"fell_back":false,"reason":"ok"}]"#.to_string(),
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
        stages_json: "[]".to_string(),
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
    let listener = match TcpListener::bind("127.0.0.1:0") {
        Ok(l) => l,
        Err(e) if e.kind() == ErrorKind::PermissionDenied => {
            eprintln!("skipping live HTTP mock server test inside socket-restricted sandbox");
            return None;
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
                    let calls = Arc::clone(&patch_calls);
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
                            handle_chat_completion(body, &calls)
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

    let content = if sys.contains("principal systems architect") && sys.contains("milestones") {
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
            eprintln!("skipping auditor-repair HTTP mock test inside socket-restricted sandbox");
            return;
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

fn start_scripted_mlx_server<F>(
    handler: F,
) -> Option<(String, Arc<AtomicBool>, thread::JoinHandle<()>)>
where
    F: Fn(&str, &str) -> Result<(String, u64), (u16, String)> + Send + Sync + 'static,
{
    start_scripted_mlx_server_with_temp(move |sys, user, _temp| handler(sys, user))
}

fn start_scripted_mlx_server_with_temp<F>(
    handler: F,
) -> Option<(String, Arc<AtomicBool>, thread::JoinHandle<()>)>
where
    F: Fn(&str, &str, f64) -> Result<(String, u64), (u16, String)> + Send + Sync + 'static,
{
    let listener = match TcpListener::bind("127.0.0.1:0") {
        Ok(l) => l,
        Err(e) if e.kind() == ErrorKind::PermissionDenied => {
            eprintln!("skipping scripted HTTP mock test inside socket-restricted sandbox");
            return None;
        }
        Err(e) => panic!("unexpected bind error: {e}"),
    };
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);
    let handler = Arc::new(handler);

    let handle = thread::spawn(move || {
        while !stop_flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let h = Arc::clone(&handler);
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
                        let (status, resp_body) = if req_str.starts_with("GET /v1/models") {
                            (
                                200u16,
                                r#"{"object":"list","data":[{"id":"scripted-model"}]}"#.to_string(),
                            )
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
                            let temp = parsed
                                .get("temperature")
                                .and_then(|v| v.as_f64())
                                .unwrap_or(0.0);
                            match h(sys, user, temp) {
                                Ok((content, comp_tok)) => (
                                    200u16,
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
                                                ("prompt_tokens", JsonValue::from(60u64)),
                                                ("completion_tokens", JsonValue::from(comp_tok)),
                                            ]),
                                        ),
                                    ])
                                    .to_json_string(),
                                ),
                                Err((code, body)) => (code, body),
                            }
                        } else {
                            (400u16, r#"{"error":"bad request"}"#.to_string())
                        };
                        let reason = if status == 200 { "OK" } else { "ERROR" };
                        let http_resp = format!(
                            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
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

fn read_run_report(repo: &std::path::Path, run_id: &str) -> JsonValue {
    let raw = fs::read_to_string(repo.join(format!(".mlx-swarm/reports/{run_id}.json"))).unwrap();
    json::parse(&raw).unwrap()
}

fn events_by_name<'a>(report: &'a JsonValue, name: &str) -> Vec<&'a JsonValue> {
    report
        .get("events")
        .and_then(|e| e.as_array())
        .unwrap()
        .iter()
        .filter(|e| e.get("event").and_then(|v| v.as_str()) == Some(name))
        .collect()
}

#[test]
fn controller_gate_approval_veto_and_unavailable_lineage() {
    for (mode_label, audit_resp, expect_applied, expect_status) in [
        (
            "approved",
            Ok((r#"{"approved":true,"risk_level":"low","findings":[]}"#.to_string(), 20u64)),
            true,
            "approved",
        ),
        (
            "vetoed",
            Ok((
                r#"{"approved":false,"risk_level":"high","findings":["missing edge guard"]}"#
                    .to_string(),
                20u64,
            )),
            false,
            "vetoed",
        ),
        (
            "unavailable",
            Err((503u16, r#"{"error":"auditor backend down"}"#.to_string())),
            false,
            "unavailable",
        ),
    ] {
        let resp = audit_resp.clone();
        let repair_called = Arc::new(AtomicBool::new(false));
        let repair_called_srv = Arc::clone(&repair_called);
        let Some((url, stop, handle)) = start_scripted_mlx_server(move |sys, user| {
            if sys.contains("adversarial code auditor") {
                resp.clone()
            } else {
                if user.contains("ADVERSARIAL AUDITOR VETO") {
                    repair_called_srv.store(true, Ordering::Relaxed);
                }
                Ok(("```python\ndef value(): return 1\n```".to_string(), 25))
            }
        }) else {
            return;
        };

        let mut cfg = python_run_config(&format!("ctrl-gate-{mode_label}"), url);
        cfg.set_audit_policy("gate").unwrap();
        cfg.workers = 1;
        let out = swarm::execute_swarm(&cfg, "fix a.py", &["a.py".into()]).unwrap();
        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();

        assert!(!repair_called.load(Ordering::Relaxed), "gate must never repair");
        assert_eq!(out.applied, expect_applied, "case {mode_label}");
        assert_eq!(out.solved, expect_applied, "case {mode_label}");
        assert_eq!(out.audit.label(), expect_status, "case {mode_label}");

        let report = read_run_report(&cfg.repo_root, &out.run_id);
        assert_eq!(
            report.get("audit").and_then(|v| v.as_str()),
            Some(expect_status)
        );
        assert!(events_by_name(&report, "post_audit_repair").is_empty());

        let selected = events_by_name(&report, "candidate_selected");
        let audits = events_by_name(&report, "winner_audit");
        let apps = events_by_name(&report, "application");
        assert_eq!(selected.len(), 1);
        assert_eq!(audits.len(), 1);
        assert_eq!(apps.len(), 1);

        let rev = selected[0]
            .get("candidate_rev")
            .and_then(|v| v.as_str())
            .unwrap();
        let sha = selected[0]
            .get("patch_sha256")
            .and_then(|v| v.as_str())
            .unwrap();
        let tree = selected[0]
            .get("base_tree")
            .and_then(|v| v.as_str())
            .unwrap();
        assert_eq!(sha.len(), 64);
        assert_eq!(tree, out.base_tree_hash);
        assert_eq!(audits[0].get("status").and_then(|v| v.as_str()), Some(expect_status));
        assert_eq!(audits[0].get("candidate_rev").and_then(|v| v.as_str()), Some(rev));
        assert_eq!(audits[0].get("patch_sha256").and_then(|v| v.as_str()), Some(sha));
        assert_eq!(audits[0].get("base_tree").and_then(|v| v.as_str()), Some(tree));
        assert_eq!(
            apps[0].get("outcome").and_then(|v| v.as_str()),
            Some(if expect_applied { "applied" } else { "not_applied" })
        );
        assert_eq!(apps[0].get("candidate_rev").and_then(|v| v.as_str()), Some(rev));
        assert_eq!(apps[0].get("patch_sha256").and_then(|v| v.as_str()), Some(sha));

        // Archived patch file SHA-256 matches the stamped candidate patch_sha256 even on veto/unavailable.
        let archived = fs::read(out.patch_file.as_ref().unwrap()).unwrap();
        assert_eq!(finalize::sha256_hex(&archived), sha);

        // Stage report (F16): one row per considered stage, fixed reason identifiers.
        let stages = report
            .get("stages")
            .and_then(|v| v.as_array())
            .expect("stage report in run report");
        let stage_row = |name: &str| {
            stages
                .iter()
                .find(|s| s.get("stage").and_then(|v| v.as_str()) == Some(name))
                .unwrap_or_else(|| panic!("stage {name} missing from {stages:?}"))
        };
        let expected_auditor_reason = match mode_label {
            "approved" => "ok",
            "vetoed" => "vetoed",
            _ => "unavailable",
        };
        assert_eq!(
            stage_row("auditor").get("reason").and_then(|v| v.as_str()),
            Some(expected_auditor_reason),
            "case {mode_label}"
        );
        assert_eq!(
            stage_row("judge").get("reason").and_then(|v| v.as_str()),
            Some("ok"),
            "case {mode_label}"
        );
        for disabled in ["planner", "decomposer", "lsp"] {
            let row = stage_row(disabled);
            assert_eq!(row.get("ran").and_then(|v| v.as_bool()), Some(false));
            assert_eq!(row.get("reason").and_then(|v| v.as_str()), Some("disabled"));
        }

        // Per-call facts on the inference events (role, stage, actual start, settled usage).
        let inferences = events_by_name(&report, "inference");
        assert!(inferences.len() >= 2, "worker + auditor calls expected");
        let implementer = inferences
            .iter()
            .find(|e| e.get("role").and_then(|v| v.as_str()) == Some("implementer"))
            .expect("implementer inference recorded");
        for key in ["stage", "target_id", "start_ms", "settled"] {
            assert!(
                implementer.get(key).is_some(),
                "implementer inference missing {key}"
            );
        }
        assert_eq!(
            implementer.get("stage").and_then(|v| v.as_str()),
            Some("implement")
        );
        assert_eq!(
            implementer.get("finish_reason").and_then(|v| v.as_str()),
            Some("stop")
        );
        let start_ms = implementer.get("start_ms").and_then(|v| v.as_u64()).unwrap();
        let emit_ms = implementer.get("ms").and_then(|v| v.as_u64()).unwrap();
        assert!(start_ms <= emit_ms, "start must precede the emit offset");
        let usage_completion = implementer
            .get("usage")
            .and_then(|u| u.get("completion_tokens"))
            .and_then(|v| v.as_u64())
            .unwrap();
        assert_eq!(
            implementer.get("settled").and_then(|v| v.as_u64()),
            Some(usage_completion)
        );
        let auditor_call = inferences
            .iter()
            .find(|e| e.get("role").and_then(|v| v.as_str()) == Some("auditor"))
            .expect("auditor inference recorded");
        assert_eq!(
            auditor_call.get("stage").and_then(|v| v.as_str()),
            Some("audit")
        );

        // Verification events carry pass state and a stable command fingerprint.
        let candidate_check = events_by_name(&report, "verification")
            .into_iter()
            .find(|e| e.get("phase").and_then(|v| v.as_str()) == Some("candidate"))
            .expect("candidate verification recorded");
        assert_eq!(
            candidate_check.get("passed").and_then(|v| v.as_bool()),
            Some(true)
        );
        assert!(candidate_check
            .get("cmd_id")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty()));

        let replays: Vec<_> = events_by_name(&report, "verification")
            .into_iter()
            .filter(|e| e.get("phase").and_then(|v| v.as_str()) == Some("final_replay"))
            .collect();
        if expect_applied {
            assert_eq!(replays.len(), 1);
            assert_eq!(replays[0].get("candidate_rev").and_then(|v| v.as_str()), Some(rev));
            assert_eq!(replays[0].get("patch_sha256").and_then(|v| v.as_str()), Some(sha));
            assert!(fs::read_to_string(cfg.repo_root.join("a.py"))
                .unwrap()
                .contains("return 1"));
        } else {
            assert!(replays.is_empty(), "blocked patch must not run final_replay");
            assert!(fs::read_to_string(cfg.repo_root.join("a.py"))
                .unwrap()
                .contains("return 0"));
            assert!(!cfg.repo_root.join(".mlx-swarm/lessons.jsonl").exists());
        }

        fs::remove_dir_all(cfg.repo_root).unwrap();
    }
}

#[test]
fn controller_observe_records_veto_never_repairs_or_captures_lessons_and_reports_disabled() {
    let audit_calls = Arc::new(AtomicUsize::new(0));
    let audit_calls_srv = Arc::clone(&audit_calls);
    let repair_called = Arc::new(AtomicBool::new(false));
    let repair_called_srv = Arc::clone(&repair_called);
    let Some((url, stop, handle)) = start_scripted_mlx_server(move |sys, user| {
        if sys.contains("adversarial code auditor") {
            audit_calls_srv.fetch_add(1, Ordering::Relaxed);
            Ok((
                r#"{"approved":false,"risk_level":"high","findings":["hidden regression"]}"#
                    .to_string(),
                20,
            ))
        } else {
            if user.contains("ADVERSARIAL AUDITOR VETO") {
                repair_called_srv.store(true, Ordering::Relaxed);
            }
            Ok(("```python\ndef value(): return 1\n```".to_string(), 25))
        }
    }) else {
        return;
    };

    let mut cfg = python_run_config("ctrl-observe", url);
    cfg.set_audit_policy("observe").unwrap();
    cfg.workers = 1;
    let out = swarm::execute_swarm(&cfg, "fix a.py", &["a.py".into()]).unwrap();
    stop.store(true, Ordering::Relaxed);
    handle.join().unwrap();

    assert_eq!(audit_calls.load(Ordering::Relaxed), 1);
    assert!(!repair_called.load(Ordering::Relaxed));
    assert!(out.solved && out.applied);
    assert_eq!(out.audit.label(), "disabled");
    assert!(fs::read_to_string(cfg.repo_root.join("a.py"))
        .unwrap()
        .contains("return 1"));
    assert!(
        !cfg.repo_root.join(".mlx-swarm/lessons.jsonl").exists(),
        "observe mode must never capture lessons"
    );

    let report = read_run_report(&cfg.repo_root, &out.run_id);
    assert_eq!(report.get("audit").and_then(|v| v.as_str()), Some("disabled"));
    assert!(events_by_name(&report, "post_audit_repair").is_empty());
    let audits = events_by_name(&report, "winner_audit");
    assert_eq!(audits.len(), 1);
    assert_eq!(audits[0].get("status").and_then(|v| v.as_str()), Some("vetoed"));
    assert!(audits[0].get("candidate_rev").and_then(|v| v.as_str()).is_some());
    assert!(audits[0].get("patch_sha256").and_then(|v| v.as_str()).is_some());
    let apps = events_by_name(&report, "application");
    assert_eq!(apps.len(), 1);
    assert_eq!(apps[0].get("outcome").and_then(|v| v.as_str()), Some("applied"));

    // Also verify observe rejects --deep
    cfg.deep_decompose = true;
    assert!(swarm::execute_swarm(&cfg, "fix a.py", &["a.py".into()])
        .unwrap_err()
        .contains("observe requires a single stage"));

    fs::remove_dir_all(cfg.repo_root).unwrap();
}

#[test]
fn controller_repair_lineage_rechecks_caller_and_blocks_on_failed_or_unavailable_reaudit() {
    // Subcase 1: veto on c1 -> Stage 5.5 creates c2 (parent c1) -> runs candidate + regression_green
    //            -> re-audit approved -> final_replay on c2 -> applied.
    {
        let audit_n = Arc::new(AtomicUsize::new(0));
        let audit_n_srv = Arc::clone(&audit_n);
        let Some((url, stop, handle)) = start_scripted_mlx_server(move |sys, user| {
            if sys.contains("red-team test engineer") {
                Ok(("```python\nimport a\nassert a.value() >= 1\n```".to_string(), 20))
            } else if sys.contains("adversarial code auditor") {
                if audit_n_srv.fetch_add(1, Ordering::Relaxed) == 0 {
                    Ok((
                        r#"{"approved":false,"risk_level":"high","findings":["return 2 instead of 1"]}"#
                            .to_string(),
                        20,
                    ))
                } else {
                    Ok((r#"{"approved":true,"risk_level":"low","findings":[]}"#.to_string(), 20))
                }
            } else if user.contains("ADVERSARIAL AUDITOR VETO") {
                Ok(("```python\ndef value(): return 2\n```".to_string(), 25))
            } else {
                Ok(("```python\ndef value(): return 1\n```".to_string(), 25))
            }
        }) else {
            return;
        };

        let mut cfg = python_run_config("ctrl-repair-ok", url);
        cfg.set_audit_policy("repair").unwrap();
        cfg.set_caller_mode("required").unwrap();
        cfg.workers = 1;
        let out = swarm::execute_swarm(&cfg, "fix a.py", &["a.py".into()]).unwrap();
        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();

        assert!(out.solved && out.applied);
        assert_eq!(out.audit.label(), "approved");
        assert!(fs::read_to_string(cfg.repo_root.join("a.py"))
            .unwrap()
            .contains("return 2"));

        let report = read_run_report(&cfg.repo_root, &out.run_id);
        let audits = events_by_name(&report, "winner_audit");
        let repairs = events_by_name(&report, "post_audit_repair");
        let apps = events_by_name(&report, "application");
        assert_eq!(audits.len(), 1, "check_results.py expects exactly 1 raw winner_audit");
        assert_eq!(repairs.len(), 1);
        assert_eq!(apps.len(), 1);

        let rev_a = audits[0].get("candidate_rev").and_then(|v| v.as_str()).unwrap();
        let sha_a = audits[0].get("patch_sha256").and_then(|v| v.as_str()).unwrap();
        let rev_b = repairs[0].get("candidate_rev").and_then(|v| v.as_str()).unwrap();
        let parent_b = repairs[0].get("parent_rev").and_then(|v| v.as_str()).unwrap();
        let sha_b = repairs[0].get("patch_sha256").and_then(|v| v.as_str()).unwrap();
        assert_ne!(rev_a, rev_b);
        assert_eq!(parent_b, rev_a);
        assert_ne!(sha_a, sha_b);
        assert_eq!(repairs[0].get("status").and_then(|v| v.as_str()), Some("repaired"));
        assert_eq!(repairs[0].get("audit").and_then(|v| v.as_str()), Some("approved"));
        assert_eq!(apps[0].get("candidate_rev").and_then(|v| v.as_str()), Some(rev_b));
        assert_eq!(apps[0].get("patch_sha256").and_then(|v| v.as_str()), Some(sha_b));
        assert_eq!(apps[0].get("outcome").and_then(|v| v.as_str()), Some("applied"));

        // Verify repair candidate B ran both candidate + regression_green + final_replay checks.
        let b_phases: Vec<_> = events_by_name(&report, "verification")
            .into_iter()
            .filter(|e| e.get("candidate_rev").and_then(|v| v.as_str()) == Some(rev_b))
            .filter_map(|e| e.get("phase").and_then(|v| v.as_str()))
            .collect();
        assert_eq!(b_phases, vec!["candidate", "regression_green", "final_replay"]);

        let archived = fs::read(out.patch_file.as_ref().unwrap()).unwrap();
        assert_eq!(finalize::sha256_hex(&archived), sha_b);
        fs::remove_dir_all(cfg.repo_root).unwrap();
    }

    // Subcase 2 & 3: re-audit vetoes OR is unavailable -> blocks apply;
    // Subcase 4: repair fails oracle -> emits failed post_audit_repair and keeps fail-closed state.
    for case in ["reaudit_veto", "reaudit_unavailable", "repair_oracle_fail"] {
        let audit_n = Arc::new(AtomicUsize::new(0));
        let audit_n_srv = Arc::clone(&audit_n);
        let case_s = case.to_string();
        let Some((url, stop, handle)) = start_scripted_mlx_server(move |sys, user| {
            if sys.contains("adversarial code auditor") {
                let n = audit_n_srv.fetch_add(1, Ordering::Relaxed);
                if n == 0 {
                    Ok((
                        r#"{"approved":false,"risk_level":"high","findings":["fix it"]}"#
                            .to_string(),
                        20,
                    ))
                } else if case_s == "reaudit_unavailable" {
                    Err((503, r#"{"error":"auditor unavailable"}"#.to_string()))
                } else {
                    Ok((
                        r#"{"approved":false,"risk_level":"high","findings":["still broken"]}"#
                            .to_string(),
                        20,
                    ))
                }
            } else if user.contains("ADVERSARIAL AUDITOR VETO") {
                if case_s == "repair_oracle_fail" {
                    Ok(("```python\ndef value(): return 'not-an-int'\n```".to_string(), 25))
                } else {
                    Ok(("```python\ndef value(): return 2\n```".to_string(), 25))
                }
            } else {
                Ok(("```python\ndef value(): return 1\n```".to_string(), 25))
            }
        }) else {
            return;
        };

        let mut cfg = python_run_config(&format!("ctrl-{case}"), url);
        cfg.set_audit_policy("repair").unwrap();
        cfg.workers = 1;
        let out = swarm::execute_swarm(&cfg, "fix a.py", &["a.py".into()]).unwrap();
        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();

        assert!(!out.solved && !out.applied, "case {case} must block");
        assert!(fs::read_to_string(cfg.repo_root.join("a.py"))
            .unwrap()
            .contains("return 0"));
        let report = read_run_report(&cfg.repo_root, &out.run_id);
        let repairs = events_by_name(&report, "post_audit_repair");
        assert_eq!(repairs.len(), 1, "case {case}");
        let expected_status = if case == "repair_oracle_fail" {
            "failed"
        } else {
            "repaired"
        };
        let expected_audit = match case {
            "reaudit_veto" => "vetoed",
            "reaudit_unavailable" => "unavailable",
            _ => "none",
        };
        assert_eq!(
            repairs[0].get("status").and_then(|v| v.as_str()),
            Some(expected_status),
            "case {case}"
        );
        assert_eq!(
            repairs[0].get("audit").and_then(|v| v.as_str()),
            Some(expected_audit),
            "case {case}"
        );
        let replays: Vec<_> = events_by_name(&report, "verification")
            .into_iter()
            .filter(|e| e.get("phase").and_then(|v| v.as_str()) == Some("final_replay"))
            .collect();
        assert!(replays.is_empty(), "blocked case {case} must not replay");
        fs::remove_dir_all(cfg.repo_root).unwrap();
    }
}

#[test]
fn controller_budget_exhaustion_blocks_application_fail_closed() {
    let Some((url, stop, handle)) = start_scripted_mlx_server(move |sys, _user| {
        if sys.contains("adversarial code auditor") {
            Ok((r#"{"approved":true,"risk_level":"low","findings":[]}"#.to_string(), 20))
        } else {
            Ok(("```python\ndef value(): return 1\n```".to_string(), 40))
        }
    }) else {
        return;
    };

    // Token limit of 40 allows worker generation (40 tokens) then exhausts before auditor ->
    // auditor becomes unavailable and gate fails closed.
    let mut cfg = python_run_config("ctrl-budget-audit", url);
    cfg.set_audit_policy("gate").unwrap();
    cfg.workers = 1;
    cfg.limits.tokens = 40;
    let out = swarm::execute_swarm(&cfg, "fix a.py", &["a.py".into()]).unwrap();
    stop.store(true, Ordering::Relaxed);
    handle.join().unwrap();

    assert!(!out.solved && !out.applied);
    assert_eq!(out.audit.label(), "unavailable");
    assert!(fs::read_to_string(cfg.repo_root.join("a.py"))
        .unwrap()
        .contains("return 0"));
    let report = read_run_report(&cfg.repo_root, &out.run_id);
    assert!(report.get("charged_tokens").and_then(|v| v.as_u64()).unwrap() <= 40);
    let audits = events_by_name(&report, "winner_audit");
    assert_eq!(audits.len(), 1);
    assert_eq!(audits[0].get("status").and_then(|v| v.as_str()), Some("unavailable"));
    fs::remove_dir_all(cfg.repo_root).unwrap();
}

fn python_with_caller(name: &str, url: String) -> SwarmConfig {
    let cfg = python_run_config(name, url);
    fs::write(
        cfg.repo_root.join("client.py"),
        "import a\nresult = a.value()\n",
    )
    .unwrap();
    run_git(&cfg.repo_root, &["add", "client.py"]);
    run_git(&cfg.repo_root, &["commit", "-m", "add caller"]);
    cfg
}

#[test]
fn advisory_skips_test_only_callers_but_required_still_enforces_regression() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let (url, stop, handle) = start_scripted_mlx_server(move |sys, _| {
        if sys.contains("red-team test engineer") {
            counter.fetch_add(1, Ordering::Relaxed);
            Ok(("```python\nimport a\nassert a.value() == 1\n```".into(), 15))
        } else {
            Ok(("```python\ndef value(): return 1\n```".into(), 25))
        }
    })
    .unwrap();
    for (mode, real, expected) in [
        ("advisory", false, 0),
        ("advisory", true, 1),
        ("required", false, 1),
    ] {
        let mut cfg = if real {
            python_with_caller("client", url.clone())
        } else {
            python_run_config("tests-only", url.clone())
        };
        cfg.set_caller_mode(mode).unwrap();
        let out = swarm::execute_swarm(&cfg, "fix a.py", &["a.py".into()]).unwrap();
        assert!(out.solved && out.applied);
        assert_eq!(calls.swap(0, Ordering::Relaxed), expected);
        let report = read_run_report(&cfg.repo_root, &out.run_id);
        let skipped = events_by_name(&report, "caller_skipped");
        if expected == 0 {
            assert_eq!(skipped.len(), 1);
            assert_eq!(
                skipped[0].get("reason").and_then(JsonValue::as_str),
                Some("no_non_test_caller")
            );
        } else {
            assert!(skipped.is_empty());
        }
        for phase in ["regression_red", "regression_green"] {
            assert_eq!(
                events_by_name(&report, "verification")
                    .iter()
                    .any(|e| { e.get("phase").and_then(JsonValue::as_str) == Some(phase) }),
                expected == 1
            );
        }
        fs::remove_dir_all(cfg.repo_root).unwrap();
    }
    stop.store(true, Ordering::Relaxed);
    handle.join().unwrap();
}

#[test]
fn controller_advisory_caller_waiver_still_blocks_on_failing_trusted_challenge_and_malformed_gen() {
    let Some((url, stop, handle)) = start_scripted_mlx_server(move |sys, user| {
        if sys.contains("red-team test engineer") {
            if user.contains("malformed caller") {
                Ok(("not a fenced code block at all".to_string(), 15))
            } else {
                // Passes on buggy base (a.value() == 0) -> inconclusive even after retry.
                Ok(("```python\nimport a\nassert a.value() == 0\n```".to_string(), 15))
            }
        } else {
            Ok(("```python\ndef value(): return 1\n```".to_string(), 25))
        }
    }) else {
        return;
    };

    // 1. Advisory waives inconclusive base caller check, then failing trusted challenge MUST block.
    let mut cfg = python_with_caller("ctrl-advisory-challenge-fail", url.clone());
    cfg.set_caller_mode("advisory").unwrap();
    cfg.workers = 1;
    cfg.challenge_cmd = Some("python3 -c 'import a; assert a.value() == 9'".into());
    let out = swarm::execute_swarm(&cfg, "fix a.py", &["a.py".into()]).unwrap();
    assert!(!out.solved && !out.applied);
    assert!(fs::read_to_string(cfg.repo_root.join("a.py"))
        .unwrap()
        .contains("return 0"));
    let report = read_run_report(&cfg.repo_root, &out.run_id);
    assert_eq!(events_by_name(&report, "caller_inconclusive").len(), 1);
    let phases: Vec<_> = events_by_name(&report, "verification")
        .into_iter()
        .map(|e| {
            (
                e.get("phase").and_then(|v| v.as_str()).unwrap_or(""),
                e.get("exit").and_then(|v| v.as_f64()).map(|n| n as i64).unwrap_or(-1),
            )
        })
        .collect();
    assert!(phases.iter().any(|(p, c)| *p == "challenge" && *c != 0));
    assert!(!phases.iter().any(|(p, _)| *p == "regression_green"));
    fs::remove_dir_all(cfg.repo_root).unwrap();

    // 2. Advisory waives inconclusive base caller check, passing trusted challenge allows apply.
    let mut cfg = python_with_caller("ctrl-advisory-challenge-pass", url.clone());
    cfg.set_caller_mode("advisory").unwrap();
    cfg.workers = 1;
    cfg.challenge_cmd = Some("python3 -c 'import a; assert a.value() == 1'".into());
    let out = swarm::execute_swarm(&cfg, "fix a.py", &["a.py".into()]).unwrap();
    assert!(out.solved && out.applied);
    assert!(fs::read_to_string(cfg.repo_root.join("a.py"))
        .unwrap()
        .contains("return 1"));
    let report = read_run_report(&cfg.repo_root, &out.run_id);
    assert_eq!(events_by_name(&report, "caller_inconclusive").len(), 1);
    fs::remove_dir_all(cfg.repo_root).unwrap();

    // 3. Malformed caller generation MUST STILL block even in advisory mode (never waived).
    let mut cfg = python_with_caller("ctrl-advisory-malformed", url);
    cfg.set_caller_mode("advisory").unwrap();
    cfg.workers = 1;
    let err = swarm::execute_swarm(&cfg, "malformed caller", &["a.py".into()]).unwrap_err();
    assert!(!err.is_empty());
    assert!(fs::read_to_string(cfg.repo_root.join("a.py"))
        .unwrap()
        .contains("return 0"));
    fs::remove_dir_all(cfg.repo_root).unwrap();

    stop.store(true, Ordering::Relaxed);
    handle.join().unwrap();
}

#[test]
fn controller_duplicate_diff_skips_oracle_bumps_temp_steers_and_prunes() {
    let calls = Arc::new(AtomicUsize::new(0));
    let recorded = Arc::new(std::sync::Mutex::new(Vec::<(f64, String)>::new()));
    let calls_srv = Arc::clone(&calls);
    let recorded_srv = Arc::clone(&recorded);
    let Some((url, stop, handle)) = start_scripted_mlx_server_with_temp(move |_sys, user, temp| {
        calls_srv.fetch_add(1, Ordering::SeqCst);
        recorded_srv.lock().unwrap().push((temp, user.to_string()));
        // Always emit the same wrong edit so attempts 2 and 3 produce byte-identical diffs.
        Ok(("```python\ndef value(): return 2\n```".to_string(), 20))
    }) else {
        return;
    };

    let mut cfg = python_run_config("ctrl-r9-dedup-prune", url);
    cfg.oracle_cmd = Some("python3 -c 'import a; assert a.value() == 1'".into());
    cfg.workers = 1;
    cfg.max_repairs = 4;
    cfg.temperatures = vec![0.15];
    cfg.auto_tier = false;
    let out = swarm::execute_swarm(&cfg, "fix a.py", &["a.py".into()]).unwrap();
    stop.store(true, Ordering::Relaxed);
    handle.join().unwrap();

    assert!(!out.solved && !out.applied);
    // Pruned on the 2nd duplicate (attempt 3), so attempt 4 must never run.
    assert_eq!(calls.load(Ordering::SeqCst), 3, "expected early prune after 2nd duplicate");

    let reqs = recorded.lock().unwrap();
    assert_eq!(reqs.len(), 3);
    // Attempt 1 starts at configured temperature 0.15.
    assert!(
        (reqs[0].0 - 0.15).abs() < 1e-4,
        "attempt 1 temp expected 0.15, got {}",
        reqs[0].0
    );
    // Attempt 2 runs after normal oracle failure (same temp 0.15).
    assert!(
        (reqs[1].0 - 0.15).abs() < 1e-4,
        "attempt 2 temp expected 0.15, got {}",
        reqs[1].0
    );
    // Attempt 3 MUST show +0.15 temperature bump (0.15 -> 0.30) and steering message.
    assert!(
        (reqs[2].0 - 0.30).abs() < 1e-4,
        "attempt 3 temp expected 0.30 after duplicate bump, got {}",
        reqs[2].0
    );
    assert!(
        reqs[2].1.contains("byte-identical diff") && reqs[2].1.contains("Do NOT repeat this edit"),
        "attempt 3 prompt missing R9 steering message: {}",
        reqs[2].1
    );

    let report = read_run_report(&cfg.repo_root, &out.run_id);
    // Two duplicate_diff events (attempts 2 and 3).
    assert_eq!(events_by_name(&report, "duplicate_diff").len(), 2);
    // Candidate oracle ran ONLY once (attempt 1); attempts 2 and 3 skipped the oracle.
    let candidate_verifications: Vec<_> = events_by_name(&report, "verification")
        .into_iter()
        .filter(|e| e.get("phase").and_then(|v| v.as_str()) == Some("candidate"))
        .collect();
    assert_eq!(
        candidate_verifications.len(),
        1,
        "expected oracle to run only on attempt 1, got {}",
        candidate_verifications.len()
    );
    // Candidate report records the prune reason.
    assert_eq!(out.candidates.len(), 1);
    assert!(
        out.candidates[0]
            .pruned_reason
            .as_deref()
            .is_some_and(|r| r.contains("repeated identical diff")),
        "expected repeated identical diff prune reason, got {:?}",
        out.candidates[0].pruned_reason
    );
    // Working tree remains untouched.
    assert!(fs::read_to_string(cfg.repo_root.join("a.py"))
        .unwrap()
        .contains("return 0"));
    fs::remove_dir_all(cfg.repo_root).unwrap();
}
