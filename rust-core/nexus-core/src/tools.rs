//! Tool registry (port of `tools.ts`).
//!
//! A singleton registry of agent tools. Each tool keeps its original name and
//! JSON input/output shape; handlers reuse `Workspace`, `GitEngine`,
//! `ProcessManager`, `run_process` and the HTTP client from the crate.

use serde_json::{json, Map, Value};

use crate::errors::{codes, CoreResult, NexusError};
use crate::git::GitEngine;
use crate::http::{http_request, HttpRequest};
use crate::process::{run_process, ExecResult};
use crate::security::{risk_name, Risk};

/// Mutable per-invocation context threaded through tool handlers.
pub struct ToolContext {
    pub changes: Vec<Value>,
}
use crate::store::Store;
use crate::util::{
    dirname, ends_with, ensure_directory, home_dir, is_probably_binary, is_text_extension,
    json_bool, json_int, json_str, now_ms, path_join, read_file_sync, replace_all, starts_with,
    to_lower, to_posix, trim, utf8_prefix, write_file_atomic,
};
use crate::workspace::Workspace;

const MAX_PROCESS_OUTPUT: usize = 400000;

/* ------------------------------------------------------------------ helpers */

fn require_string(input: &Value, key: &str) -> CoreResult<String> {
    let value = json_str(input, key, "");
    if value.is_empty() {
        return Err(NexusError::new(
            codes::E_VALIDATION,
            format!("missing string field `{key}`"),
        ));
    }
    Ok(value)
}

fn clamp(value: i64, min: i64, max: i64) -> i64 {
    value.max(min).min(max)
}

fn join_lines(lines: &[String]) -> String {
    lines.join("\n")
}

fn command_result(command: &str, result: &ExecResult, duration_ms: i64) -> Value {
    // Cắt output quá lớn để không làm tràn context model/UI (build/test log dài).
    let stdout = truncate_output(&result.out);
    let stderr = truncate_output(&result.err);
    json!({
        "command": command,
        "exitCode": result.code,
        "timedOut": result.timed_out,
        "durationMs": duration_ms,
        "stdout": stdout,
        "stderr": stderr,
        "truncated": result.out.len() > MAX_PROCESS_OUTPUT || result.err.len() > MAX_PROCESS_OUTPUT,
    })
}

fn truncate_output(text: &str) -> String {
    if text.len() <= MAX_PROCESS_OUTPUT {
        return text.to_string();
    }
    let mut cut = MAX_PROCESS_OUTPUT;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    format!(
        "{}\n…[đã cắt {} ký tự]",
        &text[..cut],
        text.len() - cut
    )
}

fn shell_argv(command: &str) -> Vec<String> {
    if cfg!(windows) {
        let comspec = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".to_string());
        vec![comspec, "/d".into(), "/s".into(), "/c".into(), command.to_string()]
    } else {
        vec!["/bin/bash".into(), "-lc".into(), command.to_string()]
    }
}

fn run_shell(command: &str, cwd: &str, timeout_ms: u64) -> ExecResult {
    run_process(&shell_argv(command), cwd, timeout_ms, &[])
}

/* -------------------------------------------------------------- stack probe */

struct StackInfo {
    package_manager: String,
    scripts: Value,
    has_tsconfig: bool,
    has_cargo: bool,
    has_go: bool,
    has_python: bool,
    has_vitest: bool,
    has_eslint: bool,
    package_name: String,
    package_meta: Value,
}

fn detect_stack(workspace: &Workspace) -> StackInfo {
    let mut stack = StackInfo {
        package_manager: String::new(),
        scripts: json!({}),
        has_tsconfig: false,
        has_cargo: false,
        has_go: false,
        has_python: false,
        has_vitest: false,
        has_eslint: false,
        package_name: String::new(),
        package_meta: Value::Null,
    };
    let mut package_content = String::new();
    if workspace.exists("package.json") {
        if let Ok(info) = workspace.read_file("package.json") {
            package_content = json_str(&info, "content", "");
        }
    }
    if !package_content.is_empty() {
        if let Ok(package_json) = serde_json::from_str::<Value>(&package_content) {
            if package_json.is_object() {
                stack.package_name = json_str(&package_json, "name", "");
                if let Some(scripts) = package_json.get("scripts") {
                    if scripts.is_object() {
                        stack.scripts = scripts.clone();
                    }
                }
                for section in ["dependencies", "devDependencies"] {
                    if let Some(deps) = package_json.get(section) {
                        if let Some(obj) = deps.as_object() {
                            for key in obj.keys() {
                                if key == "vitest" {
                                    stack.has_vitest = true;
                                }
                                if key == "eslint" {
                                    stack.has_eslint = true;
                                }
                            }
                        }
                    }
                }
                stack.package_meta = package_json;
            }
        }
    }
    if !package_content.is_empty() {
        stack.package_manager = if workspace.exists("pnpm-lock.yaml") {
            "pnpm"
        } else if workspace.exists("yarn.lock") {
            "yarn"
        } else if workspace.exists("bun.lockb") || workspace.exists("bun.lock") {
            "bun"
        } else if workspace.exists("package-lock.json") {
            "npm"
        } else if workspace.exists("pnpm-workspace.yaml") {
            "pnpm"
        } else {
            "npm"
        }
        .to_string();
    }
    stack.has_tsconfig = workspace.exists("tsconfig.json");
    stack.has_cargo = workspace.exists("Cargo.toml");
    stack.has_go = workspace.exists("go.mod");
    stack.has_python = workspace.exists("pyproject.toml")
        || workspace.exists("requirements.txt")
        || workspace.exists("pytest.ini");
    if workspace.exists("vitest.config.ts") || workspace.exists("vitest.config.js") {
        stack.has_vitest = true;
    }
    if workspace.exists("eslint.config.js")
        || workspace.exists("eslint.config.mjs")
        || workspace.exists(".eslintrc")
        || workspace.exists(".eslintrc.json")
    {
        stack.has_eslint = true;
    }
    stack
}

fn package_prefix(manager: &str) -> String {
    if manager == "pnpm" {
        "pnpm ".into()
    } else if manager == "yarn" {
        "yarn ".into()
    } else if manager == "bun" {
        "bun ".into()
    } else {
        "npm ".into()
    }
}

fn detect_test_command(stack: &StackInfo) -> CoreResult<String> {
    let script = stack.scripts.get("test").and_then(|v| v.as_str()).unwrap_or("");
    if !script.is_empty() && !to_lower(script).contains("no test specified") {
        return Ok(match stack.package_manager.as_str() {
            "npm" => "npm test".into(),
            "yarn" => "yarn test".into(),
            "bun" => "bun run test".into(),
            _ => "pnpm test".into(),
        });
    }
    if stack.has_vitest {
        return Ok(format!("{}exec vitest run", package_prefix(&stack.package_manager)));
    }
    if stack.has_cargo {
        return Ok("cargo test".into());
    }
    if stack.has_go {
        return Ok("go test ./...".into());
    }
    if stack.has_python {
        return Ok("python3 -m pytest -q".into());
    }
    Err(NexusError::new(
        codes::E_CONFIG,
        "No test runner detected. Provide an explicit command or add a test script.",
    ))
}

