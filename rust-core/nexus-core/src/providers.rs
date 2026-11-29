//! Provider registry and chat adapters (port of `providers.ts`).
//!
//! `ProviderRegistry`/`ProviderManager` are modelled by [`Providers`], which owns
//! the [`Store`], [`SecretStore`] and [`EventBus`]. Every provider id, endpoint
//! and JSON shape matches the TypeScript implementation.
//!
//! Streaming is approximated: [`crate::http::http_request`] reads the full
//! response body (no chunk callback), so [`Providers::chat`] parses the complete
//! SSE/JSON stream and returns the assembled [`ChatResult`]. [`Providers::stream`]
//! is a documented alias that also returns the full text instead of deltas.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use serde_json::{json, Map, Value};

use crate::errors::{codes, CoreResult, NexusError};
use crate::events::EventBus;
use crate::http::{http_request, HttpRequest};
use crate::reasoning_effort::{anthropic_effort, gemini_effort, ollama_effort, openai_effort};
use crate::secrets::SecretStore;
use crate::store::Store;
use crate::util::{
    ends_with, json_bool, json_double, json_int, json_str, now_ms, starts_with, to_lower, trim,
    url_encode, uuid,
};

const FNV_OFFSET: u64 = 1469598103934665603;
const FNV_PRIME: u64 = 1099511628211;

static O1_RE: once_cell::sync::Lazy<regex::Regex> =
    once_cell::sync::Lazy::new(|| regex::Regex::new(r"(^|[^a-z0-9])o1([^a-z0-9]|$)").unwrap());

/* ------------------------------------------------------------------- types */

#[derive(Debug, Clone, Default)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
    pub name: Option<String>,
    pub tool_call_id: Option<String>,
    pub tool_calls: Option<Vec<Value>>,
    pub images: Option<Vec<Value>>,
}

#[derive(Debug, Clone, Default)]
pub struct ChatUsage {
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cached_tokens: i64,
    pub cached_in_input: Option<bool>,
}

#[derive(Debug, Clone, Default)]
pub struct ChatResult {
    pub text: String,
    pub reasoning: String,
    pub finish_reason: String,
    pub tool_calls: Vec<Value>,
    pub usage: ChatUsage,
}

#[derive(Debug, Default, Clone)]
struct ToolAccumulator {
    id: String,
    name: String,
    args: String,
}

/* ----------------------------------------------------------- small helpers */

fn provider_needs_key(kind: &str) -> bool {
    !matches!(
        kind,
        "ollama" | "lmstudio" | "llamacpp" | "vllm" | "openai-compatible"
    )
}

fn supports_stream_usage(kind: &str) -> bool {
    matches!(
        kind,
        "openai"
            | "openai-compatible"
            | "azure-openai"
            | "deepseek"
            | "openrouter"
            | "groq"
            | "mistral"
            | "xai"
            | "together"
            | "fireworks"
            | "cerebras"
            | "deepinfra"
            | "github-models"
            | "lmstudio"
            | "llamacpp"
            | "vllm"
            | "qwen"
            | "moonshot"
            | "zai"
            | "minimax"
    )
}

fn chat_endpoint(base: &str, kind: &str) -> String {
    let mut url = base.to_string();
    if !ends_with(&url, "/chat/completions") {
        url.push_str("/chat/completions");
    }
    if kind == "azure-openai" && !url.contains("api-version=") {
        url.push_str(if url.contains('?') { "&" } else { "?" });
        url.push_str("api-version=2024-10-21");
    }
    url
}

fn models_endpoint(base: &str) -> String {
    if ends_with(base, "/models") {
        base.to_string()
    } else {
        format!("{base}/models")
    }
}

fn add_auth_headers(headers: &mut Vec<(String, String)>, kind: &str, key: &str) {
    if key.is_empty() {
        return;
    }
    if kind == "azure-openai" {
        headers.push(("api-key".to_string(), key.to_string()));
        return;
    }
    headers.push(("Authorization".to_string(), format!("Bearer {key}")));
    if kind == "openrouter" {
        headers.push(("HTTP-Referer".to_string(), "https://nexus.local".to_string()));
        headers.push(("X-Title".to_string(), "NEXUS Desktop".to_string()));
    }
}

fn strip_trailing_slashes(value: &str) -> String {
    value.trim_end_matches('/').to_string()
}

fn base_url_for(provider: &Value) -> String {
    let mut base = json_str(provider, "baseUrl", "");
    if base.is_empty() {
        base = Providers::default_base_url(&json_str(provider, "kind", ""));
    }
    strip_trailing_slashes(&base)
}

fn prompt_cache_enabled(store: &mut Store, base: &str) -> bool {
    match store.setting_get("agent.promptCache", &Value::Null) {
        Ok(Value::Bool(value)) => value,
        _ => base.contains("anthropic.com"),
    }
}

const ID_REASONING_NEEDLES: &[&str] = &[
    "o1",
    "o3",
    "o4",
    "r1",
    "reason",
    "thinking",
    "qwq",
    "gpt-5",
    "gpt-6",
    "glm-4.5",
    "glm-4.6",
    "glm-4.7",
    "glm-5",
    "deepseek-flash",
    "deepseek-v4",
    "deepseek-reasoner",
    "deepseek-v3",
    "claude-3-7",
    "claude-4",
    "fable-5",
    "opus-5",
    "sonnet-5",
    "haiku-5",
    "mythos-5",
    "grok-4",
    "kimi-k2",
    "kimi-k3",
    "sonar",
    "minimax-m3",
    "qwen3.",
    "qwen3-",
    "qwen3:",
    "qwen4",
    "gemini-3",
    "gemini-4",
];

fn id_matches_reasoning(id: &str) -> bool {
    ID_REASONING_NEEDLES.iter().any(|needle| id.contains(needle))
}

fn auth_query_key(url: &str, key: &str) -> String {
    if key.is_empty() {
        return url.to_string();
    }
    let sep = if url.contains('?') { "&" } else { "?" };
    format!("{url}{sep}key={}", url_encode(key))
}

fn raise_http(status: i64, body: &str, name: &str) -> NexusError {
    let detail: String = crate::security::redact_secrets(body).chars().take(800).collect();
    if status == 401 || status == 403 {
        return NexusError::new(
            codes::E_AUTH,
            format!("{name}: authentication failed ({status}). Check the API key. {detail}"),
        );
    }
    if status == 429 {
        return NexusError::new(
            codes::E_RATE_LIMIT,
            format!("{name}: rate limited (429). Retry later."),
        );
    }
    if status == 400
        && (detail.contains("context")
            || detail.contains("too long")
            || detail.contains("too many")
            || detail.contains("prompt is too long")
            || detail.contains("tokens exceed")
            || detail.contains("maximum context"))
    {
        return NexusError::new(
            codes::E_CONTEXT_OVERFLOW,
            format!("{name}: context window exceeded."),
        );
    }
    if status >= 500 {
        return NexusError::new(codes::E_PROVIDER, format!("{name}: upstream error ({status})."));
    }
    NexusError::new(
        codes::E_PROVIDER,
        format!("{name}: request failed ({status}): {detail}"),
    )
}

fn ensure_success(response: &Value, name: &str) -> CoreResult<()> {
    let error = json_str(response, "error", "");
    if error == "cancelled" {
        return Err(NexusError::new(codes::E_CANCELLED, "Cancelled"));
    }
    if !error.is_empty() {
        return Err(NexusError::new(codes::E_NETWORK, format!("{name}: {error}")));
    }
    let status = json_int(response, "status", 0);
    if !(200..300).contains(&status) {
        let body = json_str(response, "body", "");
        return Err(raise_http(status, &body, name));
    }
    Ok(())
}

fn provider_name(provider: &Value) -> String {
    json_str(provider, "name", &json_str(provider, "kind", "provider"))
}

fn parse_tool_arguments(raw: &str) -> Value {
    if raw.is_empty() {
        return json!({});
    }
    match serde_json::from_str::<Value>(raw) {
        Ok(parsed) if parsed.is_object() => parsed,
        Ok(parsed) => {
            let mut map = Map::new();
            map.insert("value".into(), parsed);
            Value::Object(map)
        }
        Err(_) => {
            let mut map = Map::new();
            map.insert("_raw".into(), json!(raw));
            Value::Object(map)
        }
    }
}

fn model_wire_id(model: &Value) -> String {
    let mut id = json_str(model, "modelId", "");
    if starts_with(&id, "models/") {
        id = id[7..].to_string();
    }
    id
}

fn known_effort(effort: &str) -> bool {
    matches!(
        effort,
        "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
    )
}

fn as_string_array(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| to_lower(s.trim()))
            .collect(),
        _ => Vec::new(),
    }
}

fn push_unique(list: &mut Vec<String>, value: &str) {
    if !list.iter().any(|x| x == value) {
        list.push(value.to_string());
    }
}

fn json_loose_int(value: &Value, keys: &[&str]) -> i64 {
    if !value.is_object() {
        return 0;
    }
    for key in keys {
        if let Some(item) = value.get(*key) {
            if let Some(number) = item.as_f64() {
                if number.is_finite() {
                    return number.trunc() as i64;
                }
            }
            if let Some(text) = item.as_str() {
                let trimmed = text.trim();
                if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
                    if let Ok(parsed) = trimmed.parse::<i64>() {
                        return parsed;
                    }
                }
            }
        }
    }
    0
}

/* ------------------------------------------------------------------ catalog */

