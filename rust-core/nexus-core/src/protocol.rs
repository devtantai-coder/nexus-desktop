//! Newline-delimited JSON-RPC envelope used between the Electron host and the
//! Rust sidecar.
//!
//! Wire format (one JSON object per line on stdin/stdout):
//!   request  -> {"id": <int>, "method": <str>, "params": <object>}
//!   response -> {"id": <int>, "result": <json>} | {"id": <int>, "error": {"code","message"}}
//!   event    -> {"event": {"type": <str>, "payload": <json>}}

use serde_json::{json, Value};

use crate::errors::NexusError;

pub fn error_envelope(id: &Value, error: &NexusError) -> String {
    json!({
        "id": id,
        "error": { "code": error.code, "message": error.message }
    })
    .to_string()
}

pub fn result_envelope(id: &Value, result: Value) -> String {
    json!({ "id": id, "result": result }).to_string()
}

pub fn event_line(event_type: &str, payload: Value) -> String {
    json!({ "event": { "type": event_type, "payload": payload } }).to_string()
}