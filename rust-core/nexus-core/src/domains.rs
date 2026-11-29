//! Domain engine (port of `packages/core/src/domain/*` and `domains/*`).
//!
//! Pure data + deterministic logic. JSON shapes mirror the TypeScript core so
//! the JSON-RPC surface stays byte-compatible.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use regex::Regex;
use serde_json::{json, Map, Value};

use crate::errors::{codes, CoreResult, NexusError};
use crate::process::run_process;
use crate::store::Store;
use crate::util::{
    basename, file_exists, home_dir, is_directory, json_bool, json_str, now_ms, path_join, to_lower,
    trim, write_file_atomic,
};

/* ------------------------------------------------------------------- types */

pub type Json = Value;
pub type Platform = String;
pub type Availability = String;
pub type ToolAvailability = Value;
pub type ToolMetadata = Value;
pub type EnvironmentSnapshot = Value;
pub type DomainMatch = Value;
pub type DomainContext = Value;
pub type DependencyItem = Value;
pub type DependencyPlan = Value;
pub type InstallResult = Value;
pub type ProjectInput = Value;
pub type ProjectResult = Value;
pub type CommandResult = Value;
pub type BuildResult = Value;
pub type TestResult = Value;
pub type SimulationResult = Value;
pub type DebugResult = Value;
pub type DomainReport = Value;
pub type DomainSummary = Value;

/* ----------------------------------------------------------------- helpers */

fn is_alnum(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn set_field(value: &mut Value, key: &str, field: Value) {
    if let Some(object) = value.as_object_mut() {
        object.insert(key.to_string(), field);
    }
}

fn with_artifacts(mut result: Value, artifacts: Vec<Value>) -> Value {
    set_field(&mut result, "artifacts", Value::Array(artifacts));
    result
}

fn zero_tests(mut result: Value) -> Value {
    set_field(&mut result, "passed", json!(0));
    set_field(&mut result, "failed", json!(0));
    result
}

fn as_string_vec(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

fn platforms_of(tool: &Value) -> Vec<String> {
    as_string_vec(&tool.get("supportedPlatforms").cloned().unwrap_or(Value::Null))
}

fn ctx_platform(ctx: &Value) -> String {
    ctx.pointer("/environment/platform")
        .and_then(|v| v.as_str())
        .unwrap_or("linux")
        .to_string()
}

fn ctx_root(ctx: &Value) -> Option<String> {
    match ctx.get("workspaceRoot") {
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    }
}

fn ctx_tools(ctx: &Value) -> Value {
    ctx.pointer("/environment/tools").cloned().unwrap_or(Value::Null)
}

fn avail_in(tools: &Value, executable: &str) -> bool {
    tools
        .get(executable)
        .and_then(|e| e.get("available"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn ver_in(tools: &Value, executable: &str) -> Option<String> {
    tools
        .get(executable)
        .and_then(|e| e.get("version"))
        .and_then(|v| v.as_str())
        .map(String::from)
}

fn resolve_path(p: &str) -> String {
    let path = Path::new(p);
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out.to_string_lossy().to_string()
}

fn first_line(value: &str) -> String {
    for line in value.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if !line.trim().is_empty() {
            return line.chars().take(200).collect();
        }
    }
    String::new()
}

fn extension_of(path: &str) -> String {
    let name = basename(path);
    match name.rfind('.') {
        Some(dot) => name[dot..].to_lowercase(),
        None => String::new(),
    }
}

fn read_dir_names(root: &str) -> Option<Vec<String>> {
    let entries = std::fs::read_dir(root).ok()?;
    let mut names = Vec::new();
    for entry in entries.flatten() {
        names.push(entry.file_name().to_string_lossy().to_string());
    }
    Some(names)
}

fn write_project_files(root: &str, files: &[(&str, &str)]) -> Result<Vec<String>, String> {
    let mut written = Vec::new();
    for (relative, content) in files {
        if !write_file_atomic(&path_join(root, relative), content) {
            return Err(format!("Cannot write {relative}"));
        }
        written.push(relative.to_string());
    }
    Ok(written)
}

/* ------------------------------------------------------------ capabilities */

pub fn tool_capabilities(name: &str) -> &'static [&'static str] {
    match name {
        "read_file" => &["file-io", "analysis"],
        "read_multiple_files" => &["file-io", "analysis"],
        "write_file" => &["file-io", "patch"],
        "edit_file" => &["file-io", "patch"],
        "apply_patch" => &["file-io", "patch"],
        "copy_file" => &["file-io"],
        "create_directory" => &["file-io"],
        "delete_file" => &["file-io"],
        "list_directory" => &["file-io", "analysis"],
        "list_files" => &["file-io", "analysis"],
        "get_file_info" => &["file-io", "analysis"],
        "repo_map" => &["analysis"],
        "code_tree" => &["analysis"],
        "search_code" => &["analysis"],
        "search_files" => &["analysis"],
        "symbol_search" => &["analysis"],
        "find_references" => &["analysis"],
        "analyze_errors" => &["analysis"],
        "inspect_package" => &["analysis"],
        "verify_changes" => &["analysis", "test"],
        "execute_command" => &["shell", "terminal"],
        "start_process" => &["shell", "terminal"],
        "stop_process" => &["shell", "terminal"],
        "get_process_output" => &["shell", "terminal"],
        "run_build" => &["build", "shell"],
        "run_tests" => &["test", "shell"],
        "install_dependencies" => &["build", "shell"],
        "git_status" => &["git", "analysis"],
        "git_diff" => &["git", "analysis"],
        "git_log" => &["git", "analysis"],
        "git_branch" => &["git"],
        "git_checkout" => &["git"],
        "git_commit" => &["git"],
        "save_memory" => &["memory"],
        "search_memory" => &["memory"],
        "delete_memory" => &["memory"],
        "memory_file_read" => &["memory"],
        "memory_file_write" => &["memory"],
        "web_search" => &["web"],
        "web_fetch" => &["web"],
        "browser_open" => &["browser", "web"],
        "delegate_task" => &["delegate"],
        "delegate_parallel" => &["delegate"],
        "subagent" => &["delegate"],
        "agent_terminal_read" => &["delegate", "terminal"],
        "agent_terminal_write" => &["delegate", "terminal"],
        "mcp_call" => &["mcp"],
        "mcp_list_servers" => &["mcp"],
        "mcp_list_tools" => &["mcp"],
        "create_skill" => &["memory"],
        "update_skill" => &["memory"],
        "delete_skill" => &["memory"],
        "list_skills" => &["memory"],
        "load_skill" => &["memory"],
        _ => &[],
    }
}

pub fn domain_capability_affinity(domain_id: &str) -> &'static [&'static str] {
    match domain_id {
        "web" => &["file-io", "patch", "shell", "build", "test", "git", "web"],
        "systems" => &["shell", "build", "test", "analysis", "git", "terminal"],
        "aiml" => &["shell", "test", "analysis", "delegate", "web"],
        "embedded" => &["shell", "build", "analysis", "terminal"],
        "database" => &["shell", "analysis", "file-io"],
        "devops" => &["shell", "build", "git", "mcp", "web"],
        "security" => &["shell", "analysis", "web", "git"],
        "game" => &["file-io", "patch", "shell", "analysis", "web"],
        "mobile" => &["shell", "build", "analysis", "terminal"],
        "desktop" => &["shell", "build", "analysis", "terminal"],
        _ => &[],
    }
}

pub trait HasName {
    fn name(&self) -> &str;
}

impl HasName for Value {
    fn name(&self) -> &str {
        self.get("name").and_then(|v| v.as_str()).unwrap_or("")
    }
}

pub fn boost_domain_tools<T: HasName>(entries: Vec<T>, domain_id: Option<&str>) -> Vec<T> {
    let domain_id = match domain_id {
        Some(id) => id,
        None => return entries,
    };
    let boost: HashSet<&str> = domain_capability_affinity(domain_id).iter().copied().collect();
    if boost.is_empty() {
        return entries;
    }
    let mut yes = Vec::new();
    let mut no = Vec::new();
    for entry in entries {
        let caps = tool_capabilities(entry.name());
        if caps.iter().any(|cap| boost.contains(cap)) {
            yes.push(entry);
        } else {
            no.push(entry);
        }
    }
    yes.extend(no);
    yes
}

/* ------------------------------------------------------------------ intent */

struct Keyword {
    kw: &'static str,
    weight: i64,
}

const KEYWORDS: &[(&str, &[Keyword])] = &[
    (
        "web",
        &[
            Keyword { kw: "react", weight: 3 },
            Keyword { kw: "vue", weight: 3 },
            Keyword { kw: "svelte", weight: 3 },
            Keyword { kw: "nextjs", weight: 3 },
            Keyword { kw: "vite", weight: 2 },
            Keyword { kw: "frontend", weight: 2 },
            Keyword { kw: "website", weight: 3 },
            Keyword { kw: "web", weight: 1 },
            Keyword { kw: "tailwind", weight: 2 },
            Keyword { kw: "css", weight: 2 },
            Keyword { kw: "html", weight: 2 },
            Keyword { kw: "component", weight: 1 },
            Keyword { kw: "npm", weight: 1 },
            Keyword { kw: "typescript", weight: 1 },
            Keyword { kw: "trang web", weight: 3 },
        ],
    ),
    (
        "systems",
        &[
            Keyword { kw: "cmake", weight: 3 },
            Keyword { kw: "c++", weight: 3 },
            Keyword { kw: "g++", weight: 3 },
            Keyword { kw: "gcc", weight: 2 },
            Keyword { kw: "rust", weight: 3 },
            Keyword { kw: "cargo", weight: 2 },
            Keyword { kw: "golang", weight: 3 },
            Keyword { kw: "go module", weight: 2 },
            Keyword { kw: "makefile", weight: 3 },
            Keyword { kw: "biên dịch", weight: 3 },
            Keyword { kw: "compile", weight: 1 },
            Keyword { kw: "toolchain", weight: 1 },
            Keyword { kw: "gdb", weight: 2 },
            Keyword { kw: "ninja", weight: 2 },
        ],
    ),
    (
        "aiml",
        &[
            Keyword { kw: "torch", weight: 3 },
            Keyword { kw: "pytorch", weight: 3 },
            Keyword { kw: "tensorflow", weight: 3 },
            Keyword { kw: "transformers", weight: 3 },
            Keyword { kw: "machine learning", weight: 3 },
            Keyword { kw: "deep learning", weight: 3 },
            Keyword { kw: "neural", weight: 2 },
            Keyword { kw: "dataset", weight: 2 },
            Keyword { kw: "training", weight: 2 },
            Keyword { kw: "onnx", weight: 2 },
            Keyword { kw: "mô hình", weight: 2 },
            Keyword { kw: "huấn luyện", weight: 3 },
            Keyword { kw: "python", weight: 1 },
            Keyword { kw: "scikit", weight: 2 },
            Keyword { kw: "notebook", weight: 1 },
            Keyword { kw: "ipynb", weight: 2 },
        ],
    ),
    (
        "embedded",
        &[
            Keyword { kw: "arduino", weight: 3 },
            Keyword { kw: "esp32", weight: 3 },
            Keyword { kw: "stm32", weight: 3 },
            Keyword { kw: "firmware", weight: 3 },
            Keyword { kw: "platformio", weight: 3 },
            Keyword { kw: "microcontroller", weight: 3 },
            Keyword { kw: "nhúng", weight: 3 },
            Keyword { kw: "gpio", weight: 2 },
            Keyword { kw: "mcu", weight: 2 },
            Keyword { kw: "uart", weight: 2 },
            Keyword { kw: "i2c", weight: 2 },
            Keyword { kw: "spi", weight: 1 },
        ],
    ),
    (
        "database",
        &[
            Keyword { kw: "sqlite", weight: 3 },
            Keyword { kw: "postgres", weight: 3 },
            Keyword { kw: "mysql", weight: 3 },
            Keyword { kw: "mongodb", weight: 3 },
            Keyword { kw: "redis", weight: 3 },
            Keyword { kw: "sql", weight: 2 },
            Keyword { kw: "migration", weight: 2 },
            Keyword { kw: "schema", weight: 2 },
            Keyword { kw: "database", weight: 2 },
            Keyword { kw: "query", weight: 1 },
            Keyword { kw: "truy vấn", weight: 2 },
            Keyword { kw: "cơ sở dữ liệu", weight: 3 },
        ],
    ),
    (
        "devops",
        &[
            Keyword { kw: "docker", weight: 3 },
            Keyword { kw: "kubernetes", weight: 3 },
            Keyword { kw: "k8s", weight: 3 },
            Keyword { kw: "terraform", weight: 3 },
            Keyword { kw: "ansible", weight: 3 },
            Keyword { kw: "dockerfile", weight: 3 },
            Keyword { kw: "compose", weight: 2 },
            Keyword { kw: "ci/cd", weight: 3 },
            Keyword { kw: "pipeline", weight: 2 },
            Keyword { kw: "deploy", weight: 1 },
            Keyword { kw: "helm", weight: 2 },
            Keyword { kw: "container", weight: 2 },
            Keyword { kw: "triển khai", weight: 2 },
        ],
    ),
    (
        "security",
        &[
            Keyword { kw: "nmap", weight: 3 },
            Keyword { kw: "vulnerab", weight: 2 },
            Keyword { kw: "sast", weight: 3 },
            Keyword { kw: "security", weight: 2 },
            Keyword { kw: "pentest", weight: 3 },
            Keyword { kw: "bảo mật", weight: 3 },
            Keyword { kw: "secret scan", weight: 3 },
            Keyword { kw: "xss", weight: 2 },
            Keyword { kw: "csrf", weight: 2 },
            Keyword { kw: "audit", weight: 1 },
            Keyword { kw: "trivy", weight: 3 },
            Keyword { kw: "semgrep", weight: 3 },
        ],
    ),
    (
        "game",
        &[
            Keyword { kw: "godot", weight: 3 },
            Keyword { kw: "unity", weight: 3 },
            Keyword { kw: "unreal", weight: 3 },
            Keyword { kw: "blender", weight: 2 },
            Keyword { kw: "game", weight: 2 },
            Keyword { kw: "trò chơi", weight: 3 },
            Keyword { kw: "sprite", weight: 2 },
            Keyword { kw: "scene", weight: 1 },
            Keyword { kw: "gameplay", weight: 2 },
        ],
    ),
    (
        "mobile",
        &[
            Keyword { kw: "android", weight: 3 },
            Keyword { kw: "flutter", weight: 3 },
            Keyword { kw: "kotlin", weight: 3 },
            Keyword { kw: "swift", weight: 3 },
            Keyword { kw: "ios", weight: 2 },
            Keyword { kw: "apk", weight: 3 },
            Keyword { kw: "mobile", weight: 2 },
            Keyword { kw: "adb", weight: 3 },
            Keyword { kw: "điện thoại", weight: 2 },
        ],
    ),
    (
        "desktop",
        &[
            Keyword { kw: "qt", weight: 3 },
            Keyword { kw: "electron", weight: 3 },
            Keyword { kw: "qwidgets", weight: 3 },
            Keyword { kw: "gtk", weight: 2 },
            Keyword { kw: "desktop", weight: 2 },
            Keyword { kw: "native app", weight: 2 },
            Keyword { kw: "ứng dụng desktop", weight: 3 },
            Keyword { kw: "qmake", weight: 2 },
        ],
    ),
];

const MARKER_MAP: &[(&str, &str)] = &[
    ("package.json", "web"),
    ("vite.config.ts", "web"),
    ("vite.config.js", "web"),
    ("index.html", "web"),
    ("pnpm-lock.yaml", "web"),
    ("CMakeLists.txt", "systems"),
    ("Makefile", "systems"),
    ("Cargo.toml", "systems"),
    ("go.mod", "systems"),
    ("pom.xml", "systems"),
    ("pyproject.toml", "aiml"),
    ("requirements.txt", "aiml"),
    ("environment.yml", "aiml"),
    ("setup.py", "aiml"),
    ("platformio.ini", "embedded"),
    ("schema.sql", "database"),
    ("migrations", "database"),
    ("prisma", "database"),
    ("Dockerfile", "devops"),
    ("docker-compose.yml", "devops"),
    ("compose.yaml", "devops"),
    (".github/workflows", "devops"),
    ("Jenkinsfile", "devops"),
    ("semgrep.yml", "security"),
    ("trivy.yaml", "security"),
    ("SECURITY.md", "security"),
    ("project.godot", "game"),
    ("AndroidManifest.xml", "mobile"),
    ("pubspec.yaml", "mobile"),
];

const SUFFIX_MAP: &[(&str, &str)] = &[
    (".ipynb", "aiml"),
    (".ino", "embedded"),
    (".tscn", "game"),
    (".gd", "game"),
    (".pro", "desktop"),
    (".ui", "desktop"),
];

fn marker_map_domain(name: &str) -> Option<&'static str> {
    MARKER_MAP
        .iter()
        .find(|(marker, _)| *marker == name)
        .map(|(_, domain)| *domain)
}

fn suffix_map_domain(suffix: &str) -> Option<&'static str> {
    SUFFIX_MAP
        .iter()
        .find(|(entry, _)| *entry == suffix)
        .map(|(_, domain)| *domain)
}