fn detect_build_command(stack: &StackInfo) -> CoreResult<String> {
    let script = stack.scripts.get("build").and_then(|v| v.as_str()).unwrap_or("");
    if !script.is_empty() {
        return Ok(match stack.package_manager.as_str() {
            "npm" => "npm run build".into(),
            "yarn" => "yarn build".into(),
            "bun" => "bun run build".into(),
            _ => "pnpm run build".into(),
        });
    }
    if stack.has_cargo {
        return Ok("cargo build".into());
    }
    if stack.has_go {
        return Ok("go build ./...".into());
    }
    if stack.has_tsconfig {
        return Ok(format!("{}exec tsc --noEmit", package_prefix(&stack.package_manager)));
    }
    Err(NexusError::new(
        codes::E_CONFIG,
        "No build command detected. Provide an explicit command.",
    ))
}

/* -------------------------------------------------------------- diagnostics */

fn parse_diagnostics(text: &str, kind: &str) -> Vec<Value> {
    use regex::Regex;
    let mut diagnostics: Vec<Value> = Vec::new();
    let safe_int = |value: &str| -> i64 { value.parse::<i64>().unwrap_or(0).max(0) };
    let primary = Regex::new(r"(?m)^(.+?)\((\d+),(\d+)\):\s+(error|warning|info)\s+(TS\d+)?:?\s+(.+)$").unwrap();
    for captures in primary.captures_iter(text) {
        diagnostics.push(json!({
            "file": captures.get(1).map(|m| m.as_str()).unwrap_or(""),
            "line": safe_int(captures.get(2).map(|m| m.as_str()).unwrap_or("0")),
            "column": safe_int(captures.get(3).map(|m| m.as_str()).unwrap_or("0")),
            "severity": captures.get(4).map(|m| m.as_str()).unwrap_or(""),
            "code": captures.get(5).map(|m| m.as_str()).unwrap_or(""),
            "message": trim(captures.get(6).map(|m| m.as_str()).unwrap_or("")),
        }));
    }
    if diagnostics.is_empty() {
        let alternative = Regex::new(r"(?m)^(.+?):(\d+):(\d+)\s+-\s+(error|warning)\s+(TS\d+):\s+(.+)$").unwrap();
        for captures in alternative.captures_iter(text) {
            diagnostics.push(json!({
                "file": captures.get(1).map(|m| m.as_str()).unwrap_or(""),
                "line": safe_int(captures.get(2).map(|m| m.as_str()).unwrap_or("0")),
                "column": safe_int(captures.get(3).map(|m| m.as_str()).unwrap_or("0")),
                "severity": captures.get(4).map(|m| m.as_str()).unwrap_or(""),
                "code": captures.get(5).map(|m| m.as_str()).unwrap_or(""),
                "message": trim(captures.get(6).map(|m| m.as_str()).unwrap_or("")),
            }));
        }
    }
    if diagnostics.is_empty() && kind == "eslint" {
        let eslint_pattern = Regex::new(r"(?m)^\s*(\d+):(\d+)\s+(error|warning)\s+(.+?)\s{2,}(\S+)$").unwrap();
        for captures in eslint_pattern.captures_iter(text) {
            diagnostics.push(json!({
                "file": "",
                "line": safe_int(captures.get(1).map(|m| m.as_str()).unwrap_or("0")),
                "column": safe_int(captures.get(2).map(|m| m.as_str()).unwrap_or("0")),
                "severity": captures.get(3).map(|m| m.as_str()).unwrap_or(""),
                "code": captures.get(5).map(|m| m.as_str()).unwrap_or(""),
                "message": trim(captures.get(4).map(|m| m.as_str()).unwrap_or("")),
            }));
        }
    }
    diagnostics
}

fn strip_html(html: &str) -> String {
    use regex::Regex;
    let without_blocks = Regex::new(r"(?is)<(script|style)[^>]*>.*?</\1>")
        .unwrap()
        .replace_all(html, " ");
    let text = Regex::new(r"(?s)<[^>]+>")
        .unwrap()
        .replace_all(&without_blocks, " ");
    let mut text = replace_all(&text, "&amp;", "&");
    text = replace_all(&text, "&lt;", "<");
    text = replace_all(&text, "&gt;", ">");
    text = replace_all(&text, "&quot;", "\"");
    text = replace_all(&text, "&#39;", "'");
    text = replace_all(&text, "&nbsp;", " ");
    let mut collapsed = String::new();
    let mut space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            if !collapsed.is_empty() && !space {
                collapsed.push(' ');
            }
            space = true;
        } else {
            collapsed.push(c);
            space = false;
        }
    }
    trim(&collapsed)
}

fn is_private_ipv4(a: i64, b: i64) -> bool {
    if a == 0 || a == 10 || a == 127 || a >= 224 {
        return true;
    }
    if a == 169 && b == 254 {
        return true;
    }
    if a == 172 && b >= 16 && b <= 31 {
        return true;
    }
    if a == 192 && b == 168 {
        return true;
    }
    if a == 100 && b >= 64 && b <= 127 {
        return true;
    }
    false
}

fn is_hex_or_decimal(host: &str) -> bool {
    if starts_with(host, "0x") {
        return host.len() > 2 && host[2..].chars().all(|c| c.is_ascii_hexdigit());
    }
    !host.is_empty() && host.chars().all(|c| c.is_ascii_digit())
}

pub fn safe_public_url(url: &str) -> bool {
    let lower = to_lower(url);
    let scheme_end;
    if starts_with(&lower, "https://") {
        scheme_end = 8;
    } else if starts_with(&lower, "http://") {
        scheme_end = 7;
    } else {
        return false;
    }
    let mut authority = url[scheme_end..].to_string();
    if let Some(pos) = authority.find(|c| c == '/' || c == '?' || c == '#') {
        authority = authority[..pos].to_string();
    }
    if let Some(at) = authority.rfind('@') {
        authority = authority[at + 1..].to_string();
    }
    let mut host;
    if authority.starts_with('[') {
        let close = match authority.find(']') {
            Some(c) => c,
            None => return false,
        };
        host = authority[1..close].to_string();
        let rest = authority[close + 1..].to_string();
        if !rest.is_empty() {
            if !rest.starts_with(':') || rest.len() < 2 || !rest[1..].chars().all(|c| c.is_ascii_digit()) {
                return false;
            }
        }
    } else {
        if let Some(colon) = authority.rfind(':') {
            if authority.find(':') != Some(colon) {
                return false;
            }
            let port = authority[colon + 1..].to_string();
            if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
                return false;
            }
            authority = authority[..colon].to_string();
        }
        host = authority;
    }
    host = to_lower(&host);
    while ends_with(&host, ".") {
        host.pop();
    }
    if let Some(zone) = host.find('%') {
        host = host[..zone].to_string();
    }
    if host.is_empty() {
        return false;
    }
    if host == "localhost"
        || host == "0.0.0.0"
        || host == "::1"
        || host == "::"
        || ends_with(&host, ".local")
        || ends_with(&host, ".internal")
        || ends_with(&host, ".localhost")
    {
        return false;
    }
    if host.contains(':') {
        if starts_with(&host, "::ffff:") {
            host = host[7..].to_string();
        } else {
            if starts_with(&host, "fe80:")
                || starts_with(&host, "fc")
                || starts_with(&host, "fd")
                || starts_with(&host, "ff")
            {
                return false;
            }
            return true;
        }
    }
    if is_hex_or_decimal(&host) {
        let value = if starts_with(&host, "0x") {
            i64::from_str_radix(&host[2..], 16).unwrap_or(-1)
        } else {
            host.parse::<i64>().unwrap_or(-1)
        };
        if value < 0 || value > 0xffffffff {
            return false;
        }
        let ip = value as u32;
        return !is_private_ipv4(((ip >> 24) & 0xff) as i64, ((ip >> 16) & 0xff) as i64);
    }
    let ipv4 = regex::Regex::new(r"^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$").unwrap();
    if let Some(caps) = ipv4.captures(&host) {
        let a = caps[1].parse::<i64>().unwrap_or(0);
        let b = caps[2].parse::<i64>().unwrap_or(0);
        let c = caps[3].parse::<i64>().unwrap_or(0);
        let d = caps[4].parse::<i64>().unwrap_or(0);
        if a > 255 || b > 255 || c > 255 || d > 255 {
            return false;
        }
        return !is_private_ipv4(a, b);
    }
    true
}
/* -------------------------------------------------------------- registry */

