//! Workspace sandbox (port of `workspace.ts`).
//!
//! Path resolution with traversal/symlink protection, gitignore-aware walking,
//! tree building, file search and code search. Caches from the TS version are
//! omitted for clarity; behaviour is identical.

use std::collections::HashMap;
use std::path::Path;

use regex::RegexBuilder;
use serde_json::{json, Map, Value};

use crate::errors::{codes, CoreResult, NexusError};
use crate::util::{
    basename, dirname, ensure_directory, file_exists, file_size, glob_match, is_directory,
    is_ignored_name, is_probably_binary, is_text_extension, language_for_path, path_join,
    read_file_sync, starts_with, to_posix, trim, utf8_prefix, write_file_atomic,
};

const MAX_READ_BYTES: usize = 1024 * 1024;
const MAX_WRITE_BYTES: usize = 8 * 1024 * 1024;
const MAX_TREE_ENTRIES: usize = 20_000;

#[derive(Clone)]
struct IgnorePattern {
    negated: bool,
    pattern: String,
    nested: String,
}

#[derive(Clone)]
pub struct Workspace {
    root: String,
    ignore_patterns: Vec<IgnorePattern>,
    canonical_cache: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
    content_cache: std::sync::Arc<
        std::sync::Mutex<std::collections::HashMap<String, (i64, i64, String)>>,
    >,
    content_chars: std::sync::Arc<std::sync::Mutex<i64>>,
    file_list_cache:
        std::sync::Arc<std::sync::Mutex<Option<(usize, i64, Vec<String>)>>>,
}

fn sanitize_relative(input: &str) -> CoreResult<String> {
    let value = to_posix(trim(input).as_str());
    if value.is_empty() || value == "." {
        return Ok(String::new());
    }
    if value.starts_with('/') {
        return Err(NexusError::new(
            codes::E_PERMISSION,
            format!("Absolute paths are not allowed: {input}"),
        ));
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in value.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(NexusError::new(
                codes::E_PERMISSION,
                format!(
                    "Path traversal is not allowed: {input}. Use a workspace-relative path without '..'."
                ),
            ));
        }
        parts.push(part);
    }
    Ok(parts.join("/"))
}

fn inside_root(root: &str, candidate: &str) -> bool {
    candidate == root || starts_with(candidate, &format!("{root}/"))
}

/// Best-effort canonicalization mirroring the TS `canonicalPath`.
fn canonical_path(path: &str) -> String {
    if let Ok(real) = std::fs::canonicalize(path) {
        return to_posix(&real.to_string_lossy());
    }
    // Walk up to the nearest existing ancestor, realpath it, then re-append the tail.
    let absolute = to_posix(&crate::util::path_join(path, ""));
    let mut current = absolute.clone();
    let mut tail: Vec<String> = Vec::new();
    while !Path::new(&current).exists() {
        let parent = dirname(&current);
        if parent == current {
            break;
        }
        tail.insert(0, basename(&current));
        current = parent;
    }
    if let Ok(real) = std::fs::canonicalize(&current) {
        let root = to_posix(&real.to_string_lossy());
        if tail.is_empty() {
            return root;
        }
        return to_posix(&format!("{root}/{}", tail.join("/")));
    }
    absolute
}

fn is_repository_root(candidate: &str) -> bool {
    let has = |marker: &str| file_exists(&path_join(candidate, marker));
    if has(".git") || has(".hg") || has("pnpm-workspace.yaml") || has("lerna.json") {
        return true;
    }
    if !has("package.json") {
        return false;
    }
    read_file_sync(&path_join(candidate, "package.json"), 256 * 1024).contains("\"workspaces\"")
}

pub fn widen_to_repository(start: &str) -> String {
    let mut current = to_posix(&crate::util::path_join(start, ""));
    let home = std::env::var("HOME").unwrap_or_else(|_| "/".to_string());
    let mut best = current.clone();
    loop {
        if is_repository_root(&current) {
            best = current.clone();
        }
        let parent = dirname(&current);
        if parent == current || current == home {
            break;
        }
        current = parent;
    }
    best
}