fn suffix_of(name: &str) -> String {
    match name.rfind('.') {
        Some(dot) => name[dot..].to_lowercase(),
        None => String::new(),
    }
}

fn domain_of_marker(marker: &str) -> Option<&'static str> {
    if let Some(domain) = marker_map_domain(marker) {
        return Some(domain);
    }
    suffix_map_domain(&suffix_of(marker))
}

fn count_occurrences(haystack: &str, needle: &str) -> i64 {
    let haystack = to_lower(haystack);
    let needle = to_lower(needle);
    let h: Vec<char> = haystack.chars().collect();
    let n: Vec<char> = needle.chars().collect();
    if n.is_empty() {
        return 0;
    }
    let mut count = 0i64;
    let mut search = 0usize;
    while search < h.len() {
        let mut matched = false;
        let mut s = search;
        while s < h.len() {
            let candidates: Vec<usize> = if s == 0 {
                let mut list = vec![0usize];
                if !is_alnum(h[0]) {
                    list.push(1);
                }
                list
            } else if !is_alnum(h[s]) {
                vec![s + 1]
            } else {
                s += 1;
                continue;
            };
            let mut done = false;
            for ns in candidates {
                if ns + n.len() <= h.len() && h[ns..ns + n.len()] == n[..] {
                    let after = ns + n.len();
                    if after >= h.len() || !is_alnum(h[after]) {
                        count += 1;
                        search = ns + n.len();
                        matched = true;
                        done = true;
                        break;
                    }
                }
            }
            if done {
                break;
            }
            s += 1;
        }
        if !matched {
            break;
        }
    }
    count
}

fn bump(
    scores: &mut Vec<(String, i64, Vec<String>)>,
    available: &Option<Vec<String>>,
    domain: &str,
    weight: i64,
    hit: &str,
) {
    if let Some(list) = available {
        if !list.iter().any(|d| d == domain) {
            return;
        }
    }
    if let Some(entry) = scores.iter_mut().find(|entry| entry.0 == domain) {
        entry.1 += weight;
        if !entry.2.iter().any(|h| h == hit) {
            entry.2.push(hit.to_string());
        }
    } else {
        scores.push((domain.to_string(), weight, vec![hit.to_string()]));
    }
}

fn sort_matches(matches: &mut Vec<Value>) {
    matches.sort_by(|a, b| {
        let ca = a.get("confidence").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let cb = b.get("confidence").and_then(|v| v.as_f64()).unwrap_or(0.0);
        cb.partial_cmp(&ca)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                a.get("domainId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .cmp(b.get("domainId").and_then(|v| v.as_str()).unwrap_or(""))
            })
    });
    matches.truncate(3);
}

pub fn collect_markers(root: &str) -> Vec<String> {
    let mut markers = Vec::new();
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(_) => return Vec::new(),
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if marker_map_domain(&name).is_some() {
            markers.push(name);
            continue;
        }
        if suffix_map_domain(&suffix_of(&name)).is_some() {
            markers.push(name.clone());
        }
        if name == ".github"
            && is_directory(&path_join(&path_join(root, ".github"), "workflows"))
        {
            markers.push(".github/workflows".to_string());
        }
    }
    if file_exists(&format!("{root}/src/main/AndroidManifest.xml")) {
        markers.push("AndroidManifest.xml".to_string());
    }
    markers
}

pub fn classify_prompt_intent(input: &Value) -> Vec<Value> {
    let prompt = to_lower(&json_str(input, "prompt", ""));
    let available: Option<Vec<String>> = input
        .get("availableDomainIds")
        .and_then(|v| v.as_array())
        .map(|v| as_string_vec(&Value::Array(v.clone())));
    let markers = input
        .get("markers")
        .and_then(|v| v.as_array())
        .map(|v| as_string_vec(&Value::Array(v.clone())))
        .unwrap_or_default();

    let mut scores: Vec<(String, i64, Vec<String>)> = Vec::new();
    for (domain, keywords) in KEYWORDS {
        for keyword in keywords.iter() {
            let hits = count_occurrences(&prompt, keyword.kw);
            if hits > 0 {
                bump(&mut scores, &available, domain, keyword.weight * hits, keyword.kw);
            }
        }
    }
    for marker in &markers {
        if let Some(domain) = domain_of_marker(marker) {
            bump(&mut scores, &available, domain, 2, &format!("marker:{marker}"));
        }
    }

    let mut matches = Vec::new();
    for (domain_id, score, hits) in scores {
        if score <= 0 {
            continue;
        }
        let confidence = 0.95_f64.min(round2(0.35 + 0.12 * score as f64));
        let reasons: Vec<Value> = hits.iter().take(6).map(|h| json!(h)).collect();
        matches.push(json!({ "domainId": domain_id, "confidence": confidence, "reasons": reasons }));
    }
    sort_matches(&mut matches);
    matches
}

/* ------------------------------------------------------------ intent_model */

const SYSTEM_PROMPT: &str = "Bạn là bộ phân loại ý định phát triển phần mềm. Cho prompt của người dùng và danh sách domain hợp lệ, chọn tối đa 3 domain phù hợp nhất. Chỉ trả về JSON là mảng, không thêm bất kỳ chữ nào khác. Mỗi phần tử: {\"domainId\": string, \"confidence\": number trong khoảng 0..1, \"reasons\": string[]}. reasons là các từ khóa hoặc bằng chứng ngắn gọn. Nếu không có domain nào phù hợp, trả về [].";

