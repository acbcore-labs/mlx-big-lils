//! Shared Field-State Blackboard backed by SQLite (via macOS native /usr/bin/sqlite3)
//! and an append-only JSONL telemetry stream.
//! Eliminates chat-history rot: every role reads structured state and logs every
//! turn, oracle result, Jev decision, and cost metric.

use crate::json::JsonValue;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

pub struct Blackboard {
    db_path: PathBuf,
    jsonl_path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct RunSummaryRecord {
    pub run_id: String,
    pub task: String,
    pub deep_model: String,
    pub fast_model: String,
    pub judge_engine: String,
    pub winner_id: Option<usize>,
    pub confidence: f64,
    pub auditor_approved: Option<bool>,
    pub auditor_status: String,
    pub solved: bool,
    pub passed_workers: usize,
    pub total_workers: usize,
    pub total_repair_turns: usize,
    pub elapsed_s: f64,
    pub jev_cost_usd: f64,
    pub applied: bool,
    pub patch_file: Option<String>,
    /// The run's stage report as a compact JSON array of {stage, ran, fell_back, reason}.
    pub stages_json: String,
}

impl Blackboard {
    pub fn open(db_path: &Path, jsonl_path: &Path) -> Result<Self, String> {
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed creating blackboard dir {}: {e}", parent.display()))?;
        }
        if let Some(parent) = jsonl_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed creating telemetry dir {}: {e}", parent.display()))?;
        }