fn node_for(absolute: &str, relative: &str) -> Value {
    let directory = is_directory(absolute);
    let mut node = Map::new();
    node.insert(
        "name".into(),
        json!(if relative.is_empty() { ".".to_string() } else { basename(relative) }),
    );
    node.insert("path".into(), json!(relative));
    node.insert("type".into(), json!(if directory { "directory" } else { "file" }));
    if !directory {
        node.insert("size".into(), json!(file_size(absolute)));
        node.insert("language".into(), json!(language_for_path(relative)));
    }
    Value::Object(node)
}

impl Workspace {
    pub fn new(root_path: &str) -> CoreResult<Self> {
        let absolute = canonical_path(root_path);
        if !is_directory(&absolute) {
            return Err(NexusError::new(codes::E_FS, format!("Not a directory: {root_path}")));
        }
        let mut ws = Self {
            root: absolute,
            ignore_patterns: Vec::new(),
            canonical_cache: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            content_cache: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            content_chars: std::sync::Arc::new(std::sync::Mutex::new(0)),
            file_list_cache: std::sync::Arc::new(std::sync::Mutex::new(None)),
        };
        ws.load_ignore_patterns();
        Ok(ws)
    }

    pub fn root_path(&self) -> &str {
        &self.root
    }

    pub fn invalidate_caches(&self) {
        if let Ok(mut c) = self.canonical_cache.lock() {
            c.clear();
        }
        if let Ok(mut c) = self.content_cache.lock() {
            c.clear();
        }
        if let Ok(mut n) = self.content_chars.lock() {
            *n = 0;
        }
        if let Ok(mut f) = self.file_list_cache.lock() {
            *f = None;
        }
    }

    fn canonical(&self, path: &str) -> String {
        if let Ok(cache) = self.canonical_cache.lock() {
            if let Some(hit) = cache.get(path) {
                return hit.clone();
            }
        }
        let resolved = canonical_path(path);
        if let Ok(mut cache) = self.canonical_cache.lock() {
            if cache.len() >= 4096 {
                cache.clear();
            }
            cache.insert(path.to_string(), resolved.clone());
        }
        resolved
    }

    /// Cached file content for search (mtime-validated, bounded 256 files / 16MB).
    fn search_content(&self, absolute: &str, relative: &str) -> Option<String> {
        let metadata = std::fs::metadata(absolute).ok()?;
        if !metadata.is_file() {
            return None;
        }
        let size = metadata.len() as i64;
        let mtime = crate::util::file_mtime_ms(absolute);
        if let Ok(cache) = self.content_cache.lock() {
            if let Some((m, s, content)) = cache.get(relative) {
                if *m == mtime && *s == size {
                    return Some(content.clone());
                }
            }
        }
        let content = read_file_sync(absolute, 512 * 1024 + 1);
        if content.len() > 512 * 1024 {
            return None;
        }
        if is_probably_binary(content.as_bytes()) {
            return None;
        }
        if let Ok(mut cache) = self.content_cache.lock() {
            if let Some((_, s, old)) = cache.get(relative) {
                let _ = s;
                if let Ok(mut n) = self.content_chars.lock() {
                    *n -= old.len() as i64;
                }
            } else if cache.len() >= 256 {
                if let Some(key) = cache.keys().next().cloned() {
                    if let Some((_, _, old)) = cache.remove(&key) {
                        if let Ok(mut n) = self.content_chars.lock() {
                            *n -= old.len() as i64;
                        }
                    }
                }
            }
            if let Ok(mut n) = self.content_chars.lock() {
                *n += content.len() as i64;
            }
            cache.insert(relative.to_string(), (mtime, size, content.clone()));
        }
        while {
            let n = self.content_chars.lock().map(|g| *g).unwrap_or(0);
            n > 16 * 1024 * 1024
        } {
            let mut cache = match self.content_cache.lock() {
                Ok(c) => c,
                Err(_) => break,
            };
            let key = match cache.keys().next().cloned() {
                Some(k) => k,
                None => break,
            };
            if let Some((_, _, old)) = cache.remove(&key) {
                if let Ok(mut n) = self.content_chars.lock() {
                    *n -= old.len() as i64;
                }
            }
        }
        Some(content)
    }

