//! MCP client manager (port of `mcp.ts`).
//!
//! Long-lived MCP servers speak JSON-RPC over stdio, HTTP or SSE. The TypeScript
//! original keeps persistent child processes with async channels; this port keeps
//! a synchronous registry and, for stdio servers, a reader thread feeding a
//! channel that `request` drains with a timeout. SSE's long-lived GET stream is
//! approximated by POSTing to the configured URL and parsing `data:` frames from
//! the response body (the core HTTP client reads bodies fully, it cannot stream).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::errors::{codes, CoreResult, NexusError};
use crate::events::EventBus;
use crate::http::{http_request, HttpRequest};
use crate::secrets::SecretStore;
use crate::store::Store;
use crate::util::{
    base64_encode, hex_decode, json_bool, json_str, now_ms, random_hex, sha256_hex, trim,
    url_encode,
};

/* ------------------------------------------------------------------- helpers */

fn sanitize(value: &str) -> String {
    let mut out = String::new();
    for c in value.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "tool".to_string()
    } else {
        out
    }
}

fn parse_message_id(value: &Value) -> i64 {
    match value {
        Value::Number(n) => {
            if let Some(f) = n.as_f64() {
                if f.is_finite() {
                    return f.trunc() as i64;
                }
            }
            -1
        }
        Value::String(s) => s.trim().parse::<i64>().unwrap_or(-1),
        _ => -1,
    }
}

fn json_array(value: &Value) -> Vec<Value> {
    match value {
        Value::Array(items) => items.clone(),
        _ => Vec::new(),
    }
}

fn to_base64url(standard: &str) -> String {
    standard.replace('+', "-").replace('/', "_").replace('=', "")
}

fn code_challenge(verifier: &str) -> String {
    let digest = hex_decode(&sha256_hex(verifier));
    to_base64url(&base64_encode(&digest))
}

/* --------------------------------------------------------------- oauth (inline) */

const OAUTH_SETTING_KEY: &str = "mcp.oauth";

struct McpOauth;

impl McpOauth {
    fn load(store: &mut Store, secrets: &mut SecretStore) -> Value {
        let value = store
            .setting_get(OAUTH_SETTING_KEY, &json!({}))
            .unwrap_or_else(|_| json!({}));
        let cipher = json_str(&value, "blob", "");
        if cipher.is_empty() {
            return json!({});
        }
        match secrets.decrypt(&cipher) {
            Ok(plain) => match serde_json::from_str::<Value>(&plain) {
                Ok(v) if v.is_object() => v,
                _ => json!({}),
            },
            Err(_) => json!({}),
        }
    }

    fn save(store: &mut Store, secrets: &mut SecretStore, tokens: &Value) {
        let serialized = serde_json::to_string(tokens).unwrap_or_else(|_| "{}".into());
        if let Ok(blob) = secrets.encrypt(&serialized) {
            let _ = store.setting_set(OAUTH_SETTING_KEY, json!({ "blob": blob }));
        }
    }

    fn entry(tokens: &Value, server_id: &str) -> Value {
        match tokens.get(server_id) {
            Some(v) if v.is_object() => v.clone(),
            _ => json!({}),
        }
    }

    fn bearer(store: &mut Store, secrets: &mut SecretStore, server_id: &str) -> String {
        let tokens = Self::load(store, secrets);
        let mut value = Self::entry(&tokens, server_id);
        let token = json_str(&value, "access_token", "");
        let expires_at = value.get("expires_at").and_then(|v| v.as_i64()).unwrap_or(0);
        let expired = expires_at > 0 && (now_ms() as i64) >= expires_at;
        if !token.is_empty() && !expired {
            return token;
        }

        let refresh = json_str(&value, "refresh_token", "");
        let endpoint = json_str(&value, "token_endpoint", "");
        let client_id = json_str(&value, "client_id", "");
        let resource = json_str(&value, "resource", "");
        if refresh.is_empty() || endpoint.is_empty() {
            return String::new();
        }
        let mut form = format!("grant_type=refresh_token&refresh_token={}", url_encode(&refresh));
        if !client_id.is_empty() {
            form.push_str(&format!("&client_id={}", url_encode(&client_id)));
        }
        if !resource.is_empty() {
            form.push_str(&format!("&resource={}", url_encode(&resource)));
        }
        match http_json(&endpoint, "POST", &form, "application/x-www-form-urlencoded") {
            Ok(fresh) => {
                let next = json_str(&fresh, "access_token", "");
                if next.is_empty() {
                    return String::new();
                }
                let expires_in = fresh.get("expires_in").and_then(|v| v.as_i64()).unwrap_or(0);
                value["access_token"] = json!(next);
                let fresh_refresh = json_str(&fresh, "refresh_token", "");
                if !fresh_refresh.is_empty() {
                    value["refresh_token"] = json!(fresh_refresh);
                }
                value["expires_at"] = json!(if expires_in > 0 {
                    now_ms() as i64 + expires_in * 1000
                } else {
                    0
                });
                if let Some(obj) = value.as_object_mut() {
                    obj.remove("error");
                }
                let mut tokens = tokens.clone();
                tokens[server_id] = value;
                Self::save(store, secrets, &tokens);
                next
            }
            Err(_) => String::new(),
        }
    }

