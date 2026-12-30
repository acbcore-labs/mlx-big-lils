//! Structural multi-language Cartographer (Rust, C/C++, Python, TypeScript/JS, Go).
//! Builds a symbol + import/include dependency graph without brittle regexes,
//! computes a 1-hop dependency cone around target files, and renders a compact
//! token-budgeted symbol map for local MLX models.

use crate::intelligence::{calls, fingerprint, Cache};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const IGNORED_DIRS: &[&str] = &[
    ".git",
    ".mlx-swarm",
    "target",
    "build",
    "cmake-build-debug",
    "cmake-build-release",
    "node_modules",
    ".venv",
    "venv",
    "__pycache__",
    "dist",
    "out",
    ".next",
    ".cache",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Rust,
    Cpp,
    Python,
    TypeScript,
    Go,
}

impl Language {
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension().and_then(|e| e.to_str())?;
        match ext {
            "rs" => Some(Language::Rust),
            "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" | "h" | "c" => Some(Language::Cpp),
            "py" => Some(Language::Python),
            "ts" | "tsx" | "js" | "jsx" => Some(Language::TypeScript),
            "go" => Some(Language::Go),
            _ => None,
        }
    }

    pub fn lsp_id(&self) -> &'static str {
        match self {
            Language::Rust => "rust",
            Language::Cpp => "cpp",
            Language::Python => "python",
            Language::TypeScript => "typescript",
            Language::Go => "go",
        }
    }
}

#[derive(Debug, Clone)]
pub struct SymbolEntry {
    pub line: usize,
    pub kind: &'static str,
    pub signature: String,
}

#[derive(Debug, Clone)]
pub struct FileIndex {
    pub rel_path: String,
    pub language: Language,
    pub symbols: Vec<SymbolEntry>,
    pub imports: Vec<String>,
    pub line_count: usize,
    pub hash: String,
    pub calls: BTreeMap<String, usize>,
}

#[derive(Debug, Clone)]
pub struct RepoGraph {
    pub files: BTreeMap<String, FileIndex>,
    pub cache_hits: usize,
}

impl RepoGraph {
    pub fn index(repo_root: &Path) -> Result<Self, String> {
        Self::build(repo_root, Cache::default())
    }

    pub fn cached(repo_root: &Path) -> Result<Self, String> {
        Self::build(repo_root, Cache::load(repo_root))
    }

    fn build(repo_root: &Path, mut cache: Cache) -> Result<Self, String> {
        let mut files = BTreeMap::new();
        walk_dir(repo_root, repo_root, &mut files, &mut cache)?;
        cache.save(&files);
        Ok(Self {
            files,
            cache_hits: cache.hits,
        })
    }

    /// Computes a 1-hop dependency cone around `seed_files`:
    /// includes files that `seed_files` import/include AND files that import/include `seed_files`.
    pub fn dependency_cone(&self, seed_files: &[String]) -> Vec<String> {
        let seed_set: BTreeSet<&str> = seed_files.iter().map(|s| s.as_str()).collect();
        let mut cone: BTreeSet<String> = BTreeSet::new();

        // Build stem -> rel_path lookup for fast import resolution
        let mut stem_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for rel in self.files.keys() {
            if let Some(stem) = Path::new(rel).file_stem().and_then(|s| s.to_str()) {
                stem_map
                    .entry(stem.to_string())
                    .or_default()
                    .push(rel.clone());
            }
            if let Some(fname) = Path::new(rel).file_name().and_then(|s| s.to_str()) {
                stem_map
                    .entry(fname.to_string())
                    .or_default()
                    .push(rel.clone());
            }
        }

        // Forward edges from seed files
        for seed in seed_files {
            if let Some(idx) = self.files.get(seed) {
                for imp in &idx.imports {
                    if let Some(matches) = stem_map.get(imp) {
                        for m in matches {
                            if !seed_set.contains(m.as_str()) {
                                cone.insert(m.clone());
                            }
                        }
                    }
                }
            }
        }

        // Reverse edges into seed files
        let seed_stems: BTreeSet<String> = seed_files
            .iter()
            .flat_map(|s| {
                let p = Path::new(s);
                let mut v = Vec::new();
                if let Some(st) = p.file_stem().and_then(|x| x.to_str()) {
                    v.push(st.to_string());
                }
                if let Some(fnm) = p.file_name().and_then(|x| x.to_str()) {
                    v.push(fnm.to_string());
                }
                v
            })
            .collect();

        for (rel, idx) in &self.files {
            if seed_set.contains(rel.as_str()) {
                continue;
            }
            if idx.imports.iter().any(|imp| seed_stems.contains(imp)) {
                cone.insert(rel.clone());
            }
        }

        cone.into_iter().collect()
    }