fn clamp_confidence(value: &Value) -> f64 {
    let parsed = match value {
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => s.trim().parse::<f64>().unwrap_or(f64::NAN),
        Value::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Value::Null => 0.0,
        _ => f64::NAN,
    };
    if !parsed.is_finite() {
        return 0.0;
    }
    if parsed <= 0.0 {
        return 0.0;
    }
    if parsed > 0.95 {
        return 0.95;
    }
    round2(parsed)
}

fn extract_json_array(raw: &str) -> Option<Vec<Value>> {
    let fenced = Regex::new(r"(?is)```(?:json)?\s*([\s\S]*?)```")
        .ok()
        .and_then(|re| re.captures(raw))
        .and_then(|caps| caps.get(1))
        .map(|m| m.as_str().to_string());
    let text = fenced.unwrap_or_else(|| raw.to_string());
    let start = text.find('[')?;
    let end = text.rfind(']')?;
    if end <= start {
        return None;
    }
    match serde_json::from_str::<Value>(&text[start..=end]) {
        Ok(Value::Array(items)) => Some(items),
        _ => None,
    }
}

pub fn classify_with_model<F>(input: &Value, run: F) -> CoreResult<Option<Vec<Value>>>
where
    F: Fn(&str, &str) -> CoreResult<String>,
{
    let domain_ids = input
        .get("domainIds")
        .and_then(|v| v.as_array())
        .map(|v| as_string_vec(&Value::Array(v.clone())))
        .unwrap_or_default();
    let available: HashSet<String> = domain_ids.iter().cloned().collect();
    let prompt = json_str(input, "prompt", "");
    let markers = input
        .get("markers")
        .and_then(|v| v.as_array())
        .map(|v| as_string_vec(&Value::Array(v.clone())))
        .unwrap_or_default();
    let user = json!({ "prompt": prompt, "markers": markers, "domains": domain_ids }).to_string();

    let raw = match run(SYSTEM_PROMPT, &user) {
        Ok(raw) => raw,
        Err(_) => return Ok(None),
    };
    let items = match extract_json_array(&raw) {
        Some(items) => items,
        None => return Ok(None),
    };

    let mut matches = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for item in items {
        if !item.is_object() {
            continue;
        }
        let domain_id = json_str(&item, "domainId", "");
        if domain_id.is_empty() || !available.contains(&domain_id) || seen.contains(&domain_id) {
            continue;
        }
        seen.push(domain_id.clone());
        let reasons: Vec<Value> = item
            .get("reasons")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter(|r| r.is_string()).cloned().collect())
            .unwrap_or_default();
        let reasons: Vec<Value> = reasons.into_iter().take(6).collect();
        let confidence = clamp_confidence(item.get("confidence").unwrap_or(&Value::Null));
        matches.push(json!({ "domainId": domain_id, "confidence": confidence, "reasons": reasons }));
    }
    sort_matches(&mut matches);
    Ok(Some(matches))
}

/* ---------------------------------------------------------------- rollback */

fn parse_single_install(command: &str) -> Option<(String, String)> {
    if command.contains(';') || command.contains('&') || command.contains('|') || command.contains('`')
    {
        return None;
    }
    let package_re = Regex::new(r"(?i)^[a-z0-9][a-z0-9_.+/-]*$").ok()?;
    let managers_re = Regex::new(
        r"(?i)^(?:apt|apt-get|dnf|yum|pacman|brew|zypper|cargo|npm|pip|python|python3|uv)$",
    )
    .ok()?;
    let tokens: Vec<&str> = command.trim().split_whitespace().collect();
    let head = tokens.first().copied().unwrap_or("");
    if !managers_re.is_match(head) {
        return None;
    }
    let mut index = 1usize;
    let mut manager = head.to_string();
    if (head == "python" || head == "python3")
        && tokens.get(1).copied() == Some("-m")
        && tokens.get(2).copied() == Some("pip")
    {
        manager = "python-pip".to_string();
        index = 3;
    } else if head == "pip" {
        manager = "python-pip".to_string();
    } else if head == "uv" && tokens.get(1).copied() == Some("pip") {
        manager = "uv".to_string();
        index = 2;
    }

    let verb = tokens.get(index).copied().unwrap_or("");
    if manager == "pacman" {
        if verb != "-S" {
            return None;
        }
        index += 1;
    } else if verb != "install" {
        return None;
    } else {
        index += 1;
    }

    let mut packages: Vec<&str> = Vec::new();
    while index < tokens.len() {
        let token = tokens[index];
        if token.starts_with('-') {
            index += 1;
            continue;
        }
        if !package_re.is_match(token) {
            return None;
        }
        packages.push(token);
        index += 1;
    }
    if packages.len() != 1 {
        return None;
    }
    Some((manager, packages[0].to_string()))
}

pub fn derive_rollback_command(install_command: Option<&str>) -> Option<String> {
    let install_command = install_command?;
    let (manager, pkg) = parse_single_install(install_command.trim())?;
    let command = match manager.as_str() {
        "apt" | "apt-get" => format!("apt-get remove -y {pkg}"),
        "python-pip" => format!("python3 -m pip uninstall -y {pkg}"),
        "uv" => format!("uv pip uninstall {pkg}"),
        "cargo" => format!("cargo uninstall {pkg}"),
        "dnf" | "yum" => format!("dnf remove -y {pkg}"),
        "pacman" => format!("pacman -R {pkg}"),
        "brew" => format!("brew uninstall {pkg}"),
        "zypper" => format!("zypper remove -y {pkg}"),
        "npm" => format!("npm uninstall -g {pkg}"),
        _ => return None,
    };
    Some(command)
}

/* ------------------------------------------------------------------ runner */

const MAX_OUTPUT: usize = 200_000;

pub fn shell_argv(command: &str) -> Vec<String> {
    if std::env::consts::OS == "windows" {
        let comspec = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".to_string());
        vec![
            comspec,
            "/d".to_string(),
            "/s".to_string(),
            "/c".to_string(),
            command.to_string(),
        ]
    } else {
        vec!["/bin/bash".to_string(), "-lc".to_string(), command.to_string()]
    }
}

pub fn run_command(command: &str, cwd: &str, timeout_ms: u64) -> CoreResult<Value> {
    if trim(command).is_empty() {
        return Err(NexusError::new(codes::E_VALIDATION, "Command is required"));
    }
    let started = now_ms();
    let result = run_process(&shell_argv(command), cwd, timeout_ms, &[]);
    let mut output = result.out.clone();
    if !result.err.is_empty() {
        output.push('\n');
        output.push_str(&result.err);
    }
    let output: String = output.chars().take(MAX_OUTPUT).collect();
    let duration = (now_ms() - started) as i64;
    Ok(json!({
        "ok": result.code == 0 && !result.timed_out,
        "command": command,
        "exitCode": result.code,
        "output": output,
        "durationMs": duration,
        "timedOut": result.timed_out,
    }))
}

pub fn count_tests(output: &str) -> (i64, i64) {
    if let Ok(re) = Regex::new(r"(?i)tests passed, ([0-9]+) tests failed out of ([0-9]+)") {
        if let Some(caps) = re.captures(output) {
            let failed = caps
                .get(1)
                .and_then(|m| m.as_str().parse::<i64>().ok())
                .unwrap_or(0);
            let total = caps
                .get(2)
                .and_then(|m| m.as_str().parse::<i64>().ok())
                .unwrap_or(0);
            return (total - failed, failed);
        }
    }
    let suite_re = Regex::new(r"(?i)Test Suites?:|Suites:").unwrap();
    let line_re = Regex::new(r"(?i)\b\d+\s+(?:passed|failed)\b").unwrap();
    let mut summary: Option<&str> = None;
    for line in output.split('\n').rev() {
        if suite_re.is_match(line) {
            continue;
        }
        if line_re.is_match(line) {
            summary = Some(line);
            break;
        }
    }
    if let Some(line) = summary {
        let passed_re = Regex::new(r"(?i)(\d+)\s+passed").unwrap();
        let failed_re = Regex::new(r"(?i)(\d+)\s+failed").unwrap();
        let passed = passed_re
            .captures(line)
            .and_then(|c| c.get(1))
            .and_then(|m| m.as_str().parse::<i64>().ok())
            .unwrap_or(0);
        let failed = failed_re
            .captures(line)
            .and_then(|c| c.get(1))
            .and_then(|m| m.as_str().parse::<i64>().ok())
            .unwrap_or(0);
        return (passed, failed);
    }
    let passed_re = Regex::new(r"(?i)(?:# pass|PASS)\s*:?\s*([0-9]+)").unwrap();
    let failed_re = Regex::new(r"(?i)(?:# fail|FAIL)\s*:?\s*([0-9]+)").unwrap();
    let passed = passed_re
        .captures(output)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<i64>().ok())
        .unwrap_or(0);
    let failed = failed_re
        .captures(output)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<i64>().ok())
        .unwrap_or(0);
    (passed, failed)
}

/* ------------------------------------------------------------- environment */

fn current_platform() -> String {
    match std::env::consts::OS {
        "macos" => "darwin".to_string(),
        "windows" => "win32".to_string(),
        _ => "linux".to_string(),
    }
}

pub struct EnvironmentManager {
    cache: Option<Value>,
    cache_ms: i64,
}

impl EnvironmentManager {
    pub fn new(cache_ms: i64) -> Self {
        Self {
            cache: None,
            cache_ms,
        }
    }

    pub fn snapshot(&mut self, tool_ids: &[String], force: bool) -> CoreResult<Value> {
        let now = now_ms() as i64;
        if !force {
            if let Some(cache) = &self.cache {
                let detected = cache.get("detectedAt").and_then(|v| v.as_i64()).unwrap_or(0);
                let has_all = tool_ids
                    .iter()
                    .all(|id| cache.get("tools").and_then(|t| t.get(id)).is_some());
                if now - detected < self.cache_ms && has_all {
                    return Ok(cache.clone());
                }
            }
        }
        let platform = current_platform();
        let arch = std::env::consts::ARCH.to_string();
        let node_version = String::new();
        let shell = std::env::var("SHELL").unwrap_or_default();
        let path_entries: Vec<Value> = std::env::var("PATH")
            .unwrap_or_default()
            .split(':')
            .filter(|entry| !entry.is_empty())
            .map(|entry| json!(entry))
            .collect();

        let mut tools: Map<String, Value> = match self
            .cache
            .as_ref()
            .and_then(|c| c.get("tools"))
            .and_then(|t| t.as_object())
            .cloned()
        {
            Some(map) => map,
            None => Map::new(),
        };
        let executable_re = Regex::new(r"^[a-zA-Z0-9_.+-]+$").unwrap();
        let mut seen: Vec<String> = Vec::new();
        for id in tool_ids {
            if seen.contains(id) {
                continue;
            }
            seen.push(id.clone());
            if !executable_re.is_match(id) {
                continue;
            }
            tools.insert(id.clone(), probe(id, &platform));
        }

        let snapshot = json!({
            "platform": platform,
            "arch": arch,
            "nodeVersion": node_version,
            "shell": shell,
            "pathEntries": path_entries,
            "tools": Value::Object(tools),
            "detectedAt": now,
        });
        self.cache = Some(snapshot.clone());
        Ok(snapshot)
    }