    fn status(store: &mut Store, secrets: &mut SecretStore, server_id: &str) -> Value {
        let tokens = Self::load(store, secrets);
        let value = Self::entry(&tokens, server_id);
        let token = json_str(&value, "access_token", "");
        let expires_at = value.get("expires_at").and_then(|v| v.as_i64()).unwrap_or(0);
        let valid = !token.is_empty() && (expires_at == 0 || (now_ms() as i64) < expires_at);
        json!({
            "authenticated": valid,
            "expiresAt": expires_at,
            "error": json_str(&value, "error", ""),
        })
    }

    fn clear(store: &mut Store, secrets: &mut SecretStore, server_id: &str) {
        let mut tokens = Self::load(store, secrets);
        if let Some(obj) = tokens.as_object_mut() {
            obj.remove(server_id);
        }
        Self::save(store, secrets, &tokens);
    }

    fn invalidate(store: &mut Store, secrets: &mut SecretStore, server_id: &str) {
        let mut tokens = Self::load(store, secrets);
        let mut value = Self::entry(&tokens, server_id);
        if value.is_object() {
            if let Some(obj) = value.as_object_mut() {
                obj.remove("access_token");
            }
            value["error"] = json!("Server từ chối token (401). Bấm Kết nối để đăng nhập lại.");
            tokens[server_id] = value;
            Self::save(store, secrets, &tokens);
        }
    }

    fn start(
        store: &mut Store,
        secrets: &mut SecretStore,
        server_id: &str,
        resource_url: &str,
    ) -> CoreResult<Value> {
        let origin = origin_of(resource_url);

        let mut issuer = origin.clone();
        if let Ok(metadata) = http_json(
            &format!("{origin}/.well-known/oauth-protected-resource"),
            "GET",
            "",
            "",
        ) {
            if let Some(servers) = metadata.get("authorization_servers").and_then(|v| v.as_array()) {
                if let Some(first) = servers.first().and_then(|v| v.as_str()) {
                    if !first.is_empty() {
                        issuer = first.to_string();
                    }
                }
            }
        }

        let server_metadata = http_json(
            &format!("{issuer}/.well-known/oauth-authorization-server"),
            "GET",
            "",
            "",
        )
        .or_else(|_| {
            http_json(
                &format!("{issuer}/.well-known/openid-configuration"),
                "GET",
                "",
                "",
            )
        })?;

        let authorization_endpoint = json_str(&server_metadata, "authorization_endpoint", "");
        let token_endpoint = json_str(&server_metadata, "token_endpoint", "");
        let registration_endpoint = json_str(&server_metadata, "registration_endpoint", "");
        if authorization_endpoint.is_empty() || token_endpoint.is_empty() {
            return Err(NexusError::new(
                codes::E_AUTH,
                "Authorization server thiếu authorization_endpoint/token_endpoint",
            ));
        }

        let redirect_uri = "http://127.0.0.1:0/callback";
        let mut client_id = json_str(&Self::entry(&Self::load(store, secrets), server_id), "client_id", "");
        if client_id.is_empty() && !registration_endpoint.is_empty() {
            let registration = http_json(
                &registration_endpoint,
                "POST",
                &json!({
                    "client_name": "Nexus Desktop",
                    "redirect_uris": [redirect_uri],
                    "grant_types": ["authorization_code", "refresh_token"],
                    "response_types": ["code"],
                    "token_endpoint_auth_method": "none",
                })
                .to_string(),
                "application/json",
            )?;
            client_id = json_str(&registration, "client_id", "");
        }
        if client_id.is_empty() {
            return Err(NexusError::new(
                codes::E_AUTH,
                "Không đăng ký được OAuth client với authorization server",
            ));
        }

        let verifier = random_hex(32);
        let state = random_hex(16);
        let mut authorize_url = authorization_endpoint.clone();
        authorize_url.push(if authorization_endpoint.contains('?') { '&' } else { '?' });
        authorize_url.push_str(&format!("response_type=code&client_id={}", url_encode(&client_id)));
        authorize_url.push_str(&format!("&redirect_uri={}", url_encode(redirect_uri)));
        authorize_url.push_str(&format!(
            "&code_challenge={}&code_challenge_method=S256",
            code_challenge(&verifier)
        ));
        authorize_url.push_str(&format!("&state={}", url_encode(&state)));
        authorize_url.push_str(&format!("&resource={}", url_encode(resource_url)));

        let _ = token_endpoint;
        Ok(json!({ "url": authorize_url, "redirectUri": redirect_uri }))
    }
}

