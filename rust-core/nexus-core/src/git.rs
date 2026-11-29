//! Git engine (port of `git.ts`).
//!
//! Wraps the `git` CLI with an allowlist of operations, argument validation and
//! a per-call timeout, mirroring the TypeScript implementation.

use std::path::Path;

use serde_json::{json, Map, Value};

use crate::errors::{codes, CoreResult, NexusError};
use crate::process::run_process;
use crate::util::{starts_with, to_posix, trim, utf8_prefix};

const ALLOWED_OPERATIONS: &[&str] = &[
    "status",
    "diff",
    "log",
    "branch",
    "rev-parse",
    "rev-list",
    "show",
    "add",
    "reset",
    "commit",
    "checkout",
    "switch",
    "fetch",
    "pull",
    "push",
    "remote",
    "restore",
    "stash",
    "config",
    "ls-files",
    "merge-base",
    "symbolic-ref",
];

const CONFLICT_PAIRS: &[&str] = &["DD", "AU", "UD", "UA", "DU", "AA", "UU"];

#[derive(Debug, Default)]
pub struct GitRunResult {
    pub code: i64,
    pub out: String,
    pub err: String,
}

pub struct GitEngine {
    cwd: String,
}

fn parse_porcelain(raw: &str) -> Vec<Value> {
    let tokens: Vec<&str> = raw.split('\0').collect();
    let mut files = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let token = tokens[index];
        if token.len() < 3 {
            index += 1;
            continue;
        }
        let index_status = token.chars().next().unwrap();
        let worktree_status = token.chars().nth(1).unwrap();
        let path = &token[3..];
        if path.is_empty() {
            index += 1;
            continue;
        }
        let mut original_path = String::new();
        if index_status == 'R' || index_status == 'C' {
            if let Some(next) = tokens.get(index + 1) {
                if !next.is_empty() {
                    original_path = to_posix(next);
                    index += 1;
                }
            }
        }
        let pair = format!("{index_status}{worktree_status}");
        let kind = if CONFLICT_PAIRS.contains(&pair.as_str()) {
            "conflicted"
        } else if pair == "??" {
            "untracked"
        } else if pair == "!!" {
            "ignored"
        } else if pair == "R " || pair == " R" {
            "renamed"
        } else if pair == "A " || worktree_status == 'A' {
            "added"
        } else if pair == "D " || worktree_status == 'D' {
            "deleted"
        } else {
            "modified"
        };
        let staged = index_status != ' ' && index_status != '?';
        let mut file = Map::new();
        file.insert("path".into(), json!(to_posix(path)));
        file.insert("index".into(), json!(index_status.to_string()));
        file.insert("worktree".into(), json!(worktree_status.to_string()));
        file.insert("kind".into(), json!(kind));
        file.insert("staged".into(), json!(staged));
        if !original_path.is_empty() {
            file.insert("from".into(), json!(original_path));
        }
        files.push(Value::Object(file));
        index += 1;
    }
    files
}

impl GitEngine {
    pub fn new(cwd: &str) -> Self {
        Self {
            cwd: to_posix(&crate::util::path_join(cwd, "")),
        }
    }

    fn try_run(&self, args: &[String], timeout_ms: u64) -> GitRunResult {
        if !Path::new(&self.cwd).exists() {
            return GitRunResult {
                code: -1,
                out: String::new(),
                err: format!("working directory does not exist: {}", self.cwd),
            };
        }
        let argv: Vec<String> = std::iter::once("git".to_string())
            .chain(args.iter().cloned())
            .collect();
        let result = run_process(
            &argv,
            &self.cwd,
            timeout_ms,
            &["GIT_TERMINAL_PROMPT=0".to_string(), "GIT_OPTIONAL_LOCKS=1".to_string()],
        );
        GitRunResult {
            code: result.code,
            out: result.out,
            err: result.err,
        }
    }

    pub fn run(&self, args: &[String], timeout_ms: u64) -> CoreResult<GitRunResult> {
        if args.is_empty() {
            return Err(NexusError::new(codes::E_GIT, "Missing git arguments"));
        }
        if !ALLOWED_OPERATIONS.contains(&args[0].as_str()) {
            return Err(NexusError::new(
                codes::E_PERMISSION,
                format!("Git operation not allowed: {}", args[0]),
            ));
        }
        for arg in args {
            if arg.contains('\0') {
                return Err(NexusError::new(codes::E_VALIDATION, "Invalid git argument"));
            }
        }
        let result = self.try_run(args, timeout_ms);
        if result.code != 0 {
            let mut detail = trim(&result.err);
            if detail.is_empty() {
                detail = trim(&result.out);
            }
            if detail.len() > 1500 {
                detail = format!("{}…", utf8_prefix(&detail, 1500));
            }
            return Err(NexusError::new(
                codes::E_GIT,
                format!("git {} failed: {detail}", args[0]),
            ));
        }
        Ok(result)
    }