    /// Renders a compact, token-budgeted symbol map prioritizing:
    ///   1. 1-hop dependency-cone files
    ///   2. Remaining files ranked by lexical/symbol relevance to `task` (if provided)
    pub fn render_map(&self, focus_files: &[String], max_chars: usize) -> String {
        self.render_map_for_task("", focus_files, max_chars)
    }

    pub fn render_map_for_task(
        &self,
        task: &str,
        focus_files: &[String],
        max_chars: usize,
    ) -> String {
        self.render_map_for_task_filtered(task, focus_files, max_chars, true)
    }

    pub fn render_map_for_task_filtered(
        &self,
        task: &str,
        focus_files: &[String],
        max_chars: usize,
        include_tests: bool,
    ) -> String {
        self.render_ranked(task, focus_files, max_chars, include_tests)
            .chars()
            .take(max_chars)
            .collect()
    }

    fn render_ranked(
        &self,
        task: &str,
        focus_files: &[String],
        max_chars: usize,
        include_tests: bool,
    ) -> String {
        let focus_set: BTreeSet<&str> = focus_files.iter().map(|s| s.as_str()).collect();
        let cone = self.dependency_cone(focus_files);
        let cone_set: BTreeSet<&str> = cone.iter().map(|s| s.as_str()).collect();

        let mut out = String::new();

        // 1. Dependency cone files first (highest relevance)
        if !cone.is_empty() {
            out.push_str("# 1-Hop Dependency Cone\n");
            for rel in &cone {
                if crate::intelligence::hidden_test(rel)
                    || (!include_tests && crate::finalize::is_test(rel))
                {
                    continue;
                }
                if let Some(idx) = self.files.get(rel) {
                    if !append_file_summary(idx, &mut out, max_chars) {
                        return out;
                    }
                }
            }
        }

        // 2. Remaining repo files ranked by task token relevance (falls back to path order)
        let query_tokens = tokenize_query(task);
        let mut ranked: Vec<(usize, &FileIndex)> = self
            .files
            .iter()
            .filter(|(rel, _)| {
                !focus_set.contains(rel.as_str())
                    && !cone_set.contains(rel.as_str())
                    && !crate::intelligence::hidden_test(rel)
                    && (include_tests || !crate::finalize::is_test(rel))
            })
            .map(|(_, idx)| (score_file_relevance(idx, &query_tokens), idx))
            .collect();

        ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.rel_path.cmp(&b.1.rel_path)));

        out.push_str("# Repository Symbol Map\n");
        for (_, idx) in ranked {
            if !append_file_summary(idx, &mut out, max_chars) {
                break;
            }
        }

        out
    }

    /// Detects dominant language in repository for automatic oracle & LSP selection.
    pub fn dominant_language(&self) -> Option<Language> {
        let mut counts: BTreeMap<&'static str, (usize, Language)> = BTreeMap::new();
        for idx in self.files.values() {
            let entry = counts
                .entry(idx.language.lsp_id())
                .or_insert((0, idx.language));
            entry.0 += 1;
        }
        counts.into_values().max_by_key(|(c, _)| *c).map(|(_, l)| l)
    }
}

