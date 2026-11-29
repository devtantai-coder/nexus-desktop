//! Pure helpers ported from `util.ts`: strings, paths, language detection,
//! glob matching, JSON accessors, encoding and hashing.

use std::collections::HashMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

/* ---------------------------------------------------------------- time & ids */

pub fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

pub fn now_iso() -> String {
    iso_from_ms(now_ms() as i64)
}

/// Format epoch milliseconds as ISO-8601 UTC (matches `new Date(ms).toISOString()`).
pub fn iso_from_ms(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// Howard Hinnant's days-from-civil inverse.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub fn random_hex(bytes: usize) -> String {
    use std::fmt::Write;
    let mut buf = vec![0u8; bytes];
    // uuid's rng is not exposed; use a simple time-seeded fill via getrandom-free path.
    fill_random(&mut buf);
    let mut out = String::with_capacity(bytes * 2);
    for b in buf {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn fill_random(buf: &mut [u8]) {
    // Use UUID v4 bytes as a randomness source (getrandom under the hood).
    for chunk in buf.chunks_mut(16) {
        let u = uuid::Uuid::new_v4();
        let bytes = u.as_bytes();
        let n = chunk.len().min(16);
        chunk.copy_from_slice(&bytes[..n]);
    }
}

/* ------------------------------------------------------------- strings & utf8 */

pub fn to_lower(value: &str) -> String {
    value.to_lowercase()
}

pub fn trim(value: &str) -> String {
    value.trim().to_string()
}

pub fn starts_with(value: &str, prefix: &str) -> bool {
    value.starts_with(prefix)
}

pub fn ends_with(value: &str, suffix: &str) -> bool {
    value.ends_with(suffix)
}

pub fn replace_all(value: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return value.to_string();
    }
    value.replace(needle, replacement)
}

pub fn sanitize_id(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

/// Replace invalid UTF-8 sequences with U+FFFD (mirrors `sanitize_utf8`).
pub fn sanitize_utf8(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Truncate to at most `max_bytes`, never splitting a UTF-8 codepoint.
pub fn utf8_prefix(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_string();
    }
    let mut cut = max_bytes;
    while cut > 0 && (value.as_bytes()[cut] & 0xc0) == 0x80 {
        cut -= 1;
    }
    value[..cut].to_string()
}

/// Keep the last `max_bytes`, never splitting a UTF-8 codepoint.
pub fn utf8_suffix(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_string();
    }
    let bytes = value.as_bytes();
    let mut start = value.len() - max_bytes;
    while start < value.len() && (bytes[start] & 0xc0) == 0x80 {
        start += 1;
    }
    value[start..].to_string()
}

/* -------------------------------------------------------------------- paths */

pub fn to_posix(path: &str) -> String {
    path.replace('\\', "/")
}

pub fn path_join(a: &str, b: &str) -> String {
    if a.is_empty() {
        return b.to_string();
    }
    if b.is_empty() {
        return a.to_string();
    }
    if b.starts_with('/') {
        return b.to_string();
    }
    format!("{a}/{b}")
}

pub fn basename(path: &str) -> String {
    let mut clean = to_posix(path);
    while clean.len() > 1 && clean.ends_with('/') {
        clean.pop();
    }
    match clean.rfind('/') {
        None => clean,
        Some(pos) => clean[pos + 1..].to_string(),
    }
}

pub fn dirname(path: &str) -> String {
    let clean = to_posix(path);
    match clean.rfind('/') {
        None => ".".to_string(),
        Some(0) => "/".to_string(),
        Some(pos) => clean[..pos].to_string(),
    }
}

pub fn home_dir() -> String {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".to_string())
}

pub fn env_or(key: &str, fallback: &str) -> String {
    match std::env::var(key) {
        Ok(v) if !v.is_empty() => v,
        _ => fallback.to_string(),
    }
}

/* ------------------------------------------------------------------ language */

fn language_by_extension(ext: &str) -> Option<&'static str> {
    Some(match ext {
        ".ts" | ".tsx" => "typescript",
        ".js" | ".jsx" | ".mjs" | ".cjs" => "javascript",
        ".json" => "json",
        ".md" => "markdown",
        ".css" => "css",
        ".scss" => "scss",
        ".html" => "html",
        ".xml" | ".svg" => "xml",
        ".yml" | ".yaml" => "yaml",
        ".toml" => "toml",
        ".py" => "python",
        ".rs" => "rust",
        ".go" => "go",
        ".java" => "java",
        ".kt" => "kotlin",
        ".swift" => "swift",
        ".c" | ".h" => "c",
        ".cpp" | ".cc" | ".cxx" | ".hpp" | ".hh" | ".hxx" => "cpp",
        ".cs" => "csharp",
        ".rb" => "ruby",
        ".php" => "php",
        ".sh" | ".bash" | ".zsh" => "shell",
        ".sql" => "sql",
        ".lua" => "lua",
        ".dart" => "dart",
        ".vue" => "vue",
        ".svelte" => "svelte",
        ".ini" => "ini",
        ".env" => "dotenv",
        ".txt" => "text",
        ".graphql" => "graphql",
        _ => return None,
    })
}