    fn repo_root(&self) -> Option<String> {
        let check = self.try_run(&["rev-parse".into(), "--show-toplevel".into()], 30_000);
        if check.code == 0 {
            let root = trim(&check.out);
            if root.is_empty() {
                None
            } else {
                Some(root)
            }
        } else {
            None
        }
    }

    pub fn root(&self) -> String {
        self.repo_root().unwrap_or_else(|| self.cwd.clone())
    }

    pub fn is_repo(&self) -> bool {
        self.repo_root().is_some()
    }

    fn branch_summary(&self) -> Map<String, Value> {
        let mut summary = Map::new();
        summary.insert("ahead".into(), json!(0));
        summary.insert("behind".into(), json!(0));
        let branch = self.try_run(&["branch".into(), "--show-current".into()], 30_000);
        if branch.code == 0 && !trim(&branch.out).is_empty() {
            summary.insert("branch".into(), json!(trim(&branch.out)));
        }
        let upstream = self.try_run(
            &[
                "rev-parse".into(),
                "--abbrev-ref".into(),
                "--symbolic-full-name".into(),
                "@{upstream}".into(),
            ],
            30_000,
        );
        if upstream.code == 0 {
            let name = trim(&upstream.out);
            if !name.is_empty() {
                summary.insert("upstream".into(), json!(name.clone()));
                let counts = self.try_run(
                    &[
                        "rev-list".into(),
                        "--left-right".into(),
                        "--count".into(),
                        format!("{name}...HEAD"),
                    ],
                    30_000,
                );
                if counts.code == 0 {
                    let trimmed = trim(&counts.out);
                    let parts: Vec<&str> = trimmed.split_whitespace().collect();
                    let behind = parts.first().and_then(|v| v.parse::<i64>().ok());
                    let ahead = parts.get(1).and_then(|v| v.parse::<i64>().ok());
                    if let (Some(b), Some(a)) = (behind, ahead) {
                        summary.insert("behind".into(), json!(b));
                        summary.insert("ahead".into(), json!(a));
                    }
                }
            }
        }
        summary
    }

    pub fn status(&self) -> CoreResult<Value> {
        if !self.is_repo() {
            return Ok(json!({ "ahead": 0, "behind": 0, "files": [], "clean": true, "isRepo": false }));
        }
        let porcelain = self.run(
            &[
                "status".into(),
                "--porcelain=v1".into(),
                "-z".into(),
                "--untracked-files=all".into(),
            ],
            30_000,
        )?;
        let files = parse_porcelain(&porcelain.out);
        let mut summary = self.branch_summary();
        let clean = files.is_empty();
        summary.insert("files".into(), Value::Array(files));
        summary.insert("clean".into(), json!(clean));
        summary.insert("isRepo".into(), json!(true));
        Ok(Value::Object(summary))
    }

    pub fn diff(&self, path: Option<&str>, staged: bool) -> CoreResult<String> {
        let mut args = vec!["diff".to_string(), "--no-color".to_string()];
        if staged {
            args.push("--cached".to_string());
        }
        if let Some(p) = path {
            args.push("--".to_string());
            args.push(p.to_string());
        }
        Ok(self.run(&args, 30_000)?.out)
    }

    pub fn log(&self, limit: i64) -> CoreResult<Vec<Value>> {
        let safe_limit = std::cmp::min(std::cmp::max(if limit == 0 { 1 } else { limit }, 1), 200);
        let result = self.run(
            &[
                "log".into(),
                format!("-n{safe_limit}"),
                "--date=iso".into(),
                "--pretty=format:%H%x09%an%x09%ad%x09%s".into(),
            ],
            30_000,
        )?;
        let mut entries = Vec::new();
        for line in result.out.split('\n') {
            if line.is_empty() {
                continue;
            }
            let parts: Vec<&str> = line.split('\t').collect();
            entries.push(json!({
                "hash": parts.first().copied().unwrap_or(""),
                "author": parts.get(1).copied().unwrap_or(""),
                "date": parts.get(2).copied().unwrap_or(""),
                "subject": parts.get(3).copied().unwrap_or(""),
            }));
        }
        Ok(entries)
    }

