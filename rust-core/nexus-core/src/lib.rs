//! nexus-core — Rust core for NEXUS Desktop.
//!
//! Two build targets share this library:
//!   * `nexus-core` binary: newline-delimited JSON-RPC over stdio (sidecar).
//!   * `libnexus_core` cdylib/staticlib: C ABI for in-process FFI loading.
//!
//! Both expose the identical `Core::request(method, params)` surface.

pub mod core;
pub mod cron;
pub mod domains;
pub mod errors;
pub mod events;
pub mod ffi;
pub mod git;
pub mod http;
pub mod mcp;
pub mod memory;
pub mod process;
pub mod process_mgr;
pub mod protocol;
pub mod providers;
pub mod reasoning_effort;
pub mod search_index;
pub mod secrets;
pub mod security;
pub mod store;
pub mod terminal;
pub mod tools;
pub mod util;
pub mod watcher;
pub mod browser;
pub mod workspace;
pub mod agent;

use std::io::{self, BufRead, Write};
use std::sync::Arc;

use serde_json::Value;

use crate::core::{Core, CoreOptions};
use crate::protocol::{error_envelope, event_line, result_envelope};

/// Run the stdio JSON-RPC loop (sidecar mode).
pub fn run_stdio() {
    let database_path = std::env::var("NEXUS_DB_PATH").unwrap_or_default();
    let user_data_dir = std::env::var("NEXUS_USER_DATA").unwrap_or_default();
    let app_version = std::env::var("NEXUS_APP_VERSION").unwrap_or_else(|_| "0.1.0".to_string());

    let core = Core::new(CoreOptions {
        database_path,
        user_data_dir,
        app_version,
    });

    let stdout = io::stdout();
    core.events.set_sink(Arc::new(move |event| {
        let line = event_line(&event.event_type, event.payload.clone());
        let mut out = stdout.lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }));

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();

    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        if line.trim().is_empty() {
            continue;
        }
        let request: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(err) => {
                let _ = writeln!(
                    out,
                    "{}",
                    error_envelope(
                        &Value::Null,
                        &errors::NexusError::new(
                            errors::codes::E_VALIDATION,
                            format!("invalid JSON: {err}"),
                        ),
                    )
                );
                let _ = out.flush();
                continue;
            }
        };

        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let method = request
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let params = request.get("params").cloned().unwrap_or(Value::Null);

        if method == "shutdown" {
            let _ = writeln!(out, "{}", result_envelope(&id, Value::Null));
            let _ = out.flush();
            break;
        }

        let response = match core.request(&method, &params) {
            Ok(result) => result_envelope(&id, result),
            Err(error) => error_envelope(&id, &error),
        };
        let _ = writeln!(out, "{response}");
        let _ = out.flush();
    }
}