//! SQLite persistence layer (port of `store.ts`).
//!
//! Uses `rusqlite` (bundled SQLite). Every method mirrors its TypeScript
//! counterpart and returns `serde_json::Value` so the JSON-RPC surface is
//! byte-compatible with the TS core.

use std::collections::HashMap;

use rusqlite::{params_from_iter, Connection, ToSql};
use serde_json::{json, Map, Value};

use crate::errors::{codes, NexusError};
use crate::util::{
    basename, json_double, json_int, json_str, now_ms, sanitize_utf8, to_lower, uuid,
};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS users (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, avatar_color TEXT, created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS providers (
  id TEXT PRIMARY KEY, kind TEXT NOT NULL, name TEXT NOT NULL, base_url TEXT,
  api_key_cipher TEXT, api_key_hint TEXT, enabled INTEGER NOT NULL DEFAULT 1,
  supports_tools INTEGER NOT NULL DEFAULT 1, supports_vision INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS models (
  id TEXT PRIMARY KEY,
  provider_id TEXT NOT NULL REFERENCES providers(id) ON DELETE CASCADE,
  model_id TEXT NOT NULL, display_name TEXT NOT NULL,
  context_window INTEGER NOT NULL DEFAULT 32768,
  max_output_tokens INTEGER NOT NULL DEFAULT 8192,
  temperature REAL NOT NULL DEFAULT 0.2,
  categories_json TEXT NOT NULL DEFAULT '[]',
  supports_tools INTEGER NOT NULL DEFAULT 1, supports_vision INTEGER NOT NULL DEFAULT 0,
  supports_reasoning INTEGER NOT NULL DEFAULT 0, is_default INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL, reasoning_effort TEXT NOT NULL DEFAULT 'medium',
  supported_efforts_json TEXT NOT NULL DEFAULT '[]', variant TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS projects (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, path TEXT NOT NULL, description TEXT,
  git_remote TEXT, default_branch TEXT, last_opened_at INTEGER,
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_projects_path ON projects(path);
CREATE INDEX IF NOT EXISTS idx_projects_last_opened ON projects(last_opened_at);
CREATE TABLE IF NOT EXISTS workspaces (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  name TEXT NOT NULL, root_path TEXT NOT NULL, settings_json TEXT, created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions (
  id TEXT PRIMARY KEY,
  project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
  workspace_id TEXT REFERENCES workspaces(id) ON DELETE SET NULL,
  title TEXT NOT NULL, mode TEXT NOT NULL, provider_id TEXT, model_id TEXT,
  permission_mode TEXT NOT NULL DEFAULT 'workspace-write',
  archived INTEGER NOT NULL DEFAULT 0, pinned INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
  model_variant TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_sessions_project_updated ON sessions(project_id, updated_at);
CREATE TABLE IF NOT EXISTS messages (
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  role TEXT NOT NULL, content TEXT NOT NULL DEFAULT '', reasoning TEXT,
  tool_calls_json TEXT, tool_call_id TEXT, model TEXT, provider_id TEXT,
  usage_json TEXT, status TEXT NOT NULL DEFAULT 'complete', error_json TEXT,
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_messages_session_created ON messages(session_id, created_at);
CREATE INDEX IF NOT EXISTS idx_messages_status ON messages(status);
CREATE TABLE IF NOT EXISTS tasks (
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
  title TEXT NOT NULL, prompt TEXT NOT NULL, mode TEXT NOT NULL,
  state TEXT NOT NULL DEFAULT 'idle', plan_json TEXT, summary TEXT, error_json TEXT,
  provider_id TEXT, model_id TEXT, permission_mode TEXT NOT NULL,
  resumable_state_json TEXT, started_at INTEGER, completed_at INTEGER,
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_tasks_session_created ON tasks(session_id, created_at);
CREATE INDEX IF NOT EXISTS idx_tasks_state ON tasks(state);
CREATE TABLE IF NOT EXISTS task_steps (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
  index_no INTEGER NOT NULL, title TEXT NOT NULL, description TEXT,
  state TEXT NOT NULL DEFAULT 'pending', result TEXT, started_at INTEGER, completed_at INTEGER
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_task_steps_index ON task_steps(task_id, index_no);
CREATE TABLE IF NOT EXISTS tool_calls (
  id TEXT PRIMARY KEY,
  task_id TEXT REFERENCES tasks(id) ON DELETE CASCADE,
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  tool_name TEXT NOT NULL, input_json TEXT NOT NULL, output_json TEXT,
  status TEXT NOT NULL DEFAULT 'pending', approval TEXT NOT NULL DEFAULT 'none',
  error_json TEXT, duration_ms INTEGER, created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_tool_calls_task ON tool_calls(task_id);
CREATE INDEX IF NOT EXISTS idx_tool_calls_session ON tool_calls(session_id);
CREATE INDEX IF NOT EXISTS idx_tool_calls_session_created ON tool_calls(session_id, created_at);
CREATE TABLE IF NOT EXISTS file_changes (
  id TEXT PRIMARY KEY,
  task_id TEXT REFERENCES tasks(id) ON DELETE CASCADE,
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
  path TEXT NOT NULL, change_type TEXT NOT NULL, before_content TEXT, after_content TEXT,
  added_lines INTEGER NOT NULL DEFAULT 0, removed_lines INTEGER NOT NULL DEFAULT 0,
  status TEXT NOT NULL DEFAULT 'proposed', created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_file_changes_task ON file_changes(task_id);
CREATE INDEX IF NOT EXISTS idx_file_changes_session ON file_changes(session_id);
CREATE INDEX IF NOT EXISTS idx_file_changes_session_created ON file_changes(session_id, created_at DESC);
CREATE TABLE IF NOT EXISTS git_operations (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  operation TEXT NOT NULL, args_json TEXT, status TEXT NOT NULL, output TEXT, error TEXT,
  created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value_json TEXT, updated_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS agent_memory (
  id TEXT PRIMARY KEY,
  project_id TEXT REFERENCES projects(id) ON DELETE CASCADE,
  kind TEXT NOT NULL, content TEXT NOT NULL, tags_json TEXT NOT NULL DEFAULT '[]',
  source_session_id TEXT, created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_agent_memory_project ON agent_memory(project_id);
CREATE TABLE IF NOT EXISTS dependency_events (
  id TEXT PRIMARY KEY, domain_id TEXT NOT NULL, tool_id TEXT NOT NULL, action TEXT NOT NULL,
  command TEXT, exit_code INTEGER, ok INTEGER NOT NULL, detail_json TEXT NOT NULL DEFAULT '{}',
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_dependency_events_created ON dependency_events(created_at);
CREATE TABLE IF NOT EXISTS agent_skills (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, description TEXT NOT NULL DEFAULT '',
  content TEXT NOT NULL, tags_json TEXT NOT NULL DEFAULT '[]', source_task_id TEXT,
  project_id TEXT REFERENCES projects(id) ON DELETE CASCADE,
  use_count INTEGER NOT NULL DEFAULT 0, version INTEGER NOT NULL DEFAULT 1,
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_agent_skills_name ON agent_skills(name);
CREATE TABLE IF NOT EXISTS automations (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, prompt TEXT NOT NULL, schedule TEXT NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 1, channel TEXT NOT NULL DEFAULT 'none',
  target TEXT NOT NULL DEFAULT '', project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
  last_run_at INTEGER, next_run_at INTEGER NOT NULL,
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_automations_due ON automations(enabled, next_run_at);
CREATE TABLE IF NOT EXISTS usage_records (
  id TEXT PRIMARY KEY, provider_id TEXT, model_id TEXT, session_id TEXT, task_id TEXT,
  input_tokens INTEGER NOT NULL DEFAULT 0, output_tokens INTEGER NOT NULL DEFAULT 0,
  cached_input_tokens INTEGER NOT NULL DEFAULT 0, duration_ms INTEGER, ttft_ms INTEGER,
  estimated_cost_usd REAL, source TEXT NOT NULL DEFAULT 'provider', created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_usage_created ON usage_records(created_at);
CREATE INDEX IF NOT EXISTS idx_usage_session ON usage_records(session_id);
CREATE INDEX IF NOT EXISTS idx_usage_task ON usage_records(task_id);
CREATE TABLE IF NOT EXISTS file_index (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  path TEXT NOT NULL, language TEXT, size INTEGER NOT NULL DEFAULT 0,
  mtime_ms INTEGER NOT NULL DEFAULT 0, hash TEXT, ctime_ms INTEGER NOT NULL DEFAULT 0,
  inode INTEGER NOT NULL DEFAULT 0, lines INTEGER NOT NULL DEFAULT 0,
  import_count INTEGER NOT NULL DEFAULT 0, imports_json TEXT, symbols_json TEXT,
  indexed_at INTEGER NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_file_index_path ON file_index(project_id, path);
CREATE INDEX IF NOT EXISTS idx_file_index_project ON file_index(project_id);
"#;

const PROJECT_COLUMNS: &str =
    "id, name, path, description, git_remote, created_at, updated_at, default_branch, last_opened_at";
const SESSION_COLUMNS: &str =
    "id, title, mode, permission_mode, archived, pinned, created_at, updated_at, project_id, workspace_id, provider_id, model_id, model_variant";
const MESSAGE_COLUMNS: &str =
    "id, session_id, role, content, status, created_at, reasoning, tool_calls_json, tool_call_id, model, provider_id, usage_json, error_json";
const TASK_COLUMNS: &str =
    "id, session_id, title, prompt, mode, state, permission_mode, created_at, updated_at, project_id, plan_json, summary, error_json, provider_id, model_id, started_at, completed_at";
const TOOL_CALL_COLUMNS: &str =
    "id, session_id, tool_name, input_json, status, approval, created_at, task_id, output_json, error_json, duration_ms";
const FILE_CHANGE_COLUMNS: &str =
    "id, session_id, path, change_type, added_lines, removed_lines, status, created_at, task_id, project_id, before_content, after_content";
const MODEL_COLUMNS: &str =
    "id, provider_id, model_id, display_name, context_window, max_output_tokens, temperature, categories_json, supports_tools, supports_vision, supports_reasoning, is_default, reasoning_effort, supported_efforts_json, variant";
const PROVIDER_COLUMNS: &str =
    "id, kind, name, base_url, api_key_cipher, api_key_hint, enabled, supports_tools, supports_vision, created_at, updated_at";
const USAGE_COLUMNS: &str =
    "id, provider_id, model_id, session_id, task_id, input_tokens, output_tokens, cached_input_tokens, duration_ms, estimated_cost_usd, source, created_at";

/* --------------------------------------------------------------- bind values */

#[derive(Debug, Clone)]
pub enum Sql {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl ToSql for Sql {
    fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
        Ok(match self {
            Sql::Null => rusqlite::types::ToSqlOutput::Owned(rusqlite::types::Value::Null),
            Sql::Int(v) => rusqlite::types::ToSqlOutput::Owned(rusqlite::types::Value::Integer(*v)),
            Sql::Real(v) => rusqlite::types::ToSqlOutput::Owned(rusqlite::types::Value::Real(*v)),
            Sql::Text(v) => rusqlite::types::ToSqlOutput::Owned(rusqlite::types::Value::Text(v.clone())),
            Sql::Blob(v) => rusqlite::types::ToSqlOutput::Owned(rusqlite::types::Value::Blob(v.clone())),
        })
    }
}

pub fn sql_from_json(value: &Value) -> Sql {
    match value {
        Value::Null => Sql::Null,
        Value::Bool(b) => Sql::Int(if *b { 1 } else { 0 }),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Sql::Int(i)
            } else if let Some(f) = n.as_f64() {
                Sql::Real(f)
            } else {
                Sql::Null
            }
        }
        Value::String(s) => Sql::Text(s.clone()),
        other => Sql::Text(other.to_string()),
    }
}

/* --------------------------------------------------------- JSON row helpers */

fn s(row: &Value, key: &str) -> String {
    row.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string()
}
fn opt_s(row: &Value, key: &str) -> Option<String> {
    row.get(key).and_then(|v| v.as_str()).map(|s| s.to_string())
}
fn i(row: &Value, key: &str) -> i64 {
    row.get(key).and_then(|v| v.as_i64()).unwrap_or(0)
}
fn f(row: &Value, key: &str) -> f64 {
    row.get(key).and_then(|v| v.as_f64()).unwrap_or(0.0)
}
fn b(row: &Value, key: &str) -> bool {
    i(row, key) != 0
}
fn parse_optional_json(value: Option<String>) -> Value {
    match value {
        None => Value::Null,
        Some(v) if v.is_empty() => Value::Null,
        Some(v) => serde_json::from_str(&v).unwrap_or(Value::String(v)),
    }
}
fn collapsed_prompt(prompt: &str, limit: usize) -> String {
    let mut out = String::new();
    let mut prev_space = false;
    for c in prompt.chars() {
        if c.is_whitespace() {
            if !out.is_empty() && !prev_space {
                out.push(' ');
            }
            prev_space = true;
        } else {
            out.push(c);
            prev_space = false;
        }
    }
    let out = out.trim();
    if out.chars().count() > limit {
        out.chars().take(limit).collect()
    } else {
        out.to_string()
    }
}
fn project_ref(value: Option<&str>) -> Option<String> {
    match value {
        Some(v) if !v.is_empty() => Some(v.to_string()),
        _ => None,
    }
}
fn like_pattern(query: &str) -> String {
    let mut out = String::new();
    for c in query.chars() {
        if c == '\\' || c == '%' || c == '_' {
            out.push('\\');
        }
        out.push(c);
    }
    format!("%{out}%")
}
fn bool_value(value: Option<&Value>, fallback: bool) -> bool {
    match value {
        Some(Value::Bool(v)) => *v,
        _ => fallback,
    }
}
fn effort_list_input(value: Option<&Value>) -> Vec<Value> {
    let arr = match value {
        Some(Value::Array(a)) => a,
        _ => return Vec::new(),
    };
    let mut seen: Vec<String> = Vec::new();
    for item in arr {
        if let Value::String(v) = item {
            let e = to_lower(v.trim());
            if crate::reasoning_effort::VALID_EFFORTS.contains(&e.as_str()) && !seen.contains(&e) {
                seen.push(e);
            }
        }
    }
    seen.into_iter().map(Value::String).collect()
}
fn parse_effort_list(raw: Option<String>) -> Vec<Value> {
    let raw = match raw {
        Some(v) if !v.is_empty() => v,
        _ => return Vec::new(),
    };
    match serde_json::from_str::<Value>(&raw) {
        Ok(Value::Array(arr)) => arr
            .into_iter()
            .filter_map(|v| match v {
                Value::String(s) if crate::reasoning_effort::VALID_EFFORTS.contains(&s.as_str()) => {
                    Some(Value::String(s))
                }
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}
fn set_opt(map: &mut Map<String, Value>, key: &str, value: Option<String>) {
    if let Some(v) = value {
        map.insert(key.to_string(), Value::String(v));
    }
}

/* ------------------------------------------------------------------- Store */

pub struct Store {
    pub path: String,
    conn: Connection,
    settings_cache: HashMap<String, Value>,
    settings_loaded: bool,
    transaction_depth: u32,
}

impl Store {
    pub fn open(path: &str) -> Result<Self, NexusError> {
        let conn = Connection::open(path)
            .map_err(|e| NexusError::new(codes::E_DB, format!("Cannot open database {path}: {e}")))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA foreign_keys=ON;
             PRAGMA busy_timeout=5000;
             PRAGMA temp_store=MEMORY;
             PRAGMA cache_size=-65536;
             PRAGMA mmap_size=268435456;
             PRAGMA wal_autocheckpoint=4000;",
        )
        .map_err(|e| NexusError::new(codes::E_DB, format!("SQLite error: {e}")))?;
        Ok(Self {
            path: path.to_string(),
            conn,
            settings_cache: HashMap::new(),
            settings_loaded: false,
            transaction_depth: 0,
        })
    }

    fn exec(&self, sql: &str) -> Result<(), NexusError> {
        self.conn
            .execute_batch(sql)
            .map_err(|e| NexusError::new(codes::E_DB, format!("SQLite error: {e}")))
    }
    fn run(&self, sql: &str, params: &[Sql]) -> Result<(), NexusError> {
        self.conn
            .execute(sql, params_from_iter(params.iter()))
            .map(|_| ())
            .map_err(|e| NexusError::new(codes::E_DB, format!("SQLite error: {e}")))
    }
    fn query(&self, sql: &str, params: &[Sql]) -> Result<Vec<Value>, NexusError> {
        let mut stmt = self
            .conn
            .prepare_cached(sql)
            .map_err(|e| NexusError::new(codes::E_DB, format!("SQLite error: {e}")))?;
        let mut rows = stmt
            .query(params_from_iter(params.iter()))
            .map_err(|e| NexusError::new(codes::E_DB, format!("SQLite error: {e}")))?;
        let mut out = Vec::new();
        while let Some(row) = rows
            .next()
            .map_err(|e| NexusError::new(codes::E_DB, format!("SQLite error: {e}")))?
        {
            out.push(row_to_json(row));
        }
        Ok(out)
    }
    fn query_one(&self, sql: &str, params: &[Sql]) -> Result<Option<Value>, NexusError> {
        let mut stmt = self
            .conn
            .prepare_cached(sql)
            .map_err(|e| NexusError::new(codes::E_DB, format!("SQLite error: {e}")))?;
        let mut rows = stmt
            .query(params_from_iter(params.iter()))
            .map_err(|e| NexusError::new(codes::E_DB, format!("SQLite error: {e}")))?;
        match rows
            .next()
            .map_err(|e| NexusError::new(codes::E_DB, format!("SQLite error: {e}")))?
        {
            Some(row) => Ok(Some(row_to_json(row))),
            None => Ok(None),
        }
    }

    pub fn transaction<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, NexusError>,
    ) -> Result<T, NexusError> {
        if self.transaction_depth > 0 {
            return f(self);
        }
        self.transaction_depth += 1;
        self.exec("BEGIN;")?;
        match f(self) {
            Ok(value) => {
                self.exec("COMMIT;")?;
                self.transaction_depth -= 1;
                Ok(value)
            }
            Err(error) => {
                let _ = self.exec("ROLLBACK;");
                self.transaction_depth -= 1;
                Err(error)
            }
        }
    }

    fn column_exists(&self, table: &str, column: &str) -> Result<bool, NexusError> {
        let rows = self.query(&format!("PRAGMA table_info({table})"), &[])?;
        Ok(rows
            .iter()
            .any(|r| r.get("name").and_then(|v| v.as_str()) == Some(column)))
    }

    pub fn migrate(&mut self) -> Result<(), NexusError> {
        self.exec(SCHEMA)?;
        if !self.column_exists("models", "reasoning_effort")? {
            self.exec("ALTER TABLE models ADD COLUMN reasoning_effort TEXT NOT NULL DEFAULT 'medium';")?;
        }
        if !self.column_exists("models", "variant")? {
            self.exec("ALTER TABLE models ADD COLUMN variant TEXT NOT NULL DEFAULT '';")?;
        }
        if !self.column_exists("models", "supported_efforts_json")? {
            self.exec("ALTER TABLE models ADD COLUMN supported_efforts_json TEXT NOT NULL DEFAULT '[]';")?;
        }
        self.exec("DROP INDEX IF EXISTS uq_models_provider_model;")?;
        self.exec("CREATE UNIQUE INDEX IF NOT EXISTS uq_models_provider_model_variant ON models(provider_id, model_id, variant);")?;
        if !self.column_exists("sessions", "model_variant")? {
            self.exec("ALTER TABLE sessions ADD COLUMN model_variant TEXT NOT NULL DEFAULT '';")?;
        }
        if !self.column_exists("usage_records", "ttft_ms")? {
            self.exec("ALTER TABLE usage_records ADD COLUMN ttft_ms INTEGER;")?;
        }
        for (column, definition) in [
            ("ctime_ms", "INTEGER NOT NULL DEFAULT 0"),
            ("inode", "INTEGER NOT NULL DEFAULT 0"),
            ("lines", "INTEGER NOT NULL DEFAULT 0"),
            ("import_count", "INTEGER NOT NULL DEFAULT 0"),
            ("imports_json", "TEXT"),
            ("symbols_json", "TEXT"),
        ] {
            if !self.column_exists("file_index", column)? {
                self.exec(&format!("ALTER TABLE file_index ADD COLUMN {column} {definition};"))?;
            }
        }
        self.exec("CREATE INDEX IF NOT EXISTS idx_file_index_mtime ON file_index(project_id, mtime_ms);")?;
        self.exec("PRAGMA user_version=3;")?;
        Ok(())
    }

    pub fn seed_defaults(&mut self) -> Result<(), NexusError> {
        if self.setting_get("app.initialized", &Value::Null)? == Value::Bool(true) {
            return Ok(());
        }
        let defaults: Vec<(&str, Value)> = vec![
            ("appearance.theme", json!("light")),
            ("appearance.pet", json!(true)),
            ("appearance.fontSize", json!(16)),
            ("appearance.density", json!("comfortable")),
            ("language.locale", json!("vi")),
            ("agent.defaultMode", json!("agent")),
            ("agent.permissionMode", json!("workspace-write")),
            ("agent.fullAccess", json!(true)),
            ("agent.maxIterations", json!(0)),
            ("agent.maxToolCalls", json!(0)),
            ("agent.maxDurationMs", json!(0)),
            ("agent.maxStallIterations", json!(0)),
            ("agent.maxContinuations", json!(0)),
            ("agent.contextBudgetChars", json!(160000)),
            ("agent.autoVerify", json!(true)),
            ("agent.autoReview", json!(true)),
            ("agent.autoSelectSkills", json!(true)),
            ("computerUse.enabled", json!(false)),
            ("agent.planFirst", json!(true)),
            ("agent.autoPlan", json!(true)),
            ("agent.requirePlan", json!(true)),
            ("agent.planBeforeAction", json!(true)),
            ("workspace.defaultPermission", json!("workspace-write")),
            ("terminal.shell", json!("")),
            ("terminal.fontSize", json!(13)),
            ("git.autoFetch", json!(false)),
            ("notifications.native", json!(true)),
            ("notifications.taskComplete", json!(true)),
            ("panels.sidebarCollapsed", json!(false)),
            ("panels.sidebarWidth", json!(272)),
            ("panels.inspectorWidth", json!(360)),
            ("panels.inspectorCollapsed", json!(true)),
            ("editor.minimap", json!(true)),
            ("editor.wordWrap", json!(false)),
            ("app.initialized", json!(true)),
        ];
        self.transaction(|s| {
            for (key, value) in &defaults {
                s.setting_set(key, value.clone())?;
            }
            Ok(())
        })
    }

    pub fn stats(&self) -> Result<Value, NexusError> {
        let names = self.query(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
            &[],
        )?;
        let mut tables = Vec::new();
        for row in &names {
            let name = s(row, "name");
            let count = self.query_one(&format!("SELECT COUNT(*) AS count FROM \"{name}\""), &[])?;
            let rows = count.as_ref().map(|r| i(r, "count")).unwrap_or(0);
            tables.push(json!({ "name": name, "rows": rows }));
        }
        let size = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        Ok(json!({ "sizeBytes": size, "tables": tables }))
    }

    pub fn backup(&self, destination: &str) -> Result<String, NexusError> {
        if let Some(pos) = destination.rfind('/') {
            let _ = std::fs::create_dir_all(&destination[..pos]);
        }
        let escaped = destination.replace('\'', "''");
        self.exec(&format!("VACUUM INTO '{escaped}';"))
            .map_err(|e| NexusError::new(codes::E_DB, format!("Backup failed: {e}")))?;
        Ok(destination.to_string())
    }

    pub fn vacuum(&self) -> Result<(), NexusError> {
        self.exec("VACUUM;")
    }

    /* ------------------------------------------------------------- settings */

    fn ensure_settings_loaded(&mut self) -> Result<(), NexusError> {
        if self.settings_loaded {
            return Ok(());
        }
        self.settings_cache.clear();
        for row in self.query("SELECT key, value_json FROM settings", &[])? {
            let key = s(&row, "key");
            let raw = opt_s(&row, "value_json");
            self.settings_cache.insert(key, parse_optional_json(raw));
        }
        self.settings_loaded = true;
        Ok(())
    }

    pub fn settings_all(&self) -> Result<Value, NexusError> {
        let mut map = Map::new();
        for row in self.query("SELECT key, value_json FROM settings", &[])? {
            map.insert(s(&row, "key"), parse_optional_json(opt_s(&row, "value_json")));
        }
        Ok(Value::Object(map))
    }

    pub fn setting_get(&mut self, key: &str, fallback: &Value) -> Result<Value, NexusError> {
        self.ensure_settings_loaded()?;
        Ok(match self.settings_cache.get(key) {
            None | Some(Value::Null) => fallback.clone(),
            Some(v) => v.clone(),
        })
    }

    pub fn setting_set(&mut self, key: &str, value: Value) -> Result<(), NexusError> {
        let normalized = if value.is_null() { Value::Null } else { value };
        let serialized = serde_json::to_string(&normalized).unwrap_or_else(|_| "null".into());
        self.run(
            "INSERT INTO settings(key, value_json, updated_at) VALUES(?,?,?) \
             ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json, updated_at=excluded.updated_at",
            &[
                Sql::Text(sanitize_utf8(key.as_bytes())),
                Sql::Text(sanitize_utf8(serialized.as_bytes())),
                Sql::Int(now_ms() as i64),
            ],
        )?;
        if self.settings_loaded {
            if normalized.is_null() {
                self.settings_cache.remove(key);
            } else {
                self.settings_cache.insert(key.to_string(), normalized);
            }
        }
        Ok(())
    }

    pub fn setting_reset(&mut self, key: Option<&str>) -> Result<(), NexusError> {
        match key {
            Some(k) => {
                self.run("DELETE FROM settings WHERE key=?", &[Sql::Text(k.to_string())])?;
                if self.settings_loaded {
                    self.settings_cache.remove(k);
                }
            }
            None => {
                self.exec("DELETE FROM settings;")?;
                self.settings_cache.clear();
                self.settings_loaded = true;
            }
        }
        Ok(())
    }

    /* ----------------------------------------------------------- providers */

    fn provider_public_from_row(row: &Value) -> Value {
        let mut p = Map::new();
        p.insert("id".into(), json!(s(row, "id")));
        p.insert("kind".into(), json!(s(row, "kind")));
        p.insert("name".into(), json!(s(row, "name")));
        let cipher = opt_s(row, "api_key_cipher").unwrap_or_default();
        p.insert("hasApiKey".into(), json!(!cipher.is_empty()));
        p.insert("enabled".into(), json!(b(row, "enabled")));
        p.insert("supportsTools".into(), json!(b(row, "supports_tools")));
        p.insert("supportsVision".into(), json!(b(row, "supports_vision")));
        p.insert("createdAt".into(), json!(i(row, "created_at")));
        p.insert("updatedAt".into(), json!(i(row, "updated_at")));
        set_opt(&mut p, "baseUrl", opt_s(row, "base_url"));
        set_opt(&mut p, "apiKeyHint", opt_s(row, "api_key_hint"));
        Value::Object(p)
    }

    pub fn provider_list(&self) -> Result<Vec<Value>, NexusError> {
        let sql = format!("SELECT {PROVIDER_COLUMNS} FROM providers ORDER BY created_at DESC");
        Ok(self
            .query(&sql, &[])?
            .iter()
            .map(Self::provider_public_from_row)
            .collect())
    }

    pub fn provider_get(&self, id: &str) -> Result<Value, NexusError> {
        let sql = format!("SELECT {PROVIDER_COLUMNS} FROM providers WHERE id=?");
        match self.query_one(&sql, &[Sql::Text(id.to_string())])? {
            Some(r) => Ok(Self::provider_public_from_row(&r)),
            None => Err(NexusError::new(codes::E_CONFIG, format!("Provider {id} not found"))),
        }
    }

    pub fn provider_raw(&self, id: &str) -> Result<Value, NexusError> {
        let sql = format!("SELECT {PROVIDER_COLUMNS} FROM providers WHERE id=?");
        let row = self
            .query_one(&sql, &[Sql::Text(id.to_string())])?
            .ok_or_else(|| NexusError::new(codes::E_CONFIG, format!("Provider {id} not found")))?;
        let mut p = Map::new();
        p.insert("id".into(), json!(s(&row, "id")));
        p.insert("kind".into(), json!(s(&row, "kind")));
        p.insert("name".into(), json!(s(&row, "name")));
        p.insert("enabled".into(), json!(b(&row, "enabled")));
        p.insert("supportsTools".into(), json!(b(&row, "supports_tools")));
        p.insert("supportsVision".into(), json!(b(&row, "supports_vision")));
        if let Some(base) = opt_s(&row, "base_url") {
            if !base.is_empty() {
                p.insert("baseUrl".into(), json!(base));
            }
        }
        if let Some(cipher) = opt_s(&row, "api_key_cipher") {
            if !cipher.is_empty() {
                p.insert("apiKeyCipher".into(), json!(cipher));
            }
        }
        Ok(Value::Object(p))
    }

    pub fn provider_save(
        &mut self,
        input: &Value,
        cipher: Option<&str>,
        hint: Option<&str>,
    ) -> Result<Value, NexusError> {
        let id = json_str(input, "id", "");
        let kind = json_str(input, "kind", "");
        let name = json_str(input, "name", "").trim().to_string();
        let mut base_url = json_str(input, "baseUrl", "").trim().to_string();
        let enabled = bool_value(input.get("enabled"), true);
        let now = now_ms() as i64;
        if !id.is_empty() {
            let existing = self.provider_raw(&id)?;
            if base_url.is_empty() {
                base_url = json_str(&existing, "baseUrl", "");
            }
            self.run(
                "UPDATE providers SET kind=?, name=?, base_url=?, enabled=?, updated_at=? WHERE id=?",
                &[
                    Sql::Text(sanitize_utf8(kind.as_bytes())),
                    Sql::Text(sanitize_utf8(name.as_bytes())),
                    if base_url.is_empty() { Sql::Null } else { Sql::Text(sanitize_utf8(base_url.as_bytes())) },
                    Sql::Int(if enabled { 1 } else { 0 }),
                    Sql::Int(now),
                    Sql::Text(id.clone()),
                ],
            )?;
            if let Some(c) = cipher {
                self.run(
                    "UPDATE providers SET api_key_cipher=?, api_key_hint=? WHERE id=?",
                    &[
                        if c.is_empty() { Sql::Null } else { Sql::Text(sanitize_utf8(c.as_bytes())) },
                        match hint { Some(h) if !h.is_empty() => Sql::Text(sanitize_utf8(h.as_bytes())), _ => Sql::Null },
                        Sql::Text(id.clone()),
                    ],
                )?;
            }
            return self.provider_get(&id);
        }
        let new_id = uuid();
        self.run(
            "INSERT INTO providers(id,kind,name,base_url,api_key_cipher,api_key_hint,enabled,supports_tools,supports_vision,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
            &[
                Sql::Text(new_id.clone()),
                Sql::Text(sanitize_utf8(kind.as_bytes())),
                Sql::Text(sanitize_utf8(name.as_bytes())),
                if base_url.is_empty() { Sql::Null } else { Sql::Text(sanitize_utf8(base_url.as_bytes())) },
                match cipher { Some(c) if !c.is_empty() => Sql::Text(sanitize_utf8(c.as_bytes())), _ => Sql::Null },
                match hint { Some(h) if !h.is_empty() => Sql::Text(sanitize_utf8(h.as_bytes())), _ => Sql::Null },
                Sql::Int(if enabled { 1 } else { 0 }),
                Sql::Int(if bool_value(input.get("supportsTools"), true) { 1 } else { 0 }),
                Sql::Int(if bool_value(input.get("supportsVision"), false) { 1 } else { 0 }),
                Sql::Int(now), Sql::Int(now),
            ],
        )?;
        self.provider_get(&new_id)
    }

    pub fn provider_set_key(
        &mut self,
        id: &str,
        cipher: Option<&str>,
        hint: Option<&str>,
    ) -> Result<Value, NexusError> {
        self.provider_raw(id)?;
        self.run(
            "UPDATE providers SET api_key_cipher=?, api_key_hint=?, updated_at=? WHERE id=?",
            &[
                match cipher { Some(c) if !c.is_empty() => Sql::Text(sanitize_utf8(c.as_bytes())), _ => Sql::Null },
                match hint { Some(h) if !h.is_empty() => Sql::Text(sanitize_utf8(h.as_bytes())), _ => Sql::Null },
                Sql::Int(now_ms() as i64),
                Sql::Text(id.to_string()),
            ],
        )?;
        self.provider_get(id)
    }

    pub fn provider_remove(&mut self, id: &str) -> Result<(), NexusError> {
        self.run("DELETE FROM providers WHERE id=?", &[Sql::Text(id.to_string())])
    }

    /* -------------------------------------------------------------- models */

    fn model_from_row(row: &Value) -> Value {
        let mut m = Map::new();
        m.insert("id".into(), json!(s(row, "id")));
        m.insert("providerId".into(), json!(s(row, "provider_id")));
        m.insert("modelId".into(), json!(s(row, "model_id")));
        m.insert("displayName".into(), json!(s(row, "display_name")));
        m.insert("contextWindow".into(), json!(i(row, "context_window")));
        m.insert("maxOutputTokens".into(), json!(i(row, "max_output_tokens")));
        m.insert("temperature".into(), json!(f(row, "temperature")));
        let categories = parse_optional_json(opt_s(row, "categories_json"));
        m.insert("categories".into(), if categories.is_array() { categories } else { json!([]) });
        m.insert("supportsTools".into(), json!(b(row, "supports_tools")));
        m.insert("supportsVision".into(), json!(b(row, "supports_vision")));
        m.insert("supportsReasoning".into(), json!(b(row, "supports_reasoning")));
        m.insert("isDefault".into(), json!(b(row, "is_default")));
        let effort = opt_s(row, "reasoning_effort").unwrap_or_else(|| "medium".into());
        m.insert("reasoningEffort".into(), json!(crate::reasoning_effort::normalize_effort(&effort)));
        m.insert("supportedReasoningEfforts".into(), Value::Array(parse_effort_list(opt_s(row, "supported_efforts_json"))));
        m.insert("variant".into(), json!(opt_s(row, "variant").unwrap_or_default()));
        Value::Object(m)
    }

    pub fn model_list(&self, provider_id: Option<&str>) -> Result<Vec<Value>, NexusError> {
        let rows = match provider_id {
            Some(pid) => {
                let sql = format!("SELECT {MODEL_COLUMNS} FROM models WHERE provider_id=? ORDER BY is_default DESC, created_at DESC");
                self.query(&sql, &[Sql::Text(pid.to_string())])?
            }
            None => {
                let sql = format!("SELECT {MODEL_COLUMNS} FROM models ORDER BY is_default DESC, created_at DESC");
                self.query(&sql, &[])?
            }
        };
        Ok(rows.iter().map(Self::model_from_row).collect())
    }

    pub fn model_get(&self, id: &str) -> Result<Value, NexusError> {
        let sql = format!("SELECT {MODEL_COLUMNS} FROM models WHERE id=?");
        match self.query_one(&sql, &[Sql::Text(id.to_string())])? {
            Some(r) => Ok(Self::model_from_row(&r)),
            None => Err(NexusError::new(codes::E_CONFIG, format!("Model {id} not found"))),
        }
    }

    pub fn model_default(&self) -> Result<Value, NexusError> {
        let sql = format!("SELECT {MODEL_COLUMNS} FROM models WHERE is_default=1 ORDER BY created_at ASC LIMIT 1");
        Ok(self.query_one(&sql, &[])?.map(|r| Self::model_from_row(&r)).unwrap_or(Value::Null))
    }

    pub fn model_find_by_wire(&self, provider_id: &str, model_id: &str, variant: &str) -> Result<Value, NexusError> {
        let exact = self.query_one(
            &format!("SELECT {MODEL_COLUMNS} FROM models WHERE provider_id=? AND model_id=? AND variant=? ORDER BY is_default DESC, created_at ASC LIMIT 1"),
            &[Sql::Text(provider_id.into()), Sql::Text(model_id.into()), Sql::Text(variant.into())],
        )?;
        if let Some(r) = exact {
            return Ok(Self::model_from_row(&r));
        }
        if !variant.is_empty() {
            if let Some(r) = self.query_one(
                &format!("SELECT {MODEL_COLUMNS} FROM models WHERE provider_id=? AND model_id=? AND variant='' ORDER BY is_default DESC, created_at ASC LIMIT 1"),
                &[Sql::Text(provider_id.into()), Sql::Text(model_id.into())],
            )? {
                return Ok(Self::model_from_row(&r));
            }
        }
        if let Some(r) = self.query_one(
            &format!("SELECT {MODEL_COLUMNS} FROM models WHERE provider_id=? AND model_id=? ORDER BY is_default DESC, created_at ASC LIMIT 1"),
            &[Sql::Text(provider_id.into()), Sql::Text(model_id.into())],
        )? {
            return Ok(Self::model_from_row(&r));
        }
        Ok(Value::Null)
    }

    pub fn model_save(&mut self, input: &Value) -> Result<Value, NexusError> {
        let provider_id = json_str(input, "providerId", "");
        let model_id = json_str(input, "modelId", "");
        self.provider_raw(&provider_id)?;
        let variant = json_str(input, "variant", "");
        let requested_effort = match input.get("reasoningEffort") {
            Some(Value::String(v)) => crate::reasoning_effort::normalize_effort(v),
            _ => String::new(),
        };
        let mut id = json_str(input, "id", "");
        let mut existing = if id.is_empty() {
            Value::Null
        } else {
            self.model_get(&id).unwrap_or(Value::Null)
        };
        if existing.is_null() {
            if let Some(r) = self.query_one(
                &format!("SELECT {MODEL_COLUMNS} FROM models WHERE provider_id=? AND model_id=? AND variant=? LIMIT 1"),
                &[Sql::Text(provider_id.clone()), Sql::Text(model_id.clone()), Sql::Text(variant.clone())],
            )? {
                existing = Self::model_from_row(&r);
            }
        }
        let now = now_ms() as i64;
        if !existing.is_null() {
            let existing_id = s(&existing, "id");
            let display_name = json_str(input, "displayName", &s(&existing, "displayName"));
            let context_window = json_int(input, "contextWindow", i(&existing, "contextWindow"));
            let max_output = json_int(input, "maxOutputTokens", i(&existing, "maxOutputTokens"));
            let temperature = json_double(input, "temperature", f(&existing, "temperature"));
            let categories = input.get("categories").cloned().unwrap_or_else(|| existing.get("categories").cloned().unwrap_or(json!([])));
            let reasoning_effort = if requested_effort.is_empty() {
                json_str(&existing, "reasoningEffort", "medium")
            } else {
                requested_effort
            };
            let supported = match input.get("supportedReasoningEfforts") {
                Some(v) => effort_list_input(Some(v)),
                None => existing.get("supportedReasoningEfforts").and_then(|v| v.as_array()).cloned().unwrap_or_default(),
            };
            self.run(
                "UPDATE models SET model_id=?, display_name=?, context_window=?, max_output_tokens=?, temperature=?, categories_json=?, supports_tools=?, supports_vision=?, supports_reasoning=?, reasoning_effort=?, supported_efforts_json=?, variant=? WHERE id=?",
                &[
                    Sql::Text(sanitize_utf8(model_id.as_bytes())),
                    Sql::Text(sanitize_utf8(display_name.as_bytes())),
                    Sql::Int(context_window), Sql::Int(max_output), Sql::Real(temperature),
                    Sql::Text(sanitize_utf8(categories.to_string().as_bytes())),
                    Sql::Int(if bool_value(input.get("supportsTools"), b(&existing, "supportsTools")) { 1 } else { 0 }),
                    Sql::Int(if bool_value(input.get("supportsVision"), b(&existing, "supportsVision")) { 1 } else { 0 }),
                    Sql::Int(if bool_value(input.get("supportsReasoning"), b(&existing, "supportsReasoning")) { 1 } else { 0 }),
                    Sql::Text(reasoning_effort),
                    Sql::Text(sanitize_utf8(Value::Array(supported).to_string().as_bytes())),
                    Sql::Text(sanitize_utf8(json_str(input, "variant", &s(&existing, "variant")).as_bytes())),
                    Sql::Text(existing_id.clone()),
                ],
            )?;
            return self.model_get(&existing_id);
        }
        id = uuid();
        let mut display_name = json_str(input, "displayName", "").trim().to_string();
        if display_name.is_empty() {
            display_name = if variant.is_empty() { model_id.clone() } else { format!("{model_id} · {variant}") };
        }
        let categories = input.get("categories").cloned().unwrap_or(json!(["general"]));
        let reasoning_effort = if requested_effort.is_empty() { "medium".to_string() } else { requested_effort };
        let supported = effort_list_input(input.get("supportedReasoningEfforts"));
        self.run(
            "INSERT INTO models(id,provider_id,model_id,display_name,context_window,max_output_tokens,temperature,categories_json,supports_tools,supports_vision,supports_reasoning,is_default,created_at,reasoning_effort,supported_efforts_json,variant) VALUES(?,?,?,?,?,?,?,?,?,?,?,0,?,?,?,?)",
            &[
                Sql::Text(id.clone()),
                Sql::Text(sanitize_utf8(provider_id.as_bytes())),
                Sql::Text(sanitize_utf8(model_id.as_bytes())),
                Sql::Text(sanitize_utf8(display_name.as_bytes())),
                Sql::Int(json_int(input, "contextWindow", 32768)),
                Sql::Int(json_int(input, "maxOutputTokens", 8192)),
                Sql::Real(json_double(input, "temperature", 0.2)),
                Sql::Text(sanitize_utf8(categories.to_string().as_bytes())),
                Sql::Int(if bool_value(input.get("supportsTools"), true) { 1 } else { 0 }),
                Sql::Int(if bool_value(input.get("supportsVision"), false) { 1 } else { 0 }),
                Sql::Int(if bool_value(input.get("supportsReasoning"), false) { 1 } else { 0 }),
                Sql::Int(now),
                Sql::Text(reasoning_effort),
                Sql::Text(sanitize_utf8(Value::Array(supported).to_string().as_bytes())),
                Sql::Text(sanitize_utf8(variant.as_bytes())),
            ],
        )?;
        let count = self.query_one("SELECT COUNT(*) AS count FROM models WHERE is_default=1", &[])?;
        if count.map(|r| i(&r, "count")).unwrap_or(0) == 0 {
            self.model_set_default(&id)?;
        }
        self.model_get(&id)
    }

    pub fn model_set_default(&mut self, id: &str) -> Result<(), NexusError> {
        self.model_get(id)?;
        self.transaction(|s| {
            s.run("UPDATE models SET is_default=0 WHERE is_default=1;", &[])?;
            s.run("UPDATE models SET is_default=1 WHERE id=?", &[Sql::Text(id.to_string())])?;
            Ok(())
        })
    }

    pub fn model_remove(&mut self, id: &str) -> Result<(), NexusError> {
        self.run("DELETE FROM models WHERE id=?", &[Sql::Text(id.to_string())])
    }

    /* ----------------------------------------------------------- projects */

    fn project_from_row(row: &Value) -> Value {
        let mut p = Map::new();
        p.insert("id".into(), json!(s(row, "id")));
        p.insert("name".into(), json!(s(row, "name")));
        p.insert("path".into(), json!(s(row, "path")));
        p.insert("createdAt".into(), json!(i(row, "created_at")));
        p.insert("updatedAt".into(), json!(i(row, "updated_at")));
        set_opt(&mut p, "description", opt_s(row, "description"));
        set_opt(&mut p, "gitRemote", opt_s(row, "git_remote"));
        set_opt(&mut p, "defaultBranch", opt_s(row, "default_branch"));
        if let Some(v) = row.get("last_opened_at").and_then(|v| v.as_i64()) {
            p.insert("lastOpenedAt".into(), json!(v));
        }
        Value::Object(p)
    }

    pub fn project_list(&self) -> Result<Vec<Value>, NexusError> {
        let sql = format!("SELECT {PROJECT_COLUMNS} FROM projects ORDER BY last_opened_at DESC, updated_at DESC");
        Ok(self.query(&sql, &[])?.iter().map(Self::project_from_row).collect())
    }

    pub fn project_get(&self, id: &str) -> Result<Value, NexusError> {
        let sql = format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE id=?");
        match self.query_one(&sql, &[Sql::Text(id.to_string())])? {
            Some(r) => Ok(Self::project_from_row(&r)),
            None => Err(NexusError::new(codes::E_DB, format!("Project {id} not found"))),
        }
    }

    pub fn project_find_by_path(&self, path: &str) -> Result<Value, NexusError> {
        let sql = format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE path=?");
        Ok(self
            .query_one(&sql, &[Sql::Text(path.to_string())])?
            .map(|r| Self::project_from_row(&r))
            .unwrap_or(Value::Null))
    }

    /// Tìm project theo tên (chính xác) — dùng để cứu session cũ tham chiếu
    /// project bằng name thay vì id.
    pub fn project_find_by_name(&self, name: &str) -> Result<Value, NexusError> {
        let sql = format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE name=? LIMIT 1");
        Ok(self
            .query_one(&sql, &[Sql::Text(name.to_string())])?
            .map(|r| Self::project_from_row(&r))
            .unwrap_or(Value::Null))
    }

    /// projectId hợp lệ = tồn tại theo id HOẶC theo tên (legacy). Trả None nếu
    /// không tìm thấy để session không bị treo với project rỗng.
    pub fn project_ref_valid(&self, project_id: &str) -> Option<String> {
        if project_id.is_empty() {
            return None;
        }
        if !self.project_get(project_id).ok()?.is_null() {
            return Some(project_id.to_string());
        }
        let by_name = self.project_find_by_name(project_id).ok()?;
        if by_name.is_null() {
            return None;
        }
        Some(json_str(&by_name, "id", ""))
    }

    pub fn project_open(
        &mut self,
        path: &str,
        name: &str,
        git_remote: Option<&str>,
        default_branch: Option<&str>,
    ) -> Result<Value, NexusError> {
        let existing = self.project_find_by_path(path)?;
        let now = now_ms() as i64;
        let name = if name.trim().is_empty() {
            basename(path)
        } else {
            name.to_string()
        };
        let name = name.as_str();
        if !existing.is_null() {
            let id = s(&existing, "id");
            self.transaction(|s| {
                s.run(
                    "UPDATE projects SET name=?, last_opened_at=?, updated_at=?, git_remote=COALESCE(?, git_remote), default_branch=COALESCE(?, default_branch) WHERE id=?",
                    &[
                        Sql::Text(name.to_string()), Sql::Int(now), Sql::Int(now),
                        match git_remote { Some(v) if !v.is_empty() => Sql::Text(v.to_string()), _ => Sql::Null },
                        match default_branch { Some(v) if !v.is_empty() => Sql::Text(v.to_string()), _ => Sql::Null },
                        Sql::Text(id.clone()),
                    ],
                )?;
                Ok(())
            })?;
            return self.project_get(&id);
        }
        let id = uuid();
        self.run(
            "INSERT INTO projects(id,name,path,git_remote,default_branch,last_opened_at,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?)",
            &[
                Sql::Text(id.clone()),
                Sql::Text(sanitize_utf8(name.as_bytes())),
                Sql::Text(sanitize_utf8(path.as_bytes())),
                match git_remote { Some(v) if !v.is_empty() => Sql::Text(sanitize_utf8(v.as_bytes())), _ => Sql::Null },
                match default_branch { Some(v) if !v.is_empty() => Sql::Text(sanitize_utf8(v.as_bytes())), _ => Sql::Null },
                Sql::Int(now), Sql::Int(now), Sql::Int(now),
            ],
        )?;
        self.project_get(&id)
    }

    pub fn project_update(&mut self, id: &str, patch: &Value) -> Result<Value, NexusError> {
        let existing = self.project_get(id)?;
        let name = json_str(patch, "name", &s(&existing, "name"));
        let description = match patch.get("description") {
            Some(Value::String(v)) => Some(v.clone()),
            None => opt_s(&existing, "description"),
            _ => None,
        };
        self.run(
            "UPDATE projects SET name=?, description=?, updated_at=? WHERE id=?",
            &[
                Sql::Text(sanitize_utf8(name.as_bytes())),
                match description { Some(d) => Sql::Text(sanitize_utf8(d.as_bytes())), None => Sql::Null },
                Sql::Int(now_ms() as i64),
                Sql::Text(id.to_string()),
            ],
        )?;
        self.project_get(id)
    }

    pub fn project_remove(&mut self, id: &str) -> Result<(), NexusError> {
        self.run("DELETE FROM projects WHERE id=?", &[Sql::Text(id.to_string())])
    }

    pub fn project_search(&self, query: &str, limit: i64) -> Result<Vec<Value>, NexusError> {
        let pattern = like_pattern(query);
        let cap = std::cmp::max(1, if limit == 0 { 10 } else { limit });
        let sql = format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE name LIKE ? ESCAPE '\\' OR path LIKE ? ESCAPE '\\' LIMIT ?");
        Ok(self
            .query(&sql, &[Sql::Text(pattern.clone()), Sql::Text(pattern), Sql::Int(cap)])?
            .iter()
            .map(Self::project_from_row)
            .collect())
    }

    /* ---------------------------------------------------------- sessions */

    fn session_from_row(row: &Value) -> Value {
        let mut sess = Map::new();
        sess.insert("id".into(), json!(s(row, "id")));
        sess.insert("title".into(), json!(s(row, "title")));
        sess.insert("mode".into(), json!(s(row, "mode")));
        sess.insert("permissionMode".into(), json!(s(row, "permission_mode")));
        sess.insert("archived".into(), json!(b(row, "archived")));
        sess.insert("pinned".into(), json!(b(row, "pinned")));
        sess.insert("createdAt".into(), json!(i(row, "created_at")));
        sess.insert("updatedAt".into(), json!(i(row, "updated_at")));
        sess.insert("modelVariant".into(), json!(opt_s(row, "model_variant").unwrap_or_default()));
        set_opt(&mut sess, "projectId", opt_s(row, "project_id"));
        set_opt(&mut sess, "workspaceId", opt_s(row, "workspace_id"));
        set_opt(&mut sess, "providerId", opt_s(row, "provider_id"));
        set_opt(&mut sess, "modelId", opt_s(row, "model_id"));
        Value::Object(sess)
    }

    pub fn session_list(&self, filter: &Value) -> Result<Vec<Value>, NexusError> {
        let mut sql = format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE 1=1");
        let mut values: Vec<Sql> = Vec::new();
        if filter.is_object() {
            if let Some(pid) = filter.get("projectId").and_then(|v| v.as_str()) {
                sql += " AND project_id=?";
                values.push(Sql::Text(pid.to_string()));
            }
            if let Some(archived) = filter.get("archived").and_then(|v| v.as_bool()) {
                sql += " AND archived=?";
                values.push(Sql::Int(if archived { 1 } else { 0 }));
            }
            let query = filter.get("query").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            if !query.is_empty() {
                sql += " AND title LIKE ? ESCAPE '\\'";
                values.push(Sql::Text(like_pattern(&query)));
            }
        }
        sql += " ORDER BY pinned DESC, updated_at DESC LIMIT 200";
        Ok(self.query(&sql, &values)?.iter().map(Self::session_from_row).collect())
    }

    pub fn session_get(&self, id: &str) -> Result<Value, NexusError> {
        let sql = format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE id=?");
        Ok(self
            .query_one(&sql, &[Sql::Text(id.to_string())])?
            .map(|r| Self::session_from_row(&r))
            .unwrap_or(Value::Null))
    }

    pub fn session_create(&mut self, input: &Value) -> Result<Value, NexusError> {
        let id = uuid();
        let now = now_ms() as i64;
        let mut title = json_str(input, "title", "").trim().to_string();
        if title.is_empty() {
            title = "Phiên mới".to_string();
        }
        let mode = json_str(input, "mode", "agent");
        let permission_mode = json_str(input, "permissionMode", "workspace-write");
        let model_variant = input.get("modelVariant").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let sql = format!(
            "INSERT INTO sessions(id,project_id,title,mode,provider_id,model_id,permission_mode,archived,pinned,created_at,updated_at,model_variant) VALUES(?,?,?,?,?,?,?,0,0,?,?,?) RETURNING {SESSION_COLUMNS}"
        );
        let params = [
            Sql::Text(id),
            match input.get("projectId").and_then(|v| v.as_str()) {
                Some(v) => match self.project_ref_valid(v) {
                    Some(valid) => Sql::Text(valid),
                    None => Sql::Null,
                },
                None => Sql::Null,
            },
            Sql::Text(sanitize_utf8(title.as_bytes())),
            Sql::Text(mode),
            match input.get("providerId").and_then(|v| v.as_str()) { Some(v) => Sql::Text(v.to_string()), None => Sql::Null },
            match input.get("modelId").and_then(|v| v.as_str()) { Some(v) => Sql::Text(v.to_string()), None => Sql::Null },
            Sql::Text(permission_mode),
            Sql::Int(now), Sql::Int(now),
            Sql::Text(sanitize_utf8(model_variant.as_bytes())),
        ];
        Ok(self
            .query_one(&sql, &params)?
            .map(|r| Self::session_from_row(&r))
            .unwrap_or(Value::Null))
    }

    pub fn session_update(&mut self, id: &str, patch: &Value) -> Result<Value, NexusError> {
        let existing = self.session_get(id)?;
        if existing.is_null() {
            return Err(NexusError::new(codes::E_DB, format!("Session {id} not found")));
        }
        let title = json_str(patch, "title", &s(&existing, "title"));
        let mode = json_str(patch, "mode", &s(&existing, "mode"));
        let permission_mode = json_str(patch, "permissionMode", &s(&existing, "permissionMode"));
        let provider_id = patch.get("providerId").and_then(|v| v.as_str()).map(|v| v.to_string()).or_else(|| opt_s(&existing, "providerId"));
        let model_id = patch.get("modelId").and_then(|v| v.as_str()).map(|v| v.to_string()).or_else(|| opt_s(&existing, "modelId"));
        let project_id = match patch.get("projectId").and_then(|v| v.as_str()) {
            Some(v) => self.project_ref_valid(v),
            None => opt_s(&existing, "projectId"),
        };
        let model_variant = patch.get("modelVariant").and_then(|v| v.as_str()).map(|v| v.to_string()).unwrap_or_else(|| s(&existing, "modelVariant"));
        let archived = bool_value(patch.get("archived"), b(&existing, "archived"));
        let pinned = bool_value(patch.get("pinned"), b(&existing, "pinned"));
        self.run(
            "UPDATE sessions SET title=?, mode=?, provider_id=?, model_id=?, permission_mode=?, archived=?, pinned=?, project_id=?, model_variant=?, updated_at=? WHERE id=?",
            &[
                Sql::Text(sanitize_utf8(title.as_bytes())),
                Sql::Text(mode),
                match provider_id { Some(v) => Sql::Text(v), None => Sql::Null },
                match model_id { Some(v) => Sql::Text(v), None => Sql::Null },
                Sql::Text(permission_mode),
                Sql::Int(if archived { 1 } else { 0 }),
                Sql::Int(if pinned { 1 } else { 0 }),
                match project_id { Some(v) => Sql::Text(v), None => Sql::Null },
                Sql::Text(sanitize_utf8(model_variant.as_bytes())),
                Sql::Int(now_ms() as i64),
                Sql::Text(id.to_string()),
            ],
        )?;
        self.session_get(id)
    }

    pub fn session_touch(&self, id: &str) -> Result<(), NexusError> {
        self.run("UPDATE sessions SET updated_at=? WHERE id=?", &[Sql::Int(now_ms() as i64), Sql::Text(id.to_string())])
    }

    pub fn session_duplicate(&mut self, id: &str) -> Result<Value, NexusError> {
        let source = self.session_get(id)?;
        if source.is_null() {
            return Err(NexusError::new(codes::E_DB, format!("Session {id} not found")));
        }
        let mut input = Map::new();
        input.insert("title".into(), json!(format!("{} (bản sao)", s(&source, "title"))));
        input.insert("mode".into(), json!(s(&source, "mode")));
        input.insert("permissionMode".into(), json!(s(&source, "permissionMode")));
        if let Some(v) = opt_s(&source, "projectId") { input.insert("projectId".into(), json!(v)); }
        if let Some(v) = opt_s(&source, "providerId") { input.insert("providerId".into(), json!(v)); }
        if let Some(v) = opt_s(&source, "modelId") { input.insert("modelId".into(), json!(v)); }
        if let Some(v) = opt_s(&source, "modelVariant") { input.insert("modelVariant".into(), json!(v)); }
        let copy = self.session_create(&Value::Object(input))?;
        let copy_id = s(&copy, "id");
        self.run(
            "INSERT INTO messages(id,session_id,role,content,reasoning,tool_calls_json,tool_call_id,model,provider_id,usage_json,status,error_json,created_at) \
             SELECT lower(hex(randomblob(16))), ?, role, COALESCE(content,''), reasoning, tool_calls_json, tool_call_id, model, provider_id, usage_json, COALESCE(status,'complete'), error_json, CAST(unixepoch('subsec')*1000 AS INTEGER) \
             FROM messages WHERE session_id=? ORDER BY created_at, rowid",
            &[Sql::Text(copy_id), Sql::Text(id.to_string())],
        )?;
        Ok(copy)
    }

    pub fn session_remove(&mut self, id: &str) -> Result<(), NexusError> {
        self.run("DELETE FROM sessions WHERE id=?", &[Sql::Text(id.to_string())])
    }

    pub fn session_export(&self, id: &str) -> Result<String, NexusError> {
        let session = self.session_get(id)?;
        if session.is_null() {
            return Err(NexusError::new(codes::E_DB, format!("Session {id} not found")));
        }
        let mut out = format!("# {}\n\n", s(&session, "title"));
        out += &format!("_Mode: {} · {}_\n\n", s(&session, "mode"), crate::util::iso_from_ms(i(&session, "createdAt")));
        for message in self.message_list(id)? {
            let role = s(&message, "role");
            if role == "system" {
                continue;
            }
            let content = s(&message, "content");
            if role == "assistant"
                && (crate::util::starts_with(&content, "Mô hình chỉ trả về phần suy luận")
                    || crate::util::starts_with(&content, "Model không trả về nội dung")
                    || crate::util::starts_with(&content, "Model trả về phản hồi rỗng"))
            {
                continue;
            }
            let label = match role.as_str() {
                "user" => "Người dùng",
                "assistant" => "NEXUS",
                _ => "Tool",
            };
            out += &format!("## {label}\n\n{content}\n\n");
            if let Some(reasoning) = opt_s(&message, "reasoning") {
                if !reasoning.is_empty() {
                    out += &format!("<details><summary>Reasoning</summary>\n\n{reasoning}\n\n</details>\n\n");
                }
            }
        }
        Ok(out)
    }

    /* ---------------------------------------------------------- messages */

    fn message_from_row(row: &Value) -> Value {
        let mut m = Map::new();
        m.insert("id".into(), json!(s(row, "id")));
        m.insert("sessionId".into(), json!(s(row, "session_id")));
        m.insert("role".into(), json!(s(row, "role")));
        m.insert("content".into(), json!(s(row, "content")));
        m.insert("status".into(), json!(s(row, "status")));
        m.insert("createdAt".into(), json!(i(row, "created_at")));
        let opt_text = |key: &str| -> Option<String> { opt_s(row, key).filter(|v| !v.is_empty()) };
        if let Some(v) = opt_text("reasoning") { m.insert("reasoning".into(), json!(v)); }
        let tool_calls = parse_optional_json(opt_s(row, "tool_calls_json"));
        if !tool_calls.is_null() { m.insert("toolCalls".into(), tool_calls); }
        if let Some(v) = opt_text("tool_call_id") { m.insert("toolCallId".into(), json!(v)); }
        if let Some(v) = opt_text("model") { m.insert("model".into(), json!(v)); }
        if let Some(v) = opt_text("provider_id") { m.insert("providerId".into(), json!(v)); }
        let usage = parse_optional_json(opt_s(row, "usage_json"));
        if !usage.is_null() { m.insert("usage".into(), usage); }
        let error = parse_optional_json(opt_s(row, "error_json"));
        if !error.is_null() { m.insert("error".into(), error); }
        Value::Object(m)
    }

    pub fn message_list(&self, session_id: &str) -> Result<Vec<Value>, NexusError> {
        let sql = format!("SELECT {MESSAGE_COLUMNS} FROM messages WHERE session_id=? ORDER BY created_at, rowid");
        Ok(self.query(&sql, &[Sql::Text(session_id.to_string())])?.iter().map(Self::message_from_row).collect())
    }

    pub fn message_get(&self, id: &str) -> Result<Value, NexusError> {
        let sql = format!("SELECT {MESSAGE_COLUMNS} FROM messages WHERE id=?");
        Ok(self.query_one(&sql, &[Sql::Text(id.to_string())])?.map(|r| Self::message_from_row(&r)).unwrap_or(Value::Null))
    }

    pub fn message_create(&mut self, input: &Value) -> Result<Value, NexusError> {
        let id = json_str(input, "id", &uuid());
        let sql = format!(
            "INSERT INTO messages(id,session_id,role,content,reasoning,tool_calls_json,tool_call_id,model,provider_id,usage_json,status,error_json,created_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?) RETURNING {MESSAGE_COLUMNS}"
        );
        let params = [
            Sql::Text(id),
            Sql::Text(json_str(input, "sessionId", "")),
            Sql::Text(json_str(input, "role", "")),
            Sql::Text(json_str(input, "content", "")),
            match input.get("reasoning") { Some(Value::String(v)) => Sql::Text(sanitize_utf8(v.as_bytes())), _ => Sql::Null },
            match input.get("toolCalls") { Some(v) => Sql::Text(v.to_string()), None => Sql::Null },
            match input.get("toolCallId").and_then(|v| v.as_str()) { Some(v) => Sql::Text(v.to_string()), None => Sql::Null },
            match input.get("model").and_then(|v| v.as_str()) { Some(v) => Sql::Text(v.to_string()), None => Sql::Null },
            match input.get("providerId").and_then(|v| v.as_str()) { Some(v) => Sql::Text(v.to_string()), None => Sql::Null },
            match input.get("usage") { Some(v) => Sql::Text(v.to_string()), None => Sql::Null },
            Sql::Text(json_str(input, "status", "complete")),
            match input.get("error") { Some(v) => Sql::Text(v.to_string()), None => Sql::Null },
            Sql::Int(json_int(input, "createdAt", now_ms() as i64)),
        ];
        Ok(self
            .query_one(&sql, &params)?
            .map(|r| Self::message_from_row(&r))
            .unwrap_or(Value::Null))
    }

    pub fn message_update(&mut self, id: &str, patch: &Value) -> Result<(), NexusError> {
        let mut assignments: Vec<&str> = Vec::new();
        let mut values: Vec<Sql> = Vec::new();
        if let Some(v) = patch.get("content") {
            assignments.push("content=?");
            values.push(Sql::Text(sanitize_utf8(json_str(patch, "content", "").as_bytes())));
            let _ = v;
        }
        if let Some(v) = patch.get("reasoning") {
            assignments.push("reasoning=?");
            values.push(match v {
                Value::Null => Sql::Null,
                _ => Sql::Text(sanitize_utf8(json_str(patch, "reasoning", "").as_bytes())),
            });
        }
        if let Some(v) = patch.get("toolCalls") {
            assignments.push("tool_calls_json=?");
            values.push(match v {
                Value::Null => Sql::Null,
                _ => Sql::Text(v.to_string()),
            });
        }
        if patch.get("status").is_some() {
            assignments.push("status=?");
            values.push(Sql::Text(json_str(patch, "status", "")));
        }
        if let Some(v) = patch.get("usage") {
            assignments.push("usage_json=?");
            values.push(match v {
                Value::Null => Sql::Null,
                _ => Sql::Text(v.to_string()),
            });
        }
        if let Some(v) = patch.get("error") {
            assignments.push("error_json=?");
            values.push(match v {
                Value::Null => Sql::Null,
                _ => Sql::Text(v.to_string()),
            });
        }
        if assignments.is_empty() {
            return Ok(());
        }
        values.push(Sql::Text(id.to_string()));
        let sql = format!("UPDATE messages SET {} WHERE id=?", assignments.join(", "));
        self.run(&sql, &values)
    }

    pub fn fail_interrupted_messages(&self, error: &Value) -> Result<(), NexusError> {
        self.run("UPDATE messages SET status='error', error_json=? WHERE status='streaming'", &[Sql::Text(error.to_string())])
    }

    pub fn message_delete(&mut self, id: &str) -> Result<(), NexusError> {
        self.run("DELETE FROM messages WHERE id=?", &[Sql::Text(id.to_string())])
    }

    /* ------------------------------------------------------------- tasks */

    fn task_from_row(row: &Value) -> Value {
        let mut t = Map::new();
        t.insert("id".into(), json!(s(row, "id")));
        t.insert("sessionId".into(), json!(s(row, "session_id")));
        t.insert("title".into(), json!(s(row, "title")));
        t.insert("prompt".into(), json!(s(row, "prompt")));
        t.insert("mode".into(), json!(s(row, "mode")));
        t.insert("state".into(), json!(s(row, "state")));
        t.insert("permissionMode".into(), json!(s(row, "permission_mode")));
        t.insert("createdAt".into(), json!(i(row, "created_at")));
        t.insert("updatedAt".into(), json!(i(row, "updated_at")));
        set_opt(&mut t, "projectId", opt_s(row, "project_id"));
        let plan = parse_optional_json(opt_s(row, "plan_json"));
        if !plan.is_null() { t.insert("plan".into(), plan); }
        set_opt(&mut t, "summary", opt_s(row, "summary"));
        let error = parse_optional_json(opt_s(row, "error_json"));
        if !error.is_null() { t.insert("error".into(), error); }
        set_opt(&mut t, "providerId", opt_s(row, "provider_id"));
        set_opt(&mut t, "modelId", opt_s(row, "model_id"));
        if let Some(v) = row.get("started_at").and_then(|v| v.as_i64()) { t.insert("startedAt".into(), json!(v)); }
        if let Some(v) = row.get("completed_at").and_then(|v| v.as_i64()) { t.insert("completedAt".into(), json!(v)); }
        Value::Object(t)
    }

    pub fn task_create(&mut self, input: &Value) -> Result<Value, NexusError> {
        let id = uuid();
        let now = now_ms() as i64;
        let prompt = json_str(input, "prompt", "");
        let mut title = json_str(input, "title", "").trim().to_string();
        if title.is_empty() {
            title = collapsed_prompt(&prompt, 80);
        }
        if title.is_empty() {
            title = "Tác vụ mới".to_string();
        }
        let sql = format!(
            "INSERT INTO tasks(id,session_id,project_id,title,prompt,mode,state,provider_id,model_id,permission_mode,created_at,updated_at) VALUES(?,?,?,?,?,?,'idle',?,?,?,?,?) RETURNING {TASK_COLUMNS}"
        );
        let params = [
            Sql::Text(id),
            Sql::Text(json_str(input, "sessionId", "")),
            match input.get("projectId").and_then(|v| v.as_str()) {
                Some(v) => match self.project_ref_valid(v) {
                    Some(valid) => Sql::Text(valid),
                    None => Sql::Null,
                },
                None => Sql::Null,
            },
            Sql::Text(sanitize_utf8(title.as_bytes())),
            Sql::Text(sanitize_utf8(prompt.as_bytes())),
            Sql::Text(json_str(input, "mode", "agent")),
            match input.get("providerId").and_then(|v| v.as_str()) { Some(v) => Sql::Text(v.to_string()), None => Sql::Null },
            match input.get("modelId").and_then(|v| v.as_str()) { Some(v) => Sql::Text(v.to_string()), None => Sql::Null },
            Sql::Text(json_str(input, "permissionMode", "workspace-write")),
            Sql::Int(now), Sql::Int(now),
        ];
        Ok(self
            .query_one(&sql, &params)?
            .map(|r| Self::task_from_row(&r))
            .unwrap_or(Value::Null))
    }

    pub fn task_get(&self, id: &str) -> Result<Value, NexusError> {
        let sql = format!("SELECT {TASK_COLUMNS} FROM tasks WHERE id=?");
        Ok(self.query_one(&sql, &[Sql::Text(id.to_string())])?.map(|r| Self::task_from_row(&r)).unwrap_or(Value::Null))
    }

    pub fn task_list(&self, filter: &Value) -> Result<Vec<Value>, NexusError> {
        let mut sql = format!("SELECT {TASK_COLUMNS} FROM tasks WHERE 1=1");
        let mut values: Vec<Sql> = Vec::new();
        if filter.is_object() {
            if let Some(v) = filter.get("sessionId").and_then(|v| v.as_str()) {
                sql += " AND session_id=?";
                values.push(Sql::Text(v.to_string()));
            }
            if let Some(v) = filter.get("projectId").and_then(|v| v.as_str()) {
                sql += " AND project_id=?";
                values.push(Sql::Text(v.to_string()));
            }
        }
        sql += " ORDER BY created_at DESC LIMIT ?";
        values.push(Sql::Int(json_int(filter, "limit", 100)));
        Ok(self.query(&sql, &values)?.iter().map(Self::task_from_row).collect())
    }

    pub fn task_active(&self) -> Result<Vec<Value>, NexusError> {
        let sql = format!("SELECT {TASK_COLUMNS} FROM tasks WHERE state IN ('idle','planning','running','waiting_tool','waiting_approval','retrying') ORDER BY created_at");
        Ok(self.query(&sql, &[])?.iter().map(Self::task_from_row).collect())
    }

    pub fn task_remove(&mut self, id: &str) -> Result<(), NexusError> {
        self.transaction(|s| {
            for sql in [
                "DELETE FROM task_steps WHERE task_id=?",
                "DELETE FROM tool_calls WHERE task_id=?",
                "DELETE FROM file_changes WHERE task_id=?",
                "DELETE FROM tasks WHERE id=?",
            ] {
                s.run(sql, &[Sql::Text(id.to_string())])?;
            }
            Ok(())
        })
    }

    pub fn task_state(
        &mut self,
        id: &str,
        state: &str,
        started_at: Option<i64>,
        completed_at: Option<i64>,
    ) -> Result<(), NexusError> {
        self.run(
            "UPDATE tasks SET state=?, updated_at=?, started_at=COALESCE(?, started_at), completed_at=COALESCE(?, completed_at) WHERE id=?",
            &[
                Sql::Text(state.to_string()),
                Sql::Int(now_ms() as i64),
                started_at.map(Sql::Int).unwrap_or(Sql::Null),
                completed_at.map(Sql::Int).unwrap_or(Sql::Null),
                Sql::Text(id.to_string()),
            ],
        )
    }

    pub fn task_set_plan(&mut self, id: &str, plan: &Value) -> Result<(), NexusError> {
        self.run("UPDATE tasks SET plan_json=?, updated_at=? WHERE id=?", &[Sql::Text(plan.to_string()), Sql::Int(now_ms() as i64), Sql::Text(id.to_string())])
    }

    pub fn task_set_summary(&mut self, id: &str, summary: &str) -> Result<(), NexusError> {
        self.run("UPDATE tasks SET summary=?, updated_at=? WHERE id=?", &[Sql::Text(sanitize_utf8(summary.as_bytes())), Sql::Int(now_ms() as i64), Sql::Text(id.to_string())])
    }

    pub fn task_set_error(&mut self, id: &str, error: &Value) -> Result<(), NexusError> {
        let value = if error.is_null() { Sql::Null } else { Sql::Text(error.to_string()) };
        self.run("UPDATE tasks SET error_json=?, updated_at=? WHERE id=?", &[value, Sql::Int(now_ms() as i64), Sql::Text(id.to_string())])
    }

    fn step_from_row(row: &Value) -> Value {
        let mut st = Map::new();
        st.insert("id".into(), json!(s(row, "id")));
        st.insert("taskId".into(), json!(s(row, "task_id")));
        st.insert("index".into(), json!(i(row, "index_no")));
        st.insert("title".into(), json!(s(row, "title")));
        st.insert("state".into(), json!(s(row, "state")));
        set_opt(&mut st, "description", opt_s(row, "description"));
        set_opt(&mut st, "result", opt_s(row, "result"));
        if let Some(v) = row.get("started_at").and_then(|v| v.as_i64()) { st.insert("startedAt".into(), json!(v)); }
        if let Some(v) = row.get("completed_at").and_then(|v| v.as_i64()) { st.insert("completedAt".into(), json!(v)); }
        Value::Object(st)
    }

    pub fn task_steps(&self, task_id: &str) -> Result<Vec<Value>, NexusError> {
        let rows = self.query(
            "SELECT id, task_id, index_no, title, state, description, result, started_at, completed_at FROM task_steps WHERE task_id=? ORDER BY index_no",
            &[Sql::Text(task_id.to_string())],
        )?;
        Ok(rows.iter().map(Self::step_from_row).collect())
    }

    pub fn task_steps_replace(&mut self, task_id: &str, steps: &Value) -> Result<Vec<Value>, NexusError> {
        self.transaction(|s| {
            s.run("DELETE FROM task_steps WHERE task_id=?", &[Sql::Text(task_id.to_string())])?;
            if let Value::Array(arr) = steps {
                let mut index = 0;
                for item in arr {
                    if index >= 12 { break; }
                    let title = match item {
                        Value::String(v) => v.clone(),
                        _ => json_str(item, "title", ""),
                    };
                    if title.trim().is_empty() { continue; }
                    let description = match item {
                        Value::String(_) => String::new(),
                        _ => json_str(item, "description", ""),
                    };
                    s.run(
                        "INSERT INTO task_steps(id,task_id,index_no,title,description,state) VALUES(?,?,?,?,?,'pending')",
                        &[
                            Sql::Text(uuid()), Sql::Text(task_id.to_string()), Sql::Int(index),
                            Sql::Text(sanitize_utf8(title.trim().as_bytes())),
                            if description.is_empty() { Sql::Null } else { Sql::Text(sanitize_utf8(description.as_bytes())) },
                        ],
                    )?;
                    index += 1;
                }
            }
            Ok(())
        })?;
        self.task_steps(task_id)
    }

    pub fn task_step_update(&mut self, id: &str, patch: &Value) -> Result<(), NexusError> {
        let mut assignments: Vec<&str> = Vec::new();
        let mut values: Vec<Sql> = Vec::new();
        if patch.get("state").is_some() {
            assignments.push("state=?");
            values.push(Sql::Text(json_str(patch, "state", "")));
        }
        if patch.get("result").is_some() {
            assignments.push("result=?");
            values.push(Sql::Text(json_str(patch, "result", "")));
        }
        if patch.get("startedAt").is_some() {
            assignments.push("started_at=?");
            values.push(Sql::Int(json_int(patch, "startedAt", now_ms() as i64)));
        }
        if patch.get("completedAt").is_some() {
            assignments.push("completed_at=?");
            values.push(Sql::Int(json_int(patch, "completedAt", now_ms() as i64)));
        }
        if assignments.is_empty() {
            return Ok(());
        }
        values.push(Sql::Text(id.to_string()));
        let sql = format!("UPDATE task_steps SET {} WHERE id=?", assignments.join(", "));
        self.run(&sql, &values)
    }

    /* -------------------------------------------------------- tool calls */

    fn tool_call_from_row(row: &Value) -> Value {
        let mut c = Map::new();
        c.insert("id".into(), json!(s(row, "id")));
        c.insert("sessionId".into(), json!(s(row, "session_id")));
        c.insert("toolName".into(), json!(s(row, "tool_name")));
        let input = parse_optional_json(opt_s(row, "input_json"));
        c.insert("input".into(), if input.is_null() { json!({}) } else { input });
        c.insert("status".into(), json!(s(row, "status")));
        c.insert("approval".into(), json!(s(row, "approval")));
        c.insert("createdAt".into(), json!(i(row, "created_at")));
        set_opt(&mut c, "taskId", opt_s(row, "task_id"));
        let output = parse_optional_json(opt_s(row, "output_json"));
        if !output.is_null() { c.insert("output".into(), output); }
        let error = parse_optional_json(opt_s(row, "error_json"));
        if !error.is_null() { c.insert("error".into(), error); }
        if let Some(v) = row.get("duration_ms").and_then(|v| v.as_i64()) { c.insert("durationMs".into(), json!(v)); }
        Value::Object(c)
    }

    pub fn tool_calls_list(&self, filter: &Value) -> Result<Vec<Value>, NexusError> {
        let mut sql = format!("SELECT {TOOL_CALL_COLUMNS} FROM tool_calls WHERE 1=1");
        let mut values: Vec<Sql> = Vec::new();
        if filter.is_object() {
            if let Some(v) = filter.get("taskId").and_then(|v| v.as_str()) {
                sql += " AND task_id=?";
                values.push(Sql::Text(v.to_string()));
            }
            if let Some(v) = filter.get("sessionId").and_then(|v| v.as_str()) {
                sql += " AND session_id=?";
                values.push(Sql::Text(v.to_string()));
            }
        }
        sql += " ORDER BY created_at, rowid LIMIT ?";
        values.push(Sql::Int(json_int(filter, "limit", 500)));
        Ok(self.query(&sql, &values)?.iter().map(Self::tool_call_from_row).collect())
    }

    pub fn tool_call_get(&self, id: &str) -> Result<Value, NexusError> {
        let sql = format!("SELECT {TOOL_CALL_COLUMNS} FROM tool_calls WHERE id=?");
        Ok(self.query_one(&sql, &[Sql::Text(id.to_string())])?.map(|r| Self::tool_call_from_row(&r)).unwrap_or(Value::Null))
    }

    pub fn tool_call_create(&mut self, input: &Value) -> Result<Value, NexusError> {
        let id = json_str(input, "id", &uuid());
        let input_json = input.get("input").cloned().unwrap_or(json!({}));
        let sql = format!(
            "INSERT INTO tool_calls(id,task_id,session_id,tool_name,input_json,status,approval,created_at) VALUES(?,?,?,?,?,?,?,?) RETURNING {TOOL_CALL_COLUMNS}"
        );
        let params = [
            Sql::Text(id),
            match input.get("taskId").and_then(|v| v.as_str()) { Some(v) => Sql::Text(v.to_string()), None => Sql::Null },
            Sql::Text(json_str(input, "sessionId", "")),
            Sql::Text(json_str(input, "toolName", "")),
            Sql::Text(input_json.to_string()),
            Sql::Text(json_str(input, "status", "pending")),
            Sql::Text("none".to_string()),
            Sql::Int(now_ms() as i64),
        ];
        Ok(self
            .query_one(&sql, &params)?
            .map(|r| Self::tool_call_from_row(&r))
            .unwrap_or(Value::Null))
    }

    pub fn tool_call_update(&mut self, id: &str, patch: &Value) -> Result<Value, NexusError> {
        let mut assignments: Vec<&str> = Vec::new();
        let mut values: Vec<Sql> = Vec::new();
        if patch.get("status").is_some() {
            assignments.push("status=?");
            values.push(Sql::Text(json_str(patch, "status", "")));
        }
        if patch.get("approval").is_some() {
            assignments.push("approval=?");
            values.push(Sql::Text(json_str(patch, "approval", "")));
        }
        if let Some(v) = patch.get("output") {
            assignments.push("output_json=?");
            values.push(match v { Value::Null => Sql::Null, _ => Sql::Text(v.to_string()) });
        }
        if let Some(v) = patch.get("error") {
            assignments.push("error_json=?");
            values.push(match v { Value::Null => Sql::Null, _ => Sql::Text(v.to_string()) });
        }
        if patch.get("durationMs").is_some() {
            assignments.push("duration_ms=?");
            values.push(Sql::Int(json_int(patch, "durationMs", 0)));
        }
        if assignments.is_empty() {
            return self.tool_call_get(id);
        }
        values.push(Sql::Text(id.to_string()));
        let sql = format!("UPDATE tool_calls SET {} WHERE id=?", assignments.join(", "));
        self.run(&sql, &values)?;
        self.tool_call_get(id)
    }

    /* ------------------------------------------------------ file changes */

    fn file_change_from_row(row: &Value) -> Value {
        let mut c = Map::new();
        c.insert("id".into(), json!(s(row, "id")));
        c.insert("sessionId".into(), json!(s(row, "session_id")));
        c.insert("path".into(), json!(s(row, "path")));
        c.insert("changeType".into(), json!(s(row, "change_type")));
        c.insert("addedLines".into(), json!(i(row, "added_lines")));
        c.insert("removedLines".into(), json!(i(row, "removed_lines")));
        c.insert("status".into(), json!(s(row, "status")));
        c.insert("createdAt".into(), json!(i(row, "created_at")));
        set_opt(&mut c, "taskId", opt_s(row, "task_id"));
        set_opt(&mut c, "projectId", opt_s(row, "project_id"));
        set_opt(&mut c, "beforeContent", opt_s(row, "before_content"));
        set_opt(&mut c, "afterContent", opt_s(row, "after_content"));
        Value::Object(c)
    }

    pub fn file_changes_list(&self, filter: &Value) -> Result<Vec<Value>, NexusError> {
        let mut sql = format!("SELECT {FILE_CHANGE_COLUMNS} FROM file_changes WHERE 1=1");
        let mut values: Vec<Sql> = Vec::new();
        if filter.is_object() {
            if let Some(v) = filter.get("taskId").and_then(|v| v.as_str()) {
                sql += " AND task_id=?";
                values.push(Sql::Text(v.to_string()));
            }
            if let Some(v) = filter.get("sessionId").and_then(|v| v.as_str()) {
                sql += " AND session_id=?";
                values.push(Sql::Text(v.to_string()));
            }
            if let Some(v) = filter.get("status").and_then(|v| v.as_str()) {
                sql += " AND status=?";
                values.push(Sql::Text(v.to_string()));
            }
        }
        sql += " ORDER BY created_at DESC, rowid DESC";
        Ok(self.query(&sql, &values)?.iter().map(Self::file_change_from_row).collect())
    }

    pub fn file_change_paths(&self, task_id: &str) -> Result<Vec<String>, NexusError> {
        Ok(self
            .query("SELECT DISTINCT path FROM file_changes WHERE task_id=? ORDER BY 1", &[Sql::Text(task_id.to_string())])?
            .iter()
            .map(|r| s(r, "path"))
            .collect())
    }

    pub fn file_change_get(&self, id: &str) -> Result<Value, NexusError> {
        let sql = format!("SELECT {FILE_CHANGE_COLUMNS} FROM file_changes WHERE id=?");
        Ok(self.query_one(&sql, &[Sql::Text(id.to_string())])?.map(|r| Self::file_change_from_row(&r)).unwrap_or(Value::Null))
    }

    pub fn file_change_record(&mut self, input: &Value) -> Result<Value, NexusError> {
        let id = uuid();
        self.run(
            "INSERT INTO file_changes(id,task_id,session_id,project_id,path,change_type,before_content,after_content,added_lines,removed_lines,status,created_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
            &[
                Sql::Text(id.clone()),
                match input.get("taskId").and_then(|v| v.as_str()) { Some(v) => Sql::Text(v.to_string()), None => Sql::Null },
                Sql::Text(json_str(input, "sessionId", "")),
                match project_ref(input.get("projectId").and_then(|v| v.as_str())) { Some(v) => Sql::Text(v), None => Sql::Null },
                Sql::Text(sanitize_utf8(json_str(input, "path", "").as_bytes())),
                Sql::Text(json_str(input, "changeType", "modify")),
                match input.get("beforeContent").and_then(|v| v.as_str()) { Some(v) => Sql::Text(v.to_string()), None => Sql::Null },
                match input.get("afterContent").and_then(|v| v.as_str()) { Some(v) => Sql::Text(v.to_string()), None => Sql::Null },
                Sql::Int(json_int(input, "addedLines", 0)),
                Sql::Int(json_int(input, "removedLines", 0)),
                Sql::Text(json_str(input, "status", "proposed")),
                Sql::Int(now_ms() as i64),
            ],
        )?;
        self.file_change_get(&id)
    }

    pub fn file_change_status(&mut self, id: &str, status: &str) -> Result<Value, NexusError> {
        self.run("UPDATE file_changes SET status=? WHERE id=?", &[Sql::Text(status.to_string()), Sql::Text(id.to_string())])?;
        self.file_change_get(id)
    }

    /* ------------------------------------------------------------- usage */

    fn usage_from_row(row: &Value) -> Value {
        let mut u = Map::new();
        u.insert("id".into(), json!(s(row, "id")));
        u.insert("inputTokens".into(), json!(i(row, "input_tokens")));
        u.insert("outputTokens".into(), json!(i(row, "output_tokens")));
        u.insert("cachedInputTokens".into(), json!(i(row, "cached_input_tokens")));
        u.insert("source".into(), json!(s(row, "source")));
        u.insert("createdAt".into(), json!(i(row, "created_at")));
        set_opt(&mut u, "providerId", opt_s(row, "provider_id"));
        set_opt(&mut u, "modelId", opt_s(row, "model_id"));
        set_opt(&mut u, "sessionId", opt_s(row, "session_id"));
        set_opt(&mut u, "taskId", opt_s(row, "task_id"));
        if let Some(v) = row.get("duration_ms").and_then(|v| v.as_i64()) { u.insert("durationMs".into(), json!(v)); }
        if let Some(v) = row.get("estimated_cost_usd").and_then(|v| v.as_f64()) { u.insert("estimatedCostUsd".into(), json!(v)); }
        Value::Object(u)
    }

    pub fn usage_insert(&mut self, input: &Value) -> Result<Value, NexusError> {
        let id = uuid();
        self.run(
            "INSERT INTO usage_records(id,provider_id,model_id,session_id,task_id,input_tokens,output_tokens,cached_input_tokens,duration_ms,ttft_ms,estimated_cost_usd,source,created_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)",
            &[
                Sql::Text(id.clone()),
                match input.get("providerId").and_then(|v| v.as_str()) { Some(v) => Sql::Text(v.to_string()), None => Sql::Null },
                match input.get("modelId").and_then(|v| v.as_str()) { Some(v) => Sql::Text(v.to_string()), None => Sql::Null },
                match input.get("sessionId").and_then(|v| v.as_str()) { Some(v) => Sql::Text(v.to_string()), None => Sql::Null },
                match input.get("taskId").and_then(|v| v.as_str()) { Some(v) => Sql::Text(v.to_string()), None => Sql::Null },
                Sql::Int(json_int(input, "inputTokens", 0)),
                Sql::Int(json_int(input, "outputTokens", 0)),
                Sql::Int(json_int(input, "cachedInputTokens", 0)),
                Sql::Int(json_int(input, "durationMs", 0)),
                match input.get("ttftMs") { Some(Value::Number(n)) => Sql::Int(n.as_i64().unwrap_or(0)), _ => Sql::Null },
                Sql::Real(json_double(input, "estimatedCostUsd", 0.0)),
                Sql::Text(json_str(input, "source", "provider")),
                Sql::Int(now_ms() as i64),
            ],
        )?;
        let sql = format!("SELECT {USAGE_COLUMNS} FROM usage_records WHERE id=?");
        Ok(self.query_one(&sql, &[Sql::Text(id.clone())])?.map(|r| Self::usage_from_row(&r)).unwrap_or(json!({ "id": id })))
    }

    pub fn usage_list(&self, limit: i64) -> Result<Vec<Value>, NexusError> {
        let cap = std::cmp::min(std::cmp::max(if limit == 0 { 1 } else { limit }, 1), 1000);
        let sql = format!("SELECT {USAGE_COLUMNS} FROM usage_records ORDER BY created_at DESC LIMIT ?");
        Ok(self.query(&sql, &[Sql::Int(cap)])?.iter().map(Self::usage_from_row).collect())
    }

    pub fn usage_summary(&self, days: i64) -> Result<Value, NexusError> {
        let since = now_ms() as i64 - std::cmp::max(1, days) * 24 * 60 * 60 * 1000;
        let totals = self.query_one(
            "SELECT COALESCE(SUM(input_tokens),0) AS input_tokens, COALESCE(SUM(output_tokens),0) AS output_tokens, COUNT(*) AS requests, COALESCE(SUM(estimated_cost_usd),0) AS cost FROM usage_records WHERE created_at>=?",
            &[Sql::Int(since)],
        )?;
        let by_model = self.query(
            "SELECT COALESCE(model_id,'?') AS model_id, SUM(input_tokens) AS input_tokens, SUM(output_tokens) AS output_tokens, COUNT(*) AS requests FROM usage_records WHERE created_at>=? GROUP BY model_id ORDER BY COUNT(*) DESC",
            &[Sql::Int(since)],
        )?;
        let totals = totals.unwrap_or(Value::Null);
        let models: Vec<Value> = by_model
            .iter()
            .map(|r| json!({
                "modelId": s(r, "model_id"),
                "inputTokens": i(r, "input_tokens"),
                "outputTokens": i(r, "output_tokens"),
                "requests": i(r, "requests"),
            }))
            .collect();
        Ok(json!({
            "inputTokens": i(&totals, "input_tokens"),
            "outputTokens": i(&totals, "output_tokens"),
            "requests": i(&totals, "requests"),
            "estimatedCostUsd": f(&totals, "cost"),
            "byModel": models,
        }))
    }

    pub fn session_stats(&self, session_id: &str) -> Result<Value, NexusError> {
        let totals = self.query_one(
            "SELECT COUNT(*) AS turns, COALESCE(SUM(input_tokens),0) AS input_tokens, COALESCE(SUM(output_tokens),0) AS output_tokens, COALESCE(SUM(cached_input_tokens),0) AS cached_tokens, COALESCE(SUM(duration_ms),0) AS llm_ms, COALESCE(SUM(ttft_ms),0) AS ttft_ms, COUNT(ttft_ms) AS ttft_count FROM usage_records WHERE session_id=?",
            &[Sql::Text(session_id.to_string())],
        )?;
        let tool_ms = self.query_one(
            "SELECT COALESCE(SUM(duration_ms),0) AS tool_ms FROM tool_calls WHERE session_id=?",
            &[Sql::Text(session_id.to_string())],
        )?;
        let plan = self.query_one(
            "SELECT COUNT(*) AS steps FROM task_steps WHERE task_id IN (SELECT id FROM tasks WHERE session_id=?)",
            &[Sql::Text(session_id.to_string())],
        )?;
        let totals = totals.unwrap_or(Value::Null);
        let tool_ms = tool_ms.unwrap_or(Value::Null);
        let plan = plan.unwrap_or(Value::Null);
        Ok(json!({
            "sessionId": session_id,
            "turns": i(&totals, "turns"),
            "inputTokens": i(&totals, "input_tokens"),
            "outputTokens": i(&totals, "output_tokens"),
            "cachedTokens": i(&totals, "cached_tokens"),
            "llmMs": i(&totals, "llm_ms"),
            "ttftMs": i(&totals, "ttft_ms"),
            "ttftCount": i(&totals, "ttft_count"),
            "steps": i(&plan, "steps"),
            "toolMs": i(&tool_ms, "tool_ms"),
        }))
    }

    /* ----------------------------------------------------------- memory */

    fn memory_from_row(row: &Value) -> Value {
        let mut m = Map::new();
        m.insert("id".into(), json!(s(row, "id")));
        m.insert("kind".into(), json!(s(row, "kind")));
        m.insert("content".into(), json!(s(row, "content")));
        let tags = parse_optional_json(opt_s(row, "tags_json"));
        m.insert("tags".into(), if tags.is_array() { tags } else { json!([]) });
        m.insert("createdAt".into(), json!(i(row, "created_at")));
        set_opt(&mut m, "projectId", opt_s(row, "project_id"));
        set_opt(&mut m, "sourceSessionId", opt_s(row, "source_session_id"));
        Value::Object(m)
    }

    pub fn memory_list(&self, project_id: Option<&str>, limit: i64) -> Result<Vec<Value>, NexusError> {
        let cap = std::cmp::min(std::cmp::max(if limit == 0 { 1 } else { limit }, 1), 500);
        let (where_sql, params): (&str, Vec<Sql>) = match project_id {
            Some(pid) => (" WHERE project_id=?", vec![Sql::Text(pid.to_string()), Sql::Int(cap)]),
            None => ("", vec![Sql::Int(cap)]),
        };
        let sql = format!("SELECT id, project_id, kind, content, tags_json, source_session_id, created_at FROM agent_memory{where_sql} ORDER BY created_at DESC LIMIT ?");
        Ok(self.query(&sql, &params)?.iter().map(Self::memory_from_row).collect())
    }

    pub fn memory_search(&self, query: &str, limit: i64) -> Result<Vec<Value>, NexusError> {
        let needle = like_pattern(&to_lower(query.trim()));
        if needle == "%%" {
            return Ok(Vec::new());
        }
        let cap = std::cmp::min(std::cmp::max(if limit == 0 { 1 } else { limit }, 1), 200);
        let sql = "SELECT id, project_id, kind, content, tags_json, source_session_id, created_at FROM agent_memory \
                   WHERE lower(content) LIKE ? ESCAPE '\\' OR lower(kind) LIKE ? ESCAPE '\\' OR lower(tags_json) LIKE ? ESCAPE '\\' \
                   ORDER BY created_at DESC LIMIT ?";
        Ok(self
            .query(sql, &[Sql::Text(needle.clone()), Sql::Text(needle.clone()), Sql::Text(needle), Sql::Int(cap)])?
            .iter()
            .map(Self::memory_from_row)
            .collect())
    }

    pub fn message_search(&self, query: &str, limit: i64, session_id: Option<&str>) -> Result<Vec<Value>, NexusError> {
        let needle = like_pattern(&to_lower(query.trim()));
        if needle == "%%" {
            return Ok(Vec::new());
        }
        let cap = std::cmp::min(std::cmp::max(if limit == 0 { 1 } else { limit }, 1), 200);
        let mut sql = "SELECT m.id, m.session_id, m.role, m.content, m.created_at, s.title \
                       FROM messages m JOIN sessions s ON s.id=m.session_id \
                       WHERE lower(m.content) LIKE ? ESCAPE '\\'"
            .to_string();
        let mut values: Vec<Sql> = vec![Sql::Text(needle)];
        if let Some(sid) = session_id {
            sql += " AND m.session_id=?";
            values.push(Sql::Text(sid.to_string()));
        }
        sql += " ORDER BY m.created_at DESC LIMIT ?";
        values.push(Sql::Int(cap));
        Ok(self
            .query(&sql, &values)?
            .iter()
            .map(|r| {
                let content = s(r, "content");
                let content = if content.chars().count() > 400 {
                    format!("{}…", content.chars().take(400).collect::<String>())
                } else {
                    content
                };
                json!({
                    "id": s(r, "id"),
                    "sessionId": s(r, "session_id"),
                    "sessionTitle": s(r, "title"),
                    "role": s(r, "role"),
                    "content": content,
                    "createdAt": i(r, "created_at"),
                })
            })
            .collect())
    }

    pub fn memory_create(&mut self, input: &Value) -> Result<Value, NexusError> {
        let id = uuid();
        self.run(
            "INSERT INTO agent_memory(id,project_id,kind,content,tags_json,source_session_id,created_at) VALUES(?,?,?,?,?,?,?)",
            &[
                Sql::Text(id.clone()),
                match project_ref(input.get("projectId").and_then(|v| v.as_str())) { Some(v) => Sql::Text(v), None => Sql::Null },
                Sql::Text(json_str(input, "kind", "fact")),
                Sql::Text(sanitize_utf8(json_str(input, "content", "").as_bytes())),
                Sql::Text(match input.get("tags") { Some(Value::Array(a)) => Value::Array(a.clone()).to_string(), _ => "[]".to_string() }),
                match input.get("sourceSessionId").and_then(|v| v.as_str()) { Some(v) => Sql::Text(v.to_string()), None => Sql::Null },
                Sql::Int(now_ms() as i64),
            ],
        )?;
        let sql = "SELECT id, project_id, kind, content, tags_json, source_session_id, created_at FROM agent_memory WHERE id=?";
        Ok(self.query_one(sql, &[Sql::Text(id.clone())])?.map(|r| Self::memory_from_row(&r)).unwrap_or(json!({ "id": id })))
    }

    pub fn memory_remove(&mut self, id: &str) -> Result<(), NexusError> {
        self.run("DELETE FROM agent_memory WHERE id=?", &[Sql::Text(id.to_string())])
    }

    /* ----------------------------------------------------------- skills */

    fn skill_from_row(row: &Value) -> Value {
        let tags = parse_optional_json(opt_s(row, "tags_json"));
        let mut m = Map::new();
        m.insert("id".into(), json!(s(row, "id")));
        m.insert("name".into(), json!(s(row, "name")));
        m.insert("description".into(), json!(s(row, "description")));
        m.insert("content".into(), json!(s(row, "content")));
        m.insert("tags".into(), if tags.is_array() { tags } else { json!([]) });
        set_opt(&mut m, "sourceTaskId", opt_s(row, "source_task_id"));
        set_opt(&mut m, "projectId", opt_s(row, "project_id"));
        m.insert("useCount".into(), json!(i(row, "use_count")));
        m.insert("version".into(), json!(i(row, "version")));
        m.insert("createdAt".into(), json!(i(row, "created_at")));
        m.insert("updatedAt".into(), json!(i(row, "updated_at")));
        Value::Object(m)
    }

    pub fn skill_list(&self, limit: i64) -> Result<Vec<Value>, NexusError> {
        let cap = std::cmp::min(std::cmp::max(if limit == 0 { 1 } else { limit }, 1), 100);
        Ok(self
            .query("SELECT * FROM agent_skills ORDER BY use_count DESC, updated_at DESC LIMIT ?", &[Sql::Int(cap)])?
            .iter()
            .map(Self::skill_from_row)
            .collect())
    }

    pub fn skill_get(&self, id: &str) -> Result<Value, NexusError> {
        Ok(self
            .query_one("SELECT * FROM agent_skills WHERE id=?", &[Sql::Text(id.to_string())])?
            .map(|r| Self::skill_from_row(&r))
            .unwrap_or(Value::Null))
    }

    pub fn skill_search(&self, query: &str, limit: i64) -> Result<Vec<Value>, NexusError> {
        let needle = like_pattern(&to_lower(query.trim()));
        let cap = std::cmp::min(std::cmp::max(if limit == 0 { 1 } else { limit }, 1), 100);
        Ok(self
            .query(
                "SELECT * FROM agent_skills WHERE lower(name) LIKE ? OR lower(description) LIKE ? OR lower(content) LIKE ? ORDER BY use_count DESC, updated_at DESC LIMIT ?",
                &[Sql::Text(needle.clone()), Sql::Text(needle.clone()), Sql::Text(needle), Sql::Int(cap)],
            )?
            .iter()
            .map(Self::skill_from_row)
            .collect())
    }

    pub fn skill_save(&mut self, input: &Value) -> Result<Value, NexusError> {
        let name = json_str(input, "name", "").trim().to_string();
        if name.is_empty() {
            return Err(NexusError::new(codes::E_VALIDATION, "Skill name is required"));
        }
        let content = sanitize_utf8(json_str(input, "content", "").as_bytes());
        if content.is_empty() {
            return Err(NexusError::new(codes::E_VALIDATION, "Skill content is required"));
        }
        let description = sanitize_utf8(json_str(input, "description", "").as_bytes());
        let tags = match input.get("tags") {
            Some(Value::Array(a)) => Value::Array(a.clone()).to_string(),
            _ => "[]".to_string(),
        };
        let project_id = project_ref(input.get("projectId").and_then(|v| v.as_str()));
        let source_task_id = input.get("sourceTaskId").and_then(|v| v.as_str()).map(|v| v.to_string());
        let id = input.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let now = now_ms() as i64;
        let existing = if !id.is_empty() {
            self.query_one("SELECT * FROM agent_skills WHERE id=?", &[Sql::Text(id.clone())])?
        } else {
            self.query_one("SELECT * FROM agent_skills WHERE name=?", &[Sql::Text(name.clone())])?
        };
        if let Some(existing) = existing {
            let skill_id = s(&existing, "id");
            self.run(
                "UPDATE agent_skills SET name=?, description=?, content=?, tags_json=?, use_count=?, version=?, updated_at=? WHERE id=?",
                &[
                    Sql::Text(sanitize_utf8(name.as_bytes())),
                    Sql::Text(description),
                    Sql::Text(content),
                    Sql::Text(tags),
                    Sql::Int(i(&existing, "use_count")),
                    Sql::Int(i(&existing, "version") + 1),
                    Sql::Int(now),
                    Sql::Text(skill_id.clone()),
                ],
            )?;
            return Ok(self.skill_get(&skill_id)?);
        }
        let new_id = uuid();
        self.run(
            "INSERT INTO agent_skills(id,name,description,content,tags_json,source_task_id,project_id,use_count,version,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
            &[
                Sql::Text(new_id.clone()),
                Sql::Text(sanitize_utf8(name.as_bytes())),
                Sql::Text(description),
                Sql::Text(content),
                Sql::Text(tags),
                match source_task_id { Some(v) => Sql::Text(v), None => Sql::Null },
                match project_id { Some(v) => Sql::Text(v), None => Sql::Null },
                Sql::Int(0), Sql::Int(1), Sql::Int(now), Sql::Int(now),
            ],
        )?;
        Ok(self.skill_get(&new_id)?)
    }

    pub fn skill_bump_use(&mut self, ids: &[String]) -> Result<(), NexusError> {
        if ids.is_empty() {
            return Ok(());
        }
        let placeholders = std::iter::repeat("?").take(ids.len()).collect::<Vec<_>>().join(",");
        let params: Vec<Sql> = ids.iter().map(|id| Sql::Text(id.clone())).collect();
        self.run(&format!("UPDATE agent_skills SET use_count=use_count+1 WHERE id IN ({placeholders})"), &params)
    }

    pub fn skill_delete(&mut self, id: &str) -> Result<(), NexusError> {
        self.run("DELETE FROM agent_skills WHERE id=?", &[Sql::Text(id.to_string())])
    }

    /* ------------------------------------------------------ automations */

    pub fn automation_list(&self) -> Result<Vec<Value>, NexusError> {
        self.query("SELECT * FROM automations ORDER BY created_at DESC", &[])
    }
    pub fn automation_get(&self, id: &str) -> Result<Value, NexusError> {
        Ok(self.query_one("SELECT * FROM automations WHERE id=?", &[Sql::Text(id.to_string())])?.unwrap_or(Value::Null))
    }

    pub fn automation_create(&mut self, input: &Value) -> Result<Value, NexusError> {
        let id = uuid();
        let now = now_ms() as i64;
        let name = json_str(input, "name", "");
        let name = if name.is_empty() { "Automation".to_string() } else { name };
        self.run(
            "INSERT INTO automations(id,name,prompt,schedule,enabled,channel,target,project_id,last_run_at,next_run_at,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
            &[
                Sql::Text(id.clone()),
                Sql::Text(sanitize_utf8(name.as_bytes())),
                Sql::Text(sanitize_utf8(json_str(input, "prompt", "").as_bytes())),
                Sql::Text(sanitize_utf8(json_str(input, "schedule", "* * * * *").as_bytes())),
                Sql::Int(if bool_value(input.get("enabled"), true) { 1 } else { 0 }),
                Sql::Text(json_str(input, "channel", "none")),
                Sql::Text(json_str(input, "target", "")),
                match project_ref(input.get("projectId").and_then(|v| v.as_str())) { Some(v) => Sql::Text(v), None => Sql::Null },
                Sql::Null,
                Sql::Int(input.get("nextRunAt").and_then(|v| v.as_f64()).unwrap_or(now as f64) as i64),
                Sql::Int(now), Sql::Int(now),
            ],
        )?;
        self.automation_get(&id)
    }

    pub fn automation_update(&mut self, id: &str, patch: &Value) -> Result<Value, NexusError> {
        let existing = self.automation_get(id)?;
        if existing.is_null() {
            return Err(NexusError::new(codes::E_DB, format!("Automation {id} not found")));
        }
        self.run(
            "UPDATE automations SET name=?,prompt=?,schedule=?,enabled=?,channel=?,target=?,next_run_at=?,updated_at=? WHERE id=?",
            &[
                Sql::Text(sanitize_utf8(json_str(patch, "name", &s(&existing, "name")).as_bytes())),
                Sql::Text(sanitize_utf8(json_str(patch, "prompt", &s(&existing, "prompt")).as_bytes())),
                Sql::Text(sanitize_utf8(json_str(patch, "schedule", &s(&existing, "schedule")).as_bytes())),
                Sql::Int(if bool_value(patch.get("enabled"), b(&existing, "enabled")) { 1 } else { 0 }),
                Sql::Text(json_str(patch, "channel", &s(&existing, "channel"))),
                Sql::Text(json_str(patch, "target", &s(&existing, "target"))),
                Sql::Int(patch.get("nextRunAt").and_then(|v| v.as_f64()).map(|v| v as i64).unwrap_or_else(|| i(&existing, "next_run_at")).max(if i(&existing, "next_run_at") == 0 { now_ms() as i64 } else { i(&existing, "next_run_at") })),
                Sql::Int(now_ms() as i64),
                Sql::Text(id.to_string()),
            ],
        )?;
        self.automation_get(id)
    }

    pub fn automation_delete(&mut self, id: &str) -> Result<(), NexusError> {
        self.run("DELETE FROM automations WHERE id=?", &[Sql::Text(id.to_string())])
    }

    pub fn automation_set_run(&mut self, id: &str, last_run_at: i64, next_run_at: i64) -> Result<(), NexusError> {
        self.run(
            "UPDATE automations SET last_run_at=?,next_run_at=?,updated_at=? WHERE id=?",
            &[Sql::Int(last_run_at), Sql::Int(next_run_at), Sql::Int(now_ms() as i64), Sql::Text(id.to_string())],
        )
    }

    pub fn automation_due(&self, now: i64) -> Result<Vec<Value>, NexusError> {
        self.query("SELECT * FROM automations WHERE enabled=1 AND next_run_at<=? ORDER BY next_run_at ASC", &[Sql::Int(now)])
    }

    /* ------------------------------------------------------- file index */

    pub fn file_index_load(&self, project_id: &str) -> Result<Vec<Value>, NexusError> {
        self.query(
            "SELECT path, language, size, mtime_ms, ctime_ms, inode, lines, import_count, imports_json, symbols_json FROM file_index WHERE project_id=?",
            &[Sql::Text(project_id.to_string())],
        )
    }

    pub fn file_index_sync(
        &mut self,
        project_id: &str,
        upserts: &[Value],
        removals: &[String],
    ) -> Result<(), NexusError> {
        if upserts.is_empty() && removals.is_empty() {
            return Ok(());
        }
        let stamp = now_ms() as i64;
        self.transaction(|s| {
            for entry in upserts {
                s.run(
                    "INSERT INTO file_index(id,project_id,path,language,size,mtime_ms,hash,ctime_ms,inode,lines,import_count,imports_json,symbols_json,indexed_at) VALUES(?,?,?,?,?,?,NULL,?,?,?,?,?,?,?) \
                     ON CONFLICT(project_id,path) DO UPDATE SET language=excluded.language,size=excluded.size,mtime_ms=excluded.mtime_ms,ctime_ms=excluded.ctime_ms,inode=excluded.inode,lines=excluded.lines,import_count=excluded.import_count,imports_json=excluded.imports_json,symbols_json=excluded.symbols_json,indexed_at=excluded.indexed_at",
                    &[
                        Sql::Text(uuid()), Sql::Text(project_id.to_string()),
                        Sql::Text(json_str(entry, "path", "")),
                        Sql::Text(json_str(entry, "language", "")),
                        Sql::Int(json_int(entry, "size", 0)),
                        Sql::Int(json_int(entry, "mtimeMs", 0)),
                        Sql::Int(json_int(entry, "ctimeMs", 0)),
                        Sql::Int(json_int(entry, "inode", 0)),
                        Sql::Int(json_int(entry, "lines", 0)),
                        Sql::Int(json_int(entry, "importCount", 0)),
                        Sql::Text(json_str(entry, "imports", "[]")),
                        Sql::Text(json_str(entry, "symbols", "[]")),
                        Sql::Int(stamp),
                    ],
                )?;
            }
            for path in removals {
                s.run("DELETE FROM file_index WHERE project_id=? AND path=?", &[Sql::Text(project_id.to_string()), Sql::Text(path.clone())])?;
            }
            Ok(())
        })
    }

    pub fn file_index_clear(&mut self, project_id: &str) -> Result<(), NexusError> {
        self.run("DELETE FROM file_index WHERE project_id=?", &[Sql::Text(project_id.to_string())])
    }

    /* ---------------------------------------------------------- git ops */

    pub fn gitops_record(&mut self, input: &Value) -> Result<Value, NexusError> {
        let id = uuid();
        self.run(
            "INSERT INTO git_operations(id,project_id,operation,args_json,status,output,error,created_at) VALUES(?,?,?,?,?,?,?,?)",
            &[
                Sql::Text(id.clone()),
                Sql::Text(json_str(input, "projectId", "")),
                Sql::Text(json_str(input, "operation", "")),
                match input.get("args") { Some(v) => Sql::Text(v.to_string()), None => Sql::Null },
                Sql::Text(json_str(input, "status", "")),
                match input.get("output").and_then(|v| v.as_str()) { Some(v) => Sql::Text(v.to_string()), None => Sql::Null },
                match input.get("error").and_then(|v| v.as_str()) { Some(v) => Sql::Text(v.to_string()), None => Sql::Null },
                Sql::Int(now_ms() as i64),
            ],
        )?;
        Ok(json!({ "id": id }))
    }

    /* -------------------------------------------------- dependency log */

    pub fn dependency_event_add(&mut self, input: &Value) -> Result<Value, NexusError> {
        let id = uuid();
        self.run(
            "INSERT INTO dependency_events(id,domain_id,tool_id,action,command,exit_code,ok,detail_json,created_at) VALUES(?,?,?,?,?,?,?,?,?)",
            &[
                Sql::Text(id.clone()),
                Sql::Text(json_str(input, "domainId", "core")),
                Sql::Text(json_str(input, "toolId", "")),
                Sql::Text(json_str(input, "action", "install")),
                match input.get("command").and_then(|v| v.as_str()) { Some(v) => Sql::Text(v.to_string()), None => Sql::Null },
                match input.get("exitCode").and_then(|v| v.as_i64()) { Some(v) => Sql::Int(v), None => Sql::Null },
                Sql::Int(if input.get("ok").and_then(|v| v.as_bool()) == Some(true) { 1 } else { 0 }),
                Sql::Text(input.get("detail").cloned().unwrap_or(json!({})).to_string()),
                Sql::Int(now_ms() as i64),
            ],
        )?;
        Ok(json!({ "id": id }))
    }

    pub fn dependency_events(&self, limit: i64) -> Result<Vec<Value>, NexusError> {
        let cap = std::cmp::min(std::cmp::max(if limit == 0 { 20 } else { limit }, 1), 500);
        Ok(self
            .query(
                "SELECT id, domain_id, tool_id, action, command, exit_code, ok, detail_json, created_at FROM dependency_events ORDER BY created_at DESC LIMIT ?",
                &[Sql::Int(cap)],
            )?
            .iter()
            .map(|r| {
                let detail = parse_optional_json(opt_s(r, "detail_json"));
                json!({
                    "id": s(r, "id"),
                    "domainId": s(r, "domain_id"),
                    "toolId": s(r, "tool_id"),
                    "action": s(r, "action"),
                    "command": opt_s(r, "command"),
                    "exitCode": r.get("exit_code").and_then(|v| v.as_i64()),
                    "ok": b(r, "ok"),
                    "detail": if detail.is_null() { json!({}) } else { detail },
                    "createdAt": i(r, "created_at"),
                })
            })
            .collect())
    }
}

/// Convert a query row into a JSON object keyed by column name.
fn row_to_json(row: &rusqlite::Row) -> Value {
    let mut map = Map::new();
    let count = row.as_ref().column_count();
    for i in 0..count {
        let name = row.as_ref().column_name(i).unwrap_or("").to_string();
        let value = match row.get_ref(i) {
            Ok(rusqlite::types::ValueRef::Null) => Value::Null,
            Ok(rusqlite::types::ValueRef::Integer(v)) => json!(v),
            Ok(rusqlite::types::ValueRef::Real(v)) => json!(v),
            Ok(rusqlite::types::ValueRef::Text(v)) => Value::String(String::from_utf8_lossy(v).into_owned()),
            Ok(rusqlite::types::ValueRef::Blob(v)) => Value::Array(v.iter().map(|b| json!(b)).collect()),
            Err(_) => Value::Null,
        };
        map.insert(name, value);
    }
    Value::Object(map)
}