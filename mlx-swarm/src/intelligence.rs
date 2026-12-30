//! Content-keyed file facts. No model calls, no external indexing service.
//! A call-site spelling is retrieval evidence, not proof of symbol identity.
use crate::cartographer::{FileIndex, Language, RepoGraph, SymbolEntry};
use crate::finalize::is_test;
use crate::{
    custody,
    json::{self, JsonValue as J},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
};

pub fn fingerprint(body: &str) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    body.hash(&mut h);
    format!("{:016x}", h.finish())
}

#[derive(Default)]
pub struct Cache {
    path: Option<PathBuf>,
    entries: BTreeMap<String, J>,
    pub hits: usize,
}

impl Cache {
    pub fn load(root: &Path) -> Self {
        let path = root.join(".mlx-swarm/index-v1.jsonl");
        let mut entries = BTreeMap::new();
        if let Ok(body) = fs::read_to_string(&path) {
            for row in body.lines() {
                if let Ok(v) = json::parse(row) {
                    if let Some(key) = v.get("path").and_then(J::as_str) {
                        entries.insert(key.to_string(), v);
                    }
                }
            }
        }
        Self {
            path: Some(path),
            entries,
            hits: 0,
        }
    }

    pub fn lookup(&mut self, path: &str, hash: &str, language: Language) -> Option<FileIndex> {
        let row = self.entries.get(path)?;
        if row.get("hash")?.as_str()? != hash {
            return None;
        }
        let symbols = row
            .get("symbols")?
            .as_array()?
            .iter()
            .map(|v| {
                let kind = *[
                    "fn",
                    "def",
                    "func",
                    "type",
                    "class",
                    "interface",
                    "struct",
                    "enum",
                    "trait",
                    "impl",
                    "namespace",
                    "template",
                    "using",
                ]
                .iter()
                .find(|k| Some(**k) == v.get_index(0).and_then(J::as_str))?;
                Some(SymbolEntry {
                    kind,
                    line: v.get_index(1)?.as_usize()?,
                    signature: v.get_index(2)?.as_str()?.into(),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let imports = row
            .get("imports")?
            .as_array()?
            .iter()
            .map(|v| v.as_str().map(String::from))
            .collect::<Option<_>>()?;
        let calls = row
            .get("calls")?
            .as_array()?
            .iter()
            .map(|v| {
                Some((
                    v.get_index(0)?.as_str()?.into(),
                    v.get_index(1)?.as_usize()?,
                ))
            })
            .collect::<Option<_>>()?;
        let line_count = row.get("lines")?.as_usize()?;
        self.hits += 1;
        Some(FileIndex {
            rel_path: path.into(),
            language,
            symbols,
            imports,
            line_count,
            calls,
            hash: hash.into(),
        })
    }

    pub fn save(&self, files: &BTreeMap<String, FileIndex>) {
        let Some(path) = &self.path else { return };
        if self.hits == files.len() && files.len() == self.entries.len() {
            return;
        }
        let mut buf = String::new();
        for f in files.values() {
            let row = J::from_pairs([
                ("path", f.rel_path.as_str().into()),
                ("hash", f.hash.as_str().into()),
                ("lines", f.line_count.into()),
                (
                    "imports",
                    J::array(f.imports.iter().cloned().map(J::from).collect()),
                ),
                (
                    "symbols",
                    J::array(
                        f.symbols
                            .iter()
                            .map(|s| {
                                J::array(vec![
                                    s.kind.into(),
                                    s.line.into(),
                                    s.signature.as_str().into(),
                                ])
                            })
                            .collect(),
                    ),
                ),
                (
                    "calls",
                    J::array(
                        f.calls
                            .iter()
                            .map(|(s, l)| J::array(vec![s.as_str().into(), (*l).into()]))
                            .collect(),
                    ),
                ),
            ]);
            buf.push_str(&row.to_json_string());
            buf.push('\n');
        }
        if let Err(e) = custody::atomic_write(path, buf.as_bytes()) {
            eprintln!("index cache skipped: {e}");
        }
    }
}

fn ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}
fn words(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c| !ident(c)).filter(|s| !s.is_empty())
}

pub fn symbol_name(s: &SymbolEntry) -> Option<&str> {
    let sig = s.signature.as_str();
    if matches!(s.kind, "fn" | "func" | "def") {
        let sig = if s.kind == "func" && sig.starts_with("func (") {
            sig.split_once(')')?.1
        } else {
            sig
        };
        return words(sig.split_once('(')?.0.split('<').next()?).last();
    }
    words(sig).skip_while(|w| *w != s.kind).nth(1)
}

pub fn calls(body: &str, symbols: &[SymbolEntry]) -> BTreeMap<String, usize> {
    let defs: BTreeMap<_, _> = symbols
        .iter()
        .filter_map(|s| Some((s.line, symbol_name(s)?)))
        .collect();
    let mut calls = BTreeMap::new();
    for (i, line) in body.lines().enumerate() {
        if line.trim_start().starts_with("//") || line.trim_start().starts_with('#') {
            continue;
        }
        for (idx, _) in line.match_indices('(') {
            if let Some(name) = line[..idx].trim_end().rsplit(|c| !ident(c)).next() {
                if name.len() >= 3
                    && !matches!(
                        name,
                        "for" | "while" | "match" | "return" | "switch" | "catch"
                    )
                    && defs.get(&(i + 1)) != Some(&name)
                {
                    calls.entry(name.into()).or_insert(i + 1);
                }
            }
        }
    }
    calls
}

pub fn rank_symbols<'a>(symbols: &'a [SymbolEntry], task: &str) -> Vec<&'a SymbolEntry> {
    let tokens: BTreeSet<_> = words(task).map(str::to_lowercase).collect();
    let mut ranked = symbols.iter().collect::<Vec<_>>();
    ranked.sort_by_cached_key(|s| {
        let exact = symbol_name(s).is_some_and(|n| tokens.contains(&n.to_lowercase()));
        let hits = words(&s.signature)
            .filter(|w| w.len() > 2 && tokens.contains(&w.to_lowercase()))
            .count();
        std::cmp::Reverse((exact, hits))
    });
    ranked
}

