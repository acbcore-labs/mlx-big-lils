//! End-to-end integration tests for mlx-swarm:
//! 1. `end_to_end_worktree_oracle_patch_blackboard`: runs anywhere (even in strict
//!    no-socket sandboxes) — verifies Cartographer 1-hop dependency cone, multi-file
//!    patch parsing with thinking-tag stripping, real git worktree sandboxes, real
//!    `clang++ -std=c++23` oracle, convergence pruning, deterministic judging,
//!    `git apply`, SQLite WAL blackboard, and zero leaked worktrees.
//! 2. `end_to_end_cpp_swarm_repair_prune_audit_apply`: spins up a live local mock
//!    OpenAI-compatible HTTP server on 127.0.0.1:0 and runs the full 6-stage
//!    `swarm::execute_swarm` loop (skipped only if the OS sandbox blocks `bind()`).

use mlx_swarm::blackboard::{Blackboard, RunSummaryRecord};
use mlx_swarm::cartographer::RepoGraph;
use mlx_swarm::config::SwarmConfig;
use mlx_swarm::decision::{CandidateReport, DecisionEngine, DeterministicJudge};
use mlx_swarm::json::{self, JsonValue};
use mlx_swarm::oracle;
use mlx_swarm::patch;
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
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn make_temp_git_repo(name: &str) -> PathBuf {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let dir = std::env::temp_dir().join(format!("mlx-swarm-it-{name}-{}-{ts}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();

    run_git(&dir, &["init"]);
    run_git(&dir, &["config", "user.email", "test@mlx-swarm.local"]);
    run_git(&dir, &["config", "user.name", "MLX Swarm Test"]);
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
        sb.apply_ops(&good_ops).unwrap();
        let pass_res = oracle::run_oracle(sb.dir(), oracle_cmd, 30).unwrap();
        assert!(pass_res.passed, "expected pass, got: {}", pass_res.raw_output);
        let diff = sb.diff().unwrap();
        CandidateReport {
            id: 0,
            temperature: 0.15,
            attempts: 2,
            passed_oracle: pass_res.passed,
            warning_count: pass_res.warning_count,
            error_count: pass_res.error_count,
            diff,
            oracle_summary: pass_res.summary,
            pruned_reason: None,
        }
        // `sb` drops here -> RAII cleanup!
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

    // 5b. Per-agent audit trail + RepoMemory + Deterministic router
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
    let wt_count = wt_str.lines().filter(|l| l.starts_with("worktree ")).count();
    assert_eq!(wt_count, 1, "leaked worktrees:\n{wt_str}");

    let _ = fs::remove_dir_all(&repo);
}

fn try_start_mock_mlx_server() -> Option<(String, Arc<AtomicBool>, thread::JoinHandle<()>)> {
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
    let patch_calls = Arc::new(AtomicUsize::new(0));

    let handle = thread::spawn(move || {
        while !stop_flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let calls = Arc::clone(&patch_calls);
                    thread::spawn(move || {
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

    let content = if sys.contains("principal systems architect") {
        "<|channel>thought\nFix off-by-one in sum_to_n.\n<channel|>\
         {\"target_files\":[\"main.cpp\"],\"invariants\":[\"sum_to_n(5) == 15\"],\"test_strategy\":\"compile and run main.cpp\",\"complexity\":\"low\"}"
            .to_string()
    } else if sys.contains("adversarial code auditor") {
        "<think>Diff is minimal and safe.</think>\n\
         {\"approved\":true,\"risk_level\":\"low\",\"findings\":[]}"
            .to_string()
    } else if sys.contains("Extract ONLY the exact file:line") {
        "- main.cpp: compiler/assertion failure on sum_to_n".to_string()
    } else {
        let _n = patch_calls.fetch_add(1, Ordering::Relaxed);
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
            JsonValue::array(vec![JsonValue::from_pairs([(
                "message",
                JsonValue::from_pairs([("content", JsonValue::from(content))]),
            )])]),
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
    let Some((base_url, stop, server_handle)) = try_start_mock_mlx_server() else {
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
        temperatures: vec![0.15, 0.45, 0.75],
        max_repairs: 3,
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
    assert!(outcome.audit.as_ref().unwrap().approved);
    assert!(outcome.applied);

    let updated = fs::read_to_string(repo.join("main.cpp")).unwrap();
    assert!(updated.contains("i <= n"));

    let _ = fs::remove_dir_all(&repo);
}