    pub fn decorate(&self, tools: &[Value], snapshot: &Value) -> Vec<Value> {
        let platform = json_str(snapshot, "platform", "linux");
        let snapshot_tools = snapshot.get("tools").cloned().unwrap_or(Value::Null);
        tools
            .iter()
            .map(|tool| {
                let executable = json_str(tool, "executable", "");
                let supported = platforms_of(tool).iter().any(|p| *p == platform);
                let available = avail_in(&snapshot_tools, &executable);
                let availability = if !supported || !available {
                    "missing"
                } else {
                    "available"
                };
                let version = ver_in(&snapshot_tools, &executable);
                let mut decorated = tool.clone();
                set_field(&mut decorated, "availability", json!(availability));
                set_field(&mut decorated, "version", json!(version));
                decorated
            })
            .collect()
    }
}

fn probe(executable: &str, platform: &str) -> Value {
    let checked_at = now_ms() as i64;
    if platform == "win32" {
        return json!({ "available": false, "version": null, "path": null, "checkedAt": checked_at });
    }
    let located = run_process(
        &[
            "/bin/sh".to_string(),
            "-c".to_string(),
            format!("command -v {executable}"),
        ],
        "",
        3000,
        &[],
    );
    if located.code != 0 || trim(&located.out).is_empty() {
        return json!({ "available": false, "version": null, "path": null, "checkedAt": checked_at });
    }
    let path = first_line(&located.out);
    let version_run = run_process(
        &[executable.to_string(), "--version".to_string()],
        "",
        4000,
        &[],
    );
    let version = if version_run.code == 0 {
        Some(first_line(&format!("{}{}", version_run.out, version_run.err)))
    } else {
        None
    };
    json!({ "available": true, "version": version, "path": path, "checkedAt": checked_at })
}

/* --------------------------------------------------------------- artifacts */

#[derive(Default)]
pub struct ArtifactManager {
    reports: HashMap<String, Value>,
    artifacts: HashMap<String, Vec<Value>>,
}

impl ArtifactManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn put_report(&mut self, key: &str, report: Value) {
        self.reports.insert(key.to_string(), report);
    }

    pub fn report(&self, key: &str) -> Option<Value> {
        self.reports.get(key).cloned()
    }

    pub fn add_artifacts(&mut self, key: &str, paths: &[String]) {
        let list = self.artifacts.entry(key.to_string()).or_default();
        for path in paths {
            if !list.iter().any(|entry| json_str(entry, "path", "") == *path) {
                list.push(json!({ "path": path, "createdAt": now_ms() as i64 }));
            }
        }
    }

    pub fn list_artifacts(&self, key: &str) -> Vec<Value> {
        self.artifacts.get(key).cloned().unwrap_or_default()
    }
}

/* -------------------------------------------------------------------- base */

pub fn define_tool(
    id: &str,
    name: &str,
    domain: &str,
    executable: &str,
    capabilities: &[&str],
    options: Option<&Value>,
) -> Value {
    let options = options.cloned().unwrap_or(Value::Null);
    let install_command = options
        .get("installCommand")
        .and_then(|v| v.as_str())
        .map(String::from);
    let supported_platforms: Vec<Value> =
        match options.get("supportedPlatforms").and_then(|v| v.as_array()) {
            Some(list) => list.clone(),
            None => vec![json!("linux"), json!("darwin"), json!("win32")],
        };
    let description = options
        .get("description")
        .and_then(|v| v.as_str())
        .map(String::from)
        .unwrap_or_else(|| format!("{name} tool for {domain} development"));
    let dependencies = options
        .get("dependencies")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let installation_guide = options
        .get("installationGuide")
        .and_then(|v| v.as_str())
        .map(String::from)
        .unwrap_or_else(|| "Install from the official package source".to_string());
    let permissions = options
        .get("permissions")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_else(|| vec![json!("exec")]);
    let health_check = options
        .get("healthCheck")
        .and_then(|v| v.as_str())
        .map(String::from)
        .unwrap_or_else(|| format!("{executable} --version"));
    let rollback_command = match options.get("rollbackCommand").and_then(|v| v.as_str()) {
        Some(value) => Some(value.to_string()),
        None => derive_rollback_command(install_command.as_deref()),
    };
    let requires_root = json_bool(&options, "requiresRoot", false);
    let capabilities: Vec<Value> = capabilities.iter().map(|c| json!(c)).collect();
    json!({
        "id": id,
        "name": name,
        "domain": domain,
        "description": description,
        "executable": executable,
        "version": Value::Null,
        "supportedPlatforms": supported_platforms,
        "dependencies": dependencies,
        "installationGuide": installation_guide,
        "capabilities": capabilities,
        "availability": "unknown",
        "permissions": permissions,
        "healthCheck": health_check,
        "installCommand": install_command,
        "rollbackCommand": rollback_command,
        "requiresRoot": requires_root,
    })
}

fn make_plan(id: &str, tools: &[Value], ctx: &Value) -> Value {
    let platform = ctx_platform(ctx);
    let tools_map = ctx_tools(ctx);
    let mut items = Vec::new();
    let mut missing: Vec<Value> = Vec::new();
    for tool in tools {
        let executable = json_str(tool, "executable", "");
        let available = avail_in(&tools_map, &executable);
        let version = ver_in(&tools_map, &executable);
        let permissions = tool
            .get("permissions")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let risk = if permissions.iter().any(|p| p.as_str() == Some("network")) {
            "network"
        } else {
            "exec"
        };
        if !available {
            missing.push(json!(json_str(tool, "id", "")));
        }
        items.push(json!({
            "toolId": json_str(tool, "id", ""),
            "name": json_str(tool, "name", ""),
            "domain": json_str(tool, "domain", ""),
            "available": available,
            "version": version,
            "installCommand": tool.get("installCommand").cloned().unwrap_or(Value::Null),
            "requiresRoot": json_bool(tool, "requiresRoot", false),
            "source": json_str(tool, "installationGuide", ""),
            "risk": risk,
            "healthCheck": tool.get("healthCheck").cloned().unwrap_or(Value::Null),
        }));
    }
    let unsupported: Vec<Value> = tools
        .iter()
        .filter(|tool| !platforms_of(tool).iter().any(|p| *p == platform))
        .map(|tool| json!(json_str(tool, "id", "")))
        .collect();
    json!({
        "domainId": id,
        "platform": platform,
        "items": items,
        "missing": missing,
        "unsupported": unsupported,
        "createdAt": now_ms() as i64,
    })
}

fn unique_capabilities(tools: &[Value]) -> Vec<Value> {
    let mut capabilities: Vec<Value> = Vec::new();
    for tool in tools {
        if let Some(list) = tool.get("capabilities").and_then(|v| v.as_array()) {
            for cap in list {
                if !capabilities.contains(cap) {
                    capabilities.push(cap.clone());
                }
            }
        }
    }
    capabilities
}

pub trait DomainModule {
    fn id(&self) -> String;
    fn label(&self) -> String;
    fn description(&self) -> String;
    fn platforms(&self) -> Vec<String>;
    fn tools(&self) -> Vec<Value>;

    fn detect(&self, _context: &Value) -> Vec<Value> {
        Vec::new()
    }

    fn plan(&self, context: &Value) -> Value {
        make_plan(&self.id(), &self.tools(), context)
    }

    fn create_project(&self, _context: &Value, _input: &Value) -> Value {
        json!({
            "ok": false,
            "reason": format!("{} has no project generator", self.id()),
            "path": "",
            "files": [],
        })
    }

    fn build(&self, _context: &Value, _input: &Value) -> CoreResult<Value> {
        Ok(json!({
            "ok": false,
            "command": "",
            "exitCode": -1,
            "output": "",
            "durationMs": 0,
            "timedOut": false,
            "artifacts": [],
            "reason": format!("{} has no build adapter", self.id()),
        }))
    }

    fn test(&self, _context: &Value, _input: &Value) -> CoreResult<Value> {
        Ok(json!({
            "ok": false,
            "command": "",
            "exitCode": -1,
            "output": "",
            "durationMs": 0,
            "timedOut": false,
            "passed": 0,
            "failed": 0,
            "reason": format!("{} has no test adapter", self.id()),
        }))
    }

    fn simulate(&self, _context: &Value, _input: &Value) -> CoreResult<Value> {
        Ok(json!({
            "ok": false,
            "simulator": "none",
            "reason": format!("{} has no simulation adapter", self.id()),
        }))
    }

    fn debug(&self, _context: &Value, _input: &Value) -> CoreResult<Value> {
        Ok(json!({
            "ok": false,
            "adapter": "none",
            "reason": format!("{} has no debug adapter", self.id()),
        }))
    }

    fn report(&self, _context: &Value) -> Value {
        let tools = self.tools();
        json!({
            "domainId": self.id(),
            "generatedAt": now_ms() as i64,
            "tools": tools,
            "capabilities": unique_capabilities(&self.tools()),
            "notes": [],
        })
    }

    fn summary(&self) -> Value {
        let tools = self.tools();
        json!({
            "id": self.id(),
            "label": self.label(),
            "description": self.description(),
            "platforms": self.platforms(),
            "toolCount": tools.len(),
            "capabilities": unique_capabilities(&tools),
        })
    }
}

/* -------------------------------------------------------------- dependency */

pub struct DependencyManager {
    store: Store,
    environment: EnvironmentManager,
}

impl DependencyManager {
    pub fn new(store: Store, environment: EnvironmentManager) -> Self {
        Self { store, environment }
    }

    pub fn plan(&self, domain: &dyn DomainModule, context: &Value) -> Value {
        make_plan(&domain.id(), &domain.tools(), context)
    }

