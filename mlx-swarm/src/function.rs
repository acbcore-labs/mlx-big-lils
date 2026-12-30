//! Strict, opt-in single-function edits. The Python helper reads source as
//! data in isolated mode. Only the final patched program runs in an oracle.
use crate::{
    json::{self, JsonValue as J},
    region::{extract_region, EditableRegion},
};
use std::io::Write;
use std::process::{Command, Stdio};

pub struct Function {
    pub name: String,
    pub signature: String,
    pub top_level: bool,
    pub region: EditableRegion,
}

impl Function {
    pub fn locate(path: &str, task: &str, body: &str) -> Result<Self, String> {
        if body.len() > 1024 * 1024 || task.len() > 128 * 1024 {
            return Err("function input exceeds analysis limit".into());
        }
        let mut helper = Command::new("python3")
            .args(["-ISB", "-c", include_str!("function_span.py")])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("function analysis needs Python 3.10+: {e}"))?;
        let data = J::array(vec![path.into(), task.into(), body.into()]).to_json_string();
        let sent = helper.stdin.take().unwrap().write_all(data.as_bytes());
        let out = helper.wait_with_output().map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(format!(
                "function analysis failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        sent.map_err(|e| e.to_string())?;
        let parsed =
            json::parse(&String::from_utf8_lossy(&out.stdout)).map_err(|e| e.to_string())?;
        let text = |i| {
            parsed
                .get_index(i)
                .and_then(J::as_str)
                .ok_or("invalid function metadata")
        };
        let number = |i| {
            parsed
                .get_index(i)
                .and_then(J::as_usize)
                .ok_or("invalid function span")
        };
        let (start, end) = (number(1)?, number(2)?);
        if start >= end || end > body.lines().count() {
            return Err("invalid function bounds".into());
        }
        Ok(Self {
            name: text(0)?.into(),
            signature: text(3)?.into(),
            top_level: parsed.get_index(4).and_then(J::as_bool).unwrap_or(false),
            region: extract_region(path, body, start, end, 16)?,
        })
    }

    /// The replacement must still consist of exactly the selected function.
    /// The caller splices into the original source, preserving all outer bytes.
    pub fn validate(&self, original: &str, updated: &str) -> Result<(), String> {
        let new = Self::locate(&self.region.file_path, &self.name, updated)?;
        let outside = |src: &str, span: &EditableRegion| {
            let lines: Vec<_> = src.split_inclusive('\n').collect();
            (
                lines[..span.start_line].concat(),
                lines[span.end_line..].concat(),
            )
        };
        if self.name != new.name
            || self.signature != new.signature
            || self.top_level != new.top_level
            || outside(original, &self.region) != outside(updated, &new.region)
        {
            return Err("patch format mismatch: expected exactly the original function signature and a new body".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::region::splice_region;

    #[test]
    fn nested_blocks_literals_ambiguity_and_scope() {
        for (path, text, replacement) in [
            ("a.py", "@wrap\r\ndef price(\r\n    x\r\n):\r\n    def inner():\r\n        return '<think>'\r\n    return inner()\r\n\r\ny=1", "def price(x):\n    return x"),
            ("a.rs", "fn price(x: i32) -> i32 {\n    if x > 0 { println!(r#\"}\"#); }\n    0\n}\nfn keep() {}", "fn price(x: i32) -> i32 { x }"),
            ("a.cpp", "int price(int x) {\n  if (x) { /* } */ return '}'; }\n  return 0;\n}\nint y;", "int price(int x) { return x; }"),
        ] {
            let f = Function::locate(path, "fix price", text).unwrap();
            let new = splice_region(text, &f.region, replacement).unwrap();
            f.validate(text, &new).unwrap();
            for bad in [format!("{replacement}\nz = 0;"), replacement.replace("price", "other")] {
                let new = splice_region(text, &f.region, &bad).unwrap();
                assert!(f.validate(text, &new).is_err());
            }
        }
        assert!(Function::locate("t.py", "f", "def f(): pass\ndef f(): pass").is_err());
        assert!(Function::locate("t.cpp", "f", "void f();\nint n;").is_err());
    }
}
