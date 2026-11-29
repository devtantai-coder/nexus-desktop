//! Core dispatcher (port of the `Core` class in `index.ts`).
//!
//! Each `request(method, params)` arm is ported incrementally. Modules not yet
//! ported return `E_METHOD` with a clear "not yet ported" message so the host
//! can fall back to the TypeScript core per-method during the transition.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::errors::{codes, CoreResult, NexusError};
use crate::browser::BrowserManager;
use crate::events::EventBus;
use crate::agent::{Agent, Browser as AgentBrowser, ToolRegistry};
use crate::tools::ToolContext;
use crate::git::GitEngine;
use crate::memory::MemoryManager;
use crate::reasoning_effort as effort;
use crate::secrets::SecretStore;
use crate::security::{decide_permission, risk_name, Risk};
use crate::store::Store;
use crate::terminal::TerminalManager;
use crate::util::{json_bool, json_int, json_str};
use crate::workspace::WorkspaceManager;

pub struct CoreOptions {
    pub database_path: String,
    pub user_data_dir: String,
    pub app_version: String,
}

pub struct Core {
    pub events: EventBus,
    options: CoreOptions,
    store: Mutex<Option<Store>>,
    secrets: Mutex<Option<SecretStore>>,
    workspaces: Mutex<WorkspaceManager>,
    terminals: TerminalManager,
    browser: BrowserManager,
    /// Arc để thread chạy nền của agent lock lại được cùng một instance.
    agent: Arc<Mutex<Option<Agent>>>,
    /// Cờ huỷ dùng chung: `agent.cancel` đặt cờ mà không cần chờ run loop nhả
    /// lock agent (run loop đọc cờ mỗi iteration).
    abort_flags: Arc<Mutex<HashSet<String>>>,
    /// Phê duyệt dùng chung: `agent.approve` ghi kết quả mà không cần lock
    /// agent (run loop đang giữ lock trong lúc chờ phê duyệt).
    approval_state: Arc<Mutex<crate::agent::ApprovalState>>,
    processes: crate::process_mgr::ProcessManager,
}

impl Core {
    pub fn new(options: CoreOptions) -> Self {
        let mut store = Store::open(&options.database_path).ok();
        if let Some(store) = store.as_mut() {
            let _ = store.migrate();
            let _ = store.seed_defaults();
        }
        let secrets = SecretStore::new(&options.user_data_dir);
        let browser = BrowserManager::new(&options.user_data_dir);
        let mut core = Self {
            events: EventBus::new(),
            options,
            store: Mutex::new(store),
            secrets: Mutex::new(Some(secrets)),
            workspaces: Mutex::new(WorkspaceManager::new()),
            terminals: TerminalManager::new(EventBus::new()),
            browser: browser,
            agent: Arc::new(Mutex::new(None)),
            abort_flags: Arc::new(Mutex::new(HashSet::new())),
            approval_state: Arc::new(Mutex::new(crate::agent::ApprovalState::default())),
            processes: crate::process_mgr::ProcessManager::new(),
        };
        let events = core.events.clone();
        core.terminals = TerminalManager::new(events);
        core
    }

    fn with_secrets<T>(&self, f: impl FnOnce(&mut SecretStore) -> CoreResult<T>) -> CoreResult<T> {
        let mut guard = self
            .secrets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let store = guard
            .as_mut()
            .ok_or_else(|| NexusError::new(codes::E_CONFIG, "secret store unavailable"))?;
        f(store)
    }

    fn not_ported(method: &str) -> NexusError {
        NexusError::new(
            codes::E_METHOD,
            format!("method `{method}` is not yet ported to the Rust core"),
        )
    }

    fn with_store<T>(
        &self,
        f: impl FnOnce(&mut Store) -> CoreResult<T>,
    ) -> CoreResult<T> {
        let mut guard = self
            .store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let store = guard
            .as_mut()
            .ok_or_else(|| NexusError::new(codes::E_DB, "database is not open"))?;
        f(store)
    }

    fn git_for(&self, project_id: &str) -> CoreResult<GitEngine> {
        let project = self.with_store(|s| s.project_get(project_id))?;
        let path = json_str(&project, "path", "");
        if path.is_empty() {
            return Err(NexusError::new(
                codes::E_DB,
                format!("Project {project_id} has no path"),
            ));
        }
        Ok(GitEngine::new(&path))
    }

    fn with_workspace<T>(
        &self,
        project_id: &str,
        f: impl FnOnce(&crate::workspace::Workspace) -> CoreResult<T>,
    ) -> CoreResult<T> {
        let project = self.with_store(|s| s.project_get(project_id))?;
        let path = json_str(&project, "path", "");
        if path.is_empty() {
            return Err(NexusError::new(
                codes::E_DB,
                format!("Project {project_id} has no path"),
            ));
        }
        let mut mgr = self
            .workspaces
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let ws = mgr.ensure(project_id, &path)?;
        f(ws)
    }

    /// Build a `Providers` facade over a fresh Store/SecretStore connection.
    /// The DB file is shared (WAL) so provider/model rows persist across calls.
    fn with_providers<T>(
        &self,
        f: impl FnOnce(&mut crate::providers::Providers) -> CoreResult<T>,
    ) -> CoreResult<T> {
        let store = Store::open(&self.options.database_path)?;
        let secrets = SecretStore::new(&self.options.user_data_dir);
        let mut providers = crate::providers::Providers::new(store, secrets, self.events.clone());
        f(&mut providers)
    }