    pub fn install(
        &mut self,
        domain: &dyn DomainModule,
        tool_ids: &[String],
        approved: bool,
        context: &Value,
    ) -> CoreResult<Vec<Value>> {
        let tools = domain.tools();
        let platform = ctx_platform(context);
        let context_tools = ctx_tools(context);
        let mut results = Vec::new();
        for id in tool_ids {
            let tool = match tools.iter().find(|entry| json_str(entry, "id", "") == *id) {
                Some(tool) => tool.clone(),
                None => {
                    results.push(json!({
                        "ok": false,
                        "toolId": id,
                        "reason": "Tool does not belong to this domain",
                        "verified": false,
                        "rollbackCommand": null,
                    }));
                    continue;
                }
            };
            let executable = json_str(&tool, "executable", "");
            if avail_in(&context_tools, &executable) {
                results.push(json!({
                    "ok": true,
                    "toolId": id,
                    "reason": "already-installed",
                    "verified": true,
                    "rollbackCommand": null,
                }));
                continue;
            }
            if !approved {
                results.push(json!({
                    "ok": false,
                    "toolId": id,
                    "reason": "requires-approval",
                    "verified": false,
                    "rollbackCommand": null,
                }));
                continue;
            }
            if !platforms_of(&tool).iter().any(|p| *p == platform) {
                results.push(json!({
                    "ok": false,
                    "toolId": id,
                    "reason": "unsupported-platform",
                    "verified": false,
                    "rollbackCommand": null,
                }));
                continue;
            }
            let install_command = match tool.get("installCommand").and_then(|v| v.as_str()) {
                Some(command) => command.to_string(),
                None => {
                    results.push(json!({
                        "ok": false,
                        "toolId": id,
                        "reason": "no-install-command",
                        "verified": false,
                        "rollbackCommand": null,
                    }));
                    continue;
                }
            };
            if json_bool(&tool, "requiresRoot", false) {
                let manual_rollback = tool
                    .get("rollbackCommand")
                    .and_then(|v| v.as_str())
                    .map(String::from)
                    .or_else(|| derive_rollback_command(Some(&install_command)));
                let event = self.store.dependency_event_add(&json!({
                    "domainId": domain.id(),
                    "toolId": id,
                    "action": "manual-required",
                    "ok": false,
                    "detail": {
                        "command": install_command,
                        "reason": "requires-root",
                        "rollbackCommand": manual_rollback,
                    },
                }))?;
                results.push(json!({
                    "ok": false,
                    "toolId": id,
                    "reason": "requires-root",
                    "verified": false,
                    "manualCommand": install_command,
                    "rollbackCommand": null,
                    "eventId": event.get("id").cloned().unwrap_or(Value::Null),
                }));
                continue;
            }

            let run = run_command(&install_command, "", 840_000)?;
            let refreshed = self.environment.snapshot(&[executable.clone()], true)?;
            let refreshed_tools = refreshed.get("tools").cloned().unwrap_or(Value::Null);
            let verified = avail_in(&refreshed_tools, &executable);
            let rollback_command = tool
                .get("rollbackCommand")
                .and_then(|v| v.as_str())
                .map(String::from)
                .or_else(|| derive_rollback_command(Some(&install_command)));

            let mut reason: Option<String> = None;
            let mut rolled_back = false;
            let mut rollback_ok: Option<bool> = None;
            if !verified && rollback_command.is_some() {
                let rollback_command = rollback_command.clone().unwrap();
                let rollback = run_command(&rollback_command, "", 300_000)?;
                rolled_back = true;
                rollback_ok = Some(rollback.get("ok").and_then(|v| v.as_bool()).unwrap_or(false));
                let output: String = json_str(&rollback, "output", "").chars().take(4000).collect();
                self.store.dependency_event_add(&json!({
                    "domainId": domain.id(),
                    "toolId": id,
                    "action": "rollback",
                    "ok": rollback.get("ok").and_then(|v| v.as_bool()).unwrap_or(false),
                    "command": rollback_command,
                    "exitCode": rollback.get("exitCode").cloned().unwrap_or(Value::Null),
                    "detail": { "trigger": "verify-failed", "output": output },
                }))?;
                reason = Some(if rollback_ok == Some(true) {
                    "verify-failed-rolled-back".to_string()
                } else {
                    "verify-failed-rollback-failed".to_string()
                });
            } else if !verified {
                reason = Some("verify-failed-rollback-unavailable".to_string());
            }

            let run_ok = run.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
            let output: String = json_str(&run, "output", "").chars().take(4000).collect();
            let event = self.store.dependency_event_add(&json!({
                "domainId": domain.id(),
                "toolId": id,
                "action": "install",
                "ok": run_ok && verified,
                "command": install_command,
                "exitCode": run.get("exitCode").cloned().unwrap_or(Value::Null),
                "detail": {
                    "verified": verified,
                    "rolledBack": rolled_back,
                    "rollbackOk": rollback_ok,
                    "rollbackCommand": rollback_command,
                    "output": output,
                },
            }))?;

            let mut result = json!({
                "ok": run_ok && verified,
                "toolId": id,
                "command": install_command,
                "exitCode": run.get("exitCode").cloned().unwrap_or(Value::Null),
                "output": output,
                "verified": verified,
                "rollbackCommand": rollback_command,
            });
            if let Some(reason) = reason {
                set_field(&mut result, "reason", json!(reason));
            }
            set_field(&mut result, "eventId", event.get("id").cloned().unwrap_or(Value::Null));
            results.push(result);
        }
        Ok(results)
    }
}

/* ----------------------------------------------------------------- project */

pub struct ProjectManager;

impl ProjectManager {
    pub fn create(domain: &dyn DomainModule, context: &Value, input: &Value) -> CoreResult<Value> {
        let name_re = Regex::new(r"^[a-zA-Z0-9_-]{1,60}$").unwrap();
        let name = match input.get("name").and_then(|v| v.as_str()) {
            Some(name) => name.to_string(),
            None => format!("{}-project", domain.id()),
        };
        if !name_re.is_match(&name) {
            return Ok(json!({ "ok": false, "path": "", "files": [], "error": "Invalid project name" }));
        }
        let root = context
            .pointer("/settings/projectsRoot")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if root.is_empty() {
            return Ok(json!({
                "ok": false,
                "path": "",
                "files": [],
                "error": "No projects root configured",
            }));
        }
        let base = resolve_path(&root);
        let target = resolve_path(&path_join(&base, &name));
        if target != base && !target.starts_with(&format!("{base}/")) {
            return Ok(json!({
                "ok": false,
                "path": "",
                "files": [],
                "error": "Project path escapes projects root",
            }));
        }
        let mut merged = input.clone();
        set_field(&mut merged, "name", json!(name));
        set_field(&mut merged, "root", json!(target));
        Ok(domain.create_project(context, &merged))
    }
}

/* ------------------------------------------------------------------- build */

pub struct BuildManager {
    artifacts: ArtifactManager,
}

impl BuildManager {
    pub fn new(artifacts: ArtifactManager) -> Self {
        Self { artifacts }
    }

    pub fn run(
        &mut self,
        domain: &dyn DomainModule,
        context: &Value,
        input: &Value,
    ) -> CoreResult<Value> {
        let platform = ctx_platform(context);
        if !domain.platforms().iter().any(|p| *p == platform) {
            return Ok(json!({
                "ok": false,
                "command": "",
                "exitCode": -1,
                "output": "",
                "durationMs": 0,
                "timedOut": false,
                "artifacts": [],
                "reason": format!("Platform {platform} is not supported by {}", domain.id()),
            }));
        }
        let path = json_str(input, "path", "");
        if !file_exists(&path) {
            return Ok(json!({
                "ok": false,
                "command": "",
                "exitCode": -1,
                "output": "",
                "durationMs": 0,
                "timedOut": false,
                "artifacts": [],
                "reason": format!("Project path does not exist: {path}"),
            }));
        }
        let result = domain.build(context, input)?;
        let artifacts = as_string_vec(&result.get("artifacts").cloned().unwrap_or(Value::Null));
        self.artifacts
            .add_artifacts(&format!("{}:{}", domain.id(), path), &artifacts);
        Ok(result)
    }
}

/* -------------------------------------------------------------------- test */

pub struct TestManager;

impl TestManager {
    pub fn run(domain: &dyn DomainModule, context: &Value, input: &Value) -> CoreResult<Value> {
        let platform = ctx_platform(context);
        if !domain.platforms().iter().any(|p| *p == platform) {
            return Ok(json!({
                "ok": false,
                "command": "",
                "exitCode": -1,
                "output": "",
                "durationMs": 0,
                "timedOut": false,
                "passed": 0,
                "failed": 0,
                "reason": format!("Platform {platform} is not supported by {}", domain.id()),
            }));
        }
        let path = json_str(input, "path", "");
        if !file_exists(&path) {
            return Ok(json!({
                "ok": false,
                "command": "",
                "exitCode": -1,
                "output": "",
                "durationMs": 0,
                "timedOut": false,
                "passed": 0,
                "failed": 0,
                "reason": format!("Project path does not exist: {path}"),
            }));
        }
        let result = domain.test(context, input)?;
        let ok = result.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
        let (passed, failed) = count_tests(&json_str(&result, "output", ""));
        let passed = if passed != 0 {
            passed
        } else if ok {
            1
        } else {
            0
        };
        let failed = if failed != 0 {
            failed
        } else if ok {
            0
        } else {
            1
        };
        let mut result = result;
        set_field(&mut result, "passed", json!(passed));
        set_field(&mut result, "failed", json!(failed));
        Ok(result)
    }
}

/* ------------------------------------------------------------------- debug */

pub struct DebugManager;

impl DebugManager {
    pub fn run(domain: &dyn DomainModule, context: &Value, input: &Value) -> CoreResult<Value> {
        let platform = ctx_platform(context);
        if !domain.platforms().iter().any(|p| *p == platform) {
            return Ok(json!({
                "ok": false,
                "adapter": "none",
                "reason": format!("Platform {platform} unsupported"),
            }));
        }
        domain.debug(context, input)
    }
}

/* --------------------------------------------------------------- simulation */

pub struct SimulationManager;

impl SimulationManager {
    pub fn run(domain: &dyn DomainModule, context: &Value, input: &Value) -> CoreResult<Value> {
        let platform = ctx_platform(context);
        if !domain.platforms().iter().any(|p| *p == platform) {
            return Ok(json!({
                "ok": false,
                "simulator": "none",
                "reason": format!("Platform {platform} unsupported"),
            }));
        }
        domain.simulate(context, input)
    }
}

/* ---------------------------------------------------------------- registry */

pub struct DomainRegistry {
    domains: Vec<Box<dyn DomainModule>>,
}

impl Default for DomainRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl DomainRegistry {
    pub fn new() -> Self {
        Self { domains: Vec::new() }
    }

    pub fn register(&mut self, domain: Box<dyn DomainModule>) -> CoreResult<()> {
        let id_re = Regex::new(r"^[a-z][a-z0-9-]*$").unwrap();
        let id = domain.id();
        if !id_re.is_match(&id) {
            return Err(NexusError::new(
                codes::E_VALIDATION,
                format!("Invalid domain id: {id}"),
            ));
        }
        if self.domains.iter().any(|d| d.id() == id) {
            return Err(NexusError::new(
                codes::E_VALIDATION,
                format!("Domain already registered: {id}"),
            ));
        }
        self.domains.push(domain);
        Ok(())
    }

    pub fn get(&self, id: &str) -> Option<&dyn DomainModule> {
        self.domains
            .iter()
            .find(|domain| domain.id() == id)
            .map(|domain| domain.as_ref())
    }

    pub fn has(&self, id: &str) -> bool {
        self.domains.iter().any(|domain| domain.id() == id)
    }

    pub fn list(&self) -> Vec<&dyn DomainModule> {
        self.domains.iter().map(|domain| domain.as_ref()).collect()
    }

    pub fn summaries(&self) -> Vec<Value> {
        self.domains.iter().map(|domain| domain.summary()).collect()
    }
}

pub fn standard_domains(domains: Vec<Box<dyn DomainModule>>) -> CoreResult<DomainRegistry> {
    let mut registry = DomainRegistry::new();
    for domain in domains {
        registry.register(domain)?;
    }
    Ok(registry)
}

/* ------------------------------------------------------------- mime helpers */

fn mime_for(ext: &str) -> &'static str {
    match ext {
        ".html" => "text/html; charset=utf-8",
        ".js" => "text/javascript; charset=utf-8",
        ".mjs" => "text/javascript; charset=utf-8",
        ".css" => "text/css; charset=utf-8",
        ".json" => "application/json; charset=utf-8",
        ".svg" => "image/svg+xml",
        ".png" => "image/png",
        ".jpg" => "image/jpeg",
        ".jpeg" => "image/jpeg",
        ".gif" => "image/gif",
        ".ico" => "image/x-icon",
        ".wasm" => "application/wasm",
        ".txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn serve_once(listener: &TcpListener, root: &str) {
    if let Ok((mut stream, _)) = listener.accept() {
        let mut buffer = [0u8; 4096];
        let read = stream.read(&mut buffer).unwrap_or(0);
        let request = String::from_utf8_lossy(&buffer[..read]).to_string();
        let first = request.lines().next().unwrap_or("");
        let mut parts = first.split_whitespace();
        let _method = parts.next();
        let url = parts.next().unwrap_or("/");
        let url_path = url.split('?').next().unwrap_or("/");
        let relative = if url_path == "/" {
            "index.html".to_string()
        } else {
            url_path.trim_start_matches('/').to_string()
        };
        let root_abs = resolve_path(root);
        let target = resolve_path(&path_join(root, &relative));
        if target != root_abs && !target.starts_with(&format!("{root_abs}/")) {
            let _ = stream.write_all(
                b"HTTP/1.1 403 Forbidden\r\nContent-Length: 8\r\nConnection: close\r\n\r\nforbidden",
            );
            return;
        }
        if !file_exists(&target) {
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found",
            );
            return;
        }
        let content_type = mime_for(&extension_of(&target));
        let bytes = std::fs::read(&target).unwrap_or_default();
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            bytes.len()
        );
        let _ = stream.write_all(header.as_bytes());
        let _ = stream.write_all(&bytes);
    }
}

