//! NEXUS Desktop — Tauri 2 backend.
//!
//! Links the Rust `nexus-core` crate in-process (no FFI/sidecar) and exposes it
//! to the React renderer through a single `core_request` command plus a
//! `core-event` event stream. The renderer reuses the existing React app; swap
//! its Electron `window.api` for the Tauri bridge in `lib/tauri-bridge.ts`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use nexus_core::core::{Core, CoreOptions};
use nexus_core::events::NexusEvent;
use serde_json::Value;
use tauri::{Emitter, Manager};

pub struct AppState {
    core: Arc<Mutex<Core>>,
    /// Child process đang giữ cho máy không ngủ (app.setPreventSleep).
    sleep_guard: Mutex<Option<std::process::Child>>,
}

/* ------------------------------------------------- native app.* handlers */

fn shell_open(target: &str, reveal: bool) {
    let path = std::path::Path::new(target);
    let reveal_target = if reveal {
        // Mở thư mục chứa (xdg-open không có --select; trên macOS dùng -R).
        path.parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| path.to_path_buf())
    } else {
        path.to_path_buf()
    };
    let reveal_target = reveal_target.to_string_lossy().into_owned();
    let result = if cfg!(target_os = "macos") {
        if reveal {
            std::process::Command::new("open")
                .arg("-R")
                .arg(&reveal_target)
                .status()
        } else {
            std::process::Command::new("open").arg(&reveal_target).status()
        }
    } else if cfg!(target_os = "windows") {
        std::process::Command::new("explorer")
            .arg(&reveal_target)
            .status()
    } else {
        std::process::Command::new("xdg-open")
            .arg(&reveal_target)
            .status()
    };
    if let Err(error) = result {
        eprintln!("[nexus] open failed: {error}");
    }
}

fn send_notification(title: &str, body: &str) {
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let result = if cfg!(target_os = "macos") {
        std::process::Command::new("osascript")
            .arg("-e")
            .arg(format!(
                "display notification \"{}\" with title \"{}\"",
                esc(body),
                esc(title)
            ))
            .status()
    } else if cfg!(target_os = "linux") {
        std::process::Command::new("notify-send")
            .arg("--app-name=NEXUS")
            .arg(title)
            .arg(body)
            .status()
    } else {
        Ok(std::process::ExitStatus::default())
    };
    if let Err(error) = result {
        eprintln!("[nexus] notify failed: {error}");
    }
}

fn set_sleep_guard(guard: &Mutex<Option<std::process::Child>>, enable: bool) {
    let mut slot = guard.lock().unwrap_or_else(|p| p.into_inner());
    if !enable {
        if let Some(mut child) = slot.take() {
            let _ = child.kill();
        }
        return;
    }
    if slot.is_some() {
        return;
    }
    // Giữ một tiến trình dài để hệ thống không suspend/idle.
    let child = if cfg!(target_os = "macos") {
        std::process::Command::new("caffeinate")
            .arg("-dimsu")
            .spawn()
            .ok()
    } else if cfg!(target_os = "linux") {
        std::process::Command::new("systemd-inhibit")
            .args(["--what=idle:sleep", "--why=NEXUS task"])
            .arg("sleep")
            .arg("86400")
            .spawn()
            .ok()
    } else {
        None
    };
    *slot = child;
}