    fn load_ignore_patterns(&mut self) {
        let content = read_file_sync(&path_join(&self.root, ".gitignore"), 256 * 1024);
        for raw in content.split('\n') {
            let line = trim(raw);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let negated = line.starts_with('!');
            let mut pattern = if negated { line[1..].to_string() } else { line.to_string() };
            if pattern.ends_with('/') {
                pattern.pop();
            }
            let pattern = pattern.trim_start_matches('/').to_string();
            if pattern.is_empty() {
                continue;
            }
            let nested = if pattern.contains('/') {
                format!("**/{pattern}")
            } else {
                String::new()
            };
            self.ignore_patterns.push(IgnorePattern {
                negated,
                pattern,
                nested,
            });
        }
    }

    pub fn is_ignored(&self, relative_path: &str) -> bool {
        if relative_path.is_empty() {
            return false;
        }
        let mut ignored = false;
        for part in relative_path.split('/') {
            if is_ignored_name(part) {
                ignored = true;
                break;
            }
        }
        if !ignored {
            let name = basename(relative_path);
            for entry in &self.ignore_patterns {
                if glob_match(&entry.pattern, relative_path)
                    || glob_match(&entry.pattern, &name)
                    || (!entry.nested.is_empty() && glob_match(&entry.nested, relative_path))
                {
                    ignored = !entry.negated;
                }
            }
        }
        ignored
    }

    /// Returns (absolute, relative); errors when escaping the root.
    pub fn resolve(&self, relative_path: &str) -> CoreResult<(String, String)> {
        let value = to_posix(trim(relative_path).as_str());
        if !value.is_empty() && value.starts_with('/') {
            let absolute = self.canonical(&value);
            if !inside_root(&self.root, &absolute) {
                return Err(NexusError::new(
                    codes::E_PERMISSION,
                    format!(
                        "Path escapes the workspace ({}): {relative_path}. Use a path inside the workspace root.",
                        self.root
                    ),
                ));
            }
            let relative = if absolute == self.root {
                String::new()
            } else {
                to_posix(&absolute[self.root.len()..].trim_start_matches('/'))
            };
            return Ok((absolute, relative));
        }
        let clean = sanitize_relative(&value)?;
        let candidate = if clean.is_empty() {
            self.root.clone()
        } else {
            format!("{}/{}", self.root, clean)
        };
        let absolute = self.canonical(&candidate);
        if !inside_root(&self.root, &absolute) {
            return Err(NexusError::new(
                codes::E_PERMISSION,
                format!(
                    "Path escapes the workspace ({}): {relative_path}. Use a path inside the workspace root.",
                    self.root
                ),
            ));
        }
        let mut relative = clean.clone();
        if absolute != self.root {
            let rel = to_posix(&absolute[self.root.len()..].trim_start_matches('/'));
            relative = rel;
            if relative.is_empty() {
                relative = clean;
            }
        }
        Ok((absolute, relative))
    }

    pub fn read_file(&self, relative_path: &str) -> CoreResult<Value> {
        let (absolute, relative) = self.resolve(relative_path)?;
        let metadata = match std::fs::metadata(&absolute) {
            Ok(m) => m,
            Err(_) => {
                return Err(NexusError::new(
                    codes::E_FS,
                    format!("Cannot read {relative}: not found"),
                ))
            }
        };
        if !metadata.is_file() {
            return Err(NexusError::new(
                codes::E_FS,
                format!("Cannot read {relative}: not found"),
            ));
        }
        let size = metadata.len() as usize;
        let limit = size.min(MAX_READ_BYTES);
        let content = read_file_sync(&absolute, limit);
        if is_probably_binary(content.as_bytes()) {
            return Err(NexusError::new(
                codes::E_FS,
                format!("Refusing to read binary file: {relative}"),
            ));
        }
        let mtime_ms = crate::util::file_mtime_ms(&absolute);
        Ok(json!({
            "content": content,
            "language": language_for_path(&relative),
            "size": size,
            "truncated": size > limit,
            "mtimeMs": mtime_ms,
        }))
    }