fn tokenize_query(task: &str) -> Vec<String> {
    const STOP: &[&str] = &[
        "the", "and", "for", "with", "that", "this", "from", "into", "add", "fix", "use", "make",
        "update", "change", "file", "code", "function",
    ];
    let mut out = Vec::new();
    for tok in task.split(|c: char| !c.is_alphanumeric() && c != '_') {
        let lower = tok.to_ascii_lowercase();
        if lower.len() >= 3 && !STOP.contains(&lower.as_str()) && !out.contains(&lower) {
            out.push(lower);
        }
    }
    out
}

fn score_file_relevance(idx: &FileIndex, query_tokens: &[String]) -> usize {
    if query_tokens.is_empty() {
        return 0;
    }
    let path_lower = idx.rel_path.to_ascii_lowercase();
    let mut score = 0usize;
    for tok in query_tokens {
        if path_lower.contains(tok) {
            score += 6;
        }
        for sym in &idx.symbols {
            if sym.signature.to_ascii_lowercase().contains(tok) {
                score += 3;
            }
        }
    }
    score
}

fn append_file_summary(idx: &FileIndex, out: &mut String, max_chars: usize) -> bool {
    if idx.symbols.is_empty() {
        return true;
    }
    let header = format!("// {} ({} lines)\n", idx.rel_path, idx.line_count);
    if out.len() + header.len() > max_chars {
        return false;
    }
    out.push_str(&header);
    for sym in &idx.symbols {
        let line = format!("  L{}: [{}] {}\n", sym.line, sym.kind, sym.signature);
        if out.len() + line.len() > max_chars {
            out.push_str("  ... (truncated for token budget)\n");
            return false;
        }
        out.push_str(&line);
    }
    true
}

fn walk_dir(
    root: &Path,
    dir: &Path,
    files: &mut BTreeMap<String, FileIndex>,
    cache: &mut Cache,
) -> Result<(), String> {
    let entries =
        fs::read_dir(dir).map_err(|e| format!("failed reading dir {}: {e}", dir.display()))?;
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|x| x.path())).collect();
    paths.sort();

    for path in paths {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if path.is_symlink() {
            continue;
        }
        if path.is_dir() {
            if !IGNORED_DIRS.contains(&name) && !name.starts_with('.') {
                walk_dir(root, &path, files, cache)?;
            }
            continue;
        }

        let Some(lang) = Language::from_path(&path) else {
            continue;
        };

        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };

        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");

        let hash = fingerprint(&content);
        if let Some(file) = cache.lookup(&rel, &hash, lang) {
            files.insert(rel, file);
            continue;
        }
        let (symbols, imports) = extract_structure(&content, lang);
        files.insert(
            rel.clone(),
            FileIndex {
                rel_path: rel,
                language: lang,
                hash,
                calls: calls(&content, &symbols),
                symbols,
                imports,
                line_count: content.lines().count(),
            },
        );
    }
    Ok(())
}

pub(crate) fn extract_structure(content: &str, lang: Language) -> (Vec<SymbolEntry>, Vec<String>) {
    match lang {
        Language::Rust => extract_rust(content),
        Language::Cpp => extract_cpp(content),
        Language::Python => extract_python(content),
        Language::TypeScript => extract_ts(content),
        Language::Go => extract_go(content),
    }
}

fn clean_sig(line: &str) -> String {
    let no_comment = match line.find("//") {
        Some(i) => &line[..i],
        None => line,
    };
    no_comment
        .trim()
        .trim_end_matches('{')
        .trim_end_matches(';')
        .trim()
        .to_string()
}