fn extension_of(path: &str) -> String {
    let name = basename(path);
    match name.rfind('.') {
        None => String::new(),
        Some(dot) => name[dot..].to_lowercase(),
    }
}

pub fn language_for_path(path: &str) -> String {
    language_by_extension(&extension_of(path))
        .unwrap_or("text")
        .to_string()
}

pub fn is_text_extension(path: &str) -> bool {
    matches!(
        extension_of(path).as_str(),
        ".ts" | ".tsx"
            | ".js"
            | ".jsx"
            | ".mjs"
            | ".cjs"
            | ".json"
            | ".md"
            | ".css"
            | ".scss"
            | ".html"
            | ".xml"
            | ".yml"
            | ".yaml"
            | ".toml"
            | ".py"
            | ".rs"
            | ".go"
            | ".java"
            | ".kt"
            | ".swift"
            | ".c"
            | ".h"
            | ".cpp"
            | ".cc"
            | ".cxx"
            | ".hpp"
            | ".hh"
            | ".hxx"
            | ".cs"
            | ".rb"
            | ".php"
            | ".sh"
            | ".bash"
            | ".zsh"
            | ".sql"
            | ".lua"
            | ".dart"
            | ".vue"
            | ".svelte"
            | ".ini"
            | ".env"
            | ".txt"
            | ".svg"
            | ".graphql"
            | ".lock"
            | ".gitignore"
            | ".dockerfile"
            | ".make"
            | ".cmake"
            | ".conf"
            | ".properties"
    )
}

pub fn is_probably_binary(data: &[u8]) -> bool {
    let len = data.len().min(1024);
    data[..len].contains(&0)
}

const IGNORED_NAMES: &[&str] = &[
    ".git",
    "node_modules",
    "dist",
    "out",
    "build",
    "target",
    ".next",
    ".nuxt",
    ".cache",
    "coverage",
    ".venv",
    "venv",
    "__pycache__",
    ".idea",
    ".vscode",
    ".DS_Store",
    ".turbo",
    ".parcel-cache",
    "release",
    ".inspect",
];

pub fn is_ignored_name(name: &str) -> bool {
    IGNORED_NAMES.contains(&name)
}

/* -------------------------------------------------------------- shell split */