fn catalog(kind: &str) -> Option<&'static [&'static str]> {
    Some(match kind {
        "openai" => &[
            "gpt-6.2-astra",
            "gpt-6.2-sol",
            "gpt-6.1-terra",
            "gpt-6-luna",
            "gpt-6-astra",
            "gpt-6.1-sol",
            "gpt-6-sol",
            "gpt-5.6-sol",
            "gpt-5.6-terra",
            "gpt-5.6-luna",
            "gpt-5.5",
            "gpt-5.5-pro",
            "gpt-5.4",
            "gpt-5.4-pro",
            "gpt-5.4-mini",
            "gpt-5.2",
            "gpt-5.2-pro",
            "gpt-5.2-codex",
            "gpt-5-mini",
            "gpt-5-nano",
            "gpt-4.1",
            "gpt-4.1-mini",
            "gpt-4o",
            "o3",
            "o4-mini",
        ],
        "anthropic" => &[
            "claude-fable-5-2",
            "claude-mythos-5-2",
            "claude-opus-5-5",
            "claude-sonnet-5-5",
            "claude-haiku-5-5",
            "claude-fable-5-1",
            "claude-mythos-5-1",
            "claude-fable-5",
            "claude-opus-5",
            "claude-opus-4-8",
            "claude-opus-4-7",
            "claude-opus-4-6",
            "claude-sonnet-5",
            "claude-sonnet-4-6",
            "claude-opus-4-5-20251101",
            "claude-haiku-4-5-20251001",
        ],
        "google" => &[
            "gemini-4-neon",
            "gemini-4-hydrogen",
            "gemini-4-carbon",
            "gemini-4-argon",
            "gemini-3.8-flash",
            "gemini-3.6-flash",
            "gemini-3.5-flash-lite",
            "gemini-3.1-flash-lite",
            "gemini-3.1-pro-preview",
            "gemini-3-flash-preview",
            "gemini-2.5-flash-lite",
            "gemini-live-2.5-flash-native-audio-preview-12-2025",
            "gemini-2.0-flash-exp",
            "gemma-3-27b-it",
            "gemma-3-12b-it",
            "gemma-3-4b-it",
        ],
        "groq" => &[
            "llama-3.3-70b-versatile",
            "llama-3.1-8b-instant",
            "openai/gpt-oss-120b",
            "openai/gpt-oss-20b",
            "deepseek-r1-distill-llama-70b",
            "meta-llama/llama-4-scout-17b-16e-instruct",
            "qwen/qwen3-32b",
            "mixtral-8x7b-32768",
            "gemma2-9b-it",
        ],
        "openrouter" => &[
            "openrouter/auto",
            "openai/gpt-5.2",
            "openai/gpt-5",
            "anthropic/claude-sonnet-4-6",
            "anthropic/claude-opus-4-6",
            "google/gemini-3.6-flash",
            "x-ai/grok-4.5",
            "deepseek/deepseek-v4-pro",
            "meta-llama/llama-4-scout",
            "z-ai/glm-4.7",
        ],
        "mistral" => &[
            "mistral-large-latest",
            "mistral-medium-latest",
            "mistral-small-latest",
            "magistral-medium-latest",
            "magistral-small-latest",
            "codestral-latest",
            "devstral-medium-latest",
            "devstral-small-latest",
            "ministral-3b-latest",
            "pixtral-large-latest",
            "open-mistral-nemo",
        ],
        "deepseek" => &["deepseek-flash", "deepseek-v4-pro", "deepseek-v3.2"],
        "xai" => &["grok-4.7", "grok-4.6", "grok-4.5", "grok-4.3", "grok-build-0.1"],
        "together" => &[
            "meta-llama/Llama-3.3-70B-Instruct-Turbo",
            "meta-llama/Llama-4-Scout-17B-16E-Instruct",
            "deepseek-ai/DeepSeek-V4-Pro",
            "Qwen/Qwen4-Max",
            "zai-org/glm-5",
            "moonshotai/kimi-k3",
            "mistralai/Mistral-Large-2411",
        ],
        "fireworks" => &[
            "accounts/fireworks/models/deepseek-v4-pro",
            "accounts/fireworks/models/qwen4-max",
            "accounts/fireworks/models/kimi-k3",
            "accounts/fireworks/models/glm-5",
            "accounts/fireworks/models/llama-v3p3-70b-instruct",
            "accounts/fireworks/models/gpt-oss-120b",
        ],
        "perplexity" => &[
            "sonar",
            "sonar-pro",
            "sonar-reasoning-pro",
            "sonar-deep-research",
        ],
        "cohere" => &[
            "command-a-03-2025",
            "command-a-reasoning-08-2025",
            "command-r-plus-08-2024",
            "command-r-08-2024",
        ],
        "qwen" => &[
            "qwen4-max",
            "qwen3.8-max",
            "qwen3.8-flash",
            "qwen3.7-plus",
            "qwen3.7-max",
            "qwen3.7-flash",
            "qwen3.6-plus",
            "qwen3.6-flash",
            "qwen3.5-plus",
            "qwen3.5-flash",
            "qwen3-coder-flash",
            "qwen-plus",
            "qwen3-coder-plus",
            "qwen-max",
            "qwen-flash",
        ],
        "moonshot" => &[
            "kimi-k3.1-pro",
            "kimi-k3.1-pro-highspeed",
            "kimi-k3",
            "kimi-k2.7-code",
            "kimi-k2.7-code-highspeed",
            "kimi-k2.6",
        ],
        "zai" => &[
            "glm-5.3",
            "glm-5.2",
            "glm-5.1",
            "glm-5",
            "glm-5-turbo",
            "glm-4.7",
            "glm-4.7-flash",
            "glm-4.7-flashx",
            "glm-4.6",
        ],
        "minimax" => &["MiniMax-M3.1-Flash", "MiniMax-M3"],
        "cerebras" => &[
            "llama-3.3-70b",
            "llama-3.1-8b",
            "qwen-3-235b-a22b-instruct-2507",
            "gpt-oss-120b",
            "zai-glm-4.7",
        ],
        "deepinfra" => &[
            "deepseek-ai/DeepSeek-V4-Pro",
            "meta-llama/Meta-Llama-3.3-70B-Instruct",
            "zai-org/GLM-5",
            "Qwen/Qwen4-Max",
            "moonshotai/Kimi-K3",
            "gpt-oss-120b",
        ],
        "github-models" => &[
            "openai/gpt-5",
            "openai/gpt-4.1",
            "openai/gpt-4o",
            "anthropic/claude-sonnet-4-6",
            "meta/llama-3.3-70b-instruct",
        ],
        "ollama" => &[
            "llama3.1:8b",
            "llama3.3:70b",
            "qwen3:32b",
            "qwen4-max",
            "deepseek-r1:70b",
            "gpt-oss:120b",
            "mistral:7b",
            "gemma3:27b",
            "codellama:34b",
        ],
        "lmstudio" => &[
            "llama-3.3-70b-instruct",
            "qwen4-max",
            "deepseek-r1-distill-llama-70b",
        ],
        "llamacpp" => &["llama-3.3-70b-instruct", "qwen4-max", "gpt-oss-120b"],
        "vllm" => &[
            "meta-llama/Llama-3.3-70B-Instruct",
            "Qwen/Qwen4-Max",
            "gpt-oss-120b",
        ],
        "azure-openai" => &[
            "gpt-6.2-sol",
            "gpt-6-sol",
            "gpt-5.2",
            "gpt-5.4-mini",
            "gpt-4.1",
            "gpt-4o",
            "o3",
        ],
        _ => return None,
    })
}

fn catalog_models(kind: &str, base: &str) -> Vec<&'static str> {
    let tag = to_lower(&format!("{kind} {base}"));
    let key = to_lower(kind);
    if let Some(list) = catalog(&key) {
        return list.to_vec();
    }
    if tag.contains("dashscope") {
        return catalog("qwen").unwrap().to_vec();
    }
    if tag.contains("zhipu") || tag.contains("bigmodel") || tag.contains("z.ai") {
        return catalog("zai").unwrap().to_vec();
    }
    if tag.contains("moonshot") {
        return catalog("moonshot").unwrap().to_vec();
    }
    if tag.contains("deepseek") {
        return catalog("deepseek").unwrap().to_vec();
    }
    if tag.contains("openrouter") {
        return vec![
            "openai/gpt-5.2",
            "openai/gpt-5",
            "anthropic/claude-sonnet-4-6",
            "anthropic/claude-opus-4-6",
            "google/gemini-3.6-flash",
            "x-ai/grok-4.5",
            "deepseek/deepseek-v4-pro",
            "moonshotai/kimi-k3",
            "qwen/qwen4-max",
            "qwen/qwen3-32b",
            "z-ai/glm-4.7",
            "meta-llama/llama-3.3-70b-instruct",
            "minimax/minimax-m3-1-flash",
        ];
    }
    vec![
        "gpt-5.2",
        "gpt-5",
        "gpt-4.1",
        "gpt-4o",
        "o3",
        "o4-mini",
        "claude-sonnet-5-5",
        "gemini-3.8-flash",
        "deepseek-flash",
        "deepseek-v4-pro",
        "qwen-plus",
        "qwen-flash",
        "glm-4.7",
        "kimi-k3",
        "llama-3.3-70b-versatile",
        "mistral-large-latest",
    ]
}

const MANDATORY_NEEDLES: &[&str] = &[
    "o1",
    "deepseek-reasoner",
    "deepseek-r1",
    "qwq",
    "kimi-k2-thinking",
    "sonar-reasoning",
];
const COMPLETION_TOKEN_NEEDLES: &[&str] = &["gpt-5", "gpt-6", "o1", "o3", "o4", "gpt-oss"];

fn requires_completion_tokens(id: &str) -> bool {
    COMPLETION_TOKEN_NEEDLES.iter().any(|needle| id.contains(needle))
}

fn is_mandatory_reasoning(id: &str) -> bool {
    MANDATORY_NEEDLES.iter().any(|needle| id.contains(needle))
}

fn make_model_entry(
    id: &str,
    display: &str,
    supports_reasoning: bool,
    efforts: Vec<String>,
    mandatory: bool,
    context: i64,
    max_output: i64,
) -> Value {
    let mut entry = Map::new();
    entry.insert("id".into(), json!(id));
    entry.insert("supportsReasoning".into(), json!(supports_reasoning));
    entry.insert(
        "supportedReasoningEfforts".into(),
        Value::Array(efforts.into_iter().map(Value::String).collect()),
    );
    entry.insert("reasoningMandatory".into(), json!(mandatory));
    if !display.is_empty() {
        entry.insert("displayName".into(), json!(display));
    }
    if context > 0 {
        entry.insert("contextWindow".into(), json!(context));
    }
    if max_output > 0 {
        entry.insert("maxOutputTokens".into(), json!(max_output));
    }
    Value::Object(entry)
}

fn format_efforts(format: &str) -> Option<Vec<String>> {
    let values: &[&str] = match format {
        "openai" => &["minimal", "low", "medium", "high", "xhigh", "max"],
        "claude-adaptive" => &["low", "medium", "high", "xhigh", "max"],
        "claude-budget" => &["low", "medium", "high"],
        "gemini-level" => &["minimal", "low", "medium", "high", "xhigh"],
        "gemini-budget" => &["low", "medium", "high"],
        "deepseek" | "qwen" | "zai" | "minimax" | "kimi" | "hunyuan" => {
            &["low", "medium", "high"]
        }
        _ => return None,
    };
    Some(values.iter().map(|s| s.to_string()).collect())
}