fn extract_rust(content: &str) -> (Vec<SymbolEntry>, Vec<String>) {
    let mut syms = Vec::new();
    let mut imports = Vec::new();
    let mut in_block_comment = false;

    for (idx, raw_line) in content.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw_line.trim();
        if in_block_comment {
            if trimmed.contains("*/") {
                in_block_comment = false;
            }
            continue;
        }
        if trimmed.starts_with("/*") {
            if !trimmed.contains("*/") {
                in_block_comment = true;
            }
            continue;
        }
        if trimmed.starts_with("//") || trimmed.is_empty() {
            continue;
        }

        // Imports: `mod foo;`, `use crate::foo::...;`
        if let Some(rest) = trimmed
            .strip_prefix("mod ")
            .or_else(|| trimmed.strip_prefix("pub mod "))
        {
            if let Some(name) = rest
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .next()
            {
                if !name.is_empty() {
                    imports.push(name.to_string());
                }
            }
        } else if let Some(rest) = trimmed.strip_prefix("use crate::") {
            if let Some(name) = rest
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .next()
            {
                if !name.is_empty() {
                    imports.push(name.to_string());
                }
            }
        }

        let kind = if trimmed.starts_with("pub fn ")
            || trimmed.starts_with("pub async fn ")
            || trimmed.starts_with("pub(crate) fn ")
            || trimmed.starts_with("pub(crate) async fn ")
            || trimmed.starts_with("fn ")
            || trimmed.starts_with("async fn ")
        {
            Some("fn")
        } else if trimmed.starts_with("pub struct ")
            || trimmed.starts_with("pub(crate) struct ")
            || trimmed.starts_with("struct ")
        {
            Some("struct")
        } else if trimmed.starts_with("pub enum ")
            || trimmed.starts_with("pub(crate) enum ")
            || trimmed.starts_with("enum ")
        {
            Some("enum")
        } else if trimmed.starts_with("pub trait ") || trimmed.starts_with("trait ") {
            Some("trait")
        } else if trimmed.starts_with("impl ") || trimmed.starts_with("impl<") {
            Some("impl")
        } else if trimmed.starts_with("pub type ") || trimmed.starts_with("type ") {
            Some("type")
        } else {
            None
        };

        if let Some(k) = kind {
            syms.push(SymbolEntry {
                line: line_no,
                kind: k,
                signature: clean_sig(trimmed),
            });
        }
    }

    (syms, imports)
}

fn extract_cpp(content: &str) -> (Vec<SymbolEntry>, Vec<String>) {
    let mut syms = Vec::new();
    let mut imports = Vec::new();
    let mut in_block_comment = false;

    for (idx, raw_line) in content.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw_line.trim();
        if in_block_comment {
            if trimmed.contains("*/") {
                in_block_comment = false;
            }
            continue;
        }
        if trimmed.starts_with("/*") {
            if !trimmed.contains("*/") {
                in_block_comment = true;
            }
            continue;
        }
        if trimmed.starts_with("//") || trimmed.is_empty() {
            continue;
        }

        // Local includes: `#include "foo/bar.hpp"`
        if let Some(rest) = trimmed.strip_prefix("#include") {
            let r = rest.trim();
            if let Some(inner) = r.strip_prefix('"').and_then(|s| s.split('"').next()) {
                if let Some(fname) = Path::new(inner).file_name().and_then(|f| f.to_str()) {
                    imports.push(fname.to_string());
                }
                if let Some(stem) = Path::new(inner).file_stem().and_then(|f| f.to_str()) {
                    imports.push(stem.to_string());
                }
            }
            continue;
        }

        let kind = if trimmed.starts_with("class ") {
            Some("class")
        } else if trimmed.starts_with("struct ") {
            Some("struct")
        } else if trimmed.starts_with("namespace ") {
            Some("namespace")
        } else if trimmed.starts_with("template<") || trimmed.starts_with("template <") {
            Some("template")
        } else if trimmed.starts_with("enum ") {
            Some("enum")
        } else if trimmed.starts_with("using ") && trimmed.contains('=') {
            Some("using")
        } else if looks_like_cpp_function(trimmed) {
            Some("fn")
        } else {
            None
        };

        if let Some(k) = kind {
            syms.push(SymbolEntry {
                line: line_no,
                kind: k,
                signature: clean_sig(trimmed),
            });
        }
    }

    (syms, imports)
}