    pub fn write_file(&self, relative_path: &str, content: &str, read_before: bool) -> CoreResult<Value> {
        let bytes = content.len();
        if bytes > MAX_WRITE_BYTES {
            return Err(NexusError::new(
                codes::E_FS,
                "File exceeds the write limit (8388608 bytes)",
            ));
        }
        let (absolute, relative) = self.resolve(relative_path)?;
        if relative.is_empty() {
            return Err(NexusError::new(
                codes::E_PERMISSION,
                "Refusing to overwrite the workspace root",
            ));
        }
        if self.is_ignored(&relative) {
            return Err(NexusError::new(
                codes::E_PERMISSION,
                format!("Path is ignored by workspace rules: {relative}"),
            ));
        }
        let mut result = Map::new();
        result.insert("path".into(), json!(relative));
        result.insert("size".into(), json!(bytes));
        let exists = file_exists(&absolute);
        if read_before && exists {
            let before = read_file_sync(&absolute, MAX_WRITE_BYTES);
            if !is_probably_binary(before.as_bytes()) {
                result.insert("before".into(), json!(before));
            }
            result.insert("created".into(), json!(false));
        } else {
            result.insert("created".into(), json!(!exists));
        }
        if !write_file_atomic(&absolute, content) {
            return Err(NexusError::new(codes::E_FS, format!("Failed to write {relative}")));
        }
        self.invalidate_caches();
        Ok(Value::Object(result))
    }

    pub fn create_file(&self, relative_path: &str, content: &str) -> CoreResult<Value> {
        let result = self.write_file(relative_path, content, false)?;
        let path = crate::util::json_str(&result, "path", "");
        Ok(json!({
            "name": basename(&path),
            "path": path,
            "type": "file",
            "size": crate::util::json_int(&result, "size", 0),
            "language": language_for_path(&path),
        }))
    }

    pub fn create_dir(&self, relative_path: &str) -> CoreResult<Value> {
        let (absolute, relative) = self.resolve(relative_path)?;
        if relative.is_empty() {
            return Err(NexusError::new(codes::E_VALIDATION, "A directory name is required"));
        }
        if self.is_ignored(&relative) {
            return Err(NexusError::new(
                codes::E_PERMISSION,
                format!("Path is ignored by workspace rules: {relative}"),
            ));
        }
        if !ensure_directory(&absolute) {
            return Err(NexusError::new(
                codes::E_FS,
                format!("Failed to create directory {relative}"),
            ));
        }
        self.invalidate_caches();
        Ok(json!({ "name": basename(&relative), "path": relative, "type": "directory" }))
    }

    pub fn rename(&self, from: &str, to: &str) -> CoreResult<Value> {
        let source = self.resolve(from)?;
        let target = self.resolve(to)?;
        if target.1.is_empty() {
            return Err(NexusError::new(
                codes::E_PERMISSION,
                "Refusing to overwrite the workspace root",
            ));
        }
        if self.is_ignored(&target.1) {
            return Err(NexusError::new(
                codes::E_PERMISSION,
                format!("Path is ignored by workspace rules: {}", target.1),
            ));
        }
        ensure_directory(&dirname(&target.0));
        std::fs::rename(&source.0, &target.0).map_err(|e| {
            NexusError::new(
                codes::E_FS,
                format!("Failed to rename {} → {}: {e}", source.1, target.1),
            )
        })?;
        self.invalidate_caches();
        Ok(node_for(&target.0, &target.1))
    }

    pub fn remove(&self, relative_path: &str) -> CoreResult<()> {
        let (absolute, relative) = self.resolve(relative_path)?;
        if relative.is_empty() {
            return Err(NexusError::new(
                codes::E_PERMISSION,
                "Refusing to delete the workspace root",
            ));
        }
        if self.is_ignored(&relative) {
            return Err(NexusError::new(
                codes::E_PERMISSION,
                format!("Path is ignored by workspace rules: {relative}"),
            ));
        }
        let result = if is_directory(&absolute) {
            std::fs::remove_dir_all(&absolute)
        } else {
            std::fs::remove_file(&absolute)
        };
        result.map_err(|e| {
            NexusError::new(codes::E_FS, format!("Failed to delete {relative}: {e}"))
        })?;
        self.invalidate_caches();
        Ok(())
    }