fn http_get(port: u16) -> Result<(i64, String, usize), String> {
    let address = format!("127.0.0.1:{port}");
    let mut stream = TcpStream::connect(&address).map_err(|e| e.to_string())?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    stream
        .write_all(b"GET / HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n")
        .map_err(|e| e.to_string())?;
    let mut buffer = Vec::new();
    stream.read_to_end(&mut buffer).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&buffer).to_string();
    let mut lines = text.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    let mut content_type = String::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if line.to_lowercase().starts_with("content-type:") {
            content_type = line[line.find(':').map(|i| i + 1).unwrap_or(line.len())..]
                .trim()
                .to_string();
        }
    }
    let body_len = match buffer.windows(4).position(|w| w == b"\r\n\r\n") {
        Some(pos) => buffer.len() - (pos + 4),
        None => 0,
    };
    Ok((status, content_type, body_len))
}

/* -------------------------------------------------------------- web domain */

const WEB_PACKAGE_JSON: &str = r#"{
  "name": "nexus-web-project",
  "version": "1.0.0",
  "private": true,
  "type": "module",
  "scripts": {
    "build": "node --check src/main.js",
    "test": "node --test"
  }
}"#;

const WEB_MAIN_JS: &str = r#"export function greet(name) {
  return `Hello, ${name}!`
}
"#;

const WEB_TEST_JS: &str = r#"import test from 'node:test'
import assert from 'node:assert/strict'
import { greet } from '../src/main.js'

test('greet returns a greeting', () => {
  assert.equal(greet('NEXUS'), 'Hello, NEXUS!')
})
"#;

const WEB_INDEX_HTML: &str = r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>NEXUS Web</title></head><body><script type="module" src="/src/main.js"></script></body></html>
"#;

fn web_tools() -> Vec<Value> {
    vec![
        define_tool(
            "node",
            "Node.js",
            "web",
            "node",
            &["runtime", "build", "test"],
            Some(&json!({
                "description": "JavaScript runtime used for web projects and test execution",
                "installationGuide": "Install Node.js >= 22 from nodejs.org or your package manager",
                "requiresRoot": true,
            })),
        ),
        define_tool(
            "npm",
            "npm",
            "web",
            "npm",
            &["package-manager"],
            Some(&json!({
                "installationGuide": "Bundled with Node.js",
                "installCommand": "corepack enable",
            })),
        ),
        define_tool(
            "pnpm",
            "pnpm",
            "web",
            "pnpm",
            &["package-manager"],
            Some(&json!({
                "installationGuide": "corepack enable && corepack prepare pnpm@latest --activate",
                "installCommand": "corepack enable",
            })),
        ),
        define_tool(
            "bun",
            "bun",
            "web",
            "bun",
            &["runtime", "package-manager"],
            Some(&json!({ "installationGuide": "Install from bun.sh" })),
        ),
    ]
}

pub struct WebDomain;

impl DomainModule for WebDomain {
    fn id(&self) -> String {
        "web".to_string()
    }
    fn label(&self) -> String {
        "Web Development".to_string()
    }
    fn description(&self) -> String {
        "HTML/CSS/JS/TS, Node.js, Vite, pnpm/npm/bun and browser tooling".to_string()
    }
    fn platforms(&self) -> Vec<String> {
        vec!["linux".to_string(), "darwin".to_string(), "win32".to_string()]
    }
    fn tools(&self) -> Vec<Value> {
        web_tools()
    }

    fn detect(&self, context: &Value) -> Vec<Value> {
        let root = match ctx_root(context) {
            Some(root) => root,
            None => return Vec::new(),
        };
        let mut reasons: Vec<Value> = Vec::new();
        if file_exists(&path_join(&root, "package.json")) {
            reasons.push(json!("package.json"));
        }
        if file_exists(&path_join(&root, "vite.config.ts"))
            || file_exists(&path_join(&root, "vite.config.js"))
        {
            reasons.push(json!("vite.config"));
        }
        if file_exists(&path_join(&root, "index.html")) {
            reasons.push(json!("index.html"));
        }
        if reasons.is_empty() {
            return Vec::new();
        }
        let confidence = 1.0_f64.min(0.5 + reasons.len() as f64 * 0.15);
        vec![json!({ "domainId": self.id(), "confidence": confidence, "reasons": reasons })]
    }

    fn create_project(&self, _context: &Value, input: &Value) -> Value {
        let root = json_str(input, "root", "");
        if root.is_empty() {
            return json!({ "ok": false, "path": "", "files": [], "error": "Missing project root" });
        }
        let files: &[(&str, &str)] = &[
            ("package.json", WEB_PACKAGE_JSON),
            ("index.html", WEB_INDEX_HTML),
            ("src/main.js", WEB_MAIN_JS),
            ("test/smoke.test.js", WEB_TEST_JS),
        ];
        match write_project_files(&root, files) {
            Ok(written) => json!({ "ok": true, "path": root, "files": written }),
            Err(error) => json!({ "ok": false, "path": root, "files": [], "error": error }),
        }
    }

    fn build(&self, _context: &Value, input: &Value) -> CoreResult<Value> {
        let path = json_str(input, "path", "");
        let result = run_command("node --check src/main.js", &path, 120_000)?;
        let ok = result.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
        Ok(with_artifacts(
            result,
            if ok { vec![json!("src/main.js")] } else { Vec::new() },
        ))
    }

    fn test(&self, _context: &Value, input: &Value) -> CoreResult<Value> {
        let path = json_str(input, "path", "");
        let result = run_command("node --test", &path, 180_000)?;
        Ok(zero_tests(result))
    }

    fn simulate(&self, context: &Value, input: &Value) -> CoreResult<Value> {
        let root = match input.get("path").and_then(|v| v.as_str()) {
            Some(path) if !path.is_empty() => path.to_string(),
            _ => ctx_root(context).unwrap_or_default(),
        };
        let simulator = "node-static-http";
        if root.is_empty() {
            return Ok(json!({ "ok": false, "simulator": simulator, "reason": "No project path to simulate" }));
        }
        if !file_exists(&path_join(&root, "index.html")) {
            return Ok(json!({
                "ok": false,
                "simulator": simulator,
                "reason": format!("No index.html in {root}"),
                "artifacts": [],
            }));
        }

        let started = now_ms();
        let listener = match TcpListener::bind("127.0.0.1:0") {
            Ok(listener) => listener,
            Err(error) => {
                return Ok(json!({
                    "ok": false,
                    "simulator": simulator,
                    "command": "GET /",
                    "exitCode": -1,
                    "durationMs": (now_ms() - started) as i64,
                    "artifacts": [],
                    "output": error.to_string(),
                    "reason": "simulation request failed",
                }));
            }
        };
        let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
        let root_clone = root.clone();
        let handle = std::thread::spawn(move || serve_once(&listener, &root_clone));
        let outcome = http_get(port);
        let duration = (now_ms() - started) as i64;
        let _ = handle.join();

        match outcome {
            Ok((status, content_type, body_len)) => {
                let ok = status == 200 && body_len > 0;
                let log_path = path_join(
                    &path_join(&root, ".nexus"),
                    &format!("artifacts/simulation-{started}.log"),
                );
                let log = format!(
                    "simulator={simulator}\nurl=http://127.0.0.1:{port}/\nstatus={status}\ncontent-type={content_type}\nbytes={body_len}\ndurationMs={duration}\nok={ok}\n"
                );
                let wrote = write_file_atomic(&log_path, &log);
                let artifacts = if wrote { vec![json!(log_path)] } else { Vec::new() };
                let mut response = json!({
                    "ok": ok,
                    "simulator": simulator,
                    "command": "GET /",
                    "exitCode": status,
                    "durationMs": duration,
                    "artifacts": artifacts,
                    "output": format!("status {status} · {content_type} · {body_len} bytes"),
                });
                if !ok {
                    set_field(&mut response, "reason", json!(format!("unexpected status {status}")));
                }
                Ok(response)
            }
            Err(error) => Ok(json!({
                "ok": false,
                "simulator": simulator,
                "command": "GET /",
                "exitCode": -1,
                "durationMs": duration,
                "artifacts": [],
                "output": error,
                "reason": "simulation request failed",
            })),
        }
    }
}

/* ----------------------------------------------------------- systems domain */

const SYSTEMS_CMAKE: &str = r#"cmake_minimum_required(VERSION 3.20)
project(nexus_systems LANGUAGES CXX)
set(CMAKE_CXX_STANDARD 20)
add_executable(hello main.cpp)
enable_testing()
add_test(NAME smoke COMMAND hello)
"#;

const SYSTEMS_MAIN_CPP: &str = r#"#include <iostream>
int main() {
  std::cout << "NEXUS systems smoke\n";
  return 0;
}
"#;

fn apt_tool(id: &str, name: &str, executable: &str, capabilities: &[&str]) -> Value {
    define_tool(
        id,
        name,
        "systems",
        executable,
        capabilities,
        Some(&json!({
            "installationGuide": format!("apt-get install -y {executable}"),
            "installCommand": format!("apt-get install -y {executable}"),
            "requiresRoot": true,
        })),
    )
}

fn systems_tools() -> Vec<Value> {
    vec![
        apt_tool("gcc", "GCC", "gcc", &["compiler", "c"]),
        apt_tool("gpp", "G++", "g++", &["compiler", "cpp"]),
        apt_tool("clang", "Clang", "clang", &["compiler", "c", "cpp"]),
        apt_tool("cmake", "CMake", "cmake", &["build-system"]),
        apt_tool("ninja", "Ninja", "ninja", &["build-system"]),
        apt_tool("make", "Make", "make", &["build-system"]),
        apt_tool("gdb", "GDB", "gdb", &["debug"]),
        define_tool(
            "cargo",
            "Cargo",
            "systems",
            "cargo",
            &["build-system", "rust"],
            Some(&json!({
                "installationGuide": "Install Rust via rustup",
                "installCommand": "rustup toolchain install stable",
            })),
        ),
        define_tool(
            "go",
            "Go",
            "systems",
            "go",
            &["runtime", "build", "go"],
            Some(&json!({
                "installationGuide": "Install Go from go.dev",
                "requiresRoot": true,
            })),
        ),
    ]
}

pub struct SystemsDomain;

impl DomainModule for SystemsDomain {
    fn id(&self) -> String {
        "systems".to_string()
    }
    fn label(&self) -> String {
        "Backend & Systems".to_string()
    }
    fn description(&self) -> String {
        "C/C++, Rust, Go, Java — compiler detection, build, test, debug".to_string()
    }
    fn platforms(&self) -> Vec<String> {
        vec!["linux".to_string(), "darwin".to_string()]
    }
    fn tools(&self) -> Vec<Value> {
        systems_tools()
    }