fn origin_of(url: &str) -> String {
    let scheme = match url.find("://") {
        Some(v) => v,
        None => return url.to_string(),
    };
    match url[scheme + 3..].find('/') {
        Some(rel) => url[..scheme + 3 + rel].to_string(),
        None => url.to_string(),
    }
}

fn http_json(url: &str, method: &str, body: &str, content_type: &str) -> CoreResult<Value> {
    let mut headers = vec![("Accept".to_string(), "application/json".to_string())];
    if !body.is_empty() {
        headers.push(("Content-Type".to_string(), content_type.to_string()));
    }
    let request = HttpRequest {
        url: url.to_string(),
        method: method.to_string(),
        headers,
        body: if body.is_empty() { None } else { Some(body.to_string()) },
        timeout_seconds: 20,
        ..Default::default()
    };
    let response = http_request(&request);
    let status = response.get("status").and_then(|v| v.as_i64()).unwrap_or(0);
    if !(200..300).contains(&status) {
        return Err(NexusError::new(
            codes::E_AUTH,
            format!("OAuth endpoint trả {status}: {url}"),
        ));
    }
    let body = json_str(&response, "body", "");
    serde_json::from_str::<Value>(&body).map_err(|_| {
        NexusError::new(
            codes::E_AUTH,
            format!("OAuth endpoint trả JSON không hợp lệ: {url}"),
        )
    })
}

/* --------------------------------------------------------------- server entry */

struct ServerEntry {
    id: String,
    #[allow(dead_code)]
    config: Value,
    http: bool,
    sse: bool,
    url: String,
    session_id: String,
    headers: Vec<(String, String)>,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    rx: Option<Receiver<Value>>,
    next_id: i64,
    dead: Arc<AtomicBool>,
    initialized: bool,
    tools: Vec<Value>,
    error: String,
    stderr_tail: Arc<Mutex<String>>,
    stop_stream: Arc<AtomicBool>,
}

impl ServerEntry {
    fn is_dead(&self) -> bool {
        self.dead.load(Ordering::SeqCst)
    }
}

struct ToolRef {
    name: String,
    server_id: String,
    tool_name: String,
}

enum Outcome {
    Reply(Value),
    Fail(NexusError),
    Ignore,
}

/* ------------------------------------------------------------------- manager */

pub struct McpManager {
    store: Store,
    secrets: SecretStore,
    events: EventBus,
    config: Value,
    servers: HashMap<String, ServerEntry>,
    tool_index: HashMap<String, ToolRef>,
    errors: HashMap<String, String>,
}

impl McpManager {
    pub fn new(store: Store, secrets: SecretStore, events: EventBus) -> Self {
        Self {
            store,
            secrets,
            events,
            config: Value::Null,
            servers: HashMap::new(),
            tool_index: HashMap::new(),
            errors: HashMap::new(),
        }
    }

    pub fn close(&mut self) -> CoreResult<()> {
        let ids: Vec<String> = self.servers.keys().cloned().collect();
        for id in ids {
            if let Some(server) = self.servers.remove(&id) {
                stop_server(server);
            }
        }
        self.servers.clear();
        self.tool_index.clear();
        self.errors.clear();
        self.config = Value::Null;
        Ok(())
    }

    pub fn reload(&mut self) -> CoreResult<()> {
        self.close()
    }

    fn load_config(&mut self) -> Value {
        match self.store.setting_get("mcp.servers", &json!([])) {
            Ok(value) if value.is_array() => value,
            _ => json!([]),
        }
    }

    fn sync_config(&mut self) -> CoreResult<()> {
        let next = self.load_config();
        if serde_json::to_string(&next).unwrap_or_default()
            == serde_json::to_string(&self.config).unwrap_or_default()
        {
            return Ok(());
        }
        let ids: Vec<String> = self.servers.keys().cloned().collect();
        for id in ids {
            if let Some(server) = self.servers.remove(&id) {
                stop_server(server);
            }
        }
        self.servers.clear();
        self.tool_index.clear();
        self.errors.clear();
        self.config = next;
        Ok(())
    }

    fn http_transport(config: &Value) -> bool {
        let url = json_str(config, "url", "");
        url.starts_with("http://") || url.starts_with("https://")
    }

    fn parse_headers(config: &Value) -> Vec<(String, String)> {
        let mut headers = Vec::new();
        if let Some(obj) = config.get("headers").and_then(|v| v.as_object()) {
            for (key, value) in obj {
                if let Some(s) = value.as_str() {
                    headers.push((key.clone(), s.to_string()));
                }
            }
        }
        headers
    }