    pub fn stat(&self, relative_path: &str) -> CoreResult<Value> {
        let (absolute, relative) = self.resolve(relative_path)?;
        let metadata = std::fs::metadata(&absolute)
            .map_err(|_| NexusError::new(codes::E_FS, format!("Path not found: {relative}")))?;
        let directory = metadata.is_dir();
        Ok(json!({
            "path": relative,
            "type": if directory { "directory" } else { "file" },
            "size": if directory { 0 } else { metadata.len() },
            "mtimeMs": crate::util::file_mtime_ms(&absolute),
        }))
    }

    pub fn exists(&self, relative_path: &str) -> bool {
        match self.resolve(relative_path) {
            Ok((absolute, _)) => Path::new(&absolute).exists(),
            Err(_) => false,
        }
    }

    pub fn tree(&self, relative_path: &str, depth: i64) -> CoreResult<Value> {
        let (base, base_relative) = self.resolve(relative_path)?;
        let max_depth = std::cmp::min(std::cmp::max(if depth == 0 { 1 } else { depth }, 1), 12);
        let mut entries = 0;
        let mut truncated = false;

        fn walk(
            ws: &Workspace,
            absolute: &str,
            relative: &str,
            level: i64,
            max_depth: i64,
            entries: &mut usize,
            truncated: &mut bool,
        ) -> Value {
            if !is_directory(absolute) {
                return node_for(absolute, relative);
            }
            let mut node = Map::new();
            node.insert(
                "name".into(),
                json!(if relative.is_empty() { ".".to_string() } else { basename(relative) }),
            );
            node.insert("path".into(), json!(relative));
            node.insert("type".into(), json!("directory"));
            node.insert("children".into(), json!([]));
            if level >= max_depth {
                node.insert("truncated".into(), json!(true));
                return Value::Object(node);
            }
            let mut dirents: Vec<(String, bool)> = match std::fs::read_dir(absolute) {
                Ok(rd) => rd
                    .filter_map(|e| e.ok())
                    .map(|e| {
                        let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
                        (e.file_name().to_string_lossy().into_owned(), is_dir)
                    })
                    .collect(),
                Err(_) => {
                    node.insert("truncated".into(), json!(true));
                    return Value::Object(node);
                }
            };
            dirents.sort_by(|a, b| {
                if a.1 != b.1 {
                    if a.1 { std::cmp::Ordering::Less } else { std::cmp::Ordering::Greater }
                } else {
                    a.0.cmp(&b.0)
                }
            });
            let mut children: Vec<Value> = Vec::new();
            for (name, _is_dir) in dirents {
                if *entries >= MAX_TREE_ENTRIES {
                    *truncated = true;
                    node.insert("truncated".into(), json!(true));
                    break;
                }
                let child_rel = if relative.is_empty() {
                    name.clone()
                } else {
                    format!("{relative}/{name}")
                };
                if ws.is_ignored(&child_rel) {
                    continue;
                }
                // Skip symlinks (TS skips isSymbolicLink).
                let child_abs = path_join(absolute, &name);
                if let Ok(meta) = std::fs::symlink_metadata(&child_abs) {
                    if meta.file_type().is_symlink() {
                        continue;
                    }
                }
                *entries += 1;
                let child = walk(
                    ws,
                    &child_abs,
                    &child_rel,
                    level + 1,
                    max_depth,
                    entries,
                    truncated,
                );
                children.push(child);
            }
            node.insert("children".into(), Value::Array(children));
            Value::Object(node)
        }

        let mut result = walk(
            self,
            &base,
            &base_relative,
            0,
            max_depth,
            &mut entries,
            &mut truncated,
        );
        if truncated {
            if let Some(obj) = result.as_object_mut() {
                obj.insert("truncated".into(), json!(true));
            }
        }
        Ok(result)
    }