fn capabilities_efforts(entry: &Value) -> Vec<String> {
    let caps = match entry.get("capabilities") {
        Some(value) if value.is_object() => value,
        _ => return Vec::new(),
    };
    let format = to_lower(&json_str(caps, "thinkingFormat", ""));
    let mut base = match format_efforts(&format) {
        Some(values) => values,
        None => {
            let reasoning = caps.get("reasoning").and_then(|v| v.as_bool()) == Some(true)
                || caps.get("thinkingRange").map_or(false, |v| !v.is_null());
            if reasoning {
                vec!["low".to_string(), "medium".to_string(), "high".to_string()]
            } else {
                Vec::new()
            }
        }
    };
    if caps.get("thinkingCanDisable").and_then(|v| v.as_bool()) == Some(true)
        && !base.iter().any(|e| e == "none")
    {
        base.insert(0, "none".to_string());
    }
    base
}

fn provider_efforts(entry: &Value) -> Vec<String> {
    let mut collected: Vec<String> = Vec::new();
    collected.extend(capabilities_efforts(entry));
    collected.extend(as_string_array(entry.get("supportedReasoningEfforts")));
    collected.extend(as_string_array(entry.get("supported_reasoning_efforts")));
    collected.extend(as_string_array(entry.get("reasoning_efforts")));
    if let Some(reasoning) = entry.get("reasoning") {
        if reasoning.is_object() {
            collected.extend(as_string_array(reasoning.get("efforts")));
            collected.extend(as_string_array(reasoning.get("supported_efforts")));
            collected.extend(as_string_array(reasoning.get("supportedEfforts")));
        }
    }
    if as_string_array(entry.get("supported_parameters"))
        .iter()
        .any(|s| s == "reasoning")
    {
        collected.push("low".to_string());
        collected.push("medium".to_string());
        collected.push("high".to_string());
    }
    if entry.get("thinking").and_then(|v| v.as_bool()) == Some(true) {
        collected.push("low".to_string());
        collected.push("medium".to_string());
        collected.push("high".to_string());
    }
    let mut out: Vec<String> = Vec::new();
    for effort in collected {
        if known_effort(&effort) && !out.contains(&effort) {
            out.push(effort);
        }
    }
    out
}

/* --------------------------------------------------------- gateway catalog */

struct GatewayCache {
    catalog: HashMap<String, Vec<String>>,
    fetched_at: u128,
}

static GATEWAY: OnceLock<Mutex<GatewayCache>> = OnceLock::new();
const GATEWAY_TTL_MS: u128 = 60 * 60 * 1000;

fn gateway_cache() -> &'static Mutex<GatewayCache> {
    GATEWAY.get_or_init(|| {
        Mutex::new(GatewayCache {
            catalog: HashMap::new(),
            fetched_at: 0,
        })
    })
}

fn normalize_model_key(id: &str) -> String {
    let lowered = to_lower(id);
    match lowered.find('/') {
        Some(pos) => lowered[pos + 1..].to_string(),
        None => lowered,
    }
}

fn load_gateway_catalog() -> HashMap<String, Vec<String>> {
    let now = now_ms();
    {
        let cache = gateway_cache().lock().unwrap();
        if !cache.catalog.is_empty() && now - cache.fetched_at < GATEWAY_TTL_MS {
            return cache.catalog.clone();
        }
    }
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    let request = HttpRequest {
        url: "https://ai-gateway.vercel.sh/v1/models".to_string(),
        method: "GET".to_string(),
        timeout_seconds: 3,
        ..Default::default()
    };
    let response = http_request(&request);
    if json_str(&response, "error", "").is_empty() {
        let status = json_int(&response, "status", 0);
        if (200..300).contains(&status) {
            let body = json_str(&response, "body", "");
            let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            if let Some(data) = parsed.get("data").and_then(|v| v.as_array()) {
                for entry in data {
                    let id = json_str(entry, "id", "");
                    if id.is_empty() {
                        continue;
                    }
                    let mut efforts: Vec<String> = Vec::new();
                    if let Some(options) = entry.get("reasoning_options").and_then(|v| v.as_array())
                    {
                        for option in options {
                            if json_str(option, "type", "") != "effort" {
                                continue;
                            }
                            for value in as_string_array(option.get("values")) {
                                if known_effort(&value) && !efforts.contains(&value) {
                                    efforts.push(value);
                                }
                            }
                        }
                    }
                    if !efforts.is_empty() {
                        map.insert(to_lower(&id), efforts.clone());
                        map.insert(normalize_model_key(&id), efforts);
                    }
                }
            }
        }
    }
    let mut cache = gateway_cache().lock().unwrap();
    cache.catalog = map.clone();
    cache.fetched_at = now;
    map
}

fn catalog_entries(kind: &str, base: &str) -> Vec<Value> {
    let mut result = Vec::new();
    for id in catalog_models(kind, base) {
        let lowered = to_lower(id);
        let supported = id_matches_reasoning(&lowered);
        let mandatory = supported && is_mandatory_reasoning(&lowered);
        let gpt5_family = lowered.contains("gpt-5")
            || lowered.contains("gpt-6")
            || lowered.contains("gpt-oss")
            || lowered.contains("o3")
            || lowered.contains("o4");
        let efforts: Vec<String> = if supported {
            if gpt5_family {
                vec!["minimal", "low", "medium", "high"]
            } else {
                vec!["low", "medium", "high"]
            }
        } else {
            Vec::new()
        }
        .into_iter()
        .map(String::from)
        .collect();
        result.push(make_model_entry(
            id,
            "",
            supported,
            efforts,
            mandatory,
            0,
            0,
        ));
    }
    result
}

/* --------------------------------------------------------------- discovery */

#[allow(clippy::too_many_arguments)]
fn run_discovery_request(
    kind: &str,
    base: &str,
    _key: &str,
    url: &str,
    headers: &[(String, String)],
    provider: &Value,
) -> CoreResult<(Vec<Value>, String)> {
    if kind == "azure-openai" || kind == "perplexity" {
        return Err(NexusError::new(
            codes::E_PROVIDER,
            "Discovery endpoint is not available for this provider kind",
        ));
    }
    let request = HttpRequest {
        url: url.to_string(),
        method: "GET".to_string(),
        headers: headers.to_vec(),
        timeout_seconds: 30,
        ..Default::default()
    };
    let response = http_request(&request);
    ensure_success(&response, &json_str(provider, "name", "provider"))?;
    let body_str = json_str(&response, "body", "");
    let body: Value = match serde_json::from_str(&body_str) {
        Ok(value) => value,
        Err(_) => {
            return Err(NexusError::new(
                codes::E_PROVIDER,
                "Invalid model list response",
            ))
        }
    };
    let mut entries: Vec<Value> = Vec::new();
    if kind == "ollama" {
        if let Some(models) = body.get("models").and_then(|v| v.as_array()) {
            for entry in models {
                let id = json_str(entry, "name", &json_str(entry, "model", ""));
                if id.is_empty() {
                    continue;
                }
                let lowered = to_lower(&id);
                let extracted = provider_efforts(entry);
                let mut supported = !extracted.is_empty() || id_matches_reasoning(&lowered);
                let show_request = HttpRequest {
                    url: format!("{base}/api/show"),
                    method: "POST".to_string(),
                    headers: vec![("Content-Type".to_string(), "application/json".to_string())],
                    body: Some(json!({ "model": id, "name": id }).to_string()),
                    timeout_seconds: 4,
                    ..Default::default()
                };
                let show_response = http_request(&show_request);
                if json_str(&show_response, "error", "").is_empty() {
                    let status = json_int(&show_response, "status", 0);
                    if (200..300).contains(&status) {
                        let show_body = json_str(&show_response, "body", "");
                        let show_parsed: Value =
                            serde_json::from_str(&show_body).unwrap_or(Value::Null);
                        if let Some(capabilities) =
                            show_parsed.get("capabilities").and_then(|v| v.as_array())
                        {
                            if capabilities.iter().any(|capability| {
                                capability
                                    .as_str()
                                    .map_or(false, |s| to_lower(s) == "thinking")
                            }) {
                                supported = true;
                            }
                        }
                    }
                }
                let efforts = if !extracted.is_empty() {
                    extracted
                } else if supported {
                    vec!["low".to_string(), "medium".to_string(), "high".to_string()]
                } else {
                    Vec::new()
                };
                entries.push(make_model_entry(
                    &id,
                    "",
                    supported,
                    efforts,
                    supported && is_mandatory_reasoning(&lowered),
                    0,
                    0,
                ));
            }
        }
    } else if kind == "google" {
        if let Some(models) = body.get("models").and_then(|v| v.as_array()) {
            for entry in models {
                let mut id = json_str(entry, "name", "");
                if starts_with(&id, "models/") {
                    id = id[7..].to_string();
                }
                if id.is_empty() {
                    continue;
                }
                let display = json_str(entry, "displayName", "");
                let context = json_loose_int(entry, &["inputTokenLimit"]);
                let max_output = json_loose_int(entry, &["outputTokenLimit"]);
                let lowered = to_lower(&id);
                let extracted = provider_efforts(entry);
                let mut supported = !extracted.is_empty() || id_matches_reasoning(&lowered);
                if let Some(Value::Bool(thinking)) = entry.get("thinking") {
                    supported = *thinking || !extracted.is_empty();
                }
                let efforts = if !extracted.is_empty() {
                    extracted
                } else if supported {
                    vec!["low".to_string(), "medium".to_string(), "high".to_string()]
                } else {
                    Vec::new()
                };
                entries.push(make_model_entry(
                    &id,
                    &display,
                    supported,
                    efforts,
                    supported && is_mandatory_reasoning(&lowered),
                    context,
                    max_output,
                ));
            }
        }
    } else if kind == "anthropic" {
        if let Some(data) = body.get("data").and_then(|v| v.as_array()) {
            for entry in data {
                let id = json_str(entry, "id", "");
                if id.is_empty() {
                    continue;
                }
                let display = json_str(entry, "display_name", &json_str(entry, "displayName", ""));
                let (context, max_output) = Providers::defaults_for_model(&id);
                let lowered = to_lower(&id);
                let extracted = provider_efforts(entry);
                let supported = !extracted.is_empty() || id_matches_reasoning(&lowered);
                let efforts = if !extracted.is_empty() {
                    extracted
                } else if supported {
                    vec!["low".to_string(), "medium".to_string(), "high".to_string()]
                } else {
                    Vec::new()
                };
                entries.push(make_model_entry(
                    &id,
                    &display,
                    supported,
                    efforts,
                    supported && is_mandatory_reasoning(&lowered),
                    context,
                    max_output,
                ));
            }
        }
    } else if let Some(data) = body.get("data").and_then(|v| v.as_array()) {
        for entry in data {
            let id = json_str(
                entry,
                "id",
                &json_str(entry, "model", &json_str(entry, "name", "")),
            );
            if id.is_empty() {
                continue;
            }
            let display = json_str(
                entry,
                "name",
                &json_str(
                    entry,
                    "display_name",
                    &json_str(entry, "title", &json_str(entry, "displayName", "")),
                ),
            );
            let lowered = to_lower(&id);
            let extracted = provider_efforts(entry);
            let supported = !extracted.is_empty() || id_matches_reasoning(&lowered);
            let gpt5_family = lowered.contains("gpt-5")
                || lowered.contains("gpt-6")
                || lowered.contains("gpt-oss")
                || lowered.contains("o3")
                || lowered.contains("o4");
            let efforts = if !extracted.is_empty() {
                extracted
            } else if supported {
                if gpt5_family {
                    vec!["minimal".to_string(), "low".to_string(), "medium".to_string(), "high".to_string()]
                } else {
                    vec!["low".to_string(), "medium".to_string(), "high".to_string()]
                }
            } else {
                Vec::new()
            }
            .into_iter()
            .map(String::from)
            .collect();
            let context = json_loose_int(
                entry,
                &[
                    "context_length",
                    "context_window",
                    "max_model_len",
                    "max_context_length",
                    "inputTokenLimit",
                    "max_tokens_limit",
                    "max_context_tokens",
                ],
            );
            let max_output = json_loose_int(
                entry,
                &[
                    "max_output_tokens",
                    "max_completion_tokens",
                    "max_tokens",
                    "outputTokenLimit",
                    "max_output_tokens_limit",
                ],
            );
            entries.push(make_model_entry(
                &id,
                &display,
                supported,
                efforts,
                supported && is_mandatory_reasoning(&lowered),
                context,
                max_output,
            ));
        }
    }
    let detail = format!("{} models (API)", entries.len());
    Ok((entries, detail))
}