    fn detect(&self, context: &Value) -> Vec<Value> {
        let root = match ctx_root(context) {
            Some(root) => root,
            None => return Vec::new(),
        };
        let mut reasons: Vec<Value> = Vec::new();
        for file in ["CMakeLists.txt", "Makefile", "Cargo.toml", "go.mod", "pom.xml"] {
            if file_exists(&path_join(&root, file)) {
                reasons.push(json!(file));
            }
        }
        if reasons.is_empty() {
            match read_dir_names(&root) {
                Some(names) => {
                    let is_source = names.iter().any(|entry| {
                        [".c", ".cc", ".cpp", ".rs", ".go", ".java"]
                            .iter()
                            .any(|ext| entry.ends_with(ext))
                    });
                    if is_source {
                        reasons.push(json!("source files"));
                    }
                }
                None => return Vec::new(),
            }
        }
        if reasons.is_empty() {
            return Vec::new();
        }
        let confidence = 1.0_f64.min(0.6 + reasons.len() as f64 * 0.1);
        vec![json!({ "domainId": self.id(), "confidence": confidence, "reasons": reasons })]
    }

    fn create_project(&self, _context: &Value, input: &Value) -> Value {
        let root = json_str(input, "root", "");
        if root.is_empty() {
            return json!({ "ok": false, "path": "", "files": [], "error": "Missing project root" });
        }
        let files: &[(&str, &str)] =
            &[("CMakeLists.txt", SYSTEMS_CMAKE), ("main.cpp", SYSTEMS_MAIN_CPP)];
        match write_project_files(&root, files) {
            Ok(written) => json!({ "ok": true, "path": root, "files": written }),
            Err(error) => json!({ "ok": false, "path": root, "files": [], "error": error }),
        }
    }

    fn build(&self, _context: &Value, input: &Value) -> CoreResult<Value> {
        let path = json_str(input, "path", "");
        let build_type = if json_str(input, "profile", "") == "release" {
            "Release"
        } else {
            "Debug"
        };
        let command = format!(
            "cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE={build_type} && cmake --build build"
        );
        let result = run_command(&command, &path, 300_000)?;
        let ok = result.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
        Ok(with_artifacts(
            result,
            if ok { vec![json!("build/hello")] } else { Vec::new() },
        ))
    }

    fn test(&self, _context: &Value, input: &Value) -> CoreResult<Value> {
        let path = json_str(input, "path", "");
        let result = run_command("ctest --test-dir build --output-on-failure", &path, 180_000)?;
        Ok(zero_tests(result))
    }
}

/* -------------------------------------------------------------- aiml domain */

const AIML_PYPROJECT: &str = r#"[project]
name = "nexus-aiml-project"
version = "1.0.0"
description = "NEXUS AI/ML smoke project (PyTorch linear regression)"
requires-python = ">=3.10"
dependencies = ["torch>=2.0"]
"#;

const AIML_REQUIREMENTS: &str = "torch>=2.0\n";

const AIML_TRAIN_PY: &str = r#"import torch


def make_dataset(samples: int = 64) -> tuple[torch.Tensor, torch.Tensor]:
    torch.manual_seed(42)
    x = torch.randn(samples, 4)
    weights = torch.tensor([1.5, -2.0, 0.5, 3.0])
    y = x @ weights + 0.1 * torch.randn(samples)
    return x, y


def train(epochs: int = 200, learning_rate: float = 0.2) -> dict:
    x, y = make_dataset()
    model = torch.nn.Linear(4, 1)
    optimizer = torch.optim.SGD(model.parameters(), lr=learning_rate)
    loss_fn = torch.nn.MSELoss()
    initial_loss = None
    final_loss = None
    for epoch in range(epochs):
        optimizer.zero_grad()
        prediction = model(x).squeeze(-1)
        loss = loss_fn(prediction, y)
        loss.backward()
        optimizer.step()
        if epoch == 0:
            initial_loss = float(loss.detach())
        final_loss = float(loss.detach())
    return {"initial_loss": initial_loss, "final_loss": final_loss, "epochs": epochs}


if __name__ == "__main__":
    result = train()
    print(f"initial_loss={result['initial_loss']:.4f} final_loss={result['final_loss']:.4f}")
"#;

const AIML_TEST_TRAIN_PY: &str = r#"from train import make_dataset, train


def test_dataset_shapes() -> None:
    x, y = make_dataset(32)
    assert x.shape == (32, 4)
    assert y.shape == (32,)


def test_training_reduces_loss() -> None:
    result = train(epochs=150, learning_rate=0.2)
    assert result["final_loss"] < result["initial_loss"]
"#;

const AIML_README: &str = r#"# NEXUS AI/ML project

PyTorch linear-regression smoke project. Training is real but tiny (CPU, seconds).

## Chạy

```sh
python3 -m pytest -q   # chạy unit test + 1 vòng train thật
python3 train.py       # train và in initial_loss / final_loss
```

Yêu cầu `torch` (xem requirements.txt). Không cài tự động — cài thủ công hoặc qua uv/pip sau khi bạn xác nhận.
"#;

fn aiml_tools() -> Vec<Value> {
    vec![
        define_tool(
            "python3",
            "Python 3",
            "aiml",
            "python3",
            &["runtime", "build", "test", "training"],
            Some(&json!({
                "description": "Python runtime for ML projects; torch/transformers are imported by project code",
                "installationGuide": "Install Python >= 3.10 from python.org or your package manager",
                "requiresRoot": true,
            })),
        ),
        define_tool(
            "pip",
            "pip",
            "aiml",
            "pip",
            &["package-manager"],
            Some(&json!({
                "description": "Python package installer",
                "installationGuide": "Bundled with most Python installs: python3 -m ensurepip",
            })),
        ),
        define_tool(
            "uv",
            "uv",
            "aiml",
            "uv",
            &["package-manager", "env-manager"],
            Some(&json!({
                "description": "Fast Python package and project manager (astral.sh/uv)",
                "installationGuide": "Install from https://docs.astral.sh/uv/",
                "installCommand": "uv self update",
                "healthCheck": "uv --version",
            })),
        ),
        define_tool(
            "pytest",
            "pytest",
            "aiml",
            "pytest",
            &["test-runner"],
            Some(&json!({
                "description": "Python test runner used for ML smoke tests",
                "installationGuide": "python3 -m pip install --user pytest",
                "installCommand": "python3 -m pip install --user pytest",
            })),
        ),
        define_tool(
            "jupyter",
            "Jupyter",
            "aiml",
            "jupyter",
            &["notebook"],
            Some(&json!({
                "description": "Notebook environment for exploratory ML work",
                "installationGuide": "python3 -m pip install --user jupyter",
                "installCommand": "python3 -m pip install --user jupyter",
            })),
        ),
    ]
}

pub struct AiMlDomain;

impl DomainModule for AiMlDomain {
    fn id(&self) -> String {
        "aiml".to_string()
    }
    fn label(&self) -> String {
        "AI & ML".to_string()
    }
    fn description(&self) -> String {
        "Python, uv, PyTorch/transformers — detect ML project, build, test với train thật".to_string()
    }
    fn platforms(&self) -> Vec<String> {
        vec!["linux".to_string(), "darwin".to_string(), "win32".to_string()]
    }
    fn tools(&self) -> Vec<Value> {
        aiml_tools()
    }

    fn detect(&self, context: &Value) -> Vec<Value> {
        let root = match ctx_root(context) {
            Some(root) => root,
            None => return Vec::new(),
        };
        let mut reasons: Vec<Value> = Vec::new();
        for file in ["pyproject.toml", "requirements.txt", "environment.yml", "setup.py"] {
            if file_exists(&path_join(&root, file)) {
                reasons.push(json!(file));
            }
        }
        for file in ["train.py", "model.py", "predict.py"] {
            if file_exists(&path_join(&root, file)) {
                reasons.push(json!(file));
            }
        }
        if let Some(names) = read_dir_names(&root) {
            if names.iter().any(|entry| entry.ends_with(".ipynb")) {
                reasons.push(json!("notebooks"));
            }
        }
        if reasons.is_empty() {
            return Vec::new();
        }
        let confidence = 1.0_f64.min(0.5 + reasons.len() as f64 * 0.15);
        vec![json!({ "domainId": self.id(), "confidence": confidence, "reasons": reasons })]
    }

    fn create_project(&self, _context: &Value, input: &Value) -> Value {
        let root = json_str(input, "root", "");
        if root.is_empty() {
            return json!({ "ok": false, "path": "", "files": [], "error": "Missing project root" });
        }
        let files: &[(&str, &str)] = &[
            ("pyproject.toml", AIML_PYPROJECT),
            ("requirements.txt", AIML_REQUIREMENTS),
            ("train.py", AIML_TRAIN_PY),
            ("test_train.py", AIML_TEST_TRAIN_PY),
            ("README.md", AIML_README),
        ];
        match write_project_files(&root, files) {
            Ok(written) => json!({ "ok": true, "path": root, "files": written }),
            Err(error) => json!({ "ok": false, "path": root, "files": [], "error": error }),
        }
    }

    fn build(&self, _context: &Value, input: &Value) -> CoreResult<Value> {
        let path = json_str(input, "path", "");
        let result = run_command("python3 -m py_compile train.py test_train.py", &path, 120_000)?;
        let ok = result.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
        Ok(with_artifacts(
            result,
            if ok {
                vec![json!("train.py"), json!("test_train.py")]
            } else {
                Vec::new()
            },
        ))
    }

    fn test(&self, _context: &Value, input: &Value) -> CoreResult<Value> {
        let path = json_str(input, "path", "");
        let result = run_command("python3 -m pytest -q", &path, 300_000)?;
        Ok(zero_tests(result))
    }
}

/* ----------------------------------------------------------- embedded domain */

const EMBEDDED_PLATFORMIO_INI: &str = r#"[env:esp32dev]
platform = espressif32
board = esp32dev
framework = arduino
"#;

const EMBEDDED_MAIN_CPP: &str = r#"#include <Arduino.h>

void setup() {
  pinMode(LED_BUILTIN, OUTPUT);
}

void loop() {
  digitalWrite(LED_BUILTIN, HIGH);
  delay(500);
  digitalWrite(LED_BUILTIN, LOW);
  delay(500);
}
"#;

const EMBEDDED_README: &str = r#"# NEXUS Embedded project

PlatformIO (espressif32) + Arduino framework. Board detection cần board thật qua USB/serial.

```sh
arduino-cli board list   # liệt kê board đang cắm
pio run                  # build (cần toolchain espressif32)
pio test                 # cần unit test + board/native platform
```

Toolchain hiện CHƯA cài. Không tự tải — chờ bạn xác nhận (≈200MB) rồi mới `pio pkg install`.
Simulator (QEMU/Renode) chỉ hỗ trợ được khi cài; không giả lập board chưa test.
"#;

fn toolchain_installed() -> bool {
    let packages = path_join(&path_join(&home_dir(), ".platformio"), "packages");
    match read_dir_names(&packages) {
        Some(names) => !names.is_empty(),
        None => false,
    }
}