    fn authorization_header(
        &mut self,
        headers: &mut Vec<(String, String)>,
        server_id: &str,
    ) {
        let has_auth = headers
            .iter()
            .any(|(k, _)| k.to_lowercase() == "authorization");
        if has_auth {
            return;
        }
        let token = McpOauth::bearer(&mut self.store, &mut self.secrets, server_id);
        if !token.is_empty() {
            headers.push(("Authorization".to_string(), format!("Bearer {token}")));
        }
    }

    fn spawn(&mut self, config: &Value) -> CoreResult<ServerEntry> {
        let wants_sse =
            Self::http_transport(config) && json_str(config, "transport", "") == "sse";
        if Self::http_transport(config) {
            return self.spawn_http(config, wants_sse);
        }
        self.spawn_stdio(config)
    }

    fn spawn_http(&mut self, config: &Value, sse: bool) -> CoreResult<ServerEntry> {
        let id = json_str(config, "id", "");
        let url = json_str(config, "url", "");
        if id.is_empty() || url.is_empty() {
            return Err(NexusError::new(codes::E_CONFIG, "MCP server requires id and url"));
        }
        Ok(ServerEntry {
            id,
            config: config.clone(),
            http: !sse,
            sse,
            url,
            session_id: String::new(),
            headers: Self::parse_headers(config),
            child: None,
            stdin: None,
            rx: None,
            next_id: 1,
            dead: Arc::new(AtomicBool::new(false)),
            initialized: false,
            tools: Vec::new(),
            error: String::new(),
            stderr_tail: Arc::new(Mutex::new(String::new())),
            stop_stream: Arc::new(AtomicBool::new(false)),
        })
    }

