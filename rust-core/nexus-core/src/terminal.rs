//! PTY/pipe terminal manager (port of `terminal.ts`).
//!
//! Uses `script(1)` for a real PTY on Linux/macOS (matching the TS shim) and a
//! piped shell elsewhere. Output is read on background threads and emitted as
//! `terminal.output` events; process exit emits `terminal.exit`.

use std::collections::HashMap;
use std::io::Write;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::errors::{codes, CoreResult, NexusError};
use crate::events::EventBus;
use crate::util::{file_exists, is_directory, json_int, json_str, uuid};

const MAX_TERMINAL_BUFFER: usize = 32_000;

struct Session {
    id: String,
    info: Mutex<Value>,
    alive: AtomicBool,
    output: Mutex<String>,
    child: Mutex<Child>,
    stdin: Mutex<Option<ChildStdin>>,
    pipe: bool,
}

pub struct TerminalManager {
    events: EventBus,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    counter: AtomicUsize,
    shell_hint: Mutex<Option<bool>>,
}

fn clamp(value: i64, min: i64, max: i64) -> i64 {
    value.max(min).min(max)
}

fn trim_or_empty(value: &Value, key: &str) -> String {
    json_str(value, key, "")
}

fn number_param(value: &Value, key: &str, fallback: i64) -> i64 {
    match value.get(key) {
        Some(Value::Number(n)) if n.is_f64() || n.is_i64() || n.is_u64() => {
            n.as_f64().map(|f| f.trunc() as i64).unwrap_or(fallback)
        }
        Some(Value::String(s)) => {
            let t = s.trim();
            if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit() || c == '-') {
                t.parse().unwrap_or(fallback)
            } else {
                fallback
            }
        }
        _ => fallback,
    }
}

impl TerminalManager {
    pub fn new(events: EventBus) -> Self {
        Self {
            events,
            sessions: Mutex::new(HashMap::new()),
            counter: AtomicUsize::new(0),
            shell_hint: Mutex::new(None),
        }
    }

    fn detect_shell(&self, preferred: &str) -> String {
        if !preferred.is_empty() && file_exists(preferred) {
            return preferred.to_string();
        }
        let env_shell = std::env::var("SHELL").unwrap_or_default();
        if !env_shell.is_empty() && file_exists(&env_shell) {
            return env_shell;
        }
        for candidate in ["/bin/bash", "/bin/zsh", "/bin/sh"] {
            if file_exists(candidate) {
                return candidate.to_string();
            }
        }
        "cmd.exe".to_string()
    }