pub(crate) fn hidden_test(path: &str) -> bool {
    is_test(path)
        && words(&path.to_ascii_lowercase().replace('_', " "))
            .any(|word| matches!(word, "hidden" | "holdout" | "blind"))
}

impl RepoGraph {
    /// Only a single path or a unique definition is evidence for bypassing
    /// planning. A higher relevance score cannot disambiguate two files.
    pub fn locate(&self, task: &str) -> Option<String> {
        let tokens: BTreeSet<_> = words(task).map(str::to_lowercase).collect();
        let paths: BTreeSet<_> = task
            .split(|c: char| !ident(c) && !matches!(c, '.' | '-' | '/'))
            .map(|s| s.trim_end_matches('.').trim_start_matches("./"))
            .collect();
        let mut hits = self.files.iter().filter(|(path, file)| {
            !is_test(path)
                && (paths.contains(path.as_str())
                    || file.symbols.iter().any(|sym| {
                        symbol_name(sym).is_some_and(|n| tokens.contains(&n.to_lowercase()))
                    }))
        });
        let (first, _) = hits.next()?;
        hits.next().is_none().then(|| first.clone())
    }

    /// Only read indexed visible tests. Keep the oracle's conventional entry
    /// point first, then direct references in deterministic path order.
    pub fn visible_tests(&self, root: &Path, focus: &[String], cap: usize) -> String {
        if cap == 0 {
            return String::new();
        }
        let mut names = BTreeSet::new();
        for path in focus {
            if let Some(stem) = Path::new(path).file_stem().and_then(|x| x.to_str()) {
                names.insert(stem);
            }
            if let Some(file) = self.files.get(path) {
                names.extend(file.symbols.iter().filter_map(symbol_name));
            }
        }
        let mut tests: Vec<_> = self
            .files
            .iter()
            .filter(|(path, file)| {
                !focus.contains(path)
                    && !hidden_test(path)
                    && (is_test(path)
                        || (file.language == Language::Rust
                            && file.calls.keys().any(|name| names.contains(name.as_str()))))
            })
            .collect();
        tests.sort_by_key(|(path, _)| {
            !path
                .rsplit('/')
                .next()
                .unwrap_or("")
                .starts_with("test_visible.")
        });
        let mut out = String::new();
        let mut chars_left = cap;
        let mut lines_left = 120;
        for (path, _) in tests {
            if chars_left == 0 || lines_left == 0 {
                break;
            }
            let Ok(body) = fs::read_to_string(root.join(path)) else {
                continue;
            };
            let source = if is_test(path) {
                body.as_str()
            } else if let Some((_, tests)) = body.split_once("#[cfg(test)]") {
                tests
            } else {
                continue;
            };
            if !words(source).any(|word| names.contains(word)) {
                continue;
            }
            let header = format!("--- {path} ---");
            for line in std::iter::once(header.as_str())
                .chain(source.lines())
                .take(lines_left)
            {
                let n = line.chars().count() + 1;
                if n > chars_left {
                    return out;
                }
                out.push_str(line);
                out.push('\n');
                chars_left -= n;
                lines_left -= 1;
            }
        }
        out
    }

    pub fn evidence(&self, root: &Path, task: &str, focus: &[String], budget: usize) -> String {
        let mut names = BTreeSet::new();
        let mut callees = BTreeSet::new();
        for f in focus.iter().filter_map(|p| self.files.get(p)) {
            names.extend(
                rank_symbols(&f.symbols, task)
                    .into_iter()
                    .take(8)
                    .filter_map(symbol_name),
            );
            callees.extend(f.calls.keys().map(String::as_str));
        }
        let mut rows = Vec::new();
        for (path, f) in &self.files {
            if focus.contains(path) || hidden_test(path) {
                continue;
            }
            for (name, line) in &f.calls {
                if names.contains(name.as_str()) {
                    rows.push((if is_test(path) { 0 } else { 1 }, path, *line, "caller"));
                }
            }
            for sym in &f.symbols {
                if symbol_name(sym).is_some_and(|s| callees.contains(s)) {
                    rows.push((2, path, sym.line, "definition"));
                }
            }
        }
        rows.sort();
        rows.dedup();
        let mut text = String::new();
        for (_, path, line, label) in rows.into_iter().take(16) {
            let Ok(body) = fs::read_to_string(root.join(path)) else {
                continue;
            };
            if let Some(src) = body.lines().nth(line.saturating_sub(1)) {
                let row = format!(
                    "possible {label} {path}:{line} {}\n",
                    src.trim().chars().take(180).collect::<String>()
                );
                if text.len() + row.len() <= budget {
                    text.push_str(&row);
                }
            }
        }
        text
    }
}
