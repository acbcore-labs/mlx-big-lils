//! Warm Local Daemon (`mlx-swarm daemon`) over Unix Domain Socket (<0.1ms IPC).
//! Keeps:
//!   - Cartographer RepoGraph warm in memory (re-indexed on demand)
//!   - Headless LSP (clangd / rust-analyzer) warm in memory (no 5s cold start!)
//!   - Persistent libcurl HTTP/2 TLS connection to TypeSafe Jev 1.16 warm!
//!
//! Protocol: newline-delimited JSON-RPC objects over Unix Domain Socket:
//!   {"op":"ping"}
//!   {"op":"status"}
//!   {"op":"map","task":"...","files":["src/main.rs"],"max_chars":4000}
//!   {"op":"hover","file":"src/main.rs","line":10,"col":4}
//!   {"op":"run","task":"...","files":["src/main.rs"],"apply":false}
//!   {"op":"shutdown"}

use crate::cartographer::{Language, RepoGraph};
use crate::config::SwarmConfig;
use crate::json::{self, JsonValue};
use crate::lsp::HeadlessLsp;
use crate::swarm;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub const DEFAULT_SOCKET_PATH: &str = "/tmp/mlx-swarm.sock";

pub fn serve_daemon(cfg: SwarmConfig, socket_path: &Path) -> Result<(), String> {
    if socket_path.exists() {
        let _ = fs::remove_file(socket_path);
    }

    let repo_root = cfg
        .repo_root
        .canonicalize()
        .unwrap_or_else(|_| cfg.repo_root.clone());

    let t0 = Instant::now();
    let mut graph = RepoGraph::cached(&repo_root)?;
    let dominant = graph.dominant_language();

    // Optionally warm up Headless LSP once and keep it alive across requests
    let mut lsp: Option<HeadlessLsp> = if cfg.enable_lsp {
        let bin = cfg
            .lsp_bin
            .as_deref()
            .or_else(|| dominant.map(HeadlessLsp::default_binary));
        bin.and_then(|b| match HeadlessLsp::start(b, &repo_root) {
            Ok(client) => {
                println!("[daemon] Warmed headless LSP `{b}`");
                Some(client)
            }
            Err(e) => {
                eprintln!("[daemon] LSP warm-up skipped ({e})");
                None
            }
        })
    } else {
        None
    };

    let listener = UnixListener::bind(socket_path)
        .map_err(|e| format!("failed binding unix socket {}: {e}", socket_path.display()))?;

    println!(
        "[daemon] mlx-swarmd listening on {} | repo={} ({} files, indexed in {}ms) | lsp={}",
        socket_path.display(),
        repo_root.display(),
        graph.files.len(),
        t0.elapsed().as_millis(),
        if lsp.is_some() { "warm" } else { "off" }
    );

    let started_at = Instant::now();
    let mut requests_served: u64 = 0;

    for incoming in listener.incoming() {
        let Ok(mut stream) = incoming else {
            continue;
        };
        let mut line = String::new();
        {
            let mut reader = BufReader::new(&stream);
            if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
                continue;
            }
        }
        requests_served += 1;

        let req = match json::parse(&line) {
            Ok(v) => v,
            Err(e) => {
                let err_resp = JsonValue::from_pairs([
                    ("ok", JsonValue::from(false)),
                    (
                        "error",
                        JsonValue::from(format!("invalid JSON request: {e}")),
                    ),
                ]);
                let _ = writeln!(stream, "{}", err_resp.to_json_string());
                continue;
            }
        };

        let op = req.get("op").and_then(|v| v.as_str()).unwrap_or("");
        let (resp, should_exit) = match op {
            "ping" => (
                JsonValue::from_pairs([
                    ("ok", JsonValue::from(true)),
                    ("pong", JsonValue::from(true)),
                    ("uptime_s", JsonValue::from(started_at.elapsed().as_secs())),
                ]),
                false,
            ),
            "status" => (
                JsonValue::from_pairs([
                    ("ok", JsonValue::from(true)),
                    ("repo", JsonValue::from(repo_root.display().to_string())),
                    ("indexed_files", JsonValue::from(graph.files.len())),
                    ("lsp_warm", JsonValue::from(lsp.is_some())),
                    ("requests_served", JsonValue::from(requests_served)),
                    ("uptime_s", JsonValue::from(started_at.elapsed().as_secs())),
                ]),
                false,
            ),
            "reindex" => match RepoGraph::cached(&repo_root) {
                Ok(g) => {
                    let count = g.files.len();
                    graph = g;
                    (
                        JsonValue::from_pairs([
                            ("ok", JsonValue::from(true)),
                            ("indexed_files", JsonValue::from(count)),
                        ]),
                        false,
                    )
                }
                Err(e) => (error_json(&e), false),
            },
            "map" => {
                let task = req.get("task").and_then(|v| v.as_str()).unwrap_or("");
                let max_chars = req
                    .get("max_chars")
                    .and_then(|v| v.as_usize())
                    .unwrap_or(cfg.repo_map_chars);
                let files: Vec<String> = req
                    .get("files")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                let rendered = graph.render_map_for_task(task, &files, max_chars);
                (
                    JsonValue::from_pairs([
                        ("ok", JsonValue::from(true)),
                        ("map", JsonValue::from(rendered)),
                    ]),
                    false,
                )
            }
            "hover" => {
                let file = req.get("file").and_then(|v| v.as_str()).unwrap_or("");
                let line_n = req.get("line").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let col_n = req.get("col").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let abs = if Path::new(file).is_absolute() {
                    PathBuf::from(file)
                } else {
                    repo_root.join(file)
                };
                if let Some(ref mut client) = lsp {
                    let lang = Language::from_path(&abs).unwrap_or(Language::Cpp);
                    let _ = client.open_file(&abs, lang.lsp_id());
                    match client.hover(&abs, line_n, col_n) {
                        Ok(h) => (
                            JsonValue::from_pairs([
                                ("ok", JsonValue::from(true)),
                                ("hover", JsonValue::from(h.unwrap_or_default())),
                            ]),
                            false,
                        ),
                        Err(e) => (error_json(&e), false),
                    }
                } else {
                    (
                        error_json(
                            "daemon started without --lsp; restart with --lsp to enable warm hover",
                        ),
                        false,
                    )
                }
            }
            "run" => {
                let task = req.get("task").and_then(|v| v.as_str()).unwrap_or("");
                if task.is_empty() {
                    (error_json("missing `task` field"), false)
                } else {
                    let files: Vec<String> = req
                        .get("files")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                                .collect()
                        })
                        .unwrap_or_default();
                    let mut run_cfg = cfg.clone();
                    run_cfg.repo_root = repo_root.clone();
                    if let Some(a) = req.get("apply").and_then(|v| v.as_bool()) {
                        run_cfg.apply_winner = a;
                    }
                    match swarm::execute_swarm(&run_cfg, task, &files) {
                        Ok(out) => {
                            // Refresh graph if changes were applied
                            if out.applied {
                                if let Ok(g) = RepoGraph::cached(&repo_root) {
                                    graph = g;
                                }
                            }
                            let mut obj = JsonValue::from_pairs([
                                ("ok", JsonValue::from(out.solved)),
                                ("solved", JsonValue::from(out.solved)),
                                ("verdict", JsonValue::from(out.verdict.label())),
                                ("reason", JsonValue::from(out.verdict.reason())),
                                ("audit", JsonValue::from(out.audit.label())),
                                ("run_id", JsonValue::from(out.run_id)),
                                ("judge", JsonValue::from(out.judge_engine)),
                                ("confidence", JsonValue::from(out.confidence)),
                                ("applied", JsonValue::from(out.applied)),
                                ("elapsed_s", JsonValue::from(out.elapsed_s)),
                                ("jev_cost_usd", JsonValue::from(out.jev_cost_usd)),
                            ]);
                            if let Some(wid) = out.winner_id {
                                obj.insert("winner_id", JsonValue::from(wid));
                            }
                            if let Some(diff) = out.winning_diff {
                                obj.insert("diff", JsonValue::from(diff));
                            }
                            if let Some(pf) = out.patch_file {
                                obj.insert("patch_file", JsonValue::from(pf.display().to_string()));
                            }
                            (obj, false)
                        }
                        Err(e) => (error_json(&e), false),
                    }
                }
            }
            "shutdown" => (
                JsonValue::from_pairs([
                    ("ok", JsonValue::from(true)),
                    ("message", JsonValue::from("shutting down mlx-swarmd")),
                ]),
                true,
            ),
            other => (error_json(&format!("unknown daemon op `{other}`")), false),
        };

        let _ = writeln!(stream, "{}", resp.to_json_string());
        let _ = stream.flush();

        if should_exit {
            break;
        }
    }

    if let Some(client) = lsp {
        client.shutdown();
    }
    let _ = fs::remove_file(socket_path);
    Ok(())
}

pub fn send_client_request(socket_path: &Path, req: &JsonValue) -> Result<JsonValue, String> {
    let mut stream = UnixStream::connect(socket_path).map_err(|e| {
        format!(
            "failed connecting to mlx-swarm daemon at {}: {e}",
            socket_path.display()
        )
    })?;
    writeln!(stream, "{}", req.to_json_string())
        .map_err(|e| format!("failed writing daemon request: {e}"))?;
    stream
        .flush()
        .map_err(|e| format!("failed flushing daemon request: {e}"))?;

    let mut line = String::new();
    let mut reader = BufReader::new(&stream);
    reader
        .read_line(&mut line)
        .map_err(|e| format!("failed reading daemon response: {e}"))?;
    json::parse(&line).map_err(|e| format!("invalid JSON from daemon: {e}"))
}

fn error_json(msg: &str) -> JsonValue {
    JsonValue::from_pairs([
        ("ok", JsonValue::from(false)),
        ("error", JsonValue::from(msg)),
    ])
}