use crate::agent::{ToolDefinition, ToolRegistry};

fn slugify(value: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for c in value.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_end_matches('-').to_string()
}

fn index_files(ws: &Workspace, prefix: &str, max_files: usize) -> Vec<Value> {
    let mut out = Vec::new();
    for path in ws.list_file_paths(5000) {
        if out.len() >= max_files {
            break;
        }
        if !prefix.is_empty() && !path.starts_with(prefix) {
            continue;
        }
        if !is_text_extension(&path) {
            continue;
        }
        let content = read_file_sync(&path_join(ws.root_path(), &path), 512 * 1024);
        if content.is_empty() {
            continue;
        }
        let facts = crate::search_index::analyze_file_content(&path, &content);
        out.push(json!({
            "path": path,
            "language": facts.language,
            "lines": facts.lines,
            "imports": facts.imports,
            "importCount": facts.import_count,
            "symbols": facts.symbols.iter().map(|s| s.to_json()).collect::<Vec<_>>(),
        }));
    }
    out
}

#[derive(Clone)]
struct SkillEntry {
    id: String,
    name: String,
    description: String,
    scope: String,
    path: String,
    version: i64,
    body: String,
}

fn parse_frontmatter(content: &str) -> (Map<String, Value>, String) {
    let mut meta = Map::new();
    if let Some(rest) = content.strip_prefix("---\n") {
        if let Some(end) = rest.find("\n---") {
            for line in rest[..end].split('\n') {
                if let Some((k, v)) = line.split_once(':') {
                    meta.insert(k.trim().to_string(), Value::String(v.trim().to_string()));
                }
            }
            let body = rest[end + 4..].trim_start_matches('\n').to_string();
            return (meta, body);
        }
    }
    (meta, content.to_string())
}

fn discover_skills(ws: &Workspace) -> Vec<SkillEntry> {
    let mut skills = Vec::new();
    let project_dir = path_join(ws.root_path(), ".nexus/skills");
    let global_dir = path_join(&home_dir(), ".nexus/skills");
    for (dir, scope) in [(&project_dir, "project"), (&global_dir, "global")] {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for entry in rd.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("md") {
                    continue;
                }
                let content = read_file_sync(&path.to_string_lossy(), 256 * 1024);
                let (meta, body) = parse_frontmatter(&content);
                let stem = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let id = meta
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(String::from)
                    .unwrap_or_else(|| slugify(&stem));
                skills.push(SkillEntry {
                    name: meta.get("name").and_then(|v| v.as_str()).unwrap_or(&id).to_string(),
                    description: meta.get("description").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    version: meta.get("version").and_then(|v| v.as_str()).and_then(|s| s.parse().ok()).unwrap_or(1),
                    id,
                    scope: scope.to_string(),
                    path: path.to_string_lossy().into_owned(),
                    body,
                });
            }
        }
    }
    skills
}

/// Concrete tool registry. Resolves the workspace from `args.projectId` via a
/// fresh Store connection, so it is stateless and safe to construct per agent.
pub struct Registry {
    db_path: String,
    #[allow(dead_code)]
    user_data: String,
    events: crate::events::EventBus,
}

impl Registry {
    pub fn new(db_path: &str, user_data: &str, events: crate::events::EventBus) -> Self {
        Self {
            db_path: db_path.to_string(),
            user_data: user_data.to_string(),
            events,
        }
    }

    fn workspace(&self, args: &Value) -> CoreResult<Workspace> {
        let project_id = json_str(args, "projectId", "");
        if project_id.is_empty() {
            return Err(NexusError::new(codes::E_VALIDATION, "projectId is required"));
        }
        let store = Store::open(&self.db_path)?;
        let mut project = store.project_get(&project_id)?;
        if project.is_null() {
            // Legacy: session tham chiếu project bằng name — thử tìm theo tên.
            project = store.project_find_by_name(&project_id)?;
        }
        if project.is_null() {
            return Err(NexusError::new(
                codes::E_DB,
                format!("Project {project_id} not found — mở lại dự án trong sidebar"),
            ));
        }
        let path = json_str(&project, "path", "");
        if path.is_empty() {
            return Err(NexusError::new(codes::E_DB, "project has no path"));
        }
        Workspace::new(&path)
    }

    fn def(name: &str, description: &str, risk: Risk) -> ToolDefinition {
        ToolDefinition {
            name: name.to_string(),
            description: description.to_string(),
            risk,
            parameters: json!({ "type": "object", "properties": {} }),
        }
    }

    fn build_agent(&self) -> CoreResult<crate::agent::Agent> {
        use crate::agent::{Agent, Browser as AgentBrowser};
        use crate::mcp::McpManager;
        use crate::providers::Providers;
        use crate::secrets::SecretStore;
        struct BrowserShim(crate::browser::BrowserManager);
        impl AgentBrowser for BrowserShim {
            fn call(&self, method: &str, args: &Value) -> CoreResult<Value> {
                self.0.call(method, args)
            }
            fn close_all(&self) {
                self.0.close_all();
            }
        }
        let providers = Providers::new(
            Store::open(&self.db_path)?,
            SecretStore::new(&self.user_data),
            self.events.clone(),
        );
        let mcp = McpManager::new(
            Store::open(&self.db_path)?,
            SecretStore::new(&self.user_data),
            self.events.clone(),
        );
        Ok(Agent::new(
            Store::open(&self.db_path)?,
            self.events.clone(),
            providers,
            crate::workspace::WorkspaceManager::new(),
            Box::new(Registry::new(&self.db_path, &self.user_data, self.events.clone())),
            mcp,
            crate::memory::MemoryManager::new(&self.user_data),
            self.user_data.clone(),
            None,
            Box::new(BrowserShim(crate::browser::BrowserManager::new(&self.user_data))),
            // Unit test: không có slot Core → chạy inline (đồng bộ) như cũ.
            std::sync::Arc::new(std::sync::Mutex::new(None)),
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
            false,
            std::sync::Arc::new(std::sync::Mutex::new(
                crate::agent::ApprovalState::default(),
            )),
        ))
    }

