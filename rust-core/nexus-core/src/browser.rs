//! Browser automation (port of `browser.ts`).
//!
//! Playwright has no Rust equivalent in this crate, so `BrowserManager` keeps
//! the public surface but returns `E_METHOD` for operations that need a real
//! browser. `browser_url` (pure validation) is fully ported.

use serde_json::{json, Value};

use crate::errors::{codes, CoreResult, NexusError};
use crate::util::{to_lower, trim};

/// Validate/normalise a browser URL: only http(s) allowed.
pub fn browser_url(raw: &Value) -> CoreResult<String> {
    let value = trim(&match raw {
        Value::String(s) => s.clone(),
        _ => String::new(),
    });
    if value.is_empty() {
        return Err(NexusError::new(codes::E_VALIDATION, "Browser URL is required"));
    }
    let rest = match value.split_once("://") {
        Some((scheme, rest)) => {
            if to_lower(scheme) != "http" && to_lower(scheme) != "https" {
                return Err(NexusError::new(
                    codes::E_VALIDATION,
                    "Only http:// and https:// URLs are allowed",
                ));
            }
            rest.to_string()
        }
        None => {
            return Err(NexusError::new(
                codes::E_VALIDATION,
                format!("Invalid URL: {value}"),
            ))
        }
    };
    let _ = rest;
    Ok(value)
}

pub struct BrowserManager {
    #[allow(dead_code)]
    user_data_dir: String,
}

impl BrowserManager {
    pub fn new(user_data_dir: &str) -> Self {
        Self {
            user_data_dir: user_data_dir.to_string(),
        }
    }

    pub fn call(&self, method: &str, input: &Value) -> CoreResult<Value> {
        match method {
            "list" => Ok(json!([])),
            "open" => {
                browser_url(input.get("url").unwrap_or(&Value::Null))?;
                Err(NexusError::new(
                    codes::E_METHOD,
                    "browser automation requires Playwright (not available in the Rust core)",
                ))
            }
            _ => Err(NexusError::new(
                codes::E_METHOD,
                format!("browser tool `{method}` is not ported to the Rust core"),
            )),
        }
    }

    pub fn close_all(&self) {}
}