//! Persistent project index (port of `search-index.ts`).
//!
//! Keeps derived per-file facts (line counts, imports, symbols) in memory and in
//! the `file_index` table so repeat tool calls cost one stat per file and no
//! parsing, and a call after a restart reads no unchanged files.

use std::collections::{HashMap, HashSet};

use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{json, Value};

use crate::errors::CoreResult;
use crate::store::Store;
use crate::util::{
    basename, is_probably_binary, is_text_extension, language_for_path, now_ms, path_join,
    read_file_sync, starts_with, trim,
};
use crate::workspace::Workspace;

const MAX_SYMBOLS_PER_FILE: usize = 60;
const MAX_INDEXED_FILES: usize = 20_000;
const MAX_INDEXED_BYTES: usize = 512 * 1024;
const DEFAULT_SYNC_TTL_MS: i64 = 1000;

#[derive(Debug, Clone)]
pub struct IndexedSymbol {
    pub name: String,
    pub kind: String,
    pub line: i64,
}

impl IndexedSymbol {
    pub fn to_json(&self) -> Value {
        json!({ "name": &self.name, "kind": &self.kind, "line": self.line })
    }
}

#[derive(Debug, Clone)]
pub struct IndexedFile {
    pub path: String,
    pub language: String,
    pub size: i64,
    pub mtime_ms: f64,
    pub ctime_ms: f64,
    pub inode: i64,
    pub lines: i64,
    pub imports: Vec<String>,
    pub import_count: i64,
    pub symbols: Vec<IndexedSymbol>,
}

impl IndexedFile {
    pub fn to_json(&self) -> Value {
        json!({
            "path": &self.path,
            "language": &self.language,
            "size": self.size,
            "mtimeMs": self.mtime_ms,
            "ctimeMs": self.ctime_ms,
            "inode": self.inode,
            "lines": self.lines,
            "imports": &self.imports,
            "importCount": self.import_count,
            "symbols": self.symbols.iter().map(|s| s.to_json()).collect::<Vec<_>>(),
        })
    }

    fn to_store_json(&self) -> Value {
        let imports_json =
            serde_json::to_string(&self.imports).unwrap_or_else(|_| "[]".to_string());
        let symbols_json = serde_json::to_string(
            &self
                .symbols
                .iter()
                .map(|s| json!({ "name": &s.name, "kind": &s.kind, "line": s.line }))
                .collect::<Vec<_>>(),
        )
        .unwrap_or_else(|_| "[]".to_string());
        json!({
            "path": &self.path,
            "language": &self.language,
            "size": self.size,
            "mtimeMs": self.mtime_ms,
            "ctimeMs": self.ctime_ms,
            "inode": self.inode,
            "lines": self.lines,
            "importCount": self.import_count,
            "imports": imports_json,
            "symbols": symbols_json,
        })
    }
}

#[derive(Debug, Clone)]
pub struct IndexStats {
    pub files: i64,
    pub parsed: i64,
    pub reused: i64,
    pub removed: i64,
    pub last_sync_ms: i64,
}

impl IndexStats {
    pub fn to_json(&self) -> Value {
        json!({
            "files": self.files,
            "parsed": self.parsed,
            "reused": self.reused,
            "removed": self.removed,
            "lastSyncMs": self.last_sync_ms,
        })
    }
}

/// Facts derived from a file's text (`Omit<IndexedFile, "path" | "size" | ...>`).
#[derive(Debug, Clone)]
pub struct FileFacts {
    pub language: String,
    pub lines: i64,
    pub imports: Vec<String>,
    pub import_count: i64,
    pub symbols: Vec<IndexedSymbol>,
}

/* --------------------------------------------------------------- symbols */

struct SymbolPattern {
    re: Regex,
    kind: &'static str,
}

fn pat(re: &str, kind: &'static str) -> SymbolPattern {
    SymbolPattern {
        re: Regex::new(re).unwrap(),
        kind,
    }
}