fn looks_like_cpp_function(trimmed: &str) -> bool {
    // Structural check for top-level or member function signatures without regex
    if trimmed.starts_with('#')
        || trimmed.starts_with("if")
        || trimmed.starts_with("for")
        || trimmed.starts_with("while")
        || trimmed.starts_with("switch")
        || trimmed.starts_with("return")
        || trimmed.starts_with("catch")
    {
        return false;
    }
    let has_parens = trimmed.contains('(') && trimmed.contains(')');
    let ends_decl = trimmed.ends_with('{')
        || trimmed.ends_with(';')
        || trimmed.ends_with("const")
        || trimmed.ends_with("noexcept")
        || trimmed.ends_with("override");
    let has_return_or_ctor = trimmed.split_whitespace().count() >= 2;
    has_parens && ends_decl && has_return_or_ctor && !trimmed.contains(" = ")
}

fn extract_python(content: &str) -> (Vec<SymbolEntry>, Vec<String>) {
    let mut syms = Vec::new();
    let mut imports = Vec::new();

    for (idx, raw_line) in content.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw_line.trim();
        if trimmed.starts_with('#') || trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("from ") {
            if let Some(mod_path) = rest.split_whitespace().next() {
                if let Some(last) = mod_path.trim_start_matches('.').split('.').next_back() {
                    if !last.is_empty() {
                        imports.push(last.to_string());
                    }
                }
            }
        } else if let Some(rest) = trimmed.strip_prefix("import ") {
            for part in rest.split(',') {
                if let Some(name) = part.split_whitespace().next() {
                    if let Some(last) = name.split('.').next_back() {
                        imports.push(last.to_string());
                    }
                }
            }
        }

        if trimmed.starts_with("def ") || trimmed.starts_with("async def ") {
            syms.push(SymbolEntry {
                line: line_no,
                kind: "def",
                signature: trimmed.trim_end_matches(':').to_string(),
            });
        } else if trimmed.starts_with("class ") {
            syms.push(SymbolEntry {
                line: line_no,
                kind: "class",
                signature: trimmed.trim_end_matches(':').to_string(),
            });
        }
    }

    (syms, imports)
}

fn extract_ts(content: &str) -> (Vec<SymbolEntry>, Vec<String>) {
    let mut syms = Vec::new();
    let mut imports = Vec::new();

    for (idx, raw_line) in content.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw_line.trim();
        if trimmed.starts_with("//") || trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("import ") {
            if let Some(from_idx) = trimmed.find("from ") {
                let after = trimmed[from_idx + 5..].trim();
                let unquoted = after.trim_matches(|c| c == '\'' || c == '"' || c == ';');
                if let Some(stem) = Path::new(unquoted).file_stem().and_then(|s| s.to_str()) {
                    imports.push(stem.to_string());
                }
            }
            continue;
        }

        let kind = if trimmed.starts_with("export function ")
            || trimmed.starts_with("export async function ")
            || trimmed.starts_with("function ")
            || trimmed.starts_with("async function ")
        {
            Some("fn")
        } else if trimmed.starts_with("export interface ") || trimmed.starts_with("interface ") {
            Some("interface")
        } else if trimmed.starts_with("export type ") || trimmed.starts_with("type ") {
            Some("type")
        } else if trimmed.starts_with("export class ") || trimmed.starts_with("class ") {
            Some("class")
        } else {
            None
        };

        if let Some(k) = kind {
            syms.push(SymbolEntry {
                line: line_no,
                kind: k,
                signature: clean_sig(trimmed),
            });
        }
    }

    (syms, imports)
}

fn extract_go(content: &str) -> (Vec<SymbolEntry>, Vec<String>) {
    let mut syms = Vec::new();
    let imports = Vec::new();

    for (idx, raw_line) in content.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw_line.trim();
        if trimmed.starts_with("func ") {
            syms.push(SymbolEntry {
                line: line_no,
                kind: "func",
                signature: clean_sig(trimmed),
            });
        } else if trimmed.starts_with("type ") {
            syms.push(SymbolEntry {
                line: line_no,
                kind: "type",
                signature: clean_sig(trimmed),
            });
        }
    }

    (syms, imports)
}