/// Xử lý các method `app.*` ở tầng native (theme, notify, mở file ngoài...).
/// Trả Some cho method đã xử lý; None = để core lo.
fn handle_native_app(
    app: &tauri::AppHandle,
    state: &AppState,
    method: &str,
    params: &Value,
) -> Option<Result<Value, String>> {
    let s = |key: &str| params.get(key).and_then(|v| v.as_str()).unwrap_or("");
    match method {
        "app.notify" => {
            send_notification(s("title"), s("body"));
            Some(Ok(Value::Null))
        }
        "app.openExternal" => {
            let target = s("url");
            if target.is_empty() {
                Some(Err("url is required".into()))
            } else {
                shell_open(target, false);
                Some(Ok(Value::Null))
            }
        }
        "app.showItemInFolder" => {
            let target = s("path");
            if target.is_empty() {
                Some(Err("path is required".into()))
            } else {
                shell_open(target, true);
                Some(Ok(Value::Null))
            }
        }
        "app.openLogs" => {
            if let Ok(dir) = app.path().app_data_dir() {
                shell_open(&dir.to_string_lossy(), false);
            }
            Some(Ok(Value::Null))
        }
        "app.setPreventSleep" => {
            let enable = params
                .get("enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            set_sleep_guard(&state.sleep_guard, enable);
            Some(Ok(Value::Null))
        }
        "app.setNativeTheme" => {
            let theme = match s("theme") {
                "light" => Some(tauri::Theme::Light),
                "dark" => Some(tauri::Theme::Dark),
                _ => None,
            };
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_theme(theme);
            }
            Some(Ok(Value::Null))
        }
        "workspace.pickFiles" => {
            // Hộp thoại chọn file thật (đính kèm vào composer).
            let kind = s("kind");
            let files = rfd::FileDialog::new().pick_files().unwrap_or_default();
            let items: Vec<Value> = files
                .into_iter()
                .map(|path| {
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let ext = path
                        .extension()
                        .map(|e| e.to_string_lossy().to_lowercase())
                        .unwrap_or_default();
                    let is_image = matches!(
                        ext.as_str(),
                        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "ico"
                            | "avif"
                    );
                    let item_kind = if kind == "image" && !is_image {
                        return None;
                    } else if is_image {
                        "image"
                    } else {
                        "file"
                    };
                    Some(serde_json::json!({
                        "name": name,
                        "path": path.to_string_lossy().into_owned(),
                        "kind": item_kind,
                    }))
                })
                .flatten()
                .collect();
            Some(Ok(Value::Array(items)))
        }
        _ => None,
    }
}

/// Generic RPC: `method` + `params` -> result, mirroring the Electron core.
///
/// Chạy trên blocking pool (async command + spawn_blocking) để request lâu —
/// ví dụ `agent.start` khởi tạo model, `git.status` trên repo lớn — không bao
/// giờ chặn main thread. Trước đây command đồng bộ chạy ngay trên main thread
/// nên UI đứng đơ suốt vòng lặp agent.
#[tauri::command]
async fn core_request(
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
    method: String,
    params: Value,
) -> Result<Value, String> {
    if method.starts_with("app.") {
        if let Some(result) = handle_native_app(&app, &state, &method, &params) {
            return result;
        }
    }
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let core = core
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        core.request(&method, &params)
            .map_err(|e| format!("{}: {}", e.code, e.message))
    })
    .await
    .map_err(|e| format!("core request join error: {e}"))?
}

#[tauri::command]
async fn core_ping(state: tauri::State<'_, AppState>) -> Result<Value, String> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let core = core
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        core.request("core.ping", &serde_json::json!({}))
            .map_err(|e| format!("{}: {}", e.code, e.message))
    })
    .await
    .map_err(|e| format!("core ping join error: {e}"))?
}

#[tauri::command]
fn pick_directory() -> Option<String> {
    rfd::FileDialog::new()
        .pick_folder()
        .map(|p| p.to_string_lossy().into_owned())
}

#[tauri::command]
fn pick_file() -> Option<String> {
    rfd::FileDialog::new()
        .pick_file()
        .map(|p| p.to_string_lossy().into_owned())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let handle = app.handle().clone();
            let dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&dir)?;
            let db = dir.join("nexus.db");
            let user_data = dir.to_string_lossy().into_owned();
            let version = app.package_info().version.to_string();

            let core = Core::new(CoreOptions {
                database_path: db.to_string_lossy().into_owned(),
                user_data_dir: user_data,
                app_version: version,
            });
            let seq = Arc::new(AtomicU64::new(0));
            core.events.set_sink(Arc::new(move |event: &NexusEvent| {
                let seq = seq.fetch_add(1, Ordering::Relaxed) + 1;
                let ts = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                let payload = serde_json::json!({
                    "id": format!("evt-{}", seq),
                    "seq": seq,
                    "ts": ts,
                    "event": {
                        "type": event.event_type,
                        "payload": event.payload,
                    },
                });
                let _ = handle.emit("core-event", payload);
            }));

            app.manage(AppState {
                core: Arc::new(Mutex::new(core)),
                sleep_guard: Mutex::new(None),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            core_request,
            core_ping,
            pick_directory,
            pick_file
        ])
        .run(tauri::generate_context!())
        .expect("error while running NEXUS Desktop");
}