/* ----------------------------------------------------------------- registry */

pub struct Providers {
    store: Store,
    secrets: SecretStore,
    events: EventBus,
}

impl Providers {
    pub fn new(store: Store, secrets: SecretStore, events: EventBus) -> Self {
        Self {
            store,
            secrets,
            events,
        }
    }

    pub fn default_base_url(kind: &str) -> String {
        let base = match kind {
            "openai" => "https://api.openai.com/v1",
            "anthropic" => "https://api.anthropic.com/v1",
            "google" => "https://generativelanguage.googleapis.com/v1beta",
            "deepseek" => "https://api.deepseek.com/v1",
            "ollama" => "http://localhost:11434",
            "openrouter" => "https://openrouter.ai/api/v1",
            "groq" => "https://api.groq.com/openai/v1",
            "mistral" => "https://api.mistral.ai/v1",
            "xai" => "https://api.x.ai/v1",
            "together" => "https://api.together.xyz/v1",
            "fireworks" => "https://api.fireworks.ai/inference/v1",
            "perplexity" => "https://api.perplexity.ai",
            "cohere" => "https://api.cohere.ai/compatibility/v1",
            "qwen" => "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
            "moonshot" => "https://api.moonshot.ai/v1",
            "zai" => "https://api.z.ai/api/paas/v4",
            "minimax" => "https://api.minimax.io/v1",
            "cerebras" => "https://api.cerebras.ai/v1",
            "deepinfra" => "https://api.deepinfra.com/v1/openai",
            "github-models" => "https://models.inference.ai.azure.com",
            "lmstudio" => "http://127.0.0.1:1234/v1",
            "llamacpp" => "http://127.0.0.1:8080/v1",
            "vllm" => "http://127.0.0.1:8000/v1",
            "azure-openai" => {
                "https://YOUR-RESOURCE.openai.azure.com/openai/deployments/YOUR-DEPLOYMENT"
            }
            _ => "http://localhost:8000/v1",
        };
        base.to_string()
    }

    pub fn defaults_for_model(model_id: &str) -> (i64, i64) {
        let id = to_lower(model_id);
        let has = |needles: &[&str]| needles.iter().any(|needle| id.contains(needle));
        if O1_RE.is_match(&id) {
            return (200000, 100000);
        }
        if has(&[
            "claude",
            "gemini-3",
            "gemini-4",
            "gpt-4.1",
            "gpt-5",
            "gpt-6",
            "o3",
            "o4",
            "deepseek-v4",
            "deepseek-flash",
            "qwen4",
            "qwen3.8",
            "kimi-k3",
        ]) {
            return (1000000, 128000);
        }
        if has(&["grok-4", "deepseek-v3.2"]) {
            return (500000, 128000);
        }
        if has(&["qwen3.", "qwen-plus", "glm-5", "glm-4.7"]) {
            return (200000, 128000);
        }
        if has(&[
            "gpt-4o",
            "gemini-2",
            "grok-3",
            "kimi-k2",
            "moonshot",
            "glm",
            "command-r",
        ]) {
            return (128000, 16384);
        }
        if has(&["qwen", "llama-3.3", "llama3"]) {
            return (128000, 8192);
        }
        if has(&["deepseek-reasoner", "r1"]) {
            return (64000, 8192);
        }
        if has(&["deepseek"]) {
            return (64000, 8192);
        }
        if has(&["mistral", "mixtral"]) {
            return (32768, 8192);
        }
        if has(&["sonar"]) {
            return (127000, 8192);
        }
        if has(&["phi", "gemma", "llama2"]) {
            return (8192, 4096);
        }
        (32768, 8192)
    }

    pub fn infer_categories(model_id: &str) -> Vec<Value> {
        let id = to_lower(model_id);
        let has = |needles: &[&str]| needles.iter().any(|needle| id.contains(needle));
        let mut categories: Vec<String> = vec!["general".to_string()];
        if has(&[
            "coder",
            "codestral",
            "codex",
            "devstral",
            "qwen2.5-coder",
            "deepseek-coder",
            "gpt-6",
            "gpt-5",
            "grok-4",
        ]) || (id.contains("kimi") && id.contains("code"))
        {
            push_unique(&mut categories, "coding");
        }
        if has(&[
            "o1",
            "o3",
            "o4",
            "reason",
            "r1",
            "thinking",
            "deepseek-v3",
            "deepseek-flash",
            "deepseek-v4",
            "qwq",
            "grok",
            "glm-4",
            "glm-5",
            "kimi",
            "sonar",
            "gpt-6",
            "qwen3.",
            "qwen4",
            "gemini-3",
            "gemini-4",
            "claude",
        ]) {
            push_unique(&mut categories, "reasoning");
        }
        if has(&[
            "vision",
            "vl",
            "gpt-4o",
            "gpt-5",
            "gpt-6",
            "claude",
            "gemini",
            "grok-4",
            "kimi",
            "llava",
            "pixtral",
        ]) {
            push_unique(&mut categories, "vision");
        }
        if has(&[
            "gpt-4",
            "gpt-5",
            "gpt-6",
            "claude",
            "gemini",
            "qwen",
            "llama-3.",
            "llama-4",
            "mistral-large",
            "deepseek",
            "grok",
            "kimi",
            "glm",
            "command-r",
        ]) {
            push_unique(&mut categories, "tools");
        }
        if has(&["128k", "200k", "1m", "long"]) {
            push_unique(&mut categories, "long-context");
        }
        categories.into_iter().map(Value::String).collect()
    }

    pub fn infer_supports_reasoning(model_id: &str) -> bool {
        id_matches_reasoning(&to_lower(model_id))
    }

    pub fn list(&self) -> CoreResult<Value> {
        Ok(Value::Array(self.store.provider_list()?))
    }

    pub fn save(&mut self, input: &Value) -> CoreResult<Value> {
        let mut cipher: Option<String> = None;
        let mut hint: Option<String> = None;
        if let Some(Value::String(api_key)) = input.get("apiKey") {
            let key = trim(api_key);
            if !key.is_empty() {
                cipher = Some(self.secrets.encrypt(&key)?);
                hint = Some(SecretStore::mask(&key));
            }
        }
        self.store
            .provider_save(input, cipher.as_deref(), hint.as_deref())
    }

    pub fn remove(&mut self, id: &str) -> CoreResult<()> {
        self.store.provider_remove(id)
    }

    pub fn set_key(&mut self, id: &str, api_key: &Value) -> CoreResult<Value> {
        self.store.provider_raw(id)?;
        let is_empty = api_key.is_null()
            || matches!(api_key, Value::String(s) if trim(s).is_empty());
        if is_empty {
            return self.store.provider_set_key(id, None, None);
        }
        let key = match api_key {
            Value::String(s) => trim(s),
            _ => {
                return Err(NexusError::new(
                    codes::E_VALIDATION,
                    "API key must be a string",
                ))
            }
        };
        let cipher = self.secrets.encrypt(&key)?;
        self.store
            .provider_set_key(id, Some(&cipher), Some(&SecretStore::mask(&key)))
    }

    pub fn api_key(&mut self, id: &str) -> CoreResult<String> {
        let raw = self.store.provider_raw(id)?;
        let cipher = json_str(&raw, "apiKeyCipher", "");
        if cipher.is_empty() {
            return Ok(String::new());
        }
        match self.secrets.decrypt(&cipher) {
            Ok(key) => Ok(key),
            Err(error) => Err(NexusError::new(
                codes::E_AUTH,
                format!(
                    "Cannot decrypt API key for {}: {}",
                    json_str(&raw, "name", ""),
                    error.message
                ),
            )),
        }
    }

    fn adapter(&self, id: &str) -> CoreResult<Value> {
        let raw = self.store.provider_raw(id)?;
        if !json_bool(&raw, "enabled", true) {
            return Err(NexusError::new(
                codes::E_CONFIG,
                format!("Provider {} is disabled", json_str(&raw, "name", "")),
            ));
        }
        Ok(raw)
    }