    fn walk_files(&self, base: &str, limit: usize, mut visitor: impl FnMut(&str, &str)) {
        let (root_absolute, root_relative) = match self.resolve(base) {
            Ok(v) => v,
            Err(_) => return,
        };
        let mut visited = 0;
        fn walk(
            ws: &Workspace,
            absolute: &str,
            relative: &str,
            limit: usize,
            visited: &mut usize,
            visitor: &mut dyn FnMut(&str, &str),
        ) {
            if *visited >= limit {
                return;
            }
            let mut dirents: Vec<(String, bool, bool, bool)> = match std::fs::read_dir(absolute) {
                Ok(rd) => rd
                    .filter_map(|e| e.ok())
                    .map(|e| {
                        let ft = e.file_type().ok();
                        let is_dir = ft.map(|t| t.is_dir()).unwrap_or(false);
                        let is_file = ft.map(|t| t.is_file()).unwrap_or(false);
                        let is_symlink = ft.map(|t| t.is_symlink()).unwrap_or(false);
                        (e.file_name().to_string_lossy().into_owned(), is_dir, is_file, is_symlink)
                    })
                    .collect(),
                Err(_) => return,
            };
            dirents.sort_by(|a, b| a.0.cmp(&b.0));
            for (name, is_dir, is_file, is_symlink) in dirents {
                if *visited >= limit {
                    return;
                }
                if is_symlink {
                    continue;
                }
                let child_rel = if relative.is_empty() {
                    name.clone()
                } else {
                    format!("{relative}/{name}")
                };
                if ws.is_ignored(&child_rel) {
                    continue;
                }
                let child_abs = path_join(absolute, &name);
                if is_dir {
                    walk(ws, &child_abs, &child_rel, limit, visited, visitor);
                } else if is_file {
                    visitor(&child_rel, &child_abs);
                    *visited += 1;
                }
            }
        }
        walk(self, &root_absolute, &root_relative, limit, &mut visited, &mut visitor);
    }

    pub fn list_file_paths(&self, limit: usize) -> Vec<String> {
        let cap = std::cmp::max(1, if limit == 0 { 5000 } else { limit });
        let now = crate::util::now_ms() as i64;
        if let Ok(cache) = self.file_list_cache.lock() {
            if let Some((cached_cap, expires, paths)) = cache.as_ref() {
                if *cached_cap >= cap && *expires > now {
                    return paths.iter().take(cap).cloned().collect();
                }
            }
        }
        let mut paths = Vec::new();
        self.walk_files("", cap, |relative, _| paths.push(relative.to_string()));
        if let Ok(mut cache) = self.file_list_cache.lock() {
            *cache = Some((cap, now + 1500, paths.clone()));
        }
        paths
    }

    pub fn search_files(&self, query: &str, limit: usize) -> Vec<Value> {
        let needle = query.to_lowercase();
        let cap = std::cmp::max(1, if limit == 0 { 50 } else { limit });
        let mut scored: Vec<(f64, String)> = Vec::new();
        self.walk_files("", 5000, |relative, _| {
            if scored.len() >= cap * 4 {
                return;
            }
            let lower = relative.to_lowercase();
            let index = match lower.find(&needle) {
                Some(i) => i,
                None => return,
            };
            let name = basename(&lower);
            let name_index = name.find(&needle);
            let mut score = if name_index == Some(0) {
                6.0
            } else if name_index.is_some() {
                4.0
            } else {
                2.0
            };
            score += (3.0 - relative.split('/').count() as f64 * 0.2).max(0.0);
            let _ = index;
            scored.push((score, relative.to_string()));
        });
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        scored
            .into_iter()
            .take(cap)
            .map(|(score, path)| {
                json!({ "path": path, "score": (score * 100.0).round() / 100.0 })
            })
            .collect()
    }

