//! C ABI for in-process FFI loading (koffi / ffi-napi / cgo).
//!
//! The Electron host can load `libnexus_core.{so,dll,dylib}` and call these
//! symbols directly, avoiding the stdio sidecar. The surface mirrors the
//! sidecar: `nexus_core_request` takes a method + JSON params and returns a
//! JSON envelope `{"ok":true,"result":...}` or `{"ok":false,"error":{...}}`.
//!
//! All returned strings are heap-allocated by Rust and must be released with
//! `nexus_core_free_string`.

use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::core::{Core, CoreOptions};

/// Event callback: receives a NUL-terminated JSON `{"type","payload"}` string.
pub type EventCallback = extern "C" fn(event_json: *const c_char, user_data: *mut c_void);

/// Send/Sync wrapper around an opaque user-data pointer (the host guarantees
/// thread-safety of the callback target).
#[derive(Clone, Copy)]
struct SendPtr(*mut c_void);
unsafe impl Send for SendPtr {}
unsafe impl Sync for SendPtr {}

struct Shared {
    cb: Mutex<Option<(EventCallback, SendPtr)>>,
}

/// Opaque handle wrapping the core plus shared event-sink state.
pub struct NexusCore {
    core: Core,
    shared: Arc<Shared>,
}

/// Create a core instance. Returns null on allocation failure. The three string
/// arguments are NUL-terminated UTF-8.
#[no_mangle]
pub extern "C" fn nexus_core_create(
    db_path: *const c_char,
    user_data: *const c_char,
    version: *const c_char,
) -> *mut NexusCore {
    let db = cstr_to_string(db_path);
    let user = cstr_to_string(user_data);
    let version = cstr_to_string(version);

    let core = Core::new(CoreOptions {
        database_path: db,
        user_data_dir: user,
        app_version: version,
    });
    let shared = Arc::new(Shared {
        cb: Mutex::new(None),
    });
    let sink_shared = shared.clone();
    core.events.set_sink(Arc::new(move |event| {
        let payload = json!({ "type": event.event_type, "payload": event.payload });
        if let Ok(text) = serde_json::to_string(&payload) {
            if let Ok(guard) = sink_shared.cb.lock() {
                if let Some((cb, user_data)) = *guard {
                    let cstring = CString::new(text).unwrap_or_default();
                    cb(cstring.as_ptr(), user_data.0);
                }
            }
        }
    }));

    Box::into_raw(Box::new(NexusCore { core, shared }))
}

/// Register (or clear, with null cb) the event sink callback.
#[no_mangle]
pub extern "C" fn nexus_core_set_event_sink(
    handle: *mut NexusCore,
    cb: EventCallback,
    user_data: *mut c_void,
) {
    if handle.is_null() {
        return;
    }
    let core = unsafe { &*handle };
    if let Ok(mut guard) = core.shared.cb.lock() {
        *guard = if cb as usize == 0 {
            None
        } else {
            Some((cb, SendPtr(user_data)))
        };
    }
}

/// Synchronous request using a caller-provided buffer (two-call pattern).
///
/// `method` and `params` are NUL-terminated JSON strings. On the first call
/// pass `out = null`; the return value is the required buffer size in bytes
/// (including the NUL terminator). Allocate that many bytes and call again.
/// Returns 0 on success, or a negative value on a fatal error.
#[no_mangle]
pub extern "C" fn nexus_core_request(
    handle: *mut NexusCore,
    method: *const c_char,
    params: *const c_char,
    out: *mut c_char,
    out_cap: usize,
) -> i32 {
    if handle.is_null() {
        return -1;
    }
    let core = unsafe { &*handle };
    let method = cstr_to_string(method);
    let params = match cstr_to_value(params) {
        Some(v) => v,
        None => {
            return write_out(
                &json!({ "ok": false, "error": { "code": "E_VALIDATION", "message": "params is not valid JSON" } }),
                out,
                out_cap,
            )
        }
    };

    if method == "shutdown" {
        return write_out(&json!({ "ok": true, "result": null }), out, out_cap);
    }

    let envelope = match core.core.request(&method, &params) {
        Ok(result) => json!({ "ok": true, "result": result }),
        Err(error) => json!({
            "ok": false,
            "error": { "code": error.code, "message": error.message }
        }),
    };
    write_out(&envelope, out, out_cap)
}

/// Copy `value` (as JSON) into `out` if it fits. Returns the required size
/// (bytes incl. NUL) when it does not fit, else 0.
fn write_out(value: &Value, out: *mut c_char, out_cap: usize) -> i32 {
    let text = serde_json::to_string(value).unwrap_or_else(|_| "{}".to_string());
    let bytes = text.as_bytes();
    let needed = bytes.len() + 1;
    if out.is_null() || out_cap < needed {
        return needed as i32;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out as *mut u8, bytes.len());
        *out.add(bytes.len()) = 0;
    }
    0
}

/// Destroy a core instance.
#[no_mangle]
pub extern "C" fn nexus_core_destroy(handle: *mut NexusCore) {
    if handle.is_null() {
        return;
    }
    unsafe {
        drop(Box::from_raw(handle));
    }
}

fn cstr_to_string(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(ptr) }
        .to_str()
        .unwrap_or("")
        .to_string()
}

fn cstr_to_value(ptr: *const c_char) -> Option<Value> {
    let text = cstr_to_string(ptr);
    if text.is_empty() {
        return Some(Value::Object(Default::default()));
    }
    serde_json::from_str(&text).ok()
}