static TS_PATTERNS: Lazy<Vec<SymbolPattern>> = Lazy::new(|| {
    vec![
        pat(
            r"^\s*(?:export\s+)?(?:default\s+)?(?:abstract\s+)?(?:async\s+)?function\s+([A-Za-z_$][\w$]*)",
            "function",
        ),
        pat(
            r"^\s*(?:export\s+)?(?:abstract\s+)?class\s+([A-Za-z_$][\w$]*)",
            "class",
        ),
        pat(
            r"^\s*(?:export\s+)?interface\s+([A-Za-z_$][\w$]*)",
            "interface",
        ),
        pat(
            r"^\s*(?:export\s+)?type\s+([A-Za-z_$][\w$]*)\s*=",
            "type",
        ),
        pat(r"^\s*(?:export\s+)?enum\s+([A-Za-z_$][\w$]*)", "enum"),
        pat(
            r"^\s*(?:export\s+)?const\s+([A-Za-z_$][\w$]*)\s*=\s*(?:async\s*)?(?:\([^)]*\)|[A-Za-z_$][\w$]*)\s*=>",
            "function",
        ),
        pat(
            r"^\s*(?:export\s+)?(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*=",
            "variable",
        ),
    ]
});

static PY_PATTERNS: Lazy<Vec<SymbolPattern>> = Lazy::new(|| {
    vec![
        pat(r"^\s*(?:async\s+)?def\s+(\w+)", "function"),
        pat(r"^\s*class\s+(\w+)", "class"),
    ]
});

static GO_PATTERNS: Lazy<Vec<SymbolPattern>> = Lazy::new(|| {
    vec![
        pat(r"^\s*func\s+(?:\([^)]*\)\s*)?(\w+)", "function"),
        pat(r"^\s*type\s+(\w+)", "type"),
    ]
});

static RS_PATTERNS: Lazy<Vec<SymbolPattern>> = Lazy::new(|| {
    vec![
        pat(
            r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+(\w+)",
            "function",
        ),
        pat(
            r"^\s*(?:pub(?:\([^)]*\))?\s+)?struct\s+(\w+)",
            "struct",
        ),
        pat(r"^\s*(?:pub(?:\([^)]*\))?\s+)?enum\s+(\w+)", "enum"),
        pat(r"^\s*(?:pub(?:\([^)]*\))?\s+)?trait\s+(\w+)", "trait"),
    ]
});

static CPP_PATTERNS: Lazy<Vec<SymbolPattern>> = Lazy::new(|| {
    vec![
        pat(r"^\s*(?:class|struct|enum(?:\s+class)?)\s+(\w+)", "type"),
        pat(
            r"^\s*(?:[\w:<>~*&]+\s+)+\**(\w+)\s*\([^;]*\)\s*(?:const)?\s*\{?",
            "function",
        ),
    ]
});

static MANAGED_PATTERNS: Lazy<Vec<SymbolPattern>> = Lazy::new(|| {
    vec![
        pat(
            r"^\s*(?:public|private|protected|internal|static|final|abstract|open|sealed|\s)*\s*(?:class|interface|enum|struct|object)\s+(\w+)",
            "type",
        ),
        pat(
            r"^\s*(?:public|private|protected|internal|static|final|abstract|override|suspend|\s)+\s*(?:[\w<>\[\],\?]+\s+)(\w+)\s*\(",
            "function",
        ),
    ]
});

static RUBY_PATTERNS: Lazy<Vec<SymbolPattern>> = Lazy::new(|| {
    vec![
        pat(r"^\s*def\s+(\w+[?!=]?)", "function"),
        pat(r"^\s*(?:class|module)\s+(\w+)", "type"),
    ]
});