    fn default_cwd(&self, requested: &str) -> String {
        if !requested.is_empty() && is_directory(requested) {
            return requested.to_string();
        }
        let home = crate::util::home_dir();
        if is_directory(&home) {
            return home;
        }
        std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| ".".to_string())
    }

    fn script_supported(&self) -> bool {
        if let Some(hint) = *self.shell_hint.lock().unwrap() {
            return hint;
        }
        if cfg!(windows) {
            *self.shell_hint.lock().unwrap() = Some(false);
            return false;
        }
        let supported = file_exists("/usr/bin/script") || Command::new("script")
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        *self.shell_hint.lock().unwrap() = Some(supported);
        supported
    }

    pub fn create(&self, options: &Value) -> CoreResult<Value> {
        let shell = self.detect_shell(&trim_or_empty(options, "shell"));
        let cwd = self.default_cwd(&trim_or_empty(options, "cwd"));
        let cols = clamp(number_param(options, "cols", 100), 2, 500);
        let rows = clamp(number_param(options, "rows", 30), 2, 300);
        let id = uuid();
        let counter = self.counter.fetch_add(1, Ordering::SeqCst) + 1;

        let mut command;
        let mut pipe = true;
        if self.script_supported() {
            command = Command::new("script");
            if cfg!(target_os = "macos") {
                command.arg("-q").arg("/dev/null").arg(&shell);
            } else {
                command
                    .arg("-q")
                    .arg("-f")
                    .arg("-e")
                    .arg("-c")
                    .arg("export TERM=xterm-256color COLORTERM=truecolor NEXUS_TERMINAL=1; exec \"$NEXUS_TERMINAL_SHELL\"")
                    .arg("/dev/null");
            }
            pipe = false;
        } else if cfg!(windows) {
            command = Command::new("cmd.exe");
        } else {
            command = Command::new(&shell);
            command.arg("-l");
        }
        command
            .current_dir(&cwd)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env("NEXUS_TERMINAL", "1")
            .env("NEXUS_TERMINAL_SHELL", &shell)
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
            .map_err(|e| NexusError::new(codes::E_TERMINAL, format!("Failed to start shell {shell}: {e}")))?;

        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let owner = trim_or_empty(options, "owner");
        let title = if owner.is_empty() {
            format!("Terminal {counter}")
        } else {
            format!("Subagent {owner}")
        };
        let info = json!({
            "id": id,
            "title": title,
            "cwd": cwd,
            "shell": shell,
            "pid": child.id(),
            "cols": cols,
            "rows": rows,
            "owner": owner,
        });

        let session = Arc::new(Session {
            id: id.clone(),
            info: Mutex::new(info.clone()),
            alive: AtomicBool::new(true),
            output: Mutex::new(String::new()),
            child: Mutex::new(child),
            stdin: Mutex::new(stdin),
            pipe,
        });

        // Reader threads for stdout/stderr.
        if let Some(out) = stdout {
            let s = session.clone();
            let events = self.events.clone();
            std::thread::spawn(move || reader_loop(out, s, events));
        }
        if let Some(err) = stderr {
            let s = session.clone();
            let events = self.events.clone();
            std::thread::spawn(move || reader_loop(err, s, events));
        }

        // Exit monitor.
        {
            let s = session.clone();
            let events = self.events.clone();
            std::thread::spawn(move || {
                loop {
                    let status = {
                        let mut child = s.child.lock().unwrap();
                        child.try_wait()
                    };
                    match status {
                        Ok(Some(status)) => {
                            let code = status.code().unwrap_or(0) as i64;
                            report_exit(&s, &events, code);
                            break;
                        }
                        Ok(None) => std::thread::sleep(std::time::Duration::from_millis(50)),
                        Err(_) => {
                            report_exit(&s, &events, 127);
                            break;
                        }
                    }
                }
            });
        }

        self.sessions.lock().unwrap().insert(id.clone(), session);
        Ok(info)
    }

    pub fn write(&self, id: &str, data: &str) -> CoreResult<()> {
        let session = self
            .sessions
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| NexusError::new(codes::E_TERMINAL, format!("Terminal {id} not found")))?;
        if !session.alive.load(Ordering::SeqCst) {
            return Err(NexusError::new(codes::E_TERMINAL, format!("Terminal {id} not found")));
        }
        let payload = if session.pipe {
            data.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            data.to_string()
        };
        let mut stdin = session.stdin.lock().unwrap();
        if let Some(stdin) = stdin.as_mut() {
            stdin
                .write_all(payload.as_bytes())
                .map_err(|e| NexusError::new(codes::E_TERMINAL, e.to_string()))?;
            let _ = stdin.flush();
        }
        Ok(())
    }

    pub fn read(&self, id: &str, limit: i64) -> CoreResult<String> {
        let session = self
            .sessions
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| NexusError::new(codes::E_TERMINAL, format!("Terminal {id} not found")))?;
        if !session.alive.load(Ordering::SeqCst) {
            return Err(NexusError::new(codes::E_TERMINAL, format!("Terminal {id} not found")));
        }
        let size = clamp(limit, 1, MAX_TERMINAL_BUFFER as i64) as usize;
        let output = session.output.lock().unwrap();
        let chars: Vec<char> = output.chars().collect();
        let start = chars.len().saturating_sub(size);
        Ok(chars[start..].iter().collect())
    }

    pub fn list(&self) -> Vec<Value> {
        self.sessions
            .lock()
            .unwrap()
            .values()
            .filter(|s| s.alive.load(Ordering::SeqCst))
            .map(|s| s.info.lock().unwrap().clone())
            .collect()
    }

    pub fn list_for_owner(&self, owner: &str) -> Vec<Value> {
        if owner.is_empty() {
            return Vec::new();
        }
        self.sessions
            .lock()
            .unwrap()
            .values()
            .filter(|s| s.alive.load(Ordering::SeqCst))
            .filter(|s| json_str(&s.info.lock().unwrap(), "owner", "") == owner)
            .map(|s| s.info.lock().unwrap().clone())
            .collect()
    }

    pub fn resize(&self, id: &str, cols: i64, rows: i64) {
        if let Some(session) = self.sessions.lock().unwrap().get(id) {
            let mut info = session.info.lock().unwrap();
            if let Some(obj) = info.as_object_mut() {
                obj.insert("cols".into(), json!(clamp(cols, 2, 500)));
                obj.insert("rows".into(), json!(clamp(rows, 2, 300)));
            }
        }
    }

    pub fn dispose(&self, id: &str) {
        let session = self.sessions.lock().unwrap().get(id).cloned();
        if let Some(session) = session {
            kill_session(&session);
            self.sessions.lock().unwrap().remove(id);
        }
    }

    pub fn dispose_all(&self) {
        let sessions: Vec<Arc<Session>> = self.sessions.lock().unwrap().values().cloned().collect();
        for session in sessions {
            kill_session(&session);
        }
        self.sessions.lock().unwrap().clear();
    }
}

fn reader_loop<R: std::io::Read + Send + 'static>(mut pipe: R, session: Arc<Session>, events: EventBus) {
    let mut buf = [0u8; 8192];
    loop {
        match pipe.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                {
                    let mut out = session.output.lock().unwrap();
                    out.push_str(&text);
                    let len = out.chars().count();
                    if len > MAX_TERMINAL_BUFFER {
                        let keep: String = out.chars().skip(len - MAX_TERMINAL_BUFFER).collect();
                        *out = keep;
                    }
                }
                events.emit(
                    "terminal.output",
                    json!({ "terminalId": session.id, "data": text }),
                );
            }
            Err(_) => break,
        }
    }
}

fn report_exit(session: &Session, events: &EventBus, code: i64) {
    if !session.alive.swap(false, Ordering::SeqCst) {
        return;
    }
    events.emit(
        "terminal.exit",
        json!({ "terminalId": session.id, "exitCode": code }),
    );
}

fn kill_session(session: &Session) {
    if !session.alive.load(Ordering::SeqCst) {
        return;
    }
    session.alive.store(false, Ordering::SeqCst);
    let pid = {
        let child = session.child.lock().unwrap();
        child.id() as i32
    };
    #[cfg(unix)]
    unsafe {
        libc::kill(-pid, libc::SIGTERM);
    }
    let _ = session.stdin.lock().unwrap().take();
}

#[allow(dead_code)]
fn unused(_: i64) {
    let _ = json_int;
}