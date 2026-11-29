//! One-way event bus (port of `events.ts`).
//!
//! The core only emits; the host (Electron) forwards events to the renderer.
//! The bus is cheaply cloneable so background workers (e.g. terminals) can emit
//! from their own threads.

use std::sync::{Arc, Mutex};

use serde_json::Value;

#[derive(Debug, Clone)]
pub struct NexusEvent {
    pub event_type: String,
    pub payload: Value,
}

pub type EventSink = Arc<dyn Fn(&NexusEvent) + Send + Sync>;

#[derive(Clone)]
pub struct EventBus {
    sink: Arc<Mutex<Option<EventSink>>>,
}

impl EventBus {
    pub fn new() -> Self {
        Self {
            sink: Arc::new(Mutex::new(None)),
        }
    }

    pub fn set_sink(&self, sink: EventSink) {
        if let Ok(mut guard) = self.sink.lock() {
            *guard = Some(sink);
        }
    }

    pub fn emit(&self, event_type: &str, payload: Value) {
        if let Ok(guard) = self.sink.lock() {
            if let Some(sink) = guard.as_ref() {
                sink(&NexusEvent {
                    event_type: event_type.to_string(),
                    payload,
                });
            }
        }
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}