    fn with_mcp<T>(
        &self,
        f: impl FnOnce(&mut crate::mcp::McpManager) -> CoreResult<T>,
    ) -> CoreResult<T> {
        let store = Store::open(&self.options.database_path)?;
        let secrets = SecretStore::new(&self.options.user_data_dir);
        let mut mcp = crate::mcp::McpManager::new(store, secrets, self.events.clone());
        f(&mut mcp)
    }

    /// Lazily build a persistent `Agent` (owns its own Store connection over the
    /// shared WAL DB) so `start`/`resume`/`cancel` share run state across calls.
    fn with_agent<T>(
        &self,
        f: impl FnOnce(&mut Agent) -> CoreResult<T>,
    ) -> CoreResult<T> {
        let mut guard = self
            .agent
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.is_none() {
            let store = Store::open(&self.options.database_path)?;
            let providers = crate::providers::Providers::new(
                Store::open(&self.options.database_path)?,
                SecretStore::new(&self.options.user_data_dir),
                self.events.clone(),
            );
            let mcp = crate::mcp::McpManager::new(
                Store::open(&self.options.database_path)?,
                SecretStore::new(&self.options.user_data_dir),
                self.events.clone(),
            );
            let agent = Agent::new(
                store,
                self.events.clone(),
                providers,
                crate::workspace::WorkspaceManager::new(),
                Box::new(crate::tools::Registry::new(
                    &self.options.database_path,
                    &self.options.user_data_dir,
                    self.events.clone(),
                )),
                mcp,
                crate::memory::MemoryManager::new(&self.options.user_data_dir),
                self.options.user_data_dir.clone(),
                None,
                Box::new(CoreBrowser(BrowserManager::new(&self.options.user_data_dir))),
                self.agent.clone(),
                self.abort_flags.clone(),
                true,
                self.approval_state.clone(),
            );
            *guard = Some(agent);
        }
        f(guard.as_mut().unwrap())
    }

