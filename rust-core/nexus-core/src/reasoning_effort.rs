//! Reasoning-effort normalisation and per-provider payload translation
//! (port of `reasoning-effort.ts`).

use serde_json::{json, Value};

use crate::util::{json_str, starts_with, to_lower};

pub const VALID_EFFORTS: [&str; 7] = [
    "none", "minimal", "low", "medium", "high", "xhigh", "max",
];

const ORDER: [&str; 7] = VALID_EFFORTS;

fn is_valid_effort(value: &str) -> bool {
    VALID_EFFORTS.contains(&value)
}

/// Normalise an arbitrary effort string; unknown values fall back to "medium".
pub fn normalize_effort(value: &str) -> String {
    let effort = to_lower(value.trim());
    if is_valid_effort(&effort) {
        effort
    } else {
        "medium".to_string()
    }
}

/// Model id with the "models/" prefix stripped and lowercased.
fn wire_id(model: &Value) -> String {
    let mut id = json_str(model, "modelId", "");
    if starts_with(&id, "models/") {
        id = id[7..].to_string();
    }
    to_lower(&id)
}

/// Effective effort, clamped to `supportedReasoningEfforts` when declared.
/// Returns "" when the model does not support reasoning.
pub fn resolve_effort(model: &Value) -> String {
    if !model.is_object() {
        return String::new();
    }
    if model.get("supportsReasoning").and_then(|v| v.as_bool()) != Some(true) {
        return String::new();
    }
    let requested = normalize_effort(&json_str(model, "reasoningEffort", ""));
    let supported: Vec<String> = model
        .get("supportedReasoningEfforts")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .filter(|s| is_valid_effort(s))
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default();
    if supported.is_empty() || supported.iter().any(|s| s == &requested) {
        return requested;
    }
    let target = ORDER.iter().position(|e| *e == requested).unwrap_or(0);
    let mut best = supported[0].clone();
    for item in &supported {
        let oi = ORDER.iter().position(|e| e == item).unwrap_or(0);
        let bo = ORDER.iter().position(|e| e == &best).unwrap_or(0);
        if oi <= target && oi > bo {
            best = item.clone();
        }
    }
    best
}

/* ------------------------------------------------------------------- OpenAI */

pub fn openai_effort(model: &Value) -> Option<Value> {
    let effort = resolve_effort(model);
    if effort.is_empty() {
        return None;
    }
    Some(json!({ "reasoning_effort": effort }))
}

/* ---------------------------------------------------------------- Anthropic */

fn anthropic_version(id: &str) -> (i64, i64) {
    let re = regex::Regex::new(r"(\d+)[-.](\d+)").unwrap();
    if let Some(c) = re.captures(id) {
        let a = c.get(1).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
        let b = c.get(2).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
        return (a, b);
    }
    let re1 = regex::Regex::new(r"(\d+)").unwrap();
    if let Some(c) = re1.captures(id) {
        let a = c.get(1).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
        return (a, 0);
    }
    (0, 0)
}

fn anthropic_level(effort: &str) -> String {
    if effort == "minimal" || effort == "none" {
        "low".to_string()
    } else {
        effort.to_string()
    }
}

fn thinking_budget(effort: &str) -> i64 {
    match effort {
        "none" => 0,
        "minimal" => 1024,
        "low" => 4096,
        "medium" => 8192,
        "high" => 16384,
        "xhigh" => 24576,
        "max" => 32768,
        _ => 0,
    }
}

pub fn anthropic_effort(model: &Value, max_tokens: i64) -> Option<Value> {
    let effort = resolve_effort(model);
    if effort.is_empty() || effort == "none" {
        return None;
    }
    let (major, minor) = anthropic_version(&wire_id(model));
    let extended_only = major < 4 || (major == 4 && minor <= 5);
    if extended_only {
        let budget = thinking_budget(&effort).min((max_tokens - 1).max(0));
        if budget < 1024 {
            return None;
        }
        return Some(json!({ "thinking": { "type": "enabled", "budget_tokens": budget } }));
    }
    Some(json!({
        "thinking": { "type": "adaptive" },
        "output_config": { "effort": anthropic_level(&effort) }
    }))
}

/* ------------------------------------------------------------------- Gemini */

fn gemini_major(id: &str) -> i64 {
    let re = regex::Regex::new(r"(\d+)").unwrap();
    re.captures(id)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse().ok())
        .unwrap_or(0)
}

fn gemini_level(effort: &str) -> &'static str {
    match effort {
        "none" | "minimal" => "MINIMAL",
        "low" => "LOW",
        "medium" => "MEDIUM",
        "high" => "HIGH",
        "xhigh" | "max" => "XHIGH",
        _ => "MINIMAL",
    }
}

pub fn gemini_effort(model: &Value) -> Option<Value> {
    let effort = resolve_effort(model);
    if effort.is_empty() || effort == "none" {
        return None;
    }
    let major = gemini_major(&wire_id(model));
    if major >= 3 {
        return Some(json!({ "thinkingConfig": { "thinkingLevel": gemini_level(&effort) } }));
    }
    Some(json!({ "thinkingConfig": { "thinkingBudget": thinking_budget(&effort) } }))
}

/* ------------------------------------------------------------------- Ollama */

pub fn ollama_effort(model: &Value) -> Option<Value> {
    let effort = resolve_effort(model);
    if effort.is_empty() || effort == "none" {
        return None;
    }
    Some(json!({ "think": true }))
}