/// Port of `splitCommand` — a small POSIX-ish tokenizer.
pub fn split_command(command: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut single = false;
    let mut double_quote = false;
    let mut escaped = false;
    for ch in command.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && !single {
            escaped = true;
            continue;
        }
        if ch == '\'' && !double_quote {
            single = !single;
            continue;
        }
        if ch == '"' && !single {
            double_quote = !double_quote;
            continue;
        }
        if ch.is_whitespace() && !single && !double_quote {
            if !current.is_empty() {
                parts.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(ch);
    }
    if escaped {
        current.push('\\');
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

/* --------------------------------------------------------------------- glob */

/// Port of `globMatch` supporting `*`, `**`, `?` with `/` awareness.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    if !pattern.contains('*') && !pattern.contains('?') {
        return pattern == text;
    }
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let mut memo: HashMap<(usize, usize), bool> = HashMap::new();
    glob_rec(&p, &t, 0, 0, &mut memo)
}

fn glob_rec(
    p: &[char],
    t: &[char],
    pi: usize,
    ti: usize,
    memo: &mut HashMap<(usize, usize), bool>,
) -> bool {
    if let Some(&cached) = memo.get(&(pi, ti)) {
        return cached;
    }
    let result = glob_eval(p, t, pi, ti, memo);
    memo.insert((pi, ti), result);
    result
}

fn glob_eval(
    p: &[char],
    t: &[char],
    pi: usize,
    ti: usize,
    memo: &mut HashMap<(usize, usize), bool>,
) -> bool {
    let mut pi = pi;
    let mut ti = ti;
    let mut result = false;
    while pi < p.len() {
        let ch = p[pi];
        if ch == '*' {
            let double_star = pi + 1 < p.len() && p[pi + 1] == '*';
            let next = pi + if double_star { 2 } else { 1 };
            if next >= p.len() {
                result = true;
                break;
            }
            result = false;
            let mut candidate = ti;
            loop {
                if glob_rec(p, t, next, candidate, memo)
                    || (double_star && p[next] == '/' && glob_rec(p, t, next + 1, candidate, memo))
                {
                    result = true;
                    break;
                }
                if !double_star && candidate < t.len() && t[candidate] == '/' {
                    break;
                }
                if candidate >= t.len() {
                    break;
                }
                candidate += 1;
            }
            break;
        }
        if ti >= t.len() {
            result = false;
            break;
        }
        if (ch == '?' && t[ti] != '/') || ch == t[ti] {
            pi += 1;
            ti += 1;
            continue;
        }
        result = false;
        break;
    }
    if pi >= p.len() {
        result = ti == t.len();
    }
    result
}

/* --------------------------------------------------------------------- JSON */

pub fn json_str(value: &Value, key: &str, fallback: &str) -> String {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or(fallback)
        .to_string()
}

pub fn json_bool(value: &Value, key: &str, fallback: bool) -> bool {
    value
        .get(key)
        .and_then(|v| v.as_bool())
        .unwrap_or(fallback)
}

pub fn json_int(value: &Value, key: &str, fallback: i64) -> i64 {
    value
        .get(key)
        .and_then(|v| v.as_f64())
        .filter(|f| f.is_finite())
        .map(|f| f.trunc() as i64)
        .unwrap_or(fallback)
}

pub fn json_double(value: &Value, key: &str, fallback: f64) -> f64 {
    value
        .get(key)
        .and_then(|v| v.as_f64())
        .filter(|f| f.is_finite())
        .unwrap_or(fallback)
}

/* ---------------------------------------------------------- encoding & hash */

pub fn sha256_hex(data: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(data.as_bytes());
    format!("{:x}", hasher.finalize())
}

pub fn hex_encode(data: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(data.len() * 2);
    for b in data {
        let _ = write!(out, "{b:02x}");
    }
    out
}

pub fn hex_decode(data: &str) -> Vec<u8> {
    if data.len() % 2 != 0 {
        return Vec::new();
    }
    let bytes = data.as_bytes();
    let mut out = Vec::with_capacity(data.len() / 2);
    let mut i = 0;
    while i < bytes.len() {
        let hi = (bytes[i] as char).to_digit(16);
        let lo = (bytes[i + 1] as char).to_digit(16);
        match (hi, lo) {
            (Some(h), Some(l)) => out.push(((h << 4) | l) as u8),
            _ => return Vec::new(),
        }
        i += 2;
    }
    out
}

pub fn base64_encode(data: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(data)
}

pub fn base64_decode(data: &str) -> Vec<u8> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(data)
        .unwrap_or_default()
}

pub fn url_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        let c = byte as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
            out.push(c);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub fn url_decode(value: &str) -> String {
    let replaced = value.replace('+', " ");
    percent_decode(&replaced).unwrap_or_else(|| value.to_string())
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// True when the path is a directory (follows symlinks like statSync).
pub fn is_directory(path: &str) -> bool {
    Path::new(path).is_dir()
}

/* ---------------------------------------------------------------- file I/O */

/// Read up to `max_bytes` of a file as UTF-8 (lossy). Returns "" on any error.
pub fn read_file_sync(path: &str, max_bytes: usize) -> String {
    if max_bytes == 0 {
        return String::new();
    }
    match std::fs::metadata(path) {
        Ok(meta) => {
            let budget = std::cmp::min(max_bytes, meta.len() as usize);
            if budget == 0 {
                return String::new();
            }
            match std::fs::read(path) {
                Ok(bytes) => String::from_utf8_lossy(&bytes[..budget.min(bytes.len())]).into_owned(),
                Err(_) => String::new(),
            }
        }
        Err(_) => String::new(),
    }
}

pub fn ensure_directory(path: &str) -> bool {
    if path.is_empty() {
        return true;
    }
    std::fs::create_dir_all(path).is_ok()
}

/// Atomic write: temp file + rename. Returns false on failure.
pub fn write_file_atomic(path: &str, content: &str) -> bool {
    if let Some(pos) = path.rfind('/') {
        ensure_directory(&path[..pos]);
    }
    let temporary = format!("{path}.nexus-tmp-{}", random_hex(6));
    if std::fs::write(&temporary, content).is_err() {
        return false;
    }
    if std::fs::rename(&temporary, path).is_ok() {
        return true;
    }
    let _ = std::fs::remove_file(&temporary);
    false
}

pub fn file_exists(path: &str) -> bool {
    Path::new(path).exists()
}

pub fn file_size(path: &str) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

pub fn file_mtime_ms(path: &str) -> i64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_double_star() {
        assert!(glob_match("**/*.ts", "src/a/b.ts"));
        assert!(glob_match("**/*.ts", "a.ts"));
        assert!(!glob_match("*.ts", "src/a.ts"));
    }

    #[test]
    fn split_quotes() {
        assert_eq!(split_command("a 'b c' d"), vec!["a", "b c", "d"]);
    }

    #[test]
    fn redaction() {
        assert_eq!(
            crate::security::redact_secrets("key sk-abcdefghijklmno"),
            "key ***redacted***"
        );
    }
}