    fn delegate_one(&self, args: &Value) -> CoreResult<Value> {
        let prompt = require_string(args, "prompt")?;
        let project_id = json_str(args, "projectId", "");
        let mode = json_str(args, "mode", "agent");
        let perm = json_str(args, "permissionMode", "workspace-write");
        let title = json_str(args, "title", "");
        let mut store = Store::open(&self.db_path)?;
        let session = store.session_create(&json!({
            "title": if title.is_empty() { "delegate".to_string() } else { title },
            "projectId": project_id,
            "mode": mode,
            "permissionMode": perm,
        }))?;
        let sid = json_str(&session, "id", "");
        let mut agent = self.build_agent()?;
        let started = agent.start(&json!({
            "sessionId": sid,
            "projectId": project_id,
            "prompt": prompt,
            "mode": mode,
            "permissionMode": perm,
        }))?;
        let tid = json_str(&started, "taskId", "");
        let task = store.task_get(&tid)?;
        Ok(json!({
            "taskId": tid,
            "sessionId": sid,
            "state": json_str(&task, "state", ""),
            "summary": json_str(&task, "summary", ""),
        }))
    }

    fn delegate_parallel(&self, args: &Value) -> CoreResult<Value> {
        let tasks = args.get("tasks").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        let mut results = Vec::new();
        for t in &tasks {
            results.push(self.delegate_one(t)?);
        }
        Ok(json!({ "results": results }))
    }
}

impl ToolRegistry for Registry {
    fn list(&self) -> Vec<Value> {
        [
            ("read_file", "Read a file", Risk::Read),
            ("write_file", "Write a file", Risk::Write),
            ("edit_file", "Edit a file", Risk::Write),
            ("delete_file", "Delete a file", Risk::Write),
            ("copy_file", "Copy a file", Risk::Write),
            ("create_directory", "Create a directory", Risk::Write),
            ("list_directory", "List a directory", Risk::Read),
            ("list_files", "List files", Risk::Read),
            ("get_file_info", "File info", Risk::Read),
            ("search_files", "Search files by name", Risk::Read),
            ("search_code", "Search file contents", Risk::Read),
            ("execute_command", "Run a shell command", Risk::Exec),
            ("read_multiple_files", "Read multiple files", Risk::Read),
            ("git_status", "Git status", Risk::Read),
            ("git_diff", "Git diff", Risk::Read),
            ("git_log", "Git log", Risk::Read),
            ("git_commit", "Git commit", Risk::Write),
            ("git_checkout", "Git checkout", Risk::Write),
            ("apply_patch", "Apply a multi-file patch", Risk::Write),
            ("save_memory", "Save a memory entry", Risk::Write),
            ("search_memory", "Search memory", Risk::Read),
            ("delete_memory", "Delete a memory entry", Risk::Write),
            ("web_fetch", "Fetch a public URL", Risk::Network),
            ("run_tests", "Run the test suite", Risk::Exec),
            ("run_build", "Run the build", Risk::Exec),
            ("install_dependencies", "Install dependencies", Risk::Network),
            ("inspect_package", "Inspect project metadata", Risk::Read),
            ("analyze_errors", "Analyze compiler errors", Risk::Exec),
            ("find_references", "Find symbol references", Risk::Read),
            ("code_tree", "Build a code tree", Risk::Read),
            ("repo_map", "Build a repository map", Risk::Read),
            ("symbol_search", "Search symbols", Risk::Read),
            ("verify_changes", "Verify changes", Risk::Exec),
            ("memory_file_read", "Read MEMORY.md/USER.md", Risk::Read),
            ("memory_file_write", "Write MEMORY.md/USER.md", Risk::Write),
            ("list_skills", "List skills", Risk::Read),
            ("load_skill", "Load a skill", Risk::Read),
            ("create_skill", "Create a skill", Risk::Write),
            ("update_skill", "Update a skill", Risk::Write),
            ("delete_skill", "Delete a skill", Risk::Destructive),
            ("mcp_list_servers", "List MCP servers", Risk::Read),
            ("mcp_list_tools", "List MCP tools", Risk::Read),
            ("mcp_call", "Call an MCP tool", Risk::Exec),
            ("delegate_task", "Delegate a subtask to a subagent", Risk::Write),
            ("subagent", "Run an isolated subagent", Risk::Write),
            ("delegate_parallel", "Run parallel subagents", Risk::Write),
        ]
        .iter()
        .map(|(n, d, r)| json!({ "name": n, "description": d, "risk": risk_name(*r) }))
        .collect()
    }

    fn get(&self, name: &str) -> Option<ToolDefinition> {
        let (desc, risk) = match name {
            "read_file" => ("Read a file", Risk::Read),
            "write_file" => ("Write a file", Risk::Write),
            "edit_file" => ("Edit a file", Risk::Write),
            "delete_file" => ("Delete a file", Risk::Write),
            "copy_file" => ("Copy a file", Risk::Write),
            "create_directory" => ("Create a directory", Risk::Write),
            "list_directory" => ("List a directory", Risk::Read),
            "list_files" => ("List files", Risk::Read),
            "get_file_info" => ("File info", Risk::Read),
            "search_files" => ("Search files by name", Risk::Read),
            "search_code" => ("Search file contents", Risk::Read),
            "execute_command" => ("Run a shell command", Risk::Exec),
            "read_multiple_files" => ("Read multiple files", Risk::Read),
            "git_status" => ("Git status", Risk::Read),
            "git_diff" => ("Git diff", Risk::Read),
            "git_log" => ("Git log", Risk::Read),
            "git_commit" => ("Git commit", Risk::Write),
            "git_checkout" => ("Git checkout", Risk::Write),
            "apply_patch" => ("Apply a multi-file patch", Risk::Write),
            "save_memory" => ("Save a memory entry", Risk::Write),
            "search_memory" => ("Search memory", Risk::Read),
            "delete_memory" => ("Delete a memory entry", Risk::Write),
            "web_fetch" => ("Fetch a public URL", Risk::Network),
            "run_tests" => ("Run the test suite", Risk::Exec),
            "run_build" => ("Run the build", Risk::Exec),
            "install_dependencies" => ("Install dependencies", Risk::Network),
            "inspect_package" => ("Inspect project metadata", Risk::Read),
            "analyze_errors" => ("Analyze compiler errors", Risk::Exec),
            "find_references" => ("Find symbol references", Risk::Read),
            "code_tree" => ("Build a code tree", Risk::Read),
            "repo_map" => ("Build a repository map", Risk::Read),
            "symbol_search" => ("Search symbols", Risk::Read),
            "verify_changes" => ("Verify changes", Risk::Exec),
            "memory_file_read" => ("Read MEMORY.md/USER.md", Risk::Read),
            "memory_file_write" => ("Write MEMORY.md/USER.md", Risk::Write),
            "list_skills" => ("List skills", Risk::Read),
            "load_skill" => ("Load a skill", Risk::Read),
            "create_skill" => ("Create a skill", Risk::Write),
            "update_skill" => ("Update a skill", Risk::Write),
            "delete_skill" => ("Delete a skill", Risk::Destructive),
            "mcp_list_servers" => ("List MCP servers", Risk::Read),
            "mcp_list_tools" => ("List MCP tools", Risk::Read),
            "mcp_call" => ("Call an MCP tool", Risk::Exec),
            "delegate_task" => ("Delegate a subtask to a subagent", Risk::Write),
            "subagent" => ("Run an isolated subagent", Risk::Write),
            "delegate_parallel" => ("Run parallel subagents", Risk::Write),
            _ => return None,
        };
        Some(Self::def(name, desc, risk))
    }

    fn summarize(&self, name: &str, args: &Value) -> String {
        let path = json_str(args, "path", "");
        let command = json_str(args, "command", "");
        if !command.is_empty() {
            format!("{name}: {command}")
        } else if !path.is_empty() {
            format!("{name}: {path}")
        } else {
            name.to_string()
        }
    }

    fn execute(&self, name: &str, args: &Value, ctx: &mut ToolContext) -> CoreResult<Value> {
        // Tools that do not need a workspace are handled before resolving it.
        match name {
            "delegate_task" | "subagent" => return self.delegate_one(args),
            "delegate_parallel" => return self.delegate_parallel(args),
            "mcp_list_servers" => {
                let mut m = crate::mcp::McpManager::new(
                    Store::open(&self.db_path)?,
                    crate::secrets::SecretStore::new(&self.user_data),
                    self.events.clone(),
                );
                return m.list_servers().map(Value::Array);
            }
            "mcp_list_tools" => {
                let server = json_str(args, "serverId", &json_str(args, "server_id", ""));
                let mut m = crate::mcp::McpManager::new(
                    Store::open(&self.db_path)?,
                    crate::secrets::SecretStore::new(&self.user_data),
                    self.events.clone(),
                );
                return m.list_tools(&server).map(Value::Array);
            }
            "mcp_call" => {
                let tool = json_str(args, "name", &json_str(args, "tool", ""));
                let tool_args = args.get("args").cloned().unwrap_or(json!({}));
                let mut m = crate::mcp::McpManager::new(
                    Store::open(&self.db_path)?,
                    crate::secrets::SecretStore::new(&self.user_data),
                    self.events.clone(),
                );
                return m.call_namespaced(&tool, &tool_args);
            }
            _ => {}
        }
        // Memory tools không cần workspace — xử lý sớm để session không có
        // project (hoặc project treo) vẫn dùng được.
        match name {
            "save_memory" => {
                let mut store = Store::open(&self.db_path)?;
                let mut entry = Map::new();
                entry.insert("kind".into(), json!(json_str(args, "kind", "fact")));
                entry.insert("content".into(), json!(require_string(args, "content")?));
                entry.insert("tags".into(), args.get("tags").cloned().unwrap_or(json!([])));
                let scope = json_str(args, "scope", "project");
                let pid = json_str(args, "projectId", "");
                if !pid.is_empty() && scope != "user" {
                    entry.insert("projectId".into(), json!(pid));
                }
                return store.memory_create(&Value::Object(entry));
            }
            "search_memory" => {
                let store = Store::open(&self.db_path)?;
                let query = to_lower(&json_str(args, "query", ""));
                let limit = clamp(json_int(args, "limit", 20), 1, 200) as usize;
                let pid = json_str(args, "projectId", "");
                let memories = store.memory_list(if pid.is_empty() { None } else { Some(&pid) }, (limit * 3) as i64)?;
                let mut matches = Vec::new();
                for m in memories {
                    let content = to_lower(&json_str(&m, "content", ""));
                    if query.is_empty() || content.contains(&query) {
                        matches.push(m);
                        if matches.len() >= limit {
                            break;
                        }
                    }
                }
                return Ok(json!({ "memories": matches }));
            }
            "delete_memory" => {
                let mut store = Store::open(&self.db_path)?;
                store.memory_remove(&require_string(args, "id")?)?;
                return Ok(json!({ "removed": true }));
            }
            "memory_file_read" => {
                // Chấp nhận kind/name/path, không phân biệt hoa thường.
                let raw = json_str(args, "kind",
                    &json_str(args, "name", &json_str(args, "path", "")));
                let kind = if to_lower(&raw).contains("user") { "USER.md" } else { "MEMORY.md" };
                let mgr = crate::memory::MemoryManager::new(&self.user_data);
                return mgr.read(kind);
            }
            "memory_file_write" => {
                let raw = json_str(args, "kind",
                    &json_str(args, "name", &json_str(args, "path", "")));
                let kind = if to_lower(&raw).contains("user") { "USER.md" } else { "MEMORY.md" };
                let content = json_str(args, "content", "");
                let mgr = crate::memory::MemoryManager::new(&self.user_data);
                return mgr.write(kind, &content);
            }
            _ => {}
        }
        let ws = self.workspace(args)?;
        match name {
            "read_file" => {
                let path = json_str(args, "path", "");
                ws.read_file(&path)
            }
            "write_file" => {
                let path = json_str(args, "path", "");
                let content = json_str(args, "content", "");
                let res = ws.write_file(&path, &content, true)?;
                ctx.changes.push(res.clone());
                Ok(res)
            }
            "edit_file" => {
                let path = json_str(args, "path", "");
                let old = json_str(args, "oldString", &json_str(args, "old_string", ""));
                let new = json_str(args, "newString", &json_str(args, "new_string", ""));
                let before = ws.read_file(&path).ok().map(|v| json_str(&v, "content", ""));
                let content = before.clone().unwrap_or_default();
                if old.is_empty() || !content.contains(&old) {
                    return Err(NexusError::new(codes::E_VALIDATION, "oldString not found"));
                }
                let updated = content.replacen(&old, &new, 1);
                let res = ws.write_file(&path, &updated, false)?;
                ctx.changes.push(res.clone());
                Ok(res)
            }
            "delete_file" => {
                let path = json_str(args, "path", "");
                ws.remove(&path)?;
                Ok(json!({ "deleted": path }))
            }
            "copy_file" => {
                let from = json_str(args, "from", &json_str(args, "source", ""));
                let to = json_str(args, "to", &json_str(args, "destination", ""));
                let content = ws.read_file(&from).map(|v| json_str(&v, "content", ""))?;
                ws.write_file(&to, &content, false)
            }
            "create_directory" => {
                let path = json_str(args, "path", "");
                ws.create_dir(&path)
            }
            "list_directory" => {
                let path = json_str(args, "path", "");
                ws.tree(&path, 1)
            }
            "list_files" => {
                let limit = json_int(args, "limit", 5000).max(1) as usize;
                Ok(Value::Array(
                    ws.list_file_paths(limit).into_iter().map(Value::String).collect(),
                ))
            }
            "get_file_info" => {
                let path = json_str(args, "path", "");
                ws.stat(&path)
            }
            "search_files" => {
                let query = json_str(args, "query", "");
                let limit = json_int(args, "limit", 50).max(1) as usize;
                Ok(Value::Array(ws.search_files(&query, limit)))
            }
            "search_code" => {
                let query = json_str(args, "query", "");
                let use_regex = json_bool(args, "useRegex", json_bool(args, "use_regex", false));
                let limit = json_int(args, "limit", 60);
                Ok(Value::Array(ws.search_code(&query, use_regex, limit)?))
            }
            "read_multiple_files" => {
                let paths = args.get("paths").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                let mut out = Vec::with_capacity(paths.len().min(20));
                for p in paths.iter().take(20) {
                    if let Value::String(path) = p {
                        out.push(ws.read_file(&path)?);
                    }
                }
                Ok(Value::Array(out))
            }
            "execute_command" => {
                let command = json_str(args, "command", "");
                if command.is_empty() {
                    return Err(NexusError::new(codes::E_VALIDATION, "command is required"));
                }
                let timeout = json_int(args, "timeoutMs", 120_000).max(1000) as u64;
                let start = now_ms();
                let result = run_shell(&command, ws.root_path(), timeout);
                Ok(command_result(&command, &result, (now_ms() - start) as i64))
            }
            "git_status" => {
                let engine = GitEngine::new(ws.root_path());
                engine.status()
            }
            "git_diff" => {
                let engine = GitEngine::new(ws.root_path());
                let path = json_str(args, "path", "");
                let staged = json_bool(args, "staged", false);
                let diff = engine.diff(if path.is_empty() { None } else { Some(&path) }, staged)?;
                Ok(json!({ "diff": diff }))
            }
            "git_log" => {
                let engine = GitEngine::new(ws.root_path());
                Ok(Value::Array(engine.log(json_int(args, "limit", 30))?))
            }
            "git_commit" => {
                let engine = GitEngine::new(ws.root_path());
                let message = json_str(args, "message", "");
                let paths: Vec<String> = args
                    .get("paths")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                engine.commit(&message, &paths)
            }
            "git_checkout" => {
                let engine = GitEngine::new(ws.root_path());
                let branch = json_str(args, "branch", "");
                let create = json_bool(args, "create", false);
                engine.checkout(&branch, create)?;
                engine.status()
            }
            "apply_patch" => {
                let patch = replace_all(&json_str(args, "patch", ""), "\r\n", "\n");
                let mut changed: Vec<String> = Vec::new();
                let mut files: Vec<(String, String, Vec<(String, String)>, Vec<String>)> = Vec::new();
                let mut cur_kind = String::new();
                let mut cur_path = String::new();
                let mut hunks: Vec<(String, String)> = Vec::new();
                let mut added: Vec<String> = Vec::new();
                let mut old_lines: Vec<String> = Vec::new();
                let mut new_lines: Vec<String> = Vec::new();
                let mut has_hunk = false;
                let mut in_hunk = false;
                let mut active = false;
                macro_rules! flush_hunk {
                    () => {
                        if active && has_hunk {
                            hunks.push((join_lines(&old_lines), join_lines(&new_lines)));
                        }
                        old_lines.clear();
                        new_lines.clear();
                        // Reset state cho file/hunk kế tiếp (giá trị cuối có thể
                        // không được đọc trước khi patch kết thúc).
                        #[allow(unused_assignments)]
                        {
                            has_hunk = false;
                            in_hunk = false;
                        }
                    };
                }
                macro_rules! flush_file {
                    () => {
                        flush_hunk!();
                        if active {
                            files.push((cur_kind.clone(), cur_path.clone(), hunks.clone(), added.clone()));
                        }
                        #[allow(unused_assignments)]
                        {
                            active = false;
                        }
                        hunks.clear();
                        added.clear();
                    };
                }
                for line in patch.split('\n') {
                    if line == "*** Begin Patch" {
                        continue;
                    }
                    if line == "*** End Patch" {
                        flush_file!();
                        continue;
                    }
                    if let Some(p) = line.strip_prefix("*** Update File: ") {
                        flush_file!();
                        cur_kind = "update".into();
                        cur_path = trim(p);
                        active = true;
                        continue;
                    }
                    if let Some(p) = line.strip_prefix("*** Add File: ") {
                        flush_file!();
                        cur_kind = "add".into();
                        cur_path = trim(p);
                        active = true;
                        continue;
                    }
                    if let Some(p) = line.strip_prefix("*** Delete File: ") {
                        flush_file!();
                        cur_kind = "delete".into();
                        cur_path = trim(p);
                        active = true;
                        continue;
                    }
                    if !active {
                        continue;
                    }
                    if line.starts_with("@@") {
                        flush_hunk!();
                        in_hunk = true;
                        continue;
                    }
                    if cur_kind == "add" {
                        if !line.is_empty() && line.starts_with('+') {
                            added.push(line[1..].to_string());
                        }
                        continue;
                    }
                    if cur_kind == "delete" {
                        continue;
                    }
                    if !in_hunk {
                        if trim(line).is_empty() {
                            continue;
                        }
                        in_hunk = true;
                        has_hunk = true;
                    }
                    if !line.is_empty() && line.starts_with('+') {
                        new_lines.push(line[1..].to_string());
                    } else if !line.is_empty() && line.starts_with('-') {
                        old_lines.push(line[1..].to_string());
                    } else if !line.is_empty() && line.starts_with(' ') {
                        old_lines.push(line[1..].to_string());
                        new_lines.push(line[1..].to_string());
                    } else if trim(line).is_empty() {
                        old_lines.push(String::new());
                        new_lines.push(String::new());
                    } else {
                        return Err(NexusError::new(
                            codes::E_VALIDATION,
                            format!("Invalid patch line: {}", utf8_prefix(line, 120)),
                        ));
                    }
                }
                flush_file!();
                if files.is_empty() {
                    return Err(NexusError::new(codes::E_VALIDATION, "No file sections found in patch"));
                }
                for (kind, path, file_hunks, file_added) in files {
                    if path.is_empty() {
                        return Err(NexusError::new(codes::E_VALIDATION, "Patch file path is required"));
                    }
                    if kind == "add" {
                        let mut body = join_lines(&file_added);
                        if !body.is_empty() {
                            body.push('\n');
                        }
                        let res = ws.create_file(&path, &body)?;
                        ctx.changes.push(res.clone());
                        changed.push(format!("+ {path}"));
                        continue;
                    }
                    if kind == "delete" {
                        let before = ws.read_file(&path).ok().map(|v| json_str(&v, "content", ""));
                        ws.remove(&path)?;
                        let mut ch = Map::new();
                        ch.insert("path".into(), json!(path));
                        ch.insert("changeType".into(), json!("delete"));
                        if let Some(b) = before {
                            ch.insert("beforeContent".into(), json!(b));
                        }
                        ctx.changes.push(Value::Object(ch));
                        changed.push(format!("- {path}"));
                        continue;
                    }
                    let existing = ws.read_file(&path)?;
                    let mut next = json_str(&existing, "content", "");
                    for (old_text, new_text) in file_hunks {
                        if old_text.is_empty() {
                            return Err(NexusError::new(codes::E_VALIDATION, "Patch hunk has no context"));
                        }
                        match next.find(&old_text) {
                            Some(pos) => {
                                next = format!("{}{}{}", &next[..pos], new_text, &next[pos + old_text.len()..]);
                            }
                            None => {
                                return Err(NexusError::new(
                                    codes::E_TOOL,
                                    format!("Patch context not found in {path}"),
                                ))
                            }
                        }
                    }
                    let res = ws.write_file(&path, &next, false)?;
                    ctx.changes.push(res.clone());
                    changed.push(format!("~ {path}"));
                }
                Ok(json!({ "changed": changed }))
            }
            "web_fetch" => {
                let url = require_string(args, "url")?;
                if !safe_public_url(&url) {
                    return Err(NexusError::new(codes::E_VALIDATION, "Only public http(s) URLs are allowed"));
                }
                let max_chars = clamp(json_int(args, "maxChars", 20000), 100, 200000) as usize;
                let resp = http_request(&HttpRequest {
                    url,
                    method: "GET".into(),
                    headers: vec![("accept".into(), "text/html".into())],
                    body: None,
                    timeout_seconds: 30,
                    follow_redirects: true,
                    accept: "text/html".into(),
                });
                let err = json_str(&resp, "error", "");
                if !err.is_empty() {
                    return Err(NexusError::new(codes::E_NETWORK, err));
                }
                let body = json_str(&resp, "body", "");
                let text = strip_html(&body);
                Ok(json!({ "url": json_str(&resp, "url", ""), "text": text.chars().take(max_chars).collect::<String>() }))
            }
            "run_tests" => {
                let stack = detect_stack(&ws);
                let mut command = json_str(args, "command", "");
                if command.is_empty() {
                    command = detect_test_command(&stack)?;
                }
                let timeout = clamp(json_int(args, "timeoutMs", 480000), 1000, 900000) as u64;
                let start = now_ms();
                let result = run_shell(&command, ws.root_path(), timeout);
                let mut out = command_result(&command, &result, (now_ms() - start) as i64);
                out["passed"] = json!(result.code == 0);
                Ok(out)
            }
            "run_build" => {
                let stack = detect_stack(&ws);
                let mut command = json_str(args, "command", "");
                if command.is_empty() {
                    command = detect_build_command(&stack)?;
                }
                let timeout = clamp(json_int(args, "timeoutMs", 480000), 1000, 900000) as u64;
                let start = now_ms();
                let result = run_shell(&command, ws.root_path(), timeout);
                let mut out = command_result(&command, &result, (now_ms() - start) as i64);
                out["passed"] = json!(result.code == 0);
                Ok(out)
            }
            "install_dependencies" => {
                let stack = detect_stack(&ws);
                let mut command = json_str(args, "command", "");
                if command.is_empty() {
                    let manager = json_str(args, "manager", &stack.package_manager);
                    command = match manager.as_str() {
                        "pip" => "python3 -m pip install -r requirements.txt".to_string(),
                        "cargo" => "cargo fetch".to_string(),
                        "yarn" => "yarn install".to_string(),
                        "bun" => "bun install".to_string(),
                        "pnpm" => "pnpm install".to_string(),
                        "npm" => "npm install".to_string(),
                        _ => return Err(NexusError::new(codes::E_CONFIG, "No package manager detected; provide a command.")),
                    };
                }
                let start = now_ms();
                let result = run_shell(&command, ws.root_path(), 840000);
                let mut out = command_result(&command, &result, (now_ms() - start) as i64);
                out["passed"] = json!(result.code == 0);
                Ok(out)
            }
            "inspect_package" => {
                let stack = detect_stack(&ws);
                let mut out = Map::new();
                out.insert("packageManager".into(), if stack.package_manager.is_empty() { Value::Null } else { json!(stack.package_manager) });
                out.insert("scripts".into(), stack.scripts.clone());
                out.insert("hasTsconfig".into(), json!(stack.has_tsconfig));
                out.insert("hasCargo".into(), json!(stack.has_cargo));
                out.insert("hasGo".into(), json!(stack.has_go));
                out.insert("hasPython".into(), json!(stack.has_python));
                if stack.package_meta.is_object() {
                    let meta = &stack.package_meta;
                    let deps = meta.get("dependencies").and_then(|v| v.as_object()).map(|o| o.len()).unwrap_or(0);
                    let dev = meta.get("devDependencies").and_then(|v| v.as_object()).map(|o| o.len()).unwrap_or(0);
                    out.insert("package".into(), json!({
                        "name": json_str(meta, "name", ""),
                        "version": json_str(meta, "version", ""),
                        "description": json_str(meta, "description", ""),
                        "dependencies": deps,
                        "devDependencies": dev,
                    }));
                }
                Ok(Value::Object(out))
            }
            "analyze_errors" => {
                let text = json_str(args, "text", "");
                let kind = json_str(args, "kind", "auto");
                if !text.is_empty() {
                    return Ok(json!({ "diagnostics": parse_diagnostics(&text, &kind), "source": "provided text" }));
                }
                let stack = detect_stack(&ws);
                let command = if kind == "eslint" || (kind != "tsc" && stack.has_eslint) {
                    let prefix = if stack.package_manager == "npm" { "npx ".to_string() } else { format!("{}exec ", package_prefix(&stack.package_manager)) };
                    format!("{prefix}eslint . --no-color")
                } else {
                    if !stack.has_tsconfig {
                        return Err(NexusError::new(codes::E_CONFIG, "No tsconfig.json found for typechecking"));
                    }
                    "npx tsc --noEmit --pretty false".to_string()
                };
                let result = run_shell(&command, ws.root_path(), 240000);
                let combined = format!("{}\n{}", result.out, result.err);
                Ok(json!({
                    "diagnostics": parse_diagnostics(&combined, &kind),
                    "exitCode": result.code,
                    "raw": utf8_prefix(&result.out, 20000),
                }))
            }
            "find_references" => {
                let symbol = require_string(args, "symbol")?;
                let limit = clamp(json_int(args, "limit", 100), 1, 500) as usize;
                let escaped = regex::escape(&symbol);
                let re = regex::Regex::new(&format!(r"\b{escaped}\b")).unwrap();
                let mut matches = Vec::new();
                for path in ws.list_file_paths(5000) {
                    if matches.len() >= limit {
                        break;
                    }
                    if !is_text_extension(&path) {
                        continue;
                    }
                    let content = read_file_sync(&path_join(ws.root_path(), &path), 1024 * 1024);
                    if is_probably_binary(content.as_bytes()) {
                        continue;
                    }
                    for (i, line) in content.split('\n').enumerate() {
                        if matches.len() >= limit {
                            break;
                        }
                        if let Some(m) = re.find(line) {
                            matches.push(json!({
                                "path": path,
                                "line": i + 1,
                                "column": m.start() + 1,
                                "preview": trim(&utf8_prefix(line, 240)),
                            }));
                        }
                    }
                }
                Ok(json!({ "symbol": symbol, "matches": matches }))
            }
            "code_tree" => {
                let max_files = clamp(json_int(args, "maxFiles", 400), 1, 2000) as usize;
                let prefix = json_str(args, "path", "");
                let entries = index_files(&ws, &prefix, max_files);
                let truncated = entries.len() >= max_files;
                let files: Vec<Value> = entries
                    .iter()
                    .map(|e| json!({
                        "path": e.get("path").cloned().unwrap_or(Value::Null),
                        "language": e.get("language").cloned().unwrap_or(Value::Null),
                        "lines": e.get("lines").cloned().unwrap_or(Value::Null),
                        "imports": e.get("imports").cloned().unwrap_or(Value::Null),
                    }))
                    .collect();
                Ok(json!({ "files": files, "truncated": truncated }))
            }
            "repo_map" => {
                let max_files = clamp(json_int(args, "maxFiles", 300), 1, 2000) as usize;
                let max_symbols = clamp(json_int(args, "maxSymbols", 4000), 50, 20000) as usize;
                let prefix = json_str(args, "path", "");
                let entries = index_files(&ws, &prefix, max_files);
                let mut files = Vec::new();
                let mut total_symbols = 0;
                for e in &entries {
                    if total_symbols >= max_symbols {
                        break;
                    }
                    let syms = e.get("symbols").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                    total_symbols += syms.len();
                    files.push(json!({
                        "path": e.get("path").cloned().unwrap_or(Value::Null),
                        "language": e.get("language").cloned().unwrap_or(Value::Null),
                        "lines": e.get("lines").cloned().unwrap_or(Value::Null),
                        "imports": e.get("importCount").cloned().unwrap_or(Value::Null),
                        "symbols": syms,
                    }));
                }
                let count = files.len();
                Ok(json!({
                    "files": files,
                    "totalFiles": count,
                    "totalSymbols": total_symbols,
                    "truncated": count >= max_files || total_symbols >= max_symbols,
                }))
            }
            "symbol_search" => {
                let query = to_lower(&require_string(args, "query")?);
                let limit = clamp(json_int(args, "limit", 60), 1, 500) as usize;
                let entries = index_files(&ws, "", 2000);
                let mut results = Vec::new();
                for e in &entries {
                    if results.len() >= limit {
                        break;
                    }
                    if let Some(syms) = e.get("symbols").and_then(|v| v.as_array()) {
                        for s in syms {
                            if results.len() >= limit {
                                break;
                            }
                            let name = json_str(s, "name", "");
                            if to_lower(&name).contains(&query) {
                                results.push(json!({
                                    "path": e.get("path").cloned().unwrap_or(Value::Null),
                                    "name": name,
                                    "kind": s.get("kind").cloned().unwrap_or(Value::Null),
                                    "line": s.get("line").cloned().unwrap_or(Value::Null),
                                }));
                            }
                        }
                    }
                }
                Ok(json!({ "query": json_str(args, "query", ""), "symbols": results }))
            }
            "verify_changes" => {
                let stack = detect_stack(&ws);
                let scripts = &stack.scripts;
                let mut command = json_str(args, "command", "");
                if command.is_empty() {
                    let has = |k: &str| scripts.get(k).and_then(|v| v.as_str()).is_some();
                    let prefix = package_prefix(&stack.package_manager);
                    command = if has("typecheck") {
                        format!("{prefix}run typecheck")
                    } else if stack.has_tsconfig {
                        format!("{prefix}exec tsc --noEmit")
                    } else if has("build") {
                        format!("{prefix}run build")
                    } else if stack.has_cargo {
                        "cargo check".to_string()
                    } else if stack.has_go {
                        "go build ./...".to_string()
                    } else if stack.has_python {
                        "python3 -m compileall -q .".to_string()
                    } else {
                        return Err(NexusError::new(codes::E_CONFIG, "No verification command detected"));
                    };
                }
                let timeout = clamp(json_int(args, "timeoutMs", 300000), 1000, 900000) as u64;
                let start = now_ms();
                let result = run_shell(&command, ws.root_path(), timeout);
                let mut out = command_result(&command, &result, (now_ms() - start) as i64);
                out["passed"] = json!(result.code == 0 && !result.timed_out);
                Ok(out)
            }
            "list_skills" => {
                let skills: Vec<Value> = discover_skills(&ws)
                    .iter()
                    .map(|s| json!({
                        "id": s.id, "name": s.name, "description": s.description,
                        "scope": s.scope, "path": s.path,
                    }))
                    .collect();
                Ok(json!({ "skills": skills }))
            }
            "load_skill" => {
                let id = require_string(args, "id")?;
                for s in discover_skills(&ws) {
                    if s.id == id || s.name == id {
                        return Ok(json!({
                            "id": s.id, "name": s.name, "description": s.description,
                            "scope": s.scope, "instructions": s.body,
                        }));
                    }
                }
                Err(NexusError::new(codes::E_TOOL, format!("Skill not found: {id}")))
            }
            "create_skill" => {
                let id = slugify(&require_string(args, "name")?);
                if id.is_empty() {
                    return Err(NexusError::new(codes::E_VALIDATION, "Invalid skill name"));
                }
                if discover_skills(&ws).iter().any(|s| s.id == id) {
                    return Err(NexusError::new(codes::E_TOOL, format!("Skill already exists: {id}")));
                }
                let scope = json_str(args, "scope", "project");
                let body = format!(
                    "---\nid: {id}\nname: {}\ndescription: {}\nversion: 1\ncreatedAt: {}\n---\n\n{}\n",
                    require_string(args, "name")?,
                    require_string(args, "description")?,
                    crate::util::now_iso(),
                    trim(&require_string(args, "instructions")?)
                );
                if scope == "global" {
                    let target = path_join(&path_join(&home_dir(), ".nexus/skills"), &format!("{id}.md"));
                    ensure_directory(&dirname(&target));
                    if !write_file_atomic(&target, &body) {
                        return Err(NexusError::new(codes::E_FS, "Cannot write skill"));
                    }
                } else {
                    ws.create_file(&format!(".nexus/skills/{id}.md"), &body)?;
                }
                Ok(json!({ "id": id, "scope": scope }))
            }
            "update_skill" => {
                let id = require_string(args, "id")?;
                for s in discover_skills(&ws) {
                    if s.id != id && s.name != id {
                        continue;
                    }
                    let description = json_str(args, "description", &s.description);
                    let body = format!(
                        "---\nid: {}\nname: {}\ndescription: {}\nversion: {}\nupdatedAt: {}\n---\n\n{}\n",
                        s.id, s.name, description, s.version + 1,
                        crate::util::now_iso(),
                        trim(&require_string(args, "instructions")?)
                    );
                    if s.scope == "global" {
                        if !write_file_atomic(&s.path, &body) {
                            return Err(NexusError::new(codes::E_FS, "Cannot write skill"));
                        }
                    } else {
                        let rel = to_posix(&s.path[ws.root_path().len()..].trim_start_matches('/'));
                        ws.write_file(&rel, &body, false)?;
                    }
                    return Ok(json!({ "id": s.id, "version": s.version + 1 }));
                }
                Err(NexusError::new(codes::E_TOOL, format!("Skill not found: {id}")))
            }
            "delete_skill" => {
                let id = require_string(args, "id")?;
                let scope = json_str(args, "scope", "");
                for s in discover_skills(&ws) {
                    if (s.id != id && s.name != id) || (!scope.is_empty() && s.scope != scope) {
                        continue;
                    }
                    if s.scope == "global" {
                        let _ = std::fs::remove_file(&s.path);
                    } else {
                        let rel = to_posix(&s.path[ws.root_path().len()..].trim_start_matches('/'));
                        ws.remove(&rel)?;
                    }
                    return Ok(json!({ "deleted": s.id }));
                }
                Err(NexusError::new(codes::E_TOOL, format!("Skill not found: {id}")))
            }
            other => Err(NexusError::new(
                codes::E_METHOD,
                format!("tool `{other}` is not ported to the Rust core"),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_output_caps_large_text() {
        let small = "ok".to_string();
        assert_eq!(truncate_output(&small), "ok");
        let big = "x".repeat(MAX_PROCESS_OUTPUT + 100);
        let out = truncate_output(&big);
        assert!(out.len() <= MAX_PROCESS_OUTPUT + 80);
        assert!(out.contains("đã cắt"));
    }

    #[test]
    fn approval_state_resolve_flow() {
        let mut state = crate::agent::ApprovalState::default();
        state.pending.insert("apr-1".to_string(), ("task-1".to_string(), "write_file".to_string()));
        state.results.insert("apr-1".to_string(), true);
        assert!(state.results.remove("apr-1").unwrap());
        assert!(state.pending.remove("apr-1").is_some());
        state.always.insert("write_file".to_string());
        assert!(state.always.contains("write_file"));
    }

    #[test]
    fn registry_has_no_browser_tools() {
        let reg = Registry::new(":memory:", "/tmp", crate::events::EventBus::new());
        let names: Vec<String> = reg
            .list()
            .iter()
            .map(|e| json_str(e, "name", ""))
            .collect();
        assert!(!names.iter().any(|n| n.starts_with("browser_")));
        assert!(names.contains(&"read_file".to_string()));
    }
}