    pub fn search_code(&self, query: &str, use_regex: bool, limit: i64) -> CoreResult<Vec<Value>> {
        let matcher = if use_regex {
            Some(
                RegexBuilder::new(query)
                    .case_insensitive(true)
                    .build()
                    .map_err(|_| NexusError::new(codes::E_VALIDATION, format!("Invalid search pattern: {query}")))?,
            )
        } else {
            None
        };
        let needle_lower = if matcher.is_none() {
            query.to_lowercase()
        } else {
            String::new()
        };
        let cap = std::cmp::max(1, if limit == 0 { 1 } else { limit }) as usize;
        let mut results: Vec<Value> = Vec::new();
        let mut done = false;
        let mut scanned = 0;

        self.walk_files("", 5000, |relative, absolute| {
            if done {
                return;
            }
            if !is_text_extension(relative) {
                return;
            }
            scanned += 1;
            if scanned > 5000 {
                return;
            }
            let content = match self.search_content(absolute, relative) {
                Some(c) => c,
                None => return,
            };

            if matcher.is_some() || needle_lower.is_empty() {
                for (line_index, line) in content.split('\n').enumerate() {
                    if done {
                        return;
                    }
                    let column = if let Some(re) = &matcher {
                        re.find(line).map(|m| m.start() + 1)
                    } else {
                        line.to_lowercase().find(&needle_lower).map(|p| p + 1)
                    };
                    if let Some(col) = column {
                        results.push(json!({
                            "path": relative,
                            "line": line_index + 1,
                            "column": col,
                            "preview": trim(&utf8_prefix(line, 240)),
                        }));
                        if results.len() >= cap {
                            done = true;
                        }
                    }
                }
                return;
            }

            let lower = content.to_lowercase();
            if lower.len() != content.len() {
                // Unicode length change: per-line scan.
                for (line_index, line) in content.split('\n').enumerate() {
                    if done {
                        return;
                    }
                    if let Some(col) = line.to_lowercase().find(&needle_lower).map(|p| p + 1) {
                        results.push(json!({
                            "path": relative,
                            "line": line_index + 1,
                            "column": col,
                            "preview": trim(&utf8_prefix(line, 240)),
                        }));
                        if results.len() >= cap {
                            done = true;
                        }
                    }
                }
                return;
            }
            let mut line = 1;
            let mut line_start = 0;
            let mut from = 0;
            loop {
                let position = match lower[from..].find(&needle_lower) {
                    Some(p) => from + p,
                    None => break,
                };
                let mut newline = content[line_start..].find('\n').map(|p| line_start + p);
                while let Some(nl) = newline {
                    if nl < position {
                        line += 1;
                        line_start = nl + 1;
                        newline = content[line_start..].find('\n').map(|p| line_start + p);
                    } else {
                        break;
                    }
                }
                let mut line_end = content[position..].find('\n').map(|p| position + p);
                if line_end.is_none() {
                    line_end = Some(content.len());
                }
                let line_end = line_end.unwrap();
                results.push(json!({
                    "path": relative,
                    "line": line,
                    "column": position - line_start + 1,
                    "preview": trim(&utf8_prefix(&content[line_start..line_end], 240)),
                }));
                if results.len() >= cap {
                    done = true;
                    break;
                }
                from = line_end + 1;
                if from >= content.len() {
                    break;
                }
            }
        });
        Ok(results)
    }
}

pub struct WorkspaceManager {
    workspaces: HashMap<String, Workspace>,
}

impl WorkspaceManager {
    pub fn new() -> Self {
        Self {
            workspaces: HashMap::new(),
        }
    }

    pub fn ensure(&mut self, project_id: &str, root: &str) -> CoreResult<&Workspace> {
        let canonical = canonical_path(root);
        let widened = widen_to_repository(&canonical);
        let normalized = canonical_path(&widened);
        let matches = self
            .workspaces
            .get(project_id)
            .map(|w| w.root_path() == normalized)
            .unwrap_or(false);
        if matches {
            return Ok(self.workspaces.get(project_id).unwrap());
        }
        self.workspaces.remove(project_id);
        let ws = Workspace::new(&widened)?;
        self.workspaces.insert(project_id.to_string(), ws);
        Ok(self.workspaces.get(project_id).unwrap())
    }

    pub fn get(&self, project_id: &str) -> CoreResult<&Workspace> {
        self.workspaces.get(project_id).ok_or_else(|| {
            NexusError::new(
                codes::E_FS,
                format!("Workspace for project {project_id} is not open"),
            )
        })
    }

    pub fn has(&self, project_id: &str) -> bool {
        self.workspaces.contains_key(project_id)
    }

    pub fn root_of(&self, project_id: &str) -> CoreResult<String> {
        Ok(self.get(project_id)?.root_path().to_string())
    }

    pub fn invalidate(&mut self, project_id: &str) {
        if let Some(ws) = self.workspaces.get(project_id) {
            ws.invalidate_caches();
        }
    }

    pub fn close(&mut self, project_id: &str) {
        self.workspaces.remove(project_id);
    }

    pub fn close_all(&mut self) {
        self.workspaces.clear();
    }
}