    fn prompt_cache_key(&self, messages: &[ChatMessage]) -> String {
        let mut anchor = String::new();
        for message in messages {
            if message.role == "tool" {
                continue;
            }
            let prefix: String = message.content.chars().take(512).collect();
            anchor.push_str(&prefix);
            if anchor.chars().count() >= 1024 {
                break;
            }
        }
        let mut hash: u64 = FNV_OFFSET;
        for byte in anchor.as_bytes() {
            hash ^= *byte as u64;
            hash = hash.wrapping_mul(FNV_PRIME);
        }
        format!("{hash:016x}")
    }

    fn run_discovery(&mut self, provider: &Value) -> CoreResult<(Vec<Value>, String)> {
        let kind = json_str(provider, "kind", "");
        let base = base_url_for(provider);
        let cipher = json_str(provider, "apiKeyCipher", "");
        let key = if cipher.is_empty() {
            String::new()
        } else {
            self.api_key(&json_str(provider, "id", ""))?
        };
        let mut headers: Vec<(String, String)> =
            vec![("Content-Type".to_string(), "application/json".to_string())];
        let url: String;
        if kind == "anthropic" {
            headers.push(("x-api-key".to_string(), key.clone()));
            headers.push(("anthropic-version".to_string(), "2023-06-01".to_string()));
            url = format!("{base}/models?limit=100");
        } else if kind == "google" {
            url = auth_query_key(&format!("{base}/models?pageSize=200"), &key);
        } else if kind == "ollama" {
            url = format!("{base}/api/tags");
        } else {
            add_auth_headers(&mut headers, &kind, &key);
            let mut endpoint = models_endpoint(&base);
            if kind == "azure-openai" && !endpoint.contains("api-version=") {
                endpoint.push_str(if endpoint.contains('?') { "&" } else { "?" });
                endpoint.push_str("api-version=2025-01-01-preview");
            }
            url = endpoint;
        }
        let mut entries: Vec<Value>;
        let detail: String;
        match run_discovery_request(&kind, &base, &key, &url, &headers, provider) {
            Ok((found, message)) => {
                entries = found;
                detail = message;
            }
            Err(error) => {
                let mut message = error.message.clone();
                if !key.is_empty() {
                    message = message.replace(&key, "<redacted>");
                }
                if message.chars().count() > 200 {
                    message = format!(
                        "{}…",
                        message.chars().take(200).collect::<String>()
                    );
                }
                entries = catalog_entries(&kind, &base);
                detail = if entries.is_empty() {
                    format!("API list failed ({message}); add models manually")
                } else {
                    format!(
                        "API list failed ({message}); returned built-in catalog (subset may differ per account)"
                    )
                };
            }
        }
        if entries.is_empty() {
            entries = catalog_entries(&kind, &base);
        }
        let catalog = load_gateway_catalog();
        if !catalog.is_empty() {
            for entry in entries.iter_mut() {
                if !as_string_array(entry.get("supportedReasoningEfforts")).is_empty() {
                    continue;
                }
                let id = json_str(entry, "id", "");
                let efforts = catalog
                    .get(&to_lower(&id))
                    .or_else(|| catalog.get(&normalize_model_key(&id)));
                if let Some(efforts) = efforts {
                    if !efforts.is_empty() {
                        if let Some(object) = entry.as_object_mut() {
                            object.insert(
                                "supportedReasoningEfforts".to_string(),
                                Value::Array(
                                    efforts.iter().map(|e| Value::String(e.clone())).collect(),
                                ),
                            );
                        }
                    }
                }
            }
        }
        let mut seen: HashSet<String> = HashSet::new();
        let mut deduped: Vec<Value> = Vec::new();
        for entry in entries {
            let id = json_str(&entry, "id", "");
            let lowered = to_lower(&id);
            if seen.contains(&lowered) {
                continue;
            }
            seen.insert(lowered);
            deduped.push(entry);
            if deduped.len() >= 400 {
                break;
            }
        }
        Ok((deduped, detail))
    }

    pub fn discover(&mut self, id: &str) -> CoreResult<Value> {
        let provider = self.adapter(id)?;
        self.discover_provider(&provider)
    }

    fn discover_provider(&mut self, provider: &Value) -> CoreResult<Value> {
        let (entries, detail) = self.run_discovery(provider)?;
        self.events.emit(
            "provider.status",
            json!({ "providerId": json_str(provider, "id", ""), "status": "ok", "detail": detail }),
        );
        Ok(Value::Array(entries))
    }

    pub fn test(&mut self, id: &str) -> CoreResult<Value> {
        let start = now_ms();
        let provider = match self.adapter(id) {
            Ok(provider) => provider,
            Err(error) => {
                let message = error.message.clone();
                self.events.emit(
                    "provider.status",
                    json!({ "providerId": id, "status": "error", "detail": message }),
                );
                return Ok(json!({ "ok": false, "error": { "code": "E_CONFIG", "message": message } }));
            }
        };
        let (entries, detail) = self.run_discovery(&provider)?;
        if entries.is_empty() {
            self.events.emit(
                "provider.status",
                json!({ "providerId": id, "status": "error", "detail": detail }),
            );
            return Ok(json!({
                "ok": false,
                "latencyMs": (now_ms() - start) as u64,
                "error": { "code": "E_PROVIDER", "message": detail },
            }));
        }
        let list: Vec<Value> = entries
            .iter()
            .take(200)
            .map(|entry| json!(json_str(entry, "id", "")))
            .collect();
        self.events.emit(
            "provider.status",
            json!({ "providerId": id, "status": "ok", "detail": detail }),
        );
        Ok(json!({
            "ok": true,
            "latencyMs": (now_ms() - start) as u64,
            "models": list,
            "detail": detail,
        }))
    }

    pub fn chat(
        &mut self,
        provider: &Value,
        model: &Value,
        messages: &[ChatMessage],
        tools: &Value,
        text_mode: bool,
    ) -> CoreResult<ChatResult> {
        let kind = json_str(provider, "kind", "");
        match kind.as_str() {
            "anthropic" => self.chat_anthropic(provider, model, messages, tools, text_mode),
            "google" => self.chat_gemini(provider, model, messages, tools, text_mode),
            "ollama" => self.chat_ollama(provider, model, messages, tools, text_mode),
            _ => self.chat_openai(provider, model, messages, tools, text_mode),
        }
    }

    /// Streaming approximation: returns the fully assembled result (full text)
    /// instead of incremental deltas, because the HTTP layer buffers the body.
    pub fn stream(
        &mut self,
        provider: &Value,
        model: &Value,
        messages: &[ChatMessage],
        tools: &Value,
        text_mode: bool,
    ) -> CoreResult<ChatResult> {
        self.chat(provider, model, messages, tools, text_mode)
    }

    /* --------------------------------------------------------------- openai */

    fn chat_openai(
        &mut self,
        provider: &Value,
        model: &Value,
        messages: &[ChatMessage],
        tools: &Value,
        text_mode: bool,
    ) -> CoreResult<ChatResult> {
        let name = provider_name(provider);
        let kind = json_str(provider, "kind", "");
        let key = self.api_key(&json_str(provider, "id", ""))?;
        if key.is_empty() && provider_needs_key(&kind) {
            return Err(NexusError::new(
                codes::E_AUTH,
                format!("{name}: API key is missing"),
            ));
        }
        let wire_model = model_wire_id(model);
        let lowered_wire = to_lower(&wire_model);
        let restricted = requires_completion_tokens(&lowered_wire);
        let mut payload = Map::new();
        payload.insert("model".into(), json!(wire_model));
        payload.insert("stream".into(), json!(true));
        if !restricted {
            payload.insert(
                "temperature".into(),
                json!(json_double(model, "temperature", 0.2)),
            );
        }
        let max_tokens = json_int(model, "maxOutputTokens", 8192);
        if max_tokens > 0 {
            let key_name = if restricted {
                "max_completion_tokens"
            } else {
                "max_tokens"
            };
            payload.insert(key_name.into(), json!(max_tokens));
        }
        if let Some(reasoning) = openai_effort(model) {
            if let Some(object) = reasoning.as_object() {
                for (key, value) in object {
                    payload.insert(key.clone(), value.clone());
                }
            }
        }
        let mut json_messages: Vec<Value> = Vec::new();
        for message in messages {
            let has_tool_calls = message
                .tool_calls
                .as_ref()
                .map_or(false, |calls| !calls.is_empty());
            if message.role == "assistant" && has_tool_calls {
                let calls: Vec<Value> = message
                    .tool_calls
                    .as_ref()
                    .unwrap()
                    .iter()
                    .map(|call| {
                        let mut function = Map::new();
                        function.insert("name".into(), json!(json_str(call, "name", "")));
                        let arguments = if call.get("arguments").is_some() {
                            serde_json::to_string(call.get("arguments").unwrap_or(&json!({})))
                                .unwrap_or_else(|_| "{}".to_string())
                        } else {
                            "{}".to_string()
                        };
                        function.insert("arguments".into(), json!(arguments));
                        json!({
                            "id": json_str(call, "id", ""),
                            "type": "function",
                            "function": Value::Object(function),
                        })
                    })
                    .collect();
                json_messages.push(json!({
                    "role": "assistant",
                    "content": message.content.as_str(),
                    "tool_calls": calls,
                }));
                continue;
            }
            if message.role == "tool" {
                let mut entry = Map::new();
                entry.insert("role".into(), json!("tool"));
                entry.insert(
                    "tool_call_id".into(),
                    json!(message.tool_call_id.clone().unwrap_or_default()),
                );
                entry.insert("content".into(), json!(message.content.as_str()));
                if let Some(name) = &message.name {
                    if !name.is_empty() {
                        entry.insert("name".into(), json!(name));
                    }
                }
                json_messages.push(Value::Object(entry));
                continue;
            }
            let has_images = message
                .images
                .as_ref()
                .map_or(false, |images| !images.is_empty());
            if message.role == "user" && has_images {
                let mut parts: Vec<Value> = Vec::new();
                if !message.content.is_empty() {
                    parts.push(json!({ "type": "text", "text": message.content.as_str() }));
                }
                for image in message.images.as_ref().unwrap() {
                    let mime = match image.get("mimeType") {
                        Some(Value::String(value)) => value.clone(),
                        _ => "image/png".to_string(),
                    };
                    let data = match image.get("base64") {
                        Some(Value::String(value)) => value.clone(),
                        _ => String::new(),
                    };
                    if data.is_empty() {
                        continue;
                    }
                    parts.push(json!({
                        "type": "image_url",
                        "image_url": { "url": format!("data:{mime};base64,{data}") },
                    }));
                }
                json_messages.push(json!({ "role": "user", "content": parts }));
                continue;
            }
            json_messages.push(json!({
                "role": message.role.as_str(),
                "content": message.content.as_str(),
            }));
        }
        payload.insert("messages".into(), Value::Array(json_messages));
        let tools_array = tools.as_array();
        if !text_mode && tools_array.map_or(false, |items| !items.is_empty()) {
            let mapped: Vec<Value> = tools_array
                .unwrap()
                .iter()
                .map(|tool| {
                    let mut function = Map::new();
                    function.insert("name".into(), json!(json_str(tool, "name", "")));
                    let description: String = json_str(tool, "description", "")
                        .chars()
                        .take(320)
                        .collect();
                    function.insert("description".into(), json!(description));
                    function.insert(
                        "parameters".into(),
                        tool.get("parameters").cloned().unwrap_or(json!({})),
                    );
                    json!({ "type": "function", "function": Value::Object(function) })
                })
                .collect();
            payload.insert("tools".into(), Value::Array(mapped));
            payload.insert("tool_choice".into(), json!("auto"));
        }
        if supports_stream_usage(&kind) {
            payload.insert("stream_options".into(), json!({ "include_usage": true }));
        }
        if kind == "openai" {
            payload.insert(
                "prompt_cache_key".into(),
                json!(self.prompt_cache_key(messages)),
            );
        }
        let mut headers: Vec<(String, String)> = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            ("Accept".to_string(), "text/event-stream".to_string()),
        ];
        add_auth_headers(&mut headers, &kind, &key);
        let request = HttpRequest {
            url: chat_endpoint(&base_url_for(provider), &kind),
            method: "POST".to_string(),
            headers,
            body: Some(serde_json::to_string(&Value::Object(payload)).unwrap_or_default()),
            accept: "text/event-stream".to_string(),
            ..Default::default()
        };
        let response = http_request(&request);
        let body = json_str(&response, "body", "");