        let bb = Self {
            db_path: db_path.to_path_buf(),
            jsonl_path: jsonl_path.to_path_buf(),
        };
        bb.init_schema()?;
        Ok(bb)
    }

    fn init_schema(&self) -> Result<(), String> {
        let sql = r#"
PRAGMA busy_timeout=5000;
PRAGMA journal_mode=WAL;
CREATE TABLE IF NOT EXISTS runs (
    run_id TEXT PRIMARY KEY,
    created_at INTEGER NOT NULL,
    task TEXT NOT NULL,
    deep_model TEXT NOT NULL,
    fast_model TEXT NOT NULL,
    judge_engine TEXT,
    winner_id INTEGER,
    confidence REAL,
    auditor_approved INTEGER,
    auditor_status TEXT NOT NULL DEFAULT 'disabled',
    solved INTEGER NOT NULL DEFAULT 0,
    passed_workers INTEGER NOT NULL DEFAULT 0,
    total_workers INTEGER NOT NULL DEFAULT 0,
    total_repair_turns INTEGER NOT NULL DEFAULT 0,
    elapsed_s REAL NOT NULL DEFAULT 0,
    jev_cost_usd REAL NOT NULL DEFAULT 0,
    applied INTEGER NOT NULL DEFAULT 0,
    patch_file TEXT,
    stages_json TEXT
);
CREATE TABLE IF NOT EXISTS events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id TEXT NOT NULL,
    ts INTEGER NOT NULL,
    worker_id INTEGER,
    stage TEXT NOT NULL,
    status TEXT NOT NULL,
    detail TEXT
);
CREATE TABLE IF NOT EXISTS audit_log (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id TEXT NOT NULL,
    ts INTEGER NOT NULL,
    agent_id TEXT NOT NULL,
    action TEXT NOT NULL,
    resource TEXT,
    status TEXT NOT NULL,
    detail TEXT
);
"#;
        self.exec_sql(sql)?;
        // Forward-compatible migration for existing v0.3.0 DBs
        let _ = self.exec_sql("ALTER TABLE runs ADD COLUMN auditor_status TEXT NOT NULL DEFAULT 'disabled';");
        let _ = self.exec_sql("ALTER TABLE runs ADD COLUMN solved INTEGER NOT NULL DEFAULT 0;");
        let _ = self.exec_sql("ALTER TABLE runs ADD COLUMN stages_json TEXT;");
        Ok(())
    }

    pub fn log_event(
        &self,
        run_id: &str,
        worker_id: Option<usize>,
        stage: &str,
        status: &str,
        detail: &str,
    ) {
        let ts = unix_now();
        let wid_sql = match worker_id {
            Some(w) => w.to_string(),
            None => "NULL".to_string(),
        };
        let truncated_detail: String = detail.chars().take(1200).collect();
        let sql = format!(
            "PRAGMA busy_timeout=5000; INSERT INTO events (run_id, ts, worker_id, stage, status, detail) VALUES ('{}', {}, {}, '{}', '{}', '{}');",
            sql_escape(run_id),
            ts,
            wid_sql,
            sql_escape(stage),
            sql_escape(status),
            sql_escape(&truncated_detail),
        );
        if let Err(e) = self.exec_sql(&sql) {
            eprintln!("[blackboard] warning: failed writing event ({stage}/{status}): {e}");
        }
    }

    /// Records an attributable, auditable agent action (identity + action + resource + outcome).
    pub fn log_audit(
        &self,
        run_id: &str,
        agent_id: &str,
        action: &str,
        resource: Option<&str>,
        status: &str,
        detail: &str,
    ) {
        let ts = unix_now();
        let res_sql = match resource {
            Some(r) => format!("'{}'", sql_escape(r)),
            None => "NULL".to_string(),
        };
        let clipped: String = detail.chars().take(600).collect();
        let sql = format!(
            "PRAGMA busy_timeout=5000; INSERT INTO audit_log (run_id, ts, agent_id, action, resource, status, detail) VALUES ('{}', {}, '{}', '{}', {}, '{}', '{}');",
            sql_escape(run_id),
            ts,
            sql_escape(agent_id),
            sql_escape(action),
            res_sql,
            sql_escape(status),
            sql_escape(&clipped),
        );
        if let Err(e) = self.exec_sql(&sql) {
            eprintln!("[blackboard] warning: failed writing audit_log ({agent_id}/{action}): {e}");
        }
    }

    pub fn record_run(&self, rec: &RunSummaryRecord) -> Result<(), String> {
        let ts = unix_now();
        let winner_sql = match rec.winner_id {
            Some(w) => w.to_string(),
            None => "NULL".to_string(),
        };
        let audit_sql = match rec.auditor_approved {
            Some(true) => "1",
            Some(false) => "0",
            None => "NULL",
        };
        let patch_sql = match &rec.patch_file {
            Some(p) => format!("'{}'", sql_escape(p)),
            None => "NULL".to_string(),
        };

        let sql = format!(
            "INSERT OR REPLACE INTO runs (\
             run_id, created_at, task, deep_model, fast_model, judge_engine, winner_id, \
             confidence, auditor_approved, auditor_status, solved, passed_workers, total_workers, \
             total_repair_turns, elapsed_s, jev_cost_usd, applied, patch_file, stages_json\
             ) VALUES ('{}', {}, '{}', '{}', '{}', '{}', {}, {:.4}, {}, '{}', {}, {}, {}, {}, {:.3}, {:.6}, {}, {}, '{}');",
            sql_escape(&rec.run_id),
            ts,
            sql_escape(&rec.task),
            sql_escape(&rec.deep_model),
            sql_escape(&rec.fast_model),
            sql_escape(&rec.judge_engine),
            winner_sql,
            rec.confidence,
            audit_sql,
            sql_escape(&rec.auditor_status),
            if rec.solved { 1 } else { 0 },
            rec.passed_workers,
            rec.total_workers,
            rec.total_repair_turns,
            rec.elapsed_s,
            rec.jev_cost_usd,
            if rec.applied { 1 } else { 0 },
            patch_sql,
            sql_escape(&rec.stages_json),
        );
        self.exec_sql(&sql)?;

        // Also append to JSONL for easy `jq` inspection
        let mut obj = JsonValue::from_pairs([
            ("run_id", JsonValue::from(rec.run_id.as_str())),
            ("created_at", JsonValue::from(ts)),
            ("task", JsonValue::from(rec.task.as_str())),
            ("deep_model", JsonValue::from(rec.deep_model.as_str())),
            ("fast_model", JsonValue::from(rec.fast_model.as_str())),
            ("judge_engine", JsonValue::from(rec.judge_engine.as_str())),
            ("confidence", JsonValue::from(rec.confidence)),
            ("auditor_status", JsonValue::from(rec.auditor_status.as_str())),
            ("solved", JsonValue::from(rec.solved)),
            ("passed_workers", JsonValue::from(rec.passed_workers)),
            ("total_workers", JsonValue::from(rec.total_workers)),
            ("total_repair_turns", JsonValue::from(rec.total_repair_turns)),
            ("elapsed_s", JsonValue::from(rec.elapsed_s)),
            ("jev_cost_usd", JsonValue::from(rec.jev_cost_usd)),
            ("applied", JsonValue::from(rec.applied)),
            ("stages_json", JsonValue::from(rec.stages_json.as_str())),
        ]);
        if let Some(w) = rec.winner_id {
            obj.insert("winner_id", JsonValue::from(w));
        }
        if let Some(a) = rec.auditor_approved {
            obj.insert("auditor_approved", JsonValue::from(a));
        }
        if let Some(p) = &rec.patch_file {
            obj.insert("patch_file", JsonValue::from(p.as_str()));
        }

        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.jsonl_path)
            .map_err(|e| format!("failed opening telemetry JSONL: {e}"))?;
        writeln!(file, "{}", obj.to_json_string())
            .map_err(|e| format!("failed writing telemetry JSONL: {e}"))?;
        Ok(())
    }

    pub fn recent_runs(&self, limit: usize) -> Result<String, String> {
        let sql = format!(
            ".headers on\n.mode column\n\
             SELECT substr(run_id,1,12) AS run, deep_model, passed_workers || '/' || total_workers AS pass, \
             auditor_status AS audit, CASE WHEN solved=1 THEN 'yes' ELSE 'no' END AS solved, \
             total_repair_turns AS turns, round(elapsed_s,1) AS sec, round(jev_cost_usd,5) AS jev_usd, \
             CASE WHEN applied=1 THEN 'yes' ELSE 'no' END AS applied, substr(task,1,38) AS task \
             FROM runs ORDER BY created_at DESC LIMIT {limit};"
        );
        self.query_sql(&sql)
    }

    /// Empirical head-to-head model comparison table (F16: only counts verified + audit-approved solves).
    pub fn model_stats(&self) -> Result<String, String> {
        let sql = ".headers on\n.mode column\n\
            SELECT deep_model AS model, \
                   COUNT(*) AS runs, \
                   SUM(CASE WHEN solved = 1 THEN 1 ELSE 0 END) AS solved, \
                   round(100.0 * SUM(CASE WHEN solved = 1 THEN 1 ELSE 0 END) / COUNT(*), 1) AS solve_pct, \
                   round(AVG(total_repair_turns), 2) AS avg_turns, \
                   round(AVG(elapsed_s), 2) AS avg_sec, \
                   round(SUM(jev_cost_usd), 5) AS total_jev_usd \
            FROM runs \
            GROUP BY deep_model \
            ORDER BY solve_pct DESC, avg_sec ASC;";
        self.query_sql(sql)
    }

    /// Chronological per-agent audit trail for a specific run (or latest runs if None).
    pub fn audit_trail(&self, run_id: Option<&str>, limit: usize) -> Result<String, String> {
        let where_clause = match run_id {
            Some(id) => format!("WHERE run_id = '{}'", sql_escape(id)),
            None => String::new(),
        };
        let sql = format!(
            ".headers on\n.mode column\n\
             SELECT id, agent_id, action, coalesce(resource, '-') AS resource, status, substr(detail, 1, 56) AS detail \
             FROM audit_log {where_clause} ORDER BY id DESC LIMIT {limit};"
        );
        self.query_sql(&sql)
    }

    fn exec_sql(&self, sql: &str) -> Result<(), String> {
        let _ = self.query_sql(sql)?;
        Ok(())
    }

    fn query_sql(&self, sql: &str) -> Result<String, String> {
        let mut child = Command::new("/usr/bin/sqlite3")
            .arg(&self.db_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed spawning /usr/bin/sqlite3: {e}"))?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(sql.as_bytes())
                .map_err(|e| format!("failed writing sqlite3 stdin: {e}"))?;
        }
        let out = child
            .wait_with_output()
            .map_err(|e| format!("sqlite3 wait failed: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "sqlite3 error: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    }
}

fn sql_escape(s: &str) -> String {
    s.replace('\'', "''")
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