    pub fn branches(&self) -> CoreResult<Value> {
        let result = self.run(&["branch".into(), "--format=%(refname:short)".into()], 30_000)?;
        let all: Vec<Value> = result
            .out
            .split('\n')
            .map(trim)
            .filter(|l| !l.is_empty())
            .map(|l| json!(l))
            .collect();
        let mut branches = Map::new();
        branches.insert("all".into(), Value::Array(all));
        let current = self.try_run(&["branch".into(), "--show-current".into()], 30_000);
        if current.code == 0 && !trim(&current.out).is_empty() {
            branches.insert("current".into(), json!(trim(&current.out)));
        }
        Ok(Value::Object(branches))
    }

    pub fn stage(&self, paths: &[String]) -> CoreResult<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut args = vec!["add".to_string(), "--".to_string()];
        args.extend(paths.iter().cloned());
        self.run(&args, 30_000)?;
        Ok(())
    }

    pub fn unstage(&self, paths: &[String]) -> CoreResult<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut args = vec!["reset".to_string(), "HEAD".to_string(), "--".to_string()];
        args.extend(paths.iter().cloned());
        let result = self.try_run(&args, 30_000);
        if result.code != 0 {
            let mut fallback = vec!["reset".to_string(), "--".to_string()];
            fallback.extend(paths.iter().cloned());
            self.run(&fallback, 30_000)?;
        }
        Ok(())
    }

    pub fn commit(&self, message: &str, paths: &[String]) -> CoreResult<Value> {
        if trim(message).is_empty() {
            return Err(NexusError::new(codes::E_VALIDATION, "Commit message is required"));
        }
        if !paths.is_empty() {
            self.stage(paths)?;
        }
        let result = self.run(&["commit".into(), "-m".into(), message.to_string()], 30_000)?;
        if let Some(position) = result.out.find(']') {
            if let Some(open) = result.out[..position].rfind('[') {
                let inside = &result.out[open + 1..position];
                let parts: Vec<&str> = inside.split(' ').collect();
                let hash = trim(parts.last().copied().unwrap_or(""));
                if hash.len() >= 7 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Ok(json!({ "hash": hash }));
                }
            }
        }
        let revision = self.run(&["rev-parse".into(), "HEAD".into()], 30_000)?;
        Ok(json!({ "hash": trim(&revision.out) }))
    }

    pub fn checkout(&self, branch: &str, create: bool) -> CoreResult<()> {
        if trim(branch).is_empty() {
            return Err(NexusError::new(codes::E_VALIDATION, "Branch name is required"));
        }
        if create {
            self.run(&["checkout".into(), "-b".into(), branch.to_string()], 30_000)?;
        } else {
            self.run(&["checkout".into(), branch.to_string()], 30_000)?;
        }
        Ok(())
    }

    pub fn fetch(&self) -> CoreResult<String> {
        let r = self.run(&["fetch".into(), "--prune".into()], 120_000)?;
        Ok(format!("{}{}", r.out, r.err))
    }
    pub fn pull(&self) -> CoreResult<String> {
        let r = self.run(&["pull".into(), "--ff-only".into()], 180_000)?;
        Ok(format!("{}{}", r.out, r.err))
    }
    pub fn push(&self) -> CoreResult<String> {
        let r = self.run(&["push".into()], 180_000)?;
        Ok(format!("{}{}", r.out, r.err))
    }

    pub fn discard(&self, paths: &[String]) -> CoreResult<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let current = self.status()?;
        let files = current
            .get("files")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let mut by_path: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
        for entry in &files {
            if let Some(p) = entry.get("path").and_then(|v| v.as_str()) {
                by_path.insert(p.to_string(), entry.clone());
            }
        }
        let mut tracked: Vec<String> = Vec::new();
        for path in paths {
            let entry = by_path.get(path);
            let is_untracked = entry
                .and_then(|e| e.get("kind"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                == "untracked";
            if entry.is_none() || is_untracked {
                let root = self.root();
                let absolute = crate::util::path_join(&root, path);
                let posix_absolute = to_posix(&absolute);
                if Path::new(&posix_absolute).exists()
                    && (posix_absolute == root || starts_with(&posix_absolute, &format!("{root}/")))
                {
                    let _ = std::fs::remove_dir_all(&posix_absolute);
                }
            } else {
                tracked.push(path.clone());
            }
        }
        if !tracked.is_empty() {
            let mut args = vec![
                "restore".to_string(),
                "--source=HEAD".to_string(),
                "--staged".to_string(),
                "--worktree".to_string(),
                "--".to_string(),
            ];
            args.extend(tracked);
            self.run(&args, 30_000)?;
        }
        Ok(())
    }

    pub fn remote_url(&self) -> Option<String> {
        let result = self.try_run(&["remote".into(), "get-url".into(), "origin".into()], 30_000);
        if result.code != 0 {
            return None;
        }
        let value = trim(&result.out);
        if value.is_empty() {
            None
        } else {
            Some(value)
        }
    }
}