        let mut result = ChatResult::default();
        let mut accumulators: BTreeMap<i64, ToolAccumulator> = BTreeMap::new();
        let mut stream_error: Option<String> = None;
        for raw_line in body.split('\n') {
            if let Err(error) =
                Self::openai_handle_line(raw_line, &name, &mut result, &mut accumulators)
            {
                stream_error = Some(error.message);
                break;
            }
        }
        if let Some(message) = stream_error {
            return Err(NexusError::new(
                codes::E_NETWORK,
                format!("{name}: {message}"),
            ));
        }
        ensure_success(&response, &name)?;
        for (_, value) in accumulators {
            if value.name.is_empty() {
                continue;
            }
            let id = if value.id.is_empty() {
                format!("call-{}", uuid())
            } else {
                value.id
            };
            result.tool_calls.push(json!({
                "id": id,
                "name": value.name,
                "arguments": parse_tool_arguments(&value.args),
            }));
        }
        Ok(result)
    }

    fn openai_handle_line(
        raw_line: &str,
        name: &str,
        result: &mut ChatResult,
        accumulators: &mut BTreeMap<i64, ToolAccumulator>,
    ) -> CoreResult<()> {
        let line = trim(raw_line);
        if line.is_empty() || !starts_with(&line, "data:") {
            return Ok(());
        }
        let data = trim(&line[5..]);
        if data == "[DONE]" {
            return Ok(());
        }
        let chunk: Value = match serde_json::from_str(&data) {
            Ok(value) => value,
            Err(_) => return Ok(()),
        };
        if let Some(error) = chunk.get("error") {
            if error.is_object() {
                return Err(NexusError::new(
                    codes::E_PROVIDER,
                    format!("{name}: {}", json_str(error, "message", "provider error")),
                ));
            }
        }
        if let Some(usage) = chunk.get("usage") {
            if usage.is_object() {
                result.usage.input_tokens =
                    json_int(usage, "prompt_tokens", result.usage.input_tokens);
                result.usage.output_tokens =
                    json_int(usage, "completion_tokens", result.usage.output_tokens);
                if let Some(details) = usage.get("prompt_tokens_details") {
                    if details.is_object() {
                        result.usage.cached_tokens = json_int(details, "cached_tokens", 0);
                        result.usage.cached_in_input = Some(true);
                    }
                }
            }
        }
        let choices = match chunk.get("choices").and_then(|v| v.as_array()) {
            Some(choices) => choices,
            None => return Ok(()),
        };
        if choices.is_empty() {
            return Ok(());
        }
        let choice = &choices[0];
        if let Some(Value::String(finish)) = choice.get("finish_reason") {
            result.finish_reason = finish.clone();
        }
        let delta = match choice.get("delta") {
            Some(value) if value.is_object() => value,
            _ => return Ok(()),
        };
        if let Some(Value::String(content)) = delta.get("content") {
            if !content.is_empty() {
                result.text.push_str(content);
            }
        }
        let mut reasoning = String::new();
        if let Some(Value::String(value)) = delta.get("reasoning_content") {
            reasoning = value.clone();
        } else if let Some(Value::String(value)) = delta.get("reasoning") {
            reasoning = value.clone();
        } else if let Some(Value::String(value)) = delta.get("thinking") {
            reasoning = value.clone();
        }
        if reasoning.is_empty() {
            if let Some(details) = delta.get("reasoning_details").and_then(|v| v.as_array()) {
                for detail in details {
                    if !detail.is_object() {
                        continue;
                    }
                    let kind = json_str(detail, "type", "");
                    if kind == "reasoning.text" || kind == "reasoning.summary" {
                        reasoning.push_str(&json_str(detail, "text", ""));
                    }
                }
            }
        }
        if !reasoning.is_empty() {
            result.reasoning.push_str(&reasoning);
        }
        if let Some(calls) = delta.get("tool_calls").and_then(|v| v.as_array()) {
            for call in calls {
                let index = json_int(call, "index", 0);
                let accumulator = accumulators.entry(index).or_default();
                if let Some(Value::String(id)) = call.get("id") {
                    accumulator.id = id.clone();
                }
                if let Some(function) = call.get("function") {
                    if function.is_object() {
                        if let Some(Value::String(name)) = function.get("name") {
                            accumulator.name.push_str(name);
                        }
                        if let Some(Value::String(arguments)) = function.get("arguments") {
                            accumulator.args.push_str(arguments);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /* ------------------------------------------------------------ anthropic */

    fn chat_anthropic(
        &mut self,
        provider: &Value,
        model: &Value,
        messages: &[ChatMessage],
        tools: &Value,
        text_mode: bool,
    ) -> CoreResult<ChatResult> {
        let name = provider_name(provider);
        let key = self.api_key(&json_str(provider, "id", ""))?;
        if key.is_empty() {
            return Err(NexusError::new(
                codes::E_AUTH,
                format!("{name}: API key is missing"),
            ));
        }
        let mut system = String::new();
        let mut converted: Vec<Value> = Vec::new();
        for message in messages {
            if message.role == "system" {
                if !system.is_empty() {
                    system.push_str("\n\n");
                }
                system.push_str(&message.content);
                continue;
            }
            if message.role == "tool" {
                push_message(
                    &mut converted,
                    json!({
                        "role": "user",
                        "content": [{
                            "type": "tool_result",
                            "tool_use_id": message.tool_call_id.clone().unwrap_or_default(),
                            "content": message.content.as_str(),
                        }],
                    }),
                );
                continue;
            }
            let has_tool_calls = message
                .tool_calls
                .as_ref()
                .map_or(false, |calls| !calls.is_empty());
            if message.role == "assistant" && has_tool_calls {
                let mut blocks: Vec<Value> = Vec::new();
                if !message.content.is_empty() {
                    blocks.push(json!({ "type": "text", "text": message.content.as_str() }));
                }
                for call in message.tool_calls.as_ref().unwrap() {
                    let input = if call.get("arguments").is_some() {
                        call.get("arguments").cloned().unwrap_or(json!({}))
                    } else {
                        json!({})
                    };
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": json_str(call, "id", ""),
                        "name": json_str(call, "name", ""),
                        "input": input,
                    }));
                }
                push_message(
                    &mut converted,
                    json!({ "role": "assistant", "content": blocks }),
                );
                continue;
            }
            let has_images = message
                .images
                .as_ref()
                .map_or(false, |images| !images.is_empty());
            if message.role == "user" && has_images {
                let mut blocks: Vec<Value> = Vec::new();
                if !message.content.is_empty() {
                    blocks.push(json!({ "type": "text", "text": message.content.as_str() }));
                }
                for image in message.images.as_ref().unwrap() {
                    let data = match image.get("base64") {
                        Some(Value::String(value)) => value.clone(),
                        _ => String::new(),
                    };
                    if data.is_empty() {
                        continue;
                    }
                    let media_type = match image.get("mimeType") {
                        Some(Value::String(value)) => value.clone(),
                        _ => "image/png".to_string(),
                    };
                    blocks.push(json!({
                        "type": "image",
                        "source": { "type": "base64", "media_type": media_type, "data": data },
                    }));
                }
                push_message(&mut converted, json!({ "role": "user", "content": blocks }));
                continue;
            }
            let role = if message.role == "assistant" {
                "assistant"
            } else {
                "user"
            };
            push_message(
                &mut converted,
                json!({ "role": role, "content": message.content.as_str() }),
            );
        }
        let max_tokens = json_int(model, "maxOutputTokens", 8192);
        let mut payload = Map::new();
        payload.insert("model".into(), json!(model_wire_id(model)));
        payload.insert("max_tokens".into(), json!(max_tokens));
        payload.insert(
            "temperature".into(),
            json!(json_double(model, "temperature", 0.2)),
        );
        payload.insert("stream".into(), json!(true));
        if let Some(reasoning) = anthropic_effort(model, max_tokens) {
            if let Some(object) = reasoning.as_object() {
                for (key, value) in object {
                    payload.insert(key.clone(), value.clone());
                }
            }
            payload.remove("temperature");
        }
        let base = base_url_for(provider);
        let cache = prompt_cache_enabled(&mut self.store, &base);
        let cache_control = json!({ "type": "ephemeral" });
        if !system.is_empty() {
            if cache {
                payload.insert(
                    "system".into(),
                    json!([{ "type": "text", "text": system, "cache_control": cache_control }]),
                );
            } else {
                payload.insert("system".into(), json!(system));
            }
        }
        let tools_array = tools.as_array();
        if !text_mode && tools_array.map_or(false, |items| !items.is_empty()) {
            let mut tool_payload: Vec<Value> = tools_array
                .unwrap()
                .iter()
                .map(|tool| {
                    json!({
                        "name": json_str(tool, "name", ""),
                        "description": json_str(tool, "description", ""),
                        "input_schema": tool.get("parameters").cloned().unwrap_or(json!({})),
                    })
                })
                .collect();
            if cache && !tool_payload.is_empty() {
                if let Some(last) = tool_payload.last_mut() {
                    if let Some(object) = last.as_object_mut() {
                        object.insert("cache_control".into(), cache_control.clone());
                    }
                }
            }
            payload.insert("tools".into(), Value::Array(tool_payload));
        }
        if cache && !converted.is_empty() {
            let last = converted.last_mut().unwrap();
            let content = last.get("content").cloned();
            match content {
                Some(Value::String(text)) => {
                    let parts = json!([{
                        "type": "text",
                        "text": text,
                        "cache_control": cache_control,
                    }]);
                    if let Some(object) = last.as_object_mut() {
                        object.insert("content".into(), parts);
                    }
                }
                Some(Value::Array(mut parts)) => {
                    if let Some(last_part) = parts.last_mut() {
                        if let Some(object) = last_part.as_object_mut() {
                            object.insert("cache_control".into(), cache_control);
                        }
                    }
                    if let Some(object) = last.as_object_mut() {
                        object.insert("content".into(), Value::Array(parts));
                    }
                }
                _ => {}
            }
        }
        payload.insert("messages".into(), Value::Array(converted));
        let request = HttpRequest {
            url: format!("{base}/messages"),
            method: "POST".to_string(),
            headers: vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("x-api-key".to_string(), key),
                ("anthropic-version".to_string(), "2023-06-01".to_string()),
                ("Accept".to_string(), "text/event-stream".to_string()),
            ],
            body: Some(serde_json::to_string(&Value::Object(payload)).unwrap_or_default()),
            accept: "text/event-stream".to_string(),
            ..Default::default()
        };
        let response = http_request(&request);
        let body = json_str(&response, "body", "");

        let mut result = ChatResult::default();
        let mut accumulators: BTreeMap<i64, ToolAccumulator> = BTreeMap::new();
        let mut stream_error: Option<String> = None;
        for raw_line in body.split('\n') {
            if let Err(error) =
                Self::anthropic_handle_line(raw_line, &name, &mut result, &mut accumulators)
            {
                stream_error = Some(error.message);
                break;
            }
        }
        if let Some(message) = stream_error {
            return Err(NexusError::new(
                codes::E_NETWORK,
                format!("{name}: {message}"),
            ));
        }
        ensure_success(&response, &name)?;
        for (_, accumulator) in accumulators {
            let id = if accumulator.id.is_empty() {
                format!("call-{}", uuid())
            } else {
                accumulator.id
            };
            result.tool_calls.push(json!({
                "id": id,
                "name": accumulator.name,
                "arguments": parse_tool_arguments(&accumulator.args),
            }));
        }
        Ok(result)
    }

    fn anthropic_handle_line(
        raw_line: &str,
        name: &str,
        result: &mut ChatResult,
        accumulators: &mut BTreeMap<i64, ToolAccumulator>,
    ) -> CoreResult<()> {
        let line = trim(raw_line);
        if !starts_with(&line, "data:") {
            return Ok(());
        }
        let data = trim(&line[5..]);
        if data.is_empty() || data == "[DONE]" {
            return Ok(());
        }
        let event: Value = match serde_json::from_str(&data) {
            Ok(value) => value,
            Err(_) => return Ok(()),
        };
        let event_type = json_str(&event, "type", "");
        if event_type == "error" {
            let error_object = event.get("error").cloned().unwrap_or(json!({}));
            return Err(NexusError::new(
                codes::E_PROVIDER,
                format!("{name}: {}", json_str(&error_object, "message", "stream error")),
            ));
        }
        if event_type == "message_start" {
            if let Some(message) = event.get("message") {
                if message.is_object() {
                    let usage = message.get("usage").cloned().unwrap_or(json!({}));
                    result.usage.input_tokens = json_int(&usage, "input_tokens", 0);
                    result.usage.cached_tokens =
                        json_int(&usage, "cache_read_input_tokens", 0);
                    result.usage.cached_in_input = Some(false);
                }
            }
            return Ok(());
        }
        if event_type == "content_block_start" {
            let index = json_int(&event, "index", 0);
            let block = event.get("content_block").cloned().unwrap_or(json!({}));
            let block_type = json_str(&block, "type", "");
            if block_type == "tool_use" {
                accumulators.insert(
                    index,
                    ToolAccumulator {
                        id: json_str(&block, "id", ""),
                        name: json_str(&block, "name", ""),
                        args: String::new(),
                    },
                );
            } else if block_type == "text" {
                if let Some(Value::String(text)) = block.get("text") {
                    if !text.is_empty() {
                        result.text.push_str(text);
                    }
                }
            }
            return Ok(());
        }
        if event_type == "content_block_delta" {
            let index = json_int(&event, "index", 0);
            let delta = event.get("delta").cloned().unwrap_or(json!({}));
            let delta_type = json_str(&delta, "type", "");
            if delta_type == "text_delta" {
                let text = json_str(&delta, "text", "");
                if !text.is_empty() {
                    result.text.push_str(&text);
                }
            } else if delta_type == "thinking_delta" {
                let thinking = json_str(&delta, "thinking", "");
                if !thinking.is_empty() {
                    result.reasoning.push_str(&thinking);
                }
            } else if delta_type == "input_json_delta" {
                let accumulator = accumulators.entry(index).or_default();
                accumulator.args.push_str(&json_str(&delta, "partial_json", ""));
            }
            return Ok(());
        }
        if event_type == "message_delta" {
            let delta = event.get("delta").cloned().unwrap_or(json!({}));
            if let Some(Value::String(stop)) = delta.get("stop_reason") {
                result.finish_reason = stop.clone();
            }
            let usage = event.get("usage").cloned().unwrap_or(json!({}));
            result.usage.output_tokens =
                json_int(&usage, "output_tokens", result.usage.output_tokens);
        }
        Ok(())
    }

    /* --------------------------------------------------------------- gemini */

    fn chat_gemini(
        &mut self,
        provider: &Value,
        model: &Value,
        messages: &[ChatMessage],
        tools: &Value,
        text_mode: bool,
    ) -> CoreResult<ChatResult> {
        let name = provider_name(provider);
        let key = self.api_key(&json_str(provider, "id", ""))?;
        if key.is_empty() {
            return Err(NexusError::new(
                codes::E_AUTH,
                format!("{name}: API key is missing"),
            ));
        }
        let mut system = String::new();
        let mut contents: Vec<Value> = Vec::new();
        for message in messages {
            if message.role == "system" {
                if !system.is_empty() {
                    system.push_str("\n\n");
                }
                system.push_str(&message.content);
                continue;
            }
            let mut parts: Vec<Value> = Vec::new();
            if message.role == "tool" {
                let tool_name = message
                    .name
                    .clone()
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| "tool".to_string());
                parts.push(json!({
                    "functionResponse": {
                        "name": tool_name,
                        "response": { "result": message.content.as_str() },
                    },
                }));
                contents.push(json!({ "role": "user", "parts": parts }));
                continue;
            }
            if !message.content.is_empty() {
                parts.push(json!({ "text": message.content.as_str() }));
            }
            if let Some(calls) = &message.tool_calls {
                for call in calls {
                    let args = if call.get("arguments").is_some() {
                        call.get("arguments").cloned().unwrap_or(json!({}))
                    } else {
                        json!({})
                    };
                    parts.push(json!({
                        "functionCall": { "name": json_str(call, "name", ""), "args": args },
                    }));
                }
            }
            if let Some(images) = &message.images {
                for image in images {
                    let data = match image.get("base64") {
                        Some(Value::String(value)) => value.clone(),
                        _ => String::new(),
                    };
                    if data.is_empty() {
                        continue;
                    }
                    let mime_type = match image.get("mimeType") {
                        Some(Value::String(value)) => value.clone(),
                        _ => "image/png".to_string(),
                    };
                    parts.push(json!({ "inlineData": { "mimeType": mime_type, "data": data } }));
                }
            }
            if parts.is_empty() {
                continue;
            }
            let role = if message.role == "assistant" {
                "model"
            } else {
                "user"
            };
            contents.push(json!({ "role": role, "parts": parts }));
        }
        let mut generation = Map::new();
        generation.insert(
            "temperature".into(),
            json!(json_double(model, "temperature", 0.2)),
        );
        generation.insert(
            "maxOutputTokens".into(),
            json!(json_int(model, "maxOutputTokens", 8192)),
        );
        if let Some(reasoning) = gemini_effort(model) {
            if let Some(object) = reasoning.as_object() {
                for (key, value) in object {
                    generation.insert(key.clone(), value.clone());
                }
            }
        }
        let mut payload = Map::new();
        payload.insert("contents".into(), Value::Array(contents));
        payload.insert("generationConfig".into(), Value::Object(generation));
        if !system.is_empty() {
            payload.insert(
                "systemInstruction".into(),
                json!({ "parts": [{ "text": system }] }),
            );
        }
        let tools_array = tools.as_array();
        if !text_mode && tools_array.map_or(false, |items| !items.is_empty()) {
            let declarations: Vec<Value> = tools_array
                .unwrap()
                .iter()
                .map(|tool| {
                    json!({
                        "name": json_str(tool, "name", ""),
                        "description": json_str(tool, "description", ""),
                        "parameters": tool.get("parameters").cloned().unwrap_or(json!({})),
                    })
                })
                .collect();
            payload.insert(
                "tools".into(),
                json!([{ "functionDeclarations": declarations }]),
            );
        }
        let wire = model_wire_id(model);
        let url = auth_query_key(
            &format!(
                "{}/models/{}:streamGenerateContent?alt=sse",
                base_url_for(provider),
                wire
            ),
            &key,
        );
        let request = HttpRequest {
            url,
            method: "POST".to_string(),
            headers: vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Accept".to_string(), "text/event-stream".to_string()),
            ],
            body: Some(serde_json::to_string(&Value::Object(payload)).unwrap_or_default()),
            accept: "text/event-stream".to_string(),
            ..Default::default()
        };
        let response = http_request(&request);
        let body = json_str(&response, "body", "");

        let mut result = ChatResult::default();
        let mut stream_error: Option<String> = None;
        for raw_line in body.split('\n') {
            if let Err(error) = Self::gemini_handle_line(raw_line, &name, &mut result) {
                stream_error = Some(error.message);
                break;
            }
        }
        if let Some(message) = stream_error {
            return Err(NexusError::new(
                codes::E_NETWORK,
                format!("{name}: {message}"),
            ));
        }
        ensure_success(&response, &name)?;
        Ok(result)
    }

    fn gemini_handle_line(
        raw_line: &str,
        name: &str,
        result: &mut ChatResult,
    ) -> CoreResult<()> {
        let line = trim(raw_line);
        if !starts_with(&line, "data:") {
            return Ok(());
        }
        let data = trim(&line[5..]);
        if data.is_empty() || data == "[DONE]" {
            return Ok(());
        }
        let event: Value = match serde_json::from_str(&data) {
            Ok(value) => value,
            Err(_) => return Ok(()),
        };
        if event.get("error").is_some() {
            let error = event.get("error").unwrap();
            return Err(NexusError::new(
                codes::E_PROVIDER,
                format!("{name}: {}", json_str(error, "message", "provider error")),
            ));
        }
        let usage = event.get("usageMetadata").cloned().unwrap_or(json!({}));
        result.usage.input_tokens =
            json_int(&usage, "promptTokenCount", result.usage.input_tokens);
        result.usage.output_tokens =
            json_int(&usage, "candidatesTokenCount", result.usage.output_tokens);
        result.usage.cached_tokens =
            json_int(&usage, "cachedContentTokenCount", result.usage.cached_tokens);
        result.usage.cached_in_input = Some(true);
        let candidates = match event.get("candidates").and_then(|v| v.as_array()) {
            Some(candidates) => candidates,
            None => return Ok(()),
        };
        if candidates.is_empty() {
            return Ok(());
        }
        let candidate = &candidates[0];
        if let Some(Value::String(finish)) = candidate.get("finishReason") {
            result.finish_reason = finish.clone();
        }
        let parts = candidate
            .get("content")
            .and_then(|content| content.get("parts"))
            .and_then(|parts| parts.as_array());
        if let Some(parts) = parts {
            for part in parts {
                if !part.is_object() {
                    continue;
                }
                if let Some(Value::String(text)) = part.get("text") {
                    if !text.is_empty() {
                        if json_bool(part, "thought", false) {
                            result.reasoning.push_str(text);
                        } else {
                            result.text.push_str(text);
                        }
                    }
                }
                if let Some(call) = part.get("functionCall") {
                    if call.is_object() {
                        let args = match call.get("args") {
                            Some(value) if value.is_object() => value.clone(),
                            _ => json!({}),
                        };
                        result.tool_calls.push(json!({
                            "id": format!("call-{}", uuid()),
                            "name": json_str(call, "name", ""),
                            "arguments": args,
                        }));
                    }
                }
            }
        }
        Ok(())
    }

    /* --------------------------------------------------------------- ollama */

    fn chat_ollama(
        &mut self,
        provider: &Value,
        model: &Value,
        messages: &[ChatMessage],
        tools: &Value,
        text_mode: bool,
    ) -> CoreResult<ChatResult> {
        let name = provider_name(provider);
        let mut payload = Map::new();
        payload.insert("model".into(), json!(model_wire_id(model)));
        payload.insert("stream".into(), json!(true));
        payload.insert(
            "options".into(),
            json!({ "temperature": json_double(model, "temperature", 0.2) }),
        );
        if let Some(reasoning) = ollama_effort(model) {
            if let Some(object) = reasoning.as_object() {
                for (key, value) in object {
                    payload.insert(key.clone(), value.clone());
                }
            }
        }
        let mut converted: Vec<Value> = Vec::new();
        for message in messages {
            let mut entry = Map::new();
            entry.insert("role".into(), json!(message.role.as_str()));
            entry.insert("content".into(), json!(message.content.as_str()));
            let has_tool_calls = message
                .tool_calls
                .as_ref()
                .map_or(false, |calls| !calls.is_empty());
            if message.role == "assistant" && has_tool_calls {
                let calls: Vec<Value> = message
                    .tool_calls
                    .as_ref()
                    .unwrap()
                    .iter()
                    .map(|call| {
                        let args = if call.get("arguments").is_some() {
                            call.get("arguments").cloned().unwrap_or(json!({}))
                        } else {
                            json!({})
                        };
                        json!({
                            "function": { "name": json_str(call, "name", ""), "arguments": args },
                        })
                    })
                    .collect();
                entry.insert("tool_calls".into(), Value::Array(calls));
            }
            let has_images = message
                .images
                .as_ref()
                .map_or(false, |images| !images.is_empty());
            if message.role == "user" && has_images {
                let images: Vec<Value> = message
                    .images
                    .as_ref()
                    .unwrap()
                    .iter()
                    .filter_map(|image| match image.get("base64") {
                        Some(Value::String(value)) if !value.is_empty() => Some(json!(value)),
                        _ => None,
                    })
                    .collect();
                if !images.is_empty() {
                    entry.insert("images".into(), Value::Array(images));
                }
            }
            if message.role == "tool" {
                if let Some(tool_name) = &message.name {
                    if !tool_name.is_empty() {
                        entry.insert("tool_name".into(), json!(tool_name));
                    }
                }
            }
            converted.push(Value::Object(entry));
        }
        payload.insert("messages".into(), Value::Array(converted));
        let tools_array = tools.as_array();
        if !text_mode && tools_array.map_or(false, |items| !items.is_empty()) {
            let mapped: Vec<Value> = tools_array
                .unwrap()
                .iter()
                .map(|tool| {
                    let mut function = Map::new();
                    function.insert("name".into(), json!(json_str(tool, "name", "")));
                    let description: String = json_str(tool, "description", "")
                        .chars()
                        .take(320)
                        .collect();
                    function.insert("description".into(), json!(description));
                    function.insert(
                        "parameters".into(),
                        tool.get("parameters").cloned().unwrap_or(json!({})),
                    );
                    json!({ "type": "function", "function": Value::Object(function) })
                })
                .collect();
            payload.insert("tools".into(), Value::Array(mapped));
        }
        let request = HttpRequest {
            url: format!("{}/api/chat", base_url_for(provider)),
            method: "POST".to_string(),
            headers: vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Accept".to_string(), "text/event-stream".to_string()),
            ],
            body: Some(serde_json::to_string(&Value::Object(payload)).unwrap_or_default()),
            accept: "text/event-stream".to_string(),
            ..Default::default()
        };
        let response = http_request(&request);
        let body = json_str(&response, "body", "");

        let mut result = ChatResult::default();
        let mut seen_calls: HashSet<String> = HashSet::new();
        let mut stream_error: Option<String> = None;
        for raw_line in body.split('\n') {
            if let Err(error) = Self::ollama_handle_line(raw_line, &name, &mut result, &mut seen_calls)
            {
                stream_error = Some(error.message);
                break;
            }
        }
        if let Some(message) = stream_error {
            return Err(NexusError::new(
                codes::E_NETWORK,
                format!("{name}: {message}"),
            ));
        }
        ensure_success(&response, &name)?;
        Ok(result)
    }

    fn ollama_handle_line(
        raw_line: &str,
        name: &str,
        result: &mut ChatResult,
        seen_calls: &mut HashSet<String>,
    ) -> CoreResult<()> {
        let line = trim(raw_line);
        if line.is_empty() {
            return Ok(());
        }
        let event: Value = match serde_json::from_str(&line) {
            Ok(value) => value,
            Err(_) => return Ok(()),
        };
        if event.get("error").is_some() {
            return Err(NexusError::new(
                codes::E_PROVIDER,
                format!("{name}: {}", json_str(&event, "error", "provider error")),
            ));
        }
        if let Some(message) = event.get("message") {
            if message.is_object() {
                let text = json_str(message, "content", "");
                if !text.is_empty() {
                    result.text.push_str(&text);
                }
                let thinking = json_str(message, "thinking", "");
                if !thinking.is_empty() {
                    result.reasoning.push_str(&thinking);
                }
                if let Some(calls) = message.get("tool_calls").and_then(|v| v.as_array()) {
                    for call in calls {
                        let function = call.get("function").cloned().unwrap_or(json!({}));
                        let arguments = function.get("arguments").cloned().unwrap_or(json!({}));
                        let signature = format!(
                            "{}|{}",
                            json_str(&function, "name", ""),
                            serde_json::to_string(&arguments).unwrap_or_default()
                        );
                        if seen_calls.contains(&signature) {
                            continue;
                        }
                        seen_calls.insert(signature);
                        result.tool_calls.push(json!({
                            "id": format!("call-{}", uuid()),
                            "name": json_str(&function, "name", ""),
                            "arguments": arguments,
                        }));
                    }
                }
            }
        }
        if event.get("done").and_then(|v| v.as_bool()) == Some(true) {
            result.finish_reason = json_str(&event, "done_reason", "stop");
            result.usage.input_tokens =
                json_int(&event, "prompt_eval_count", result.usage.input_tokens);
            result.usage.output_tokens =
                json_int(&event, "eval_count", result.usage.output_tokens);
        }
        Ok(())
    }
}

fn push_message(converted: &mut Vec<Value>, entry: Value) {
    if let Some(last) = converted.last_mut() {
        let same_role = last.get("role").and_then(|v| v.as_str())
            == entry.get("role").and_then(|v| v.as_str());
        if same_role {
            let last_content = last.get("content").cloned();
            let entry_content = entry.get("content").cloned();
            if let (Some(Value::String(a)), Some(Value::String(b))) = (&last_content, &entry_content)
            {
                let merged = format!("{a}\n\n{b}");
                if let Some(object) = last.as_object_mut() {
                    object.insert("content".into(), json!(merged));
                }
                return;
            }
            let mut parts: Vec<Value> = Vec::new();
            match &last_content {
                Some(Value::String(text)) => parts.push(json!({ "type": "text", "text": text })),
                Some(Value::Array(items)) => parts.extend(items.iter().cloned()),
                _ => {}
            }
            match &entry_content {
                Some(Value::String(text)) => parts.push(json!({ "type": "text", "text": text })),
                Some(Value::Array(items)) => parts.extend(items.iter().cloned()),
                _ => {}
            }
            if let Some(object) = last.as_object_mut() {
                object.insert("content".into(), Value::Array(parts));
            }
            return;
        }
    }
    converted.push(entry);
}