    pub fn request(&self, method: &str, params: &Value) -> CoreResult<Value> {
        let empty = Value::Object(Default::default());
        let params = if params.is_null() { &empty } else { params };
        match method {
            "app.info" => Ok(json!({
                "name": "NEXUS Desktop",
                "version": self.options.app_version,
                "platform": std::env::consts::OS,
                "databasePath": self.options.database_path,
                "userDataPath": self.options.user_data_dir,
                "isDev": std::env::var("NEXUS_DEV").map(|v| v == "1").unwrap_or(false),
                "core": "rust",
            })),
            "core.ping" => Ok(json!({ "core": "rust", "version": self.options.app_version })),

            /* ------------------------------------------------------ settings */
            "settings.all" => self.with_store(|s| s.settings_all()),
            "settings.set" => {
                let key = required_string(params, "key")?;
                if params.get("value").is_none() {
                    return Err(NexusError::new(codes::E_VALIDATION, "Missing value"));
                }
                self.with_store(|s| s.setting_set(&key, params.get("value").cloned().unwrap_or(Value::Null)))?;
                Ok(Value::Null)
            }
            "settings.reset" => {
                let key = json_str(params, "key", "");
                self.with_store(|s| s.setting_reset(if key.is_empty() { None } else { Some(&key) }))?;
                Ok(Value::Null)
            }

            /* ----------------------------------------------------- providers */
            "provider.list" => self.with_providers(|p| p.list()),
            "provider.get" => {
                let id = required_string(params, "id")?;
                self.with_store(|s| s.provider_get(&id))
            }
            "provider.save" => {
                if json_str(params, "kind", "").is_empty()
                    || json_str(params, "name", "").trim().is_empty()
                {
                    return Err(NexusError::new(
                        codes::E_VALIDATION,
                        "Provider kind and name are required",
                    ));
                }
                self.with_providers(|p| p.save(params))
            }
            "provider.delete" => {
                let id = required_string(params, "id")?;
                self.with_providers(|p| p.remove(&id))?;
                Ok(Value::Null)
            }
            "provider.setKey" => {
                let id = required_string(params, "id")?;
                let api_key = params.get("apiKey").cloned().unwrap_or(Value::Null);
                self.with_providers(|p| p.set_key(&id, &api_key))
            }
            "provider.apiKey" => {
                let id = required_string(params, "id")?;
                self.with_providers(|p| p.api_key(&id).map(|k| json!({ "apiKey": k })))
            }
            "provider.discover" => {
                let id = required_string(params, "id")?;
                self.with_providers(|p| p.discover(&id))
            }
            "provider.test" => {
                let id = required_string(params, "id")?;
                self.with_providers(|p| p.test(&id))
            }

            /* -------------------------------------------------------- models */
            "model.list" => {
                let provider_id = json_str(params, "providerId", "");
                self.with_store(|s| {
                    s.model_list(if provider_id.is_empty() { None } else { Some(&provider_id) })
                        .map(Value::Array)
                })
            }
            "model.get" => {
                let id = required_string(params, "id")?;
                self.with_store(|s| s.model_get(&id))
            }
            "model.default" => self.with_store(|s| s.model_default()),
            "model.save" => self.with_store(|s| s.model_save(params)),
            "model.delete" => {
                let id = required_string(params, "id")?;
                self.with_store(|s| s.model_remove(&id))?;
                Ok(Value::Null)
            }
            "model.setDefault" => {
                let id = required_string(params, "id")?;
                self.with_store(|s| s.model_set_default(&id))?;
                Ok(Value::Null)
            }

            /* ------------------------------------------------------ projects */
            "project.list" => self.with_store(|s| s.project_list().map(Value::Array)),
            "project.get" => {
                let id = required_string(params, "id")?;
                self.with_store(|s| s.project_get(&id))
            }
            "project.open" => {
                let path = required_string(params, "path")?;
                let name = json_str(params, "name", "");
                let git_remote = params.get("gitRemote").and_then(|v| v.as_str());
                let default_branch = params.get("defaultBranch").and_then(|v| v.as_str());
                self.with_store(|s| s.project_open(&path, &name, git_remote, default_branch))
            }
            "project.update" => {
                let id = required_string(params, "id")?;
                let patch = params.get("patch").cloned().unwrap_or(json!({}));
                self.with_store(|s| s.project_update(&id, &patch))
            }
            "project.remove" => {
                let id = required_string(params, "id")?;
                self.with_store(|s| s.project_remove(&id))?;
                Ok(Value::Null)
            }
            "project.search" => {
                let query = required_string(params, "query")?;
                let limit = json_int(params, "limit", 10);
                self.with_store(|s| s.project_search(&query, limit).map(Value::Array))
            }

            /* ------------------------------------------------------ sessions */
            "session.list" => self.with_store(|s| s.session_list(params).map(Value::Array)),
            "session.get" => {
                let id = required_string(params, "id")?;
                self.with_store(|s| s.session_get(&id))
            }
            "session.create" => self.with_store(|s| s.session_create(params)),
            "session.update" => {
                let id = required_string(params, "id")?;
                let patch = params.get("patch").cloned().unwrap_or(json!({}));
                self.with_store(|s| s.session_update(&id, &patch))
            }
            "session.touch" => {
                let id = required_string(params, "id")?;
                self.with_store(|s| s.session_touch(&id))?;
                Ok(Value::Null)
            }
            "session.duplicate" => {
                let id = required_string(params, "id")?;
                self.with_store(|s| s.session_duplicate(&id))
            }
            "session.delete" => {
                let id = required_string(params, "id")?;
                self.with_store(|s| s.session_remove(&id))?;
                Ok(Value::Null)
            }
            "session.export" => {
                let id = required_string(params, "sessionId")?;
                self.with_store(|s| s.session_export(&id).map(|md| json!({ "markdown": md })))
            }
            "session.messages" => {
                let id = required_string(params, "sessionId")?;
                self.with_store(|s| s.message_list(&id).map(Value::Array))
            }

            /* ------------------------------------------------------ messages */
            "message.get" => {
                let id = required_string(params, "id")?;
                self.with_store(|s| s.message_get(&id))
            }
            "message.create" => self.with_store(|s| s.message_create(params)),
            "message.update" => {
                let id = required_string(params, "id")?;
                let patch = params.get("patch").cloned().unwrap_or(json!({}));
                self.with_store(|s| s.message_update(&id, &patch))?;
                Ok(Value::Null)
            }
            "message.delete" => {
                let id = required_string(params, "id")?;
                self.with_store(|s| s.message_delete(&id))?;
                Ok(Value::Null)
            }

            /* --------------------------------------------------------- tasks */
            "task.list" => self.with_store(|s| s.task_list(params).map(Value::Array)),
            "task.get" => {
                let id = required_string(params, "id")?;
                self.with_store(|s| s.task_get(&id))
            }
            "task.create" => self.with_store(|s| s.task_create(params)),
            "task.active" => self.with_store(|s| s.task_active().map(Value::Array)),
            "task.remove" => {
                let id = required_string(params, "id")?;
                self.with_store(|s| s.task_remove(&id))?;
                Ok(Value::Null)
            }
            "task.steps" => {
                let id = required_string(params, "taskId")?;
                self.with_store(|s| s.task_steps(&id).map(Value::Array))
            }
            "task.steps.replace" => {
                let id = required_string(params, "taskId")?;
                let steps = params.get("steps").cloned().unwrap_or(json!([]));
                self.with_store(|s| s.task_steps_replace(&id, &steps).map(Value::Array))
            }

            /* ---------------------------------------------------- tool calls */
            "toolCall.list" => self.with_store(|s| s.tool_calls_list(params).map(Value::Array)),
            "toolCall.get" => {
                let id = required_string(params, "id")?;
                self.with_store(|s| s.tool_call_get(&id))
            }
            "toolCall.create" => self.with_store(|s| s.tool_call_create(params)),
            "toolCall.update" => {
                let id = required_string(params, "id")?;
                let patch = params.get("patch").cloned().unwrap_or(json!({}));
                self.with_store(|s| s.tool_call_update(&id, &patch))
            }

            /* --------------------------------------------------- file changes */
            "change.list" => self.with_store(|s| s.file_changes_list(params).map(Value::Array)),
            "change.get" => {
                let id = required_string(params, "id")?;
                self.with_store(|s| s.file_change_get(&id))
            }
            "change.record" => self.with_store(|s| s.file_change_record(params)),
            "change.status" => {
                let id = required_string(params, "id")?;
                let status = required_string(params, "status")?;
                self.with_store(|s| s.file_change_status(&id, &status))
            }
            "change.paths" => {
                let id = required_string(params, "taskId")?;
                self.with_store(|s| s.file_change_paths(&id).map(|v| Value::Array(v.into_iter().map(Value::String).collect())))
            }

            /* --------------------------------------------------------- usage */
            "usage.insert" => self.with_store(|s| s.usage_insert(params)),
            "usage.list" => {
                let limit = json_int(params, "limit", 100);
                self.with_store(|s| s.usage_list(limit).map(Value::Array))
            }
            "usage.summary" => {
                let days = json_int(params, "days", 30);
                self.with_store(|s| s.usage_summary(days))
            }
            "stats.session" => {
                let id = required_string(params, "sessionId")?;
                self.with_store(|s| s.session_stats(&id))
            }
            "db.stats" => self.with_store(|s| s.stats()),
            "db.vacuum" => {
                self.with_store(|s| s.vacuum())?;
                Ok(Value::Null)
            }
            "db.backup" => {
                let stamp = crate::util::now_iso().replace([':', '.'], "-");
                let destination = crate::util::path_join(
                    &crate::util::path_join(&self.options.user_data_dir, "backups"),
                    &format!("nexus-{stamp}.db"),
                );
                self.with_store(|s| s.backup(&destination).map(|p| json!({ "path": p })))
            }

            /* -------------------------------------------------------- memory */
            "memory.list" => {
                let project_id = params.get("projectId").and_then(|v| v.as_str());
                let limit = json_int(params, "limit", 100);
                self.with_store(|s| s.memory_list(project_id, limit).map(Value::Array))
            }
            "memory.create" => self.with_store(|s| s.memory_create(params)),
            "memory.remove" => {
                let id = required_string(params, "id")?;
                self.with_store(|s| s.memory_remove(&id))?;
                Ok(Value::Null)
            }
            "memory.search" => {
                let query = required_string(params, "query")?;
                let limit = json_int(params, "limit", 50);
                self.with_store(|s| s.memory_search(&query, limit).map(Value::Array))
            }
            "session.search" => {
                let query = required_string(params, "query")?;
                let limit = json_int(params, "limit", 50);
                let session_id = params.get("sessionId").and_then(|v| v.as_str());
                self.with_store(|s| s.message_search(&query, limit, session_id).map(Value::Array))
            }

            /* -------------------------------------------------------- skills */
            "skill.list" => {
                let limit = json_int(params, "limit", 20);
                self.with_store(|s| s.skill_list(limit).map(Value::Array))
            }
            "skill.get" => {
                let id = required_string(params, "id")?;
                self.with_store(|s| s.skill_get(&id))
            }
            "skill.search" => {
                let query = json_str(params, "query", "");
                let limit = json_int(params, "limit", 10);
                self.with_store(|s| s.skill_search(&query, limit).map(Value::Array))
            }
            "skill.save" => self.with_store(|s| s.skill_save(params)),
            "skill.delete" => {
                let id = required_string(params, "id")?;
                self.with_store(|s| s.skill_delete(&id))?;
                Ok(Value::Null)
            }

            /* ---------------------------------------------------- automations */
            "automation.list" => self.with_store(|s| s.automation_list().map(Value::Array)),
            "automation.get" => {
                let id = required_string(params, "id")?;
                self.with_store(|s| s.automation_get(&id))
            }
            "automation.create" => {
                let schedule = required_string(params, "schedule")?;
                let next = crate::cron::next_run_at(&schedule, crate::util::now_ms() as i64)?;
                let mut input = params.clone();
                if let Some(obj) = input.as_object_mut() {
                    obj.insert("nextRunAt".into(), json!(next));
                }
                self.with_store(|s| s.automation_create(&input))
            }
            "automation.update" => {
                let id = required_string(params, "id")?;
                let mut patch = params.get("patch").cloned().unwrap_or(json!({}));
                if let Some(schedule) = patch.get("schedule").and_then(|v| v.as_str()) {
                    let next = crate::cron::next_run_at(schedule, crate::util::now_ms() as i64)?;
                    if let Some(obj) = patch.as_object_mut() {
                        obj.insert("nextRunAt".into(), json!(next));
                    }
                }
                self.with_store(|s| s.automation_update(&id, &patch))
            }
            "automation.remove" => {
                let id = required_string(params, "id")?;
                self.with_store(|s| s.automation_delete(&id))?;
                Ok(Value::Null)
            }
            "automation.due" => {
                let now = json_int(params, "now", crate::util::now_ms() as i64);
                self.with_store(|s| s.automation_due(now).map(Value::Array))
            }

            /* ------------------------------------------------------ git ops log */
            "gitops.record" => self.with_store(|s| s.gitops_record(params)),
            "dependency.events" => {
                let limit = json_int(params, "limit", 50);
                self.with_store(|s| s.dependency_events(limit).map(Value::Array))
            }

            /* ------------------------------------------ pure / leaf helpers */
            "agent.sandboxPolicy" => {
                let mode = json_str(params, "permissionMode", "workspace-write");
                let mut rules = Vec::new();
                for risk in [
                    Risk::Read,
                    Risk::Write,
                    Risk::Exec,
                    Risk::Network,
                    Risk::Destructive,
                ] {
                    let inside = decide_permission(&mode, risk, false, "");
                    let outside = decide_permission(&mode, risk, true, "");
                    rules.push(json!({
                        "risk": risk_name(risk),
                        "inside": inside.decision.name(),
                        "outside": outside.decision.name(),
                        "reason": inside.reason,
                    }));
                }
                Ok(json!({ "mode": mode, "rules": rules }))
            }
            "reasoning.effort" => {
                let model = params.get("model").cloned().unwrap_or(Value::Null);
                let max_tokens = json_int(params, "maxTokens", 0);
                Ok(json!({
                    "resolved": effort::resolve_effort(&model),
                    "openai": effort::openai_effort(&model),
                    "anthropic": effort::anthropic_effort(&model, max_tokens),
                    "gemini": effort::gemini_effort(&model),
                    "ollama": effort::ollama_effort(&model),
                }))
            }
            "security.screen" => {
                let command = json_str(params, "command", "");
                let (dangerous, reason) = crate::security::dangerous_command(&command);
                Ok(json!({ "dangerous": dangerous, "reason": reason }))
            }
            "security.redact" => {
                let value = json_str(params, "value", "");
                Ok(json!({ "value": crate::security::redact_secrets(&value) }))
            }
            "util.glob" => {
                let pattern = json_str(params, "pattern", "");
                let text = json_str(params, "text", "");
                Ok(json!({ "match": crate::util::glob_match(&pattern, &text) }))
            }
            "util.language" => {
                let path = json_str(params, "path", "");
                Ok(json!({ "language": crate::util::language_for_path(&path) }))
            }

            /* ------------------------------------------------------------ git */
            "git.status" => {
                let engine = self.git_for(&required_string(params, "projectId")?)?;
                engine.status()
            }
            "git.diff" => {
                let engine = self.git_for(&required_string(params, "projectId")?)?;
                let path = json_str(params, "path", "");
                let staged = json_bool(params, "staged", false);
                let diff = engine.diff(if path.is_empty() { None } else { Some(&path) }, staged)?;
                Ok(json!({ "diff": diff }))
            }
            "git.log" => {
                let engine = self.git_for(&required_string(params, "projectId")?)?;
                engine.log(json_int(params, "limit", 30)).map(Value::Array)
            }
            "git.branches" => {
                let engine = self.git_for(&required_string(params, "projectId")?)?;
                engine.branches()
            }
            "git.stage" => {
                let engine = self.git_for(&required_string(params, "projectId")?)?;
                engine.stage(&paths_from(params))?;
                engine.status()
            }
            "git.unstage" => {
                let engine = self.git_for(&required_string(params, "projectId")?)?;
                engine.unstage(&paths_from(params))?;
                engine.status()
            }
            "git.commit" => {
                let engine = self.git_for(&required_string(params, "projectId")?)?;
                let message = required_string(params, "message")?;
                let result = engine.commit(&message, &paths_from(params))?;
                self.with_store(|s| {
                    s.gitops_record(&json!({
                        "projectId": params.get("projectId").and_then(|v| v.as_str()).unwrap_or(""),
                        "operation": "commit",
                        "status": "success",
                        "output": result.get("hash").and_then(|v| v.as_str()).unwrap_or(""),
                    }))
                })?;
                Ok(result)
            }
            "git.checkout" => {
                let engine = self.git_for(&required_string(params, "projectId")?)?;
                let branch = required_string(params, "branch")?;
                let create = json_bool(params, "create", false);
                engine.checkout(&branch, create)?;
                engine.status()
            }
            "git.fetch" | "git.pull" | "git.push" => {
                let engine = self.git_for(&required_string(params, "projectId")?)?;
                let output = match method {
                    "git.fetch" => engine.fetch()?,
                    "git.pull" => engine.pull()?,
                    _ => engine.push()?,
                };
                self.with_store(|s| {
                    s.gitops_record(&json!({
                        "projectId": params.get("projectId").and_then(|v| v.as_str()).unwrap_or(""),
                        "operation": &method[4..],
                        "status": "success",
                        "output": output,
                    }))
                })?;
                Ok(Value::String(output))
            }
            "git.discard" => {
                let engine = self.git_for(&required_string(params, "projectId")?)?;
                engine.discard(&paths_from(params))?;
                engine.status()
            }

            /* ---------------------------------------------------------- memory */
            "memory.files" => {
                let manager = MemoryManager::new(&self.options.user_data_dir);
                manager.files().map(Value::Array)
            }
            "memory.write" => {
                let kind = required_string(params, "kind")?;
                let content = params.get("content").and_then(|v| v.as_str()).unwrap_or("");
                let manager = MemoryManager::new(&self.options.user_data_dir);
                manager.write(&kind, content)
            }

            /* ---------------------------------------------------------- cron */
            "cron.nextRunAt" => {
                let schedule = required_string(params, "schedule")?;
                let from = json_int(params, "from", crate::util::now_ms() as i64);
                crate::cron::next_run_at(&schedule, from).map(|ms| json!({ "nextRunAt": ms }))
            }

            /* -------------------------------------------------------- secrets */
            "secret.encrypt" => {
                let value = required_string(params, "value")?;
                self.with_secrets(|s| s.encrypt(&value)).map(|c| json!({ "cipher": c }))
            }
            "secret.decrypt" => {
                let value = required_string(params, "cipher")?;
                self.with_secrets(|s| s.decrypt(&value)).map(|p| json!({ "value": p }))
            }
            "secret.mask" => {
                let value = json_str(params, "value", "");
                Ok(json!({ "mask": SecretStore::mask(&value) }))
            }

            /* ------------------------------------------------------------ http */
            "http.request" => {
                let url = required_string(params, "url")?;
                let method = json_str(params, "method", "GET");
                let body = params.get("body").and_then(|v| v.as_str()).map(|s| s.to_string());
                let timeout = json_int(params, "timeoutSeconds", 300).max(0) as u64;
                let follow = json_bool(params, "followRedirects", true);
                let accept = json_str(params, "accept", "application/json");
                let mut headers = Vec::new();
                if let Some(obj) = params.get("headers").and_then(|v| v.as_object()) {
                    for (k, v) in obj {
                        if let Some(v) = v.as_str() {
                            headers.push((k.clone(), v.to_string()));
                        }
                    }
                }
                Ok(crate::http::http_request(&crate::http::HttpRequest {
                    url,
                    method,
                    headers,
                    body,
                    timeout_seconds: timeout,
                    follow_redirects: follow,
                    accept,
                }))
            }

            /* ------------------------------------------------------- workspace */
            "workspace.tree" => {
                let pid = required_string(params, "projectId")?;
                let path = json_str(params, "path", "");
                let depth = json_int(params, "depth", 3);
                self.with_workspace(&pid, |ws| ws.tree(&path, depth))
            }
            "workspace.readFile" => {
                let pid = required_string(params, "projectId")?;
                let path = required_string(params, "path")?;
                self.with_workspace(&pid, |ws| ws.read_file(&path))
            }
            "workspace.writeFile" => {
                let pid = required_string(params, "projectId")?;
                let path = required_string(params, "path")?;
                let content = json_str(params, "content", "");
                let read_before = json_bool(params, "readBefore", true);
                self.with_workspace(&pid, |ws| ws.write_file(&path, &content, read_before))
            }
            "workspace.createFile" => {
                let pid = required_string(params, "projectId")?;
                let path = required_string(params, "path")?;
                let content = json_str(params, "content", "");
                self.with_workspace(&pid, |ws| ws.create_file(&path, &content))
            }
            "workspace.createDir" => {
                let pid = required_string(params, "projectId")?;
                let path = required_string(params, "path")?;
                self.with_workspace(&pid, |ws| ws.create_dir(&path))
            }
            "workspace.rename" => {
                let pid = required_string(params, "projectId")?;
                let from = required_string(params, "from")?;
                let to = required_string(params, "to")?;
                self.with_workspace(&pid, |ws| ws.rename(&from, &to))
            }
            "workspace.remove" => {
                let pid = required_string(params, "projectId")?;
                let path = required_string(params, "path")?;
                self.with_workspace(&pid, |ws| ws.remove(&path))?;
                Ok(Value::Null)
            }
            "workspace.stat" => {
                let pid = required_string(params, "projectId")?;
                let path = required_string(params, "path")?;
                self.with_workspace(&pid, |ws| ws.stat(&path))
            }
            "workspace.exists" => {
                let pid = required_string(params, "projectId")?;
                let path = required_string(params, "path")?;
                let exists = self.with_workspace(&pid, |ws| Ok(ws.exists(&path)))?;
                Ok(json!({ "exists": exists }))
            }
            "workspace.listFilePaths" => {
                let pid = required_string(params, "projectId")?;
                let limit = json_int(params, "limit", 5000).max(1) as usize;
                self.with_workspace(&pid, |ws| {
                    Ok(Value::Array(ws.list_file_paths(limit).into_iter().map(Value::String).collect()))
                })
            }
            "workspace.searchFiles" => {
                let pid = required_string(params, "projectId")?;
                let query = required_string(params, "query")?;
                let limit = json_int(params, "limit", 50).max(1) as usize;
                self.with_workspace(&pid, |ws| Ok(Value::Array(ws.search_files(&query, limit))))
            }
            "workspace.searchCode" => {
                let pid = required_string(params, "projectId")?;
                let query = required_string(params, "query")?;
                let use_regex = json_bool(params, "useRegex", false);
                let limit = json_int(params, "limit", 60);
                self.with_workspace(&pid, |ws| ws.search_code(&query, use_regex, limit).map(Value::Array))
            }

            /* -------------------------------------------------------- terminal */
            "terminal.create" => self.terminals.create(params),
            "terminal.write" => {
                let id = required_string(params, "id")?;
                let data = json_str(params, "data", "");
                self.terminals.write(&id, &data)?;
                Ok(Value::Null)
            }
            "terminal.read" => {
                let id = required_string(params, "id")?;
                let limit = json_int(params, "limit", 8000);
                self.terminals.read(&id, limit).map(|s| json!({ "data": s }))
            }
            "terminal.list" => Ok(Value::Array(self.terminals.list())),
            "terminal.listForOwner" => {
                let owner = json_str(params, "owner", "");
                Ok(Value::Array(self.terminals.list_for_owner(&owner)))
            }
            "terminal.resize" => {
                let id = required_string(params, "id")?;
                let cols = json_int(params, "cols", 100);
                let rows = json_int(params, "rows", 30);
                self.terminals.resize(&id, cols, rows);
                Ok(Value::Null)
            }
            "terminal.dispose" => {
                let id = required_string(params, "id")?;
                self.terminals.dispose(&id);
                Ok(Value::Null)
            }
            "terminal.disposeAll" => {
                self.terminals.dispose_all();
                Ok(Value::Null)
            }

            /* ---------------------------------------------------- search index */
            "searchIndex.symbols" => {
                let path = required_string(params, "path")?;
                let content = json_str(params, "content", "");
                let symbols = crate::search_index::extract_symbols(&path, &content);
                Ok(Value::Array(
                    symbols.iter().map(|s| s.to_json()).collect(),
                ))
            }
            "searchIndex.analyze" => {
                let path = required_string(params, "path")?;
                let content = json_str(params, "content", "");
                let facts = crate::search_index::analyze_file_content(&path, &content);
                Ok(json!({
                    "language": facts.language,
                    "lines": facts.lines,
                    "imports": facts.imports,
                    "importCount": facts.import_count,
                    "symbols": facts.symbols.iter().map(|s| s.to_json()).collect::<Vec<_>>(),
                }))
            }

            "core.capabilities" => Ok(json!({
                "core": "rust",
                "version": self.options.app_version,
                "modules": [
                    "errors", "events", "security", "reasoning_effort", "util",
                    "store", "process", "git", "memory", "cron", "secrets", "http",
                    "workspace", "terminal", "search_index", "providers", "tools",
                    "mcp", "agent", "domains",
                ],
            })),

            /* --------------------------------------------------------- browser */
            "browser.list" => self.browser.call("list", params),
            "browser.open" => self.browser.call("open", params),
            "browser.read" => self.browser.call("read", params),
            "browser.click" => self.browser.call("click", params),
            "browser.fill" => self.browser.call("fill", params),
            "browser.press" => self.browser.call("press", params),
            "browser.screenshot" => self.browser.call("screenshot", params),
            "browser.close" => self.browser.call("close", params),
            "browser.closeAll" => {
                self.browser.close_all();
                Ok(Value::Null)
            }

            /* ------------------------------------------------------------- mcp */
            "mcp.reload" => {
                self.with_mcp(|m| m.reload())?;
                Ok(Value::Null)
            }
            "mcp.list" => self.with_mcp(|m| m.list_servers().map(Value::Array)),
            "mcp.listTools" => {
                let id = required_string(params, "serverId")?;
                self.with_mcp(|m| m.list_tools(&id).map(Value::Array))
            }
            "mcp.agentTools" => self.with_mcp(|m| m.agent_tools().map(Value::Array)),
            "mcp.call" => {
                let name = required_string(params, "name")?;
                let args = params.get("args").cloned().unwrap_or(json!({}));
                self.with_mcp(|m| m.call_namespaced(&name, &args))
            }
            "mcp.callServer" => {
                let server = required_string(params, "serverId")?;
                let tool = required_string(params, "tool")?;
                let args = params.get("args").cloned().unwrap_or(json!({}));
                self.with_mcp(|m| m.call(&server, &tool, &args))
            }
            "mcp.authStart" => {
                let id = required_string(params, "serverId")?;
                self.with_mcp(|m| m.auth_start(&id))
            }
            "mcp.authLogout" => {
                let id = required_string(params, "serverId")?;
                self.with_mcp(|m| m.auth_logout(&id))?;
                Ok(Value::Null)
            }

            /* ----------------------------------------------------------- agent */
            "agent.start" => self.with_agent(|a| a.start(params)),
            "agent.resume" => {
                let id = required_string(params, "taskId")?;
                self.with_agent(|a| a.resume(&id))
            }
            "agent.cancel" => {
                let id = required_string(params, "taskId")?;
                // Đặt cờ ngay (không cần lock agent) để run loop trên thread nền
                // dừng ở iteration kế tiếp; phần dọn dẹp còn lại chạy sau khi
                // lock được nhả.
                self.abort_flags
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(id.clone());
                self.with_agent(|a| {
                    a.cancel(&id);
                    Ok(Value::Null)
                })
            }
            "agent.cancelAll" => {
                self.with_agent(|a| {
                    a.cancel_all();
                    Ok(Value::Null)
                })
            }
            "agent.approve" => {
                // Resolve qua state dùng chung — KHÔNG lock agent: run loop đang
                // giữ lock trong lúc chờ phê duyệt, lock ở đây sẽ deadlock.
                let id = required_string(params, "approvalId")?;
                let approved = params
                    .get("approved")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let always = params
                    .get("alwaysAllow")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let (task_id, tool_name) = {
                    let mut state = self
                        .approval_state
                        .lock()
                        .unwrap_or_else(|p| p.into_inner());
                    match state.pending.remove(&id) {
                        Some(entry) => {
                            state.results.insert(id.clone(), approved);
                            if approved && always {
                                state.always.insert(entry.1.clone());
                            }
                            entry
                        }
                        None => {
                            return Err(NexusError::new(
                                codes::E_VALIDATION,
                                "Approval request not found",
                            ))
                        }
                    }
                };
                if approved && always && !task_id.is_empty() {
                    let mut store_guard = self
                        .store
                        .lock()
                        .unwrap_or_else(|p| p.into_inner());
                    if let Some(store) = store_guard.as_mut() {
                        let project_id = store
                            .task_get(&task_id)
                            .map(|t| json_str(&t, "projectId", ""))
                            .unwrap_or_default();
                        if !project_id.is_empty() {
                            crate::agent::remember_tool_permission(
                                store,
                                &project_id,
                                &tool_name,
                            );
                        }
                    }
                }
                self.events.emit(
                    "agent.approval.resolved",
                    json!({ "id": id, "approved": approved }),
                );
                Ok(Value::Null)
            }
            "agent.runAutomation" => {
                self.with_agent(|a| a.run_automation(params).map(|s| json!({ "summary": s })))
            }

            /* ----------------------------------------------------------- tools */
            "tools.list" => {
                let reg = crate::tools::Registry::new(&self.options.database_path, &self.options.user_data_dir, self.events.clone());
                Ok(Value::Array(reg.list()))
            }
            "tools.execute" => {
                let name = required_string(params, "name")?;
                let args = params.get("args").cloned().unwrap_or(json!({}));
                let reg = crate::tools::Registry::new(&self.options.database_path, &self.options.user_data_dir, self.events.clone());
                let mut ctx = ToolContext { changes: Vec::new() };
                reg.execute(&name, &args, &mut ctx)
            }
            "tools.safePublicUrl" => {
                let url = required_string(params, "url")?;
                Ok(json!({ "safe": crate::tools::safe_public_url(&url) }))
            }
            "tools.start_process" => {
                let command = required_string(params, "command")?;
                let cwd = json_str(params, "cwd", "");
                self.processes.start(&command, &cwd)
            }
            "tools.get_process_output" => {
                let id = required_string(params, "id")?;
                self.processes.output(&id)
            }
            "tools.stop_process" => {
                let id = required_string(params, "id")?;
                self.processes.stop(&id)
            }
            "tools.stop_all_processes" => {
                self.processes.stop_all();
                Ok(Value::Null)
            }

            /* ------------------------------------------- native shell (no-op) */
            "app.setPreventSleep" | "app.setNativeTheme" | "app.notify"
            | "app.openExternal" | "app.openLogs" | "app.showItemInFolder" => Ok(Value::Null),
            "app.logs" => Ok(Value::Array(Vec::new())),

            /* ------------------------------------------- channel aliases */
            "workspace.delete" => {
                let pid = required_string(params, "projectId")?;
                let path = required_string(params, "path")?;
                self.with_workspace(&pid, |ws| ws.remove(&path))?;
                Ok(Value::Null)
            }
            "mcp.servers" => self.with_mcp(|m| m.list_servers().map(Value::Array)),
            "mcp.tools" => {
                let id = json_str(params, "serverId", "");
                self.with_mcp(|m| m.list_tools(&id).map(Value::Array))
            }
            "mcp.restart" => {
                self.with_mcp(|m| m.reload())?;
                Ok(Value::Null)
            }
            "mcp.auth.start" => {
                let id = required_string(params, "serverId")?;
                self.with_mcp(|m| m.auth_start(&id))
            }
            "mcp.auth.logout" => {
                let id = required_string(params, "serverId")?;
                self.with_mcp(|m| m.auth_logout(&id))?;
                Ok(Value::Null)
            }
            "browser.call" => Err(NexusError::new(
                codes::E_METHOD,
                "browser automation requires Playwright (not available in the Rust core)",
            )),
            "commands.list" => Ok(Value::Array(Vec::new())),
            "workspace.pickFiles" => Ok(Value::Array(Vec::new())),
            "automation.run" => {
                let id = required_string(params, "id")?;
                self.with_agent(|a| a.run_automation(&json!({ "id": id })).map(|s| json!({ "summary": s })))
            }
            "automation.testChannel" => {
                // Kiểm tra thật: Telegram getMe với token đã cấu hình.
                let channel = json_str(params, "channel", "none");
                if channel != "telegram" {
                    return Ok(json!({ "ok": true, "channel": channel }));
                }
                let token = self
                    .with_store(|s| s.setting_get("automation.telegramToken", &json!("")))
                    .ok()
                    .and_then(|v| match v {
                        Value::String(s) => Some(s),
                        _ => None,
                    })
                    .unwrap_or_default();
                if token.is_empty() {
                    return Ok(json!({
                        "ok": false,
                        "channel": channel,
                        "error": "Chưa cấu hình token Telegram",
                    }));
                }
                let resp = crate::http::http_request(&crate::http::HttpRequest {
                    url: format!("https://api.telegram.org/bot{token}/getMe"),
                    method: "GET".into(),
                    headers: vec![],
                    body: None,
                    timeout_seconds: 15,
                    follow_redirects: true,
                    accept: "application/json".into(),
                });
                let body = json_str(&resp, "body", "");
                let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                let ok = parsed.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                let error = json_str(&resp, "error", "");
                Ok(json!({
                    "ok": ok && error.is_empty(),
                    "channel": channel,
                    "error": if error.is_empty() { String::new() } else { error },
                }))
            }

            other => Err(Self::not_ported(other)),
        }
    }
}

fn required_string(params: &Value, key: &str) -> CoreResult<String> {
    let value = params.get(key).and_then(|v| v.as_str()).unwrap_or("");
    if value.is_empty() {
        return Err(NexusError::new(
            codes::E_VALIDATION,
            format!("Missing parameter: {key}"),
        ));
    }
    Ok(value.to_string())
}

/// Browser adapter over the stub `BrowserManager`.
struct CoreBrowser(BrowserManager);

impl AgentBrowser for CoreBrowser {
    fn call(&self, method: &str, args: &Value) -> CoreResult<Value> {
        self.0.call(method, args)
    }
    fn close_all(&self) {
        self.0.close_all();
    }
}

fn paths_from(params: &Value) -> Vec<String> {
    params
        .get("paths")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}