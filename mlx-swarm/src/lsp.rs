//! Headless LSP JSON-RPC client over stdio for `clangd`, `rust-analyzer`, and `pyright-langserver`.
//! Grounds small local models with exact compiler types and symbol definitions.

use crate::cartographer::Language;
use crate::json::{self, JsonValue};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

pub struct HeadlessLsp {
    child: Child,
    stdin: ChildStdin,
    incoming: Receiver<Result<JsonValue, String>>,

    next_id: u64,
}

impl HeadlessLsp {
    pub fn default_binary(lang: Language) -> &'static str {
        match lang {
            Language::Cpp => "clangd",
            Language::Rust => "rust-analyzer",
            Language::Python => "pyright-langserver",
            Language::TypeScript => "typescript-language-server",
            Language::Go => "gopls",
        }
    }

    pub fn start(bin: &str, repo_root: &Path) -> Result<Self, String> {
        let mut cmd = Command::new(bin);
        if bin.contains("pyright") || bin.contains("typescript-language-server") {
            cmd.arg("--stdio");
        }
        let mut child = cmd
            .current_dir(repo_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("failed spawning LSP `{bin}`: {e}"))?;

        let stdin = child.stdin.take().ok_or("failed taking LSP stdin")?;
        let mut stdout = BufReader::new(child.stdout.take().ok_or("failed taking LSP stdout")?);

        let (tx, incoming) = mpsc::sync_channel(16);
        std::thread::spawn(move || loop {
            let item = Self::read_json(&mut stdout);
            let done = item.is_err();
            if tx.send(item).is_err() || done {
                break;
            }
        });
        let mut lsp = Self {
            child,
            stdin,
            incoming,

            next_id: 1,
        };

        let canonical = repo_root
            .canonicalize()
            .unwrap_or_else(|_| repo_root.to_path_buf());
        let root_uri = format!("file://{}", canonical.display());

        let init_params = JsonValue::from_pairs([
            ("processId", JsonValue::from(std::process::id())),
            ("rootUri", JsonValue::from(root_uri)),
            ("capabilities", JsonValue::object()),
        ]);

        let _ = lsp.request("initialize", init_params)?;
        lsp.notify("initialized", JsonValue::object())?;
        Ok(lsp)
    }

    pub fn open_file(&mut self, abs_path: &Path, lang_id: &str) -> Result<(), String> {
        let text = std::fs::read_to_string(abs_path)
            .map_err(|e| format!("LSP open_file read failed for {}: {e}", abs_path.display()))?;
        let canonical = abs_path
            .canonicalize()
            .unwrap_or_else(|_| abs_path.to_path_buf());
        let uri = format!("file://{}", canonical.display());

        let doc = JsonValue::from_pairs([
            ("uri", JsonValue::from(uri)),
            ("languageId", JsonValue::from(lang_id)),
            ("version", JsonValue::from(1u64)),
            ("text", JsonValue::from(text)),
        ]);
        let params = JsonValue::from_pairs([("textDocument", doc)]);
        self.notify("textDocument/didOpen", params)
    }

    pub fn hover(
        &mut self,
        abs_path: &Path,
        line: u32,
        col: u32,
    ) -> Result<Option<String>, String> {
        let canonical = abs_path
            .canonicalize()
            .unwrap_or_else(|_| abs_path.to_path_buf());
        let uri = format!("file://{}", canonical.display());

        let params = JsonValue::from_pairs([
            (
                "textDocument",
                JsonValue::from_pairs([("uri", JsonValue::from(uri))]),
            ),
            (
                "position",
                JsonValue::from_pairs([
                    ("line", JsonValue::from(line)),
                    ("character", JsonValue::from(col)),
                ]),
            ),
        ]);

        let resp = self.request("textDocument/hover", params)?;
        let Some(result) = resp.get("result") else {
            return Ok(None);
        };
        if let Some(val) = result
            .get("contents")
            .and_then(|c| c.get("value"))
            .and_then(|v| v.as_str())
        {
            return Ok(Some(val.to_string()));
        }
        if let Some(val) = result.get("contents").and_then(|c| c.as_str()) {
            return Ok(Some(val.to_string()));
        }
        Ok(None)
    }

    pub fn references(
        &mut self,
        path: &Path,
        line: u32,
        col: u32,
    ) -> Result<Vec<(PathBuf, u64)>, String> {
        let uri = format!("file://{}", path.display());
        let resp = self.request(
            "textDocument/references",
            JsonValue::from_pairs([
                ("textDocument", JsonValue::from_pairs([("uri", uri.into())])),
                (
                    "position",
                    JsonValue::from_pairs([("line", line.into()), ("character", col.into())]),
                ),
                (
                    "context",
                    JsonValue::from_pairs([("includeDeclaration", false.into())]),
                ),
            ]),
        )?;
        Ok(resp
            .get("result")
            .and_then(|r| r.as_array())
            .unwrap_or_default()
            .iter()
            .filter_map(|r| {
                let file = r.get("uri")?.as_str()?.strip_prefix("file://")?;
                let line = r.get("range")?.get("start")?.get("line")?.as_u64()?;
                Some((PathBuf::from(file), line.saturating_add(1)))
            })
            .collect())
    }

    pub fn shutdown(mut self) {
        let _ = self.request("shutdown", JsonValue::Null);
        let _ = self.notify("exit", JsonValue::Null);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    fn notify(&mut self, method: &str, params: JsonValue) -> Result<(), String> {
        let msg = JsonValue::from_pairs([
            ("jsonrpc", JsonValue::from("2.0")),
            ("method", JsonValue::from(method)),
            ("params", params),
        ]);
        self.send_json(&msg)
    }

    fn request(&mut self, method: &str, params: JsonValue) -> Result<JsonValue, String> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let id = self.next_id;
        self.next_id += 1;
        let msg = JsonValue::from_pairs([
            ("jsonrpc", JsonValue::from("2.0")),
            ("id", JsonValue::from(id)),
            ("method", JsonValue::from(method)),
            ("params", params),
        ]);
        self.send_json(&msg)?;

        // Read until matching response ID (ignoring server notifications)
        for _ in 0..256 {
            let incoming = self
                .incoming
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| format!("LSP timeout or closed channel on {method}"))??;
            if incoming.get("method").is_some() {
                continue;
            }
            if incoming.get("id").and_then(|v| v.as_u64()) == Some(id) {
                return Ok(incoming);
            }
        }
        Err(format!(
            "LSP request `{method}` timed out waiting for id={id}"
        ))
    }

    fn send_json(&mut self, val: &JsonValue) -> Result<(), String> {
        let body = val.to_json_string();
        let frame = format!("Content-Length: {}\r\n\r\n{}", body.len(), body);
        self.stdin
            .write_all(frame.as_bytes())
            .map_err(|e| format!("LSP write failed: {e}"))?;
        self.stdin
            .flush()
            .map_err(|e| format!("LSP flush failed: {e}"))?;
        Ok(())
    }

    fn read_json(stdout: &mut BufReader<ChildStdout>) -> Result<JsonValue, String> {
        let mut content_length: usize = 0;
        loop {
            let mut line = String::new();
            let n = stdout
                .read_line(&mut line)
                .map_err(|e| format!("LSP header read failed: {e}"))?;
            if n == 0 {
                return Err("LSP server closed stdout".to_string());
            }
            if line == "\r\n" || line == "\n" {
                break;
            }
            if let Some(rest) = line.strip_prefix("Content-Length:") {
                content_length = rest
                    .trim()
                    .parse()
                    .map_err(|_| format!("invalid Content-Length: {line}"))?;
            }
        }

        if content_length > 16 * 1024 * 1024 {
            return Err("LSP message too large".into());
        }
        let mut buf = vec![0u8; content_length];
        stdout
            .read_exact(&mut buf)
            .map_err(|e| format!("LSP body read failed: {e}"))?;
        let text = String::from_utf8_lossy(&buf);
        json::parse(&text).map_err(|e| format!("LSP invalid JSON payload: {e}"))
    }
}

impl Drop for HeadlessLsp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