fn symbol_patterns_for(extension: &str) -> &'static [SymbolPattern] {
    match extension {
        ".ts" | ".tsx" | ".js" | ".jsx" | ".mjs" | ".cjs" => &TS_PATTERNS[..],
        ".py" => &PY_PATTERNS[..],
        ".go" => &GO_PATTERNS[..],
        ".rs" => &RS_PATTERNS[..],
        ".c" | ".h" | ".cpp" | ".cc" | ".cxx" | ".hpp" | ".hh" | ".hxx" => &CPP_PATTERNS[..],
        ".java" | ".kt" | ".cs" | ".swift" => &MANAGED_PATTERNS[..],
        ".rb" => &RUBY_PATTERNS[..],
        _ => &[],
    }
}

fn is_blocked_symbol(name: &str) -> bool {
    matches!(
        name,
        "if" | "for" | "while" | "switch" | "catch" | "return" | "sizeof" | "new" | "delete"
    )
}

/// Node's `path.extname` (dotfiles have no extension).
fn extension_of(path: &str) -> String {
    let name = basename(path);
    match name.rfind('.') {
        None | Some(0) => String::new(),
        Some(dot) => name[dot..].to_lowercase(),
    }
}

pub fn extract_symbols(path: &str, content: &str) -> Vec<IndexedSymbol> {
    let patterns = symbol_patterns_for(&extension_of(path));
    if patterns.is_empty() {
        return Vec::new();
    }
    let mut symbols: Vec<IndexedSymbol> = Vec::new();
    let mut line_number: i64 = 1;
    for line in content.split('\n') {
        for pattern in patterns {
            let captures = match pattern.re.captures(line) {
                Some(c) => c,
                None => continue,
            };
            let name = match captures.get(1) {
                Some(m) => m.as_str(),
                None => continue,
            };
            if name.is_empty() || is_blocked_symbol(name) {
                continue;
            }
            if symbols.len() >= MAX_SYMBOLS_PER_FILE {
                return symbols;
            }
            symbols.push(IndexedSymbol {
                name: name.to_string(),
                kind: pattern.kind.to_string(),
                line: line_number,
            });
            break;
        }
        line_number += 1;
    }
    symbols
}

fn count_trailing_line_breaks(content: &str) -> i64 {
    if content.is_empty() {
        0
    } else if content.ends_with('\n') {
        1
    } else {
        0
    }
}

pub fn analyze_file_content(path: &str, content: &str) -> FileFacts {
    let mut imports: Vec<String> = Vec::new();
    let mut import_count: i64 = 0;
    let mut lines: i64 = 0;
    for line in content.split('\n') {
        lines += 1;
        let trimmed = trim(line);
        if starts_with(&trimmed, "import ")
            || starts_with(&trimmed, "from ")
            || starts_with(&trimmed, "#include")
            || starts_with(&trimmed, "use ")
            || starts_with(&trimmed, "require(")
            || starts_with(&trimmed, "using ")
        {
            import_count += 1;
            if imports.len() < 30 {
                imports.push(trimmed.chars().take(200).collect());
            }
        }
    }
    lines -= count_trailing_line_breaks(content);
    FileFacts {
        language: language_for_path(path),
        lines,
        imports,
        import_count,
        symbols: extract_symbols(path, content),
    }
}

/* ----------------------------------------------------------------- index */

fn metadata_parts(metadata: &std::fs::Metadata) -> (i64, f64, f64, i64) {
    use std::os::unix::fs::MetadataExt;
    let size = metadata.len() as i64;
    let mtime_ms = metadata.mtime() as f64 * 1000.0 + metadata.mtime_nsec() as f64 / 1_000_000.0;
    let ctime_ms = metadata.ctime() as f64 * 1000.0 + metadata.ctime_nsec() as f64 / 1_000_000.0;
    let inode = metadata.ino() as i64;
    (size, mtime_ms, ctime_ms, inode)
}