    fn spawn_stdio(&mut self, config: &Value) -> CoreResult<ServerEntry> {
        let id = json_str(config, "id", "");
        let command = json_str(config, "command", "");
        if id.is_empty() || command.is_empty() {
            return Err(NexusError::new(codes::E_CONFIG, "MCP server requires id and command"));
        }
        let args: Vec<String> = json_array(&config.get("args").cloned().unwrap_or(Value::Null))
            .iter()
            .map(|arg| match arg {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect();

        let mut envs: Vec<(String, String)> = Vec::new();
        let global_env = self
            .store
            .setting_get("env.vars", &json!({}))
            .unwrap_or_else(|_| json!({}));
        if let Some(obj) = global_env.as_object() {
            for (key, value) in obj {
                if is_env_key(key) {
                    envs.push((key.clone(), value_to_env(value)));
                }
            }
        }
        if let Some(obj) = config.get("env").and_then(|v| v.as_object()) {
            for (key, value) in obj {
                envs.push((key.clone(), value_to_env(value)));
            }
        }

        let cwd = json_str(config, "cwd", "");
        let mut command = Command::new(&command);
        command.args(&args);
        if !cwd.is_empty() {
            command.current_dir(&cwd);
        }
        for (key, value) in &envs {
            command.env(key, value);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            unsafe {
                command.pre_exec(|| {
                    libc::setpgid(0, 0);
                    Ok(())
                });
            }
        }

        let mut child = command
            .spawn()
            .map_err(|e| NexusError::new(codes::E_CONFIG, format!("MCP server {id} is not running: {e}")))?;

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let stdin = child.stdin.take();

        let dead = Arc::new(AtomicBool::new(false));
        let stderr_tail = Arc::new(Mutex::new(String::new()));
        let (tx, rx) = channel::<Value>();

        if let Some(stdout) = stdout {
            let dead_reader = dead.clone();
            std::thread::spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines() {
                    let line = match line {
                        Ok(l) => l,
                        Err(_) => break,
                    };
                    let trimmed = trim(&line);
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Ok(message) = serde_json::from_str::<Value>(&trimmed) {
                        if tx.send(message).is_err() {
                            break;
                        }
                    }
                }
                dead_reader.store(true, Ordering::SeqCst);
            });
        }

        if let Some(stderr) = stderr {
            let tail = stderr_tail.clone();
            std::thread::spawn(move || {
                let mut reader = stderr;
                let mut buffer = [0u8; 4096];
                loop {
                    match reader.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if let Ok(mut guard) = tail.lock() {
                                guard.push_str(&String::from_utf8_lossy(&buffer[..n]));
                                let len = guard.len();
                                if len > 4000 {
                                    let start = len - 4000;
                                    *guard = guard[start..].to_string();
                                }
                            }
                        }
                    }
                }
            });
        }

        Ok(ServerEntry {
            id,
            config: config.clone(),
            http: false,
            sse: false,
            url: String::new(),
            session_id: String::new(),
            headers: Vec::new(),
            child: Some(child),
            stdin,
            rx: Some(rx),
            next_id: 1,
            dead,
            initialized: false,
            tools: Vec::new(),
            error: String::new(),
            stderr_tail,
            stop_stream: Arc::new(AtomicBool::new(false)),
        })
    }

    fn handle_message(server: &mut ServerEntry, message: &Value, want_id: i64) -> CoreResult<Outcome> {
        if !message.is_object() {
            return Ok(Outcome::Ignore);
        }
        let has_id = message.get("id").is_some()
            && (message.get("result").is_some() || message.get("error").is_some());
        if has_id {
            let id = parse_message_id(message.get("id").unwrap());
            if id != want_id {
                return Ok(Outcome::Ignore);
            }
            if let Some(error) = message.get("error") {
                if error.is_object() {
                    return Ok(Outcome::Fail(NexusError::new(
                        codes::E_TOOL,
                        json_str(error, "message", "MCP error"),
                    )));
                }
            }
            return Ok(Outcome::Reply(
                message.get("result").cloned().unwrap_or(Value::Null),
            ));
        }
        if message.get("method").and_then(|v| v.as_str()).is_some()
            && message.get("id").is_some()
            && !server.sse
        {
            let reply = json!({
                "jsonrpc": "2.0",
                "id": message.get("id").cloned().unwrap_or(Value::Null),
                "error": { "code": -32601, "message": "Client method not supported" },
            });
            write_line(server, &reply.to_string());
        }
        Ok(Outcome::Ignore)
    }

    fn call_http(
        &mut self,
        server: &mut ServerEntry,
        message: &Value,
        timeout_ms: u64,
    ) -> CoreResult<Value> {
        let mut headers: Vec<(String, String)> = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            (
                "Accept".to_string(),
                "application/json, text/event-stream".to_string(),
            ),
            (
                "MCP-Protocol-Version".to_string(),
                "2024-11-05".to_string(),
            ),
        ];
        headers.extend(server.headers.iter().cloned());
        self.authorization_header(&mut headers, &server.id);
        if !server.session_id.is_empty() {
            headers.push(("Mcp-Session-Id".to_string(), server.session_id.clone()));
        }
        let request = HttpRequest {
            url: server.url.clone(),
            method: "POST".to_string(),
            headers,
            body: Some(message.to_string()),
            timeout_seconds: std::cmp::max(5, timeout_ms / 1000),
            ..Default::default()
        };
        let response = http_request(&request);
        let error = json_str(&response, "error", "");
        if !error.is_empty() {
            return Err(NexusError::new(codes::E_TOOL, format!("{}: {error}", server.id)));
        }
        if let Some(session) = response
            .get("headers")
            .and_then(|h| h.get("mcp-session-id"))
            .and_then(|v| v.as_str())
        {
            if !session.is_empty() {
                server.session_id = session.to_string();
            }
        }
        let status = response.get("status").and_then(|v| v.as_i64()).unwrap_or(0);
        if status == 401 {
            McpOauth::invalidate(&mut self.store, &mut self.secrets, &server.id);
            return Err(NexusError::new(
                codes::E_AUTH,
                format!(
                    "{}: server yêu cầu OAuth. Bấm “Kết nối” trong Settings → MCP servers.",
                    server.id
                ),
            ));
        }
        if status >= 400 {
            let detail = trim(&json_str(&response, "body", ""));
            let detail: String = detail.chars().take(300).collect();
            let suffix = if detail.is_empty() {
                String::new()
            } else {
                format!(" {detail}")
            };
            return Err(NexusError::new(
                codes::E_TOOL,
                format!("{}: HTTP {status}{suffix}", server.id),
            ));
        }
        if message.get("id").is_none() {
            return Ok(Value::Null);
        }
        let body = json_str(&response, "body", "");
        let mut parsed = Value::Null;
        if body.contains("data:") {
            for raw_line in body.split('\n') {
                let line = trim(raw_line);
                if !line.starts_with("data:") {
                    continue;
                }
                let payload = trim(&line[5..]);
                if let Ok(candidate) = serde_json::from_str::<Value>(&payload) {
                    if candidate.is_object()
                        && (candidate.get("result").is_some() || candidate.get("error").is_some())
                    {
                        parsed = candidate;
                    }
                }
            }
        } else {
            parsed = serde_json::from_str::<Value>(&body).unwrap_or(Value::Null);
        }
        if !parsed.is_object() {
            return Err(NexusError::new(
                codes::E_TOOL,
                format!("{}: MCP response is not valid JSON", server.id),
            ));
        }
        if let Some(error) = parsed.get("error") {
            if error.is_object() {
                return Err(NexusError::new(
                    codes::E_TOOL,
                    format!("{}: {}", server.id, json_str(error, "message", "MCP error")),
                ));
            }
        }
        Ok(parsed.get("result").cloned().unwrap_or(Value::Null))
    }

    fn request(
        &mut self,
        server: &mut ServerEntry,
        method: &str,
        params: &Value,
        timeout_ms: u64,
    ) -> CoreResult<Value> {
        if server.is_dead() {
            return Err(NexusError::new(
                codes::E_TOOL,
                format!("MCP server {} is not running", server.id),
            ));
        }
        let id = server.next_id;
        server.next_id += 1;
        let message = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": if params.is_null() { json!({}) } else { params.clone() },
        });

        if server.http || server.sse {
            return self.call_http(server, &message, timeout_ms);
        }

        if !write_line(server, &message.to_string()) {
            return Err(NexusError::new(
                codes::E_TOOL,
                format!("Cannot write to MCP server {}", server.id),
            ));
        }

        let rx = match server.rx.take() {
            Some(rx) => rx,
            None => {
                return Err(NexusError::new(
                    codes::E_TOOL,
                    format!("MCP server {} is not running", server.id),
                ))
            }
        };
        let result = (|| -> CoreResult<Value> {
            let deadline = Instant::now() + Duration::from_millis(timeout_ms);
            loop {
                let now = Instant::now();
                if now >= deadline {
                    return Err(NexusError::new(
                        codes::E_TIMEOUT,
                        format!("MCP request timed out: {method}"),
                    ));
                }
                let remaining = deadline - now;
                match rx.recv_timeout(remaining) {
                    Ok(message) => match Self::handle_message(server, &message, id)? {
                        Outcome::Reply(value) => return Ok(value),
                        Outcome::Fail(error) => return Err(error),
                        Outcome::Ignore => continue,
                    },
                    Err(RecvTimeoutError::Timeout) => {
                        return Err(NexusError::new(
                            codes::E_TIMEOUT,
                            format!("MCP request timed out: {method}"),
                        ))
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        server.dead.store(true, Ordering::SeqCst);
                        return Err(NexusError::new(
                            codes::E_TOOL,
                            format!("MCP server {} exited", server.id),
                        ));
                    }
                }
            }
        })();
        server.rx = Some(rx);
        result
    }

    fn notify(&mut self, server: &mut ServerEntry, method: &str, params: &Value) {
        let mut message = json!({ "jsonrpc": "2.0", "method": method });
        if !params.is_null() {
            message["params"] = params.clone();
        }
        if server.http || server.sse {
            if server.http {
                let _ = self.call_http(server, &message, 15000);
            } else {
                let mut headers: Vec<(String, String)> = vec![
                    ("Content-Type".to_string(), "application/json".to_string()),
                    ("Accept".to_string(), "application/json".to_string()),
                ];
                headers.extend(server.headers.iter().cloned());
                self.authorization_header(&mut headers, &server.id);
                let request = HttpRequest {
                    url: server.url.clone(),
                    method: "POST".to_string(),
                    headers,
                    body: Some(message.to_string()),
                    timeout_seconds: 15,
                    ..Default::default()
                };
                let _ = http_request(&request);
            }
            return;
        }
        write_line(server, &message.to_string());
    }

    fn initialize(&mut self, server: &mut ServerEntry) -> CoreResult<Value> {
        let params = json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": { "name": "nexus-desktop", "version": "0.1.0" },
        });
        let result = self.request(server, "initialize", &params, 30000)?;
        self.notify(server, "notifications/initialized", &Value::Null);
        server.initialized = true;
        Ok(result)
    }

    fn fetch_tools(&mut self, server: &mut ServerEntry) -> CoreResult<Vec<Value>> {
        let result = self.request(server, "tools/list", &json!({}), 30000)?;
        let tools = json_array(result.get("tools").unwrap_or(&Value::Null));
        server.tools = tools.clone();
        Ok(tools)
    }

    fn ensure(&mut self, server_id: &str) -> CoreResult<()> {
        self.sync_config()?;
        let alive = self
            .servers
            .get(server_id)
            .map(|s| !s.is_dead())
            .unwrap_or(false);
        if alive {
            return Ok(());
        }
        let config = json_array(&self.config)
            .into_iter()
            .find(|entry| json_str(entry, "id", "") == server_id);
        let config = match config {
            Some(c) => c,
            None => {
                return Err(NexusError::new(
                    codes::E_CONFIG,
                    format!("MCP server not found: {server_id}"),
                ))
            }
        };
        if !json_bool(&config, "enabled", true) {
            return Err(NexusError::new(
                codes::E_CONFIG,
                format!("MCP server is disabled: {server_id}"),
            ));
        }
        let mut server = self.spawn(&config)?;
        let outcome = self
            .initialize(&mut server)
            .and_then(|_| self.fetch_tools(&mut server).map(|_| ()));
        match outcome {
            Ok(()) => {
                self.errors.remove(server_id);
                self.servers.insert(server_id.to_string(), server);
                self.events.emit(
                    "mcp.server.status",
                    json!({ "serverId": server_id, "status": "ready" }),
                );
                Ok(())
            }
            Err(error) => {
                let message = error.message.clone();
                self.errors.insert(server_id.to_string(), message);
                stop_server(server);
                Err(error)
            }
        }
    }

    pub fn list_servers(&mut self) -> CoreResult<Vec<Value>> {
        self.sync_config()?;
        let mut result = Vec::new();
        for entry in json_array(&self.config) {
            let id = json_str(&entry, "id", "");
            let mut info = Map::new();
            info.insert("id".into(), json!(id));
            info.insert("command".into(), json!(json_str(&entry, "command", "")));
            info.insert(
                "args".into(),
                match entry.get("args") {
                    Some(Value::Array(a)) => Value::Array(a.clone()),
                    _ => json!([]),
                },
            );
            info.insert("url".into(), json!(json_str(&entry, "url", "")));
            info.insert("transport".into(), json!(json_str(&entry, "transport", "")));
            info.insert("enabled".into(), json!(json_bool(&entry, "enabled", true)));

            let alive = self
                .servers
                .get(&id)
                .map(|s| !s.is_dead())
                .unwrap_or(false);
            if alive {
                let count = self.servers.get(&id).map(|s| s.tools.len()).unwrap_or(0);
                info.insert("status".into(), json!({ "running": true, "tools": count }));
            } else {
                info.insert("status".into(), json!({ "running": false }));
            }
            if !json_str(&entry, "url", "").is_empty() {
                info.insert(
                    "auth".into(),
                    McpOauth::status(&mut self.store, &mut self.secrets, &id),
                );
            }
            if let Some(failure) = self.errors.get(&id) {
                let tail: String = failure.chars().take(500).collect();
                info.insert("error".into(), json!(tail));
            }
            if let Some(server) = self.servers.get(&id) {
                let tail = server.stderr_tail.lock().map(|g| g.clone()).unwrap_or_default();
                if !tail.is_empty() {
                    let value = if tail.len() > 2000 {
                        tail[tail.len() - 2000..].to_string()
                    } else {
                        tail
                    };
                    info.insert("stderr".into(), json!(value));
                }
            }
            result.push(Value::Object(info));
        }
        Ok(result)
    }

    fn describe(server: &ServerEntry, server_id: &str, include_id: bool, out: &mut Vec<Value>) {
        for tool in &server.tools {
            let tool_name = json_str(tool, "name", "");
            if tool_name.is_empty() {
                continue;
            }
            let mut item = Map::new();
            if include_id {
                item.insert("serverId".into(), json!(server.id));
            }
            item.insert("name".into(), json!(tool_name));
            item.insert(
                "namespacedName".into(),
                json!(format!("mcp__{}__{}", sanitize(&server.id), sanitize(&tool_name))),
            );
            item.insert("description".into(), json!(json_str(tool, "description", "")));
            item.insert(
                "inputSchema".into(),
                tool.get("inputSchema").cloned().unwrap_or(json!({})),
            );
            let _ = server_id;
            out.push(Value::Object(item));
        }
    }

    pub fn list_tools(&mut self, server_id: &str) -> CoreResult<Vec<Value>> {
        self.sync_config()?;
        let mut result = Vec::new();
        if !server_id.is_empty() {
            self.ensure(server_id)?;
            if let Some(server) = self.servers.get(server_id) {
                Self::describe(server, server_id, false, &mut result);
            }
            return Ok(result);
        }
        let ids: Vec<String> = json_array(&self.config)
            .iter()
            .filter(|entry| json_bool(entry, "enabled", true))
            .map(|entry| json_str(entry, "id", ""))
            .collect();
        for id in ids {
            if self.ensure(&id).is_err() {
                continue;
            }
            if let Some(server) = self.servers.get(&id) {
                Self::describe(server, &id, true, &mut result);
            }
        }
        Ok(result)
    }

    pub fn agent_tools(&mut self) -> CoreResult<Vec<Value>> {
        self.compute_agent_tools()
    }

    fn compute_agent_tools(&mut self) -> CoreResult<Vec<Value>> {
        self.sync_config()?;
        let mut result = Vec::new();
        self.tool_index.clear();
        let ids: Vec<String> = json_array(&self.config)
            .iter()
            .filter(|entry| json_bool(entry, "enabled", true))
            .map(|entry| json_str(entry, "id", ""))
            .filter(|id| !id.is_empty())
            .collect();
        for id in ids {
            match self.ensure(&id) {
                Ok(()) => {
                    let tools = self
                        .servers
                        .get(&id)
                        .map(|s| s.tools.clone())
                        .unwrap_or_default();
                    for tool in tools {
                        let tool_name = json_str(&tool, "name", "");
                        if tool_name.is_empty() {
                            continue;
                        }
                        let mut namespaced = format!("mcp__{}__{}", sanitize(&id), sanitize(&tool_name));
                        let mut suffix = 2;
                        while self.tool_index.contains_key(&namespaced) {
                            namespaced = format!("{namespaced}_{suffix}");
                            suffix += 1;
                        }
                        self.tool_index.insert(
                            namespaced.clone(),
                            ToolRef {
                                name: namespaced.clone(),
                                server_id: id.clone(),
                                tool_name: tool_name.clone(),
                            },
                        );
                        let description = json_str(&tool, "description", "");
                        let description = if description.is_empty() {
                            format!("MCP tool {tool_name}")
                        } else {
                            description
                        };
                        result.push(json!({
                            "name": namespaced,
                            "description": description,
                            "parameters": tool.get("inputSchema").cloned().unwrap_or(json!({})),
                            "serverId": id,
                            "toolName": tool_name,
                        }));
                    }
                }
                Err(error) => {
                    let message = error.message;
                    if let Some(server) = self.servers.get_mut(&id) {
                        server.error = message;
                    }
                }
            }
        }
        Ok(result)
    }

    pub fn cached_agent_tools(&self) -> Vec<Value> {
        let mut result = Vec::new();
        for (id, server) in &self.servers {
            if server.is_dead() {
                continue;
            }
            for tool in &server.tools {
                let tool_name = json_str(tool, "name", "");
                if tool_name.is_empty() {
                    continue;
                }
                result.push(json!({
                    "name": format!("mcp__{}__{}", sanitize(id), sanitize(&tool_name)),
                    "description": json_str(tool, "description", ""),
                    "parameters": tool.get("inputSchema").cloned().unwrap_or(json!({})),
                    "serverId": id,
                    "toolName": tool_name,
                }));
            }
        }
        result
    }

    pub fn call_namespaced(&mut self, name: &str, args: &Value) -> CoreResult<Value> {
        let reference = match self.tool_index.get(name) {
            Some(r) => ToolRef {
                name: r.name.clone(),
                server_id: r.server_id.clone(),
                tool_name: r.tool_name.clone(),
            },
            None => {
                return Err(NexusError::new(
                    codes::E_TOOL,
                    format!("MCP tool not found: {name}"),
                ))
            }
        };
        self.call(&reference.server_id, &reference.tool_name, args)
    }

    pub fn call(&mut self, server_id: &str, tool: &str, args: &Value) -> CoreResult<Value> {
        self.sync_config()?;
        self.ensure(server_id)?;
        let params = json!({
            "name": tool,
            "arguments": if args.is_object() { args.clone() } else { json!({}) },
        });
        let mut server = match self.servers.remove(server_id) {
            Some(s) => s,
            None => {
                return Err(NexusError::new(
                    codes::E_TOOL,
                    format!("MCP server {server_id} is not running"),
                ))
            }
        };
        let result = self.request(&mut server, "tools/call", &params, 120000);
        self.servers.insert(server_id.to_string(), server);
        let result = result?;
        if json_bool(&result, "isError", false) {
            let mut message = String::new();
            if let Some(content) = result.get("content").and_then(|v| v.as_array()) {
                for item in content {
                    if json_str(item, "type", "") == "text" {
                        message.push_str(&json_str(item, "text", ""));
                    }
                }
            }
            return Err(NexusError::new(
                codes::E_TOOL,
                if message.is_empty() { "MCP tool failed".to_string() } else { message },
            ));
        }
        Ok(result)
    }

    pub fn auth_start(&mut self, server_id: &str) -> CoreResult<Value> {
        self.sync_config()?;
        let config = json_array(&self.config)
            .into_iter()
            .find(|entry| json_str(entry, "id", "") == server_id);
        let config = match config {
            Some(c) => c,
            None => {
                return Err(NexusError::new(
                    codes::E_CONFIG,
                    format!("MCP server not found: {server_id}"),
                ))
            }
        };
        let resource = json_str(&config, "url", "");
        if resource.is_empty() {
            return Err(NexusError::new(
                codes::E_CONFIG,
                format!("MCP server has no URL: {server_id}"),
            ));
        }
        McpOauth::start(&mut self.store, &mut self.secrets, server_id, &resource)
    }

    pub fn auth_logout(&mut self, server_id: &str) -> CoreResult<()> {
        self.sync_config()?;
        McpOauth::clear(&mut self.store, &mut self.secrets, server_id);
        Ok(())
    }
}

/* --------------------------------------------------------------- free helpers */

fn stop_server(mut server: ServerEntry) {
    server.stop_stream.store(true, Ordering::SeqCst);
    if let Some(mut child) = server.child.take() {
        let pid = child.id() as i32;
        #[cfg(unix)]
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    server.dead.store(true, Ordering::SeqCst);
}

fn write_line(server: &mut ServerEntry, line: &str) -> bool {
    if server.is_dead() {
        return false;
    }
    match server.stdin.as_mut() {
        Some(stdin) => {
            if stdin.write_all(line.as_bytes()).is_err()
                || stdin.write_all(b"\n").is_err()
                || stdin.flush().is_err()
            {
                server.dead.store(true, Ordering::SeqCst);
                return false;
            }
            true
        }
        None => false,
    }
}

fn is_env_key(key: &str) -> bool {
    let mut chars = key.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn value_to_env(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}