fn embedded_tools() -> Vec<Value> {
    vec![
        define_tool(
            "arduino-cli",
            "arduino-cli",
            "embedded",
            "arduino-cli",
            &["cli", "arduino", "board"],
            Some(&json!({
                "installationGuide": "Install from arduino.cc or package manager",
                "permissions": ["exec"],
            })),
        ),
        define_tool(
            "pio",
            "PlatformIO Core",
            "embedded",
            "pio",
            &["build-system", "embedded", "platformio"],
            Some(&json!({
                "description": "PlatformIO Core — platform espressif32/ststm32 đã cài platform, toolchain CHƯA cài",
                "installationGuide": "uv pip install platformio",
            })),
        ),
        define_tool(
            "esptool",
            "esptool",
            "embedded",
            "esptool",
            &["flash", "esp32"],
            Some(&json!({
                "installationGuide": "python3 -m pip install --user esptool (đi kèm ESP-IDF/PlatformIO toolchain)",
                "installCommand": "python3 -m pip install --user esptool",
            })),
        ),
        define_tool(
            "arm-none-eabi-gcc",
            "GCC ARM Embedded",
            "embedded",
            "arm-none-eabi-gcc",
            &["compiler", "arm"],
            Some(&json!({
                "installationGuide": "apt-get install -y gcc-arm-none-eabi",
                "installCommand": "apt-get install -y gcc-arm-none-eabi",
                "requiresRoot": true,
            })),
        ),
        define_tool(
            "openocd",
            "OpenOCD",
            "embedded",
            "openocd",
            &["debug", "jtag"],
            Some(&json!({
                "installationGuide": "apt-get install -y openocd",
                "installCommand": "apt-get install -y openocd",
                "requiresRoot": true,
            })),
        ),
        define_tool(
            "qemu-system-arm",
            "QEMU (ARM)",
            "embedded",
            "qemu-system-arm",
            &["simulator", "arm"],
            Some(&json!({
                "installationGuide": "apt-get install -y qemu-system-arm",
                "installCommand": "apt-get install -y qemu-system-arm",
                "requiresRoot": true,
            })),
        ),
    ]
}

pub struct EmbeddedDomain;

impl DomainModule for EmbeddedDomain {
    fn id(&self) -> String {
        "embedded".to_string()
    }
    fn label(&self) -> String {
        "Embedded & IoT".to_string()
    }
    fn description(&self) -> String {
        "Arduino/PlatformIO, ESP32/STM32 — board thật; simulator chỉ khi cài và test".to_string()
    }
    fn platforms(&self) -> Vec<String> {
        vec!["linux".to_string(), "darwin".to_string(), "win32".to_string()]
    }
    fn tools(&self) -> Vec<Value> {
        embedded_tools()
    }

    fn detect(&self, context: &Value) -> Vec<Value> {
        let root = match ctx_root(context) {
            Some(root) => root,
            None => return Vec::new(),
        };
        let mut reasons: Vec<Value> = Vec::new();
        let has_platformio = file_exists(&path_join(&root, "platformio.ini"));
        if has_platformio {
            reasons.push(json!("platformio.ini"));
        }
        for file in ["src/main.cpp", "src/main.c"] {
            if has_platformio && file_exists(&path_join(&root, file)) {
                reasons.push(json!(file));
            }
        }
        if let Some(names) = read_dir_names(&root) {
            if names.iter().any(|entry| entry.ends_with(".ino")) {
                reasons.push(json!("*.ino"));
            }
        }
        if reasons.is_empty() {
            return Vec::new();
        }
        let confidence = 1.0_f64.min(0.6 + reasons.len() as f64 * 0.15);
        vec![json!({ "domainId": self.id(), "confidence": confidence, "reasons": reasons })]
    }

    fn create_project(&self, _context: &Value, input: &Value) -> Value {
        let root = json_str(input, "root", "");
        if root.is_empty() {
            return json!({ "ok": false, "path": "", "files": [], "error": "Missing project root" });
        }
        let files: &[(&str, &str)] = &[
            ("platformio.ini", EMBEDDED_PLATFORMIO_INI),
            ("src/main.cpp", EMBEDDED_MAIN_CPP),
            ("README.md", EMBEDDED_README),
        ];
        match write_project_files(&root, files) {
            Ok(written) => json!({ "ok": true, "path": root, "files": written }),
            Err(error) => json!({ "ok": false, "path": root, "files": [], "error": error }),
        }
    }

    fn build(&self, _context: &Value, input: &Value) -> CoreResult<Value> {
        if !toolchain_installed() {
            return Ok(json!({
                "ok": false,
                "command": "pio run",
                "exitCode": -1,
                "output": "",
                "durationMs": 0,
                "timedOut": false,
                "artifacts": [],
                "reason": "requires-toolchain-install: PlatformIO chưa có toolchain cho espressif32 (toolchain-xtensa-esp32, ≈100–200MB). Cần xác nhận trước khi tải; không tự cài.",
            }));
        }
        let path = json_str(input, "path", "");
        let result = run_command("pio run", &path, 600_000)?;
        let ok = result.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
        Ok(with_artifacts(
            result,
            if ok { vec![json!(".pio/build")] } else { Vec::new() },
        ))
    }

    fn test(&self, _context: &Value, input: &Value) -> CoreResult<Value> {
        if !toolchain_installed() {
            return Ok(json!({
                "ok": false,
                "command": "pio test",
                "exitCode": -1,
                "output": "",
                "durationMs": 0,
                "timedOut": false,
                "passed": 0,
                "failed": 0,
                "reason": "requires-toolchain-install: pio test cần toolchain/native platform chưa cài; cần xác nhận trước khi tải. Không giả lập board chưa test.",
            }));
        }
        let path = json_str(input, "path", "");
        let result = run_command("pio test", &path, 600_000)?;
        Ok(zero_tests(result))
    }
}

/* ----------------------------------------------------------- database domain */

const DATABASE_SCHEMA_SQL: &str = r#"CREATE TABLE IF NOT EXISTS widgets (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL
);
"#;

const DATABASE_CHECK_MJS: &str = r#"import { DatabaseSync } from 'node:sqlite'
import { readFileSync } from 'node:fs'

const db = new DatabaseSync(':memory:')
db.exec(readFileSync('schema.sql', 'utf8'))
const insert = db.prepare('INSERT INTO widgets (name) VALUES (?)')
insert.run('alpha')
insert.run('beta')
insert.run('gamma')
const row = db.prepare('SELECT count(*) AS n FROM widgets').get()
console.log('widgets=' + String(row.n))
if (Number(row.n) !== 3) process.exit(1)
"#;

const DATABASE_README: &str = r#"# NEXUS Database project

Schema SQLite chạy thật qua node:sqlite (built-in). Không cần server ngoài.

```sh
node check.mjs   # tạo bảng, insert 3 dòng, in widgets=3
```

MySQL/PostgreSQL/MongoDB/Redis cần service thật; client có thể có sẵn nhưng service phải chạy.
"#;

const SERVER_NOTE: &str = "Client only — service thật phải chạy riêng (chưa được verify)";

fn database_tools() -> Vec<Value> {
    vec![
        define_tool(
            "sqlite3",
            "SQLite CLI",
            "database",
            "sqlite3",
            &["cli", "sql"],
            Some(&json!({
                "installationGuide": "apt-get install -y sqlite3",
                "installCommand": "apt-get install -y sqlite3",
                "requiresRoot": true,
            })),
        ),
        define_tool(
            "psql",
            "PostgreSQL client",
            "database",
            "psql",
            &["cli", "sql", "postgres"],
            Some(&json!({
                "description": format!("PostgreSQL client. {SERVER_NOTE}"),
                "installationGuide": "apt-get install -y postgresql-client",
                "installCommand": "apt-get install -y postgresql-client",
                "requiresRoot": true,
            })),
        ),
        define_tool(
            "mysql",
            "MySQL/MariaDB client",
            "database",
            "mysql",
            &["cli", "sql", "mysql"],
            Some(&json!({ "description": format!("MySQL/MariaDB client. {SERVER_NOTE}") })),
        ),
        define_tool(
            "mongosh",
            "MongoDB Shell",
            "database",
            "mongosh",
            &["cli", "document", "mongo"],
            Some(&json!({
                "description": format!("MongoDB shell. {SERVER_NOTE}"),
                "installationGuide": "Install from mongodb.com or your package manager",
            })),
        ),
        define_tool(
            "redis-cli",
            "Redis CLI",
            "database",
            "redis-cli",
            &["cli", "key-value", "redis"],
            Some(&json!({
                "description": format!("Redis client. {SERVER_NOTE}"),
                "installationGuide": "apt-get install -y redis-tools",
                "installCommand": "apt-get install -y redis-tools",
                "requiresRoot": true,
            })),
        ),
    ]
}

pub struct DatabaseDomain;

impl DomainModule for DatabaseDomain {
    fn id(&self) -> String {
        "database".to_string()
    }
    fn label(&self) -> String {
        "Database & Data".to_string()
    }
    fn description(&self) -> String {
        "SQLite/MySQL/MongoDB/Redis — schema, migration, query thật; node:sqlite built-in".to_string()
    }
    fn platforms(&self) -> Vec<String> {
        vec!["linux".to_string(), "darwin".to_string(), "win32".to_string()]
    }
    fn tools(&self) -> Vec<Value> {
        database_tools()
    }

    fn detect(&self, context: &Value) -> Vec<Value> {
        let root = match ctx_root(context) {
            Some(root) => root,
            None => return Vec::new(),
        };
        let mut reasons: Vec<Value> = Vec::new();
        if file_exists(&path_join(&root, "schema.sql")) {
            reasons.push(json!("schema.sql"));
        }
        if file_exists(&path_join(&root, "migrations")) {
            reasons.push(json!("migrations"));
        }
        if file_exists(&path_join(&root, "prisma")) {
            reasons.push(json!("prisma"));
        }
        if file_exists(&path_join(&root, "drizzle.config.ts")) {
            reasons.push(json!("drizzle"));
        }
        if let Some(names) = read_dir_names(&root) {
            if names.iter().any(|entry| entry.ends_with(".sql")) {
                reasons.push(json!("*.sql"));
            }
        }
        if reasons.is_empty() {
            return Vec::new();
        }
        let confidence = 1.0_f64.min(0.5 + reasons.len() as f64 * 0.2);
        vec![json!({ "domainId": self.id(), "confidence": confidence, "reasons": reasons })]
    }

    fn create_project(&self, _context: &Value, input: &Value) -> Value {
        let root = json_str(input, "root", "");
        if root.is_empty() {
            return json!({ "ok": false, "path": "", "files": [], "error": "Missing project root" });
        }
        let files: &[(&str, &str)] = &[
            ("schema.sql", DATABASE_SCHEMA_SQL),
            ("check.mjs", DATABASE_CHECK_MJS),
            ("README.md", DATABASE_README),
        ];
        match write_project_files(&root, files) {
            Ok(written) => json!({ "ok": true, "path": root, "files": written }),
            Err(error) => json!({ "ok": false, "path": root, "files": [], "error": error }),
        }
    }

    fn build(&self, _context: &Value, input: &Value) -> CoreResult<Value> {
        let path = json_str(input, "path", "");
        let command = "node --experimental-sqlite -e \"const {DatabaseSync}=require('node:sqlite');const db=new DatabaseSync(':memory:');db.exec(require('node:fs').readFileSync('schema.sql','utf8'));console.log('schema ok')\"";
        let result = run_command(command, &path, 60_000)?;
        let ok = result.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
        Ok(with_artifacts(
            result,
            if ok { vec![json!("schema.sql")] } else { Vec::new() },
        ))
    }

    fn test(&self, _context: &Value, input: &Value) -> CoreResult<Value> {
        let path = json_str(input, "path", "");
        let result = run_command("node check.mjs", &path, 60_000)?;
        Ok(zero_tests(result))
    }
}

// __APPEND_8__