fn parse_file(
    root: &str,
    relative_path: &str,
    size: i64,
    mtime_ms: f64,
    ctime_ms: f64,
    inode: i64,
) -> Option<IndexedFile> {
    let absolute = path_join(root, relative_path);
    let content = read_file_sync(&absolute, MAX_INDEXED_BYTES);
    if is_probably_binary(content.as_bytes()) {
        return None;
    }
    let facts = analyze_file_content(relative_path, &content);
    Some(IndexedFile {
        path: relative_path.to_string(),
        language: facts.language,
        size,
        mtime_ms,
        ctime_ms,
        inode,
        lines: facts.lines,
        imports: facts.imports,
        import_count: facts.import_count,
        symbols: facts.symbols,
    })
}

fn parse_json_array(value: Option<&Value>) -> Vec<Value> {
    let raw = match value {
        Some(Value::String(s)) if !s.is_empty() => s,
        _ => return Vec::new(),
    };
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(items)) => items,
        _ => Vec::new(),
    }
}

fn row_to_indexed_file(row: &Value) -> Option<IndexedFile> {
    let path = row.get("path").and_then(|v| v.as_str()).unwrap_or("");
    if path.is_empty() {
        return None;
    }
    let language = match row.get("language").and_then(|v| v.as_str()) {
        Some(l) => l.to_string(),
        None => language_for_path(path),
    };
    let imports: Vec<String> = parse_json_array(row.get("imports_json"))
        .into_iter()
        .filter_map(|v| match v {
            Value::String(s) => Some(s),
            _ => None,
        })
        .collect();
    let symbols: Vec<IndexedSymbol> = parse_json_array(row.get("symbols_json"))
        .into_iter()
        .filter_map(|v| {
            let obj = v.as_object()?;
            let name = obj.get("name")?.as_str()?.to_string();
            let kind = obj
                .get("kind")
                .and_then(|k| k.as_str())
                .unwrap_or("")
                .to_string();
            let line = obj.get("line").and_then(|l| l.as_i64()).unwrap_or(0);
            Some(IndexedSymbol { name, kind, line })
        })
        .collect();
    let import_count = crate::util::json_int(row, "import_count", imports.len() as i64);
    Some(IndexedFile {
        path: path.to_string(),
        language,
        size: crate::util::json_int(row, "size", 0),
        mtime_ms: crate::util::json_double(row, "mtime_ms", 0.0),
        ctime_ms: crate::util::json_double(row, "ctime_ms", 0.0),
        inode: crate::util::json_int(row, "inode", 0),
        lines: crate::util::json_int(row, "lines", 0),
        imports,
        import_count,
        symbols,
    })
}

pub struct ProjectIndex<'a> {
    files: HashMap<String, IndexedFile>,
    store: &'a mut Store,
    project_id: Option<String>,
    workspace: &'a Workspace,
    loaded: bool,
    synced_at: i64,
    epoch: i64,
    sorted: Option<Vec<IndexedFile>>,
    stats: IndexStats,
}

impl<'a> ProjectIndex<'a> {
    pub fn new(store: &'a mut Store, project_id: Option<String>, workspace: &'a Workspace) -> Self {
        Self {
            files: HashMap::new(),
            store,
            project_id,
            workspace,
            loaded: false,
            synced_at: 0,
            epoch: -1,
            sorted: None,
            stats: IndexStats {
                files: 0,
                parsed: 0,
                reused: 0,
                removed: 0,
                last_sync_ms: 0,
            },
        }
    }

    pub fn snapshot(&mut self, ttl_ms: Option<i64>, force: bool) -> CoreResult<Vec<IndexedFile>> {
        self.sync(ttl_ms, force)?;
        if self.sorted.is_none() {
            let mut entries: Vec<IndexedFile> = self.files.values().cloned().collect();
            entries.sort_by(|a, b| a.path.cmp(&b.path));
            self.sorted = Some(entries);
        }
        Ok(self.sorted.clone().unwrap())
    }

    pub fn file(&self, path: &str) -> Option<IndexedFile> {
        self.files.get(path).cloned()
    }

    pub fn stats_snapshot(&self) -> IndexStats {
        let mut stats = self.stats.clone();
        stats.files = self.files.len() as i64;
        stats
    }

    pub fn sync(&mut self, ttl_ms: Option<i64>, force: bool) -> CoreResult<()> {
        let started = now_ms() as i64;
        let ttl = ttl_ms.unwrap_or(DEFAULT_SYNC_TTL_MS);
        let epoch = 0;
        if !force && self.synced_at > 0 && self.epoch == epoch && started - self.synced_at < ttl {
            return Ok(());
        }
        if !self.loaded {
            self.load_from_store()?;
        }

        let root = self.workspace.root_path().to_string();
        let paths = self.workspace.list_file_paths(MAX_INDEXED_FILES);
        let mut seen: HashSet<String> = HashSet::new();
        let mut upserts: Vec<Value> = Vec::new();
        let mut parsed: i64 = 0;
        let mut reused: i64 = 0;

        for relative_path in &paths {
            if !is_text_extension(relative_path) {
                continue;
            }
            let absolute = path_join(&root, relative_path);
            let metadata = match std::fs::metadata(&absolute) {
                Ok(m) => m,
                Err(_) => continue,
            };
            if !metadata.is_file() || metadata.len() > MAX_INDEXED_BYTES as u64 {
                continue;
            }
            seen.insert(relative_path.clone());
            let (size, mtime_ms, ctime_ms, inode) = metadata_parts(&metadata);
            if let Some(existing) = self.files.get(relative_path) {
                if existing.size == size
                    && existing.inode == inode
                    && (existing.mtime_ms - mtime_ms).abs() < 0.5
                    && (existing.ctime_ms - ctime_ms).abs() < 0.5
                {
                    reused += 1;
                    continue;
                }
            }
            if let Some(entry) = parse_file(&root, relative_path, size, mtime_ms, ctime_ms, inode) {
                upserts.push(entry.to_store_json());
                self.files.insert(relative_path.clone(), entry);
                parsed += 1;
            }
        }

        let stale: Vec<String> = self
            .files
            .keys()
            .filter(|p| !seen.contains(*p))
            .cloned()
            .collect();
        let mut removals: Vec<String> = Vec::with_capacity(stale.len());
        for path in stale {
            self.files.remove(&path);
            removals.push(path);
        }

        if !upserts.is_empty() || !removals.is_empty() {
            if let Some(project_id) = self.project_id.clone() {
                self.store.file_index_sync(&project_id, &upserts, &removals)?;
            }
            self.sorted = None;
        }
        self.stats = IndexStats {
            files: self.files.len() as i64,
            parsed,
            reused,
            removed: removals.len() as i64,
            last_sync_ms: now_ms() as i64 - started,
        };
        self.synced_at = now_ms() as i64;
        self.epoch = epoch;
        Ok(())
    }

    fn load_from_store(&mut self) -> CoreResult<()> {
        self.loaded = true;
        self.sorted = None;
        let project_id = match self.project_id.clone() {
            Some(p) => p,
            None => return Ok(()),
        };
        let rows = self.store.file_index_load(&project_id)?;
        for row in rows {
            let path = row.get("path").and_then(|v| v.as_str()).unwrap_or("");
            if path.is_empty() {
                continue;
            }
            if let Some(entry) = row_to_indexed_file(&row) {
                self.files.insert(path.to_string(), entry);
            }
        }
        Ok(())
    }
}

/// Shared index for one (workspace, project) pair.
///
/// The TypeScript version memoizes instances in a `WeakMap` keyed by workspace;
/// the Rust store is not `'static`, so a fresh view is returned per call.
pub fn project_index_for<'a>(
    store: &'a mut Store,
    project_id: &str,
    workspace: &'a Workspace,
) -> ProjectIndex<'a> {
    let persisted = if project_id.is_empty() {
        None
    } else {
        Some(project_id.to_string())
    };
    ProjectIndex::new(store, persisted, workspace)
}