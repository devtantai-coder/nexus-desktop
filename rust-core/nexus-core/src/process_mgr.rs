//! Background process manager (port of `ProcessManager` in `tools.ts`).
//!
//! Spawns long-running shell commands, buffers their output on reader threads
//! and exposes start/output/stop. Output is capped to avoid unbounded growth.

use std::collections::HashMap;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::errors::{codes, CoreResult, NexusError};
use crate::util::uuid;

const MAX_BUFFER: usize = 256 * 1024;

struct Proc {
    id: String,
    command: String,
    cwd: String,
    child: Child,
    output: Arc<Mutex<String>>,
    alive: Arc<AtomicBool>,
}

pub struct ProcessManager {
    procs: Mutex<HashMap<String, Arc<Mutex<Proc>>>>,
}

fn shell_argv(command: &str) -> Vec<String> {
    if cfg!(windows) {
        let comspec = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".to_string());
        vec![comspec, "/d".into(), "/s".into(), "/c".into(), command.to_string()]
    } else {
        vec!["/bin/bash".into(), "-lc".into(), command.to_string()]
    }
}

impl ProcessManager {
    pub fn new() -> Self {
        Self {
            procs: Mutex::new(HashMap::new()),
        }
    }

    pub fn start(&self, command: &str, cwd: &str) -> CoreResult<Value> {
        if command.trim().is_empty() {
            return Err(NexusError::new(codes::E_VALIDATION, "command is required"));
        }
        let argv = shell_argv(command);
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..]);
        if !cwd.is_empty() {
            cmd.current_dir(cwd);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| NexusError::new(codes::E_TERMINAL, format!("Failed to start process: {e}")))?;
        let id = uuid();
        let output: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        let alive = Arc::new(AtomicBool::new(true));

        if let Some(out) = child.stdout.take() {
            let buf = output.clone();
            let alive = alive.clone();
            std::thread::spawn(move || reader(out, buf, alive));
        }
        if let Some(err) = child.stderr.take() {
            let buf = output.clone();
            let alive = alive.clone();
            std::thread::spawn(move || reader(err, buf, alive));
        }
        let proc = Arc::new(Mutex::new(Proc {
            id: id.clone(),
            command: command.to_string(),
            cwd: cwd.to_string(),
            child,
            output,
            alive,
        }));
        // Reap on exit.
        {
            let proc = proc.clone();
            std::thread::spawn(move || loop {
                let status = {
                    let mut p = proc.lock().unwrap();
                    p.child.try_wait()
                };
                match status {
                    Ok(Some(_)) => {
                        proc.lock().unwrap().alive.store(false, Ordering::SeqCst);
                        break;
                    }
                    Ok(None) => std::thread::sleep(std::time::Duration::from_millis(100)),
                    Err(_) => break,
                }
            });
        }
        self.procs.lock().unwrap().insert(id.clone(), proc);
        Ok(json!({ "id": id, "command": command, "cwd": cwd, "pid": 0 }))
    }

    pub fn output(&self, id: &str) -> CoreResult<Value> {
        let proc = self
            .procs
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| NexusError::new(codes::E_TERMINAL, format!("Process {id} not found")))?;
        let p = proc.lock().unwrap();
        Ok(json!({
            "id": p.id,
            "command": p.command,
            "cwd": p.cwd,
            "alive": p.alive.load(Ordering::SeqCst),
            "output": p.output.lock().map(|g| g.clone()).unwrap_or_default(),
        }))
    }

    pub fn stop(&self, id: &str) -> CoreResult<Value> {
        let proc = self
            .procs
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| NexusError::new(codes::E_TERMINAL, format!("Process {id} not found")))?;
        {
            let mut p = proc.lock().unwrap();
            p.alive.store(false, Ordering::SeqCst);
            let _ = p.child.kill();
        }
        self.procs.lock().unwrap().remove(id);
        Ok(json!({ "stopped": id }))
    }

    pub fn stop_all(&self) {
        let procs: Vec<Arc<Mutex<Proc>>> = self.procs.lock().unwrap().values().cloned().collect();
        for p in procs {
            let mut p = p.lock().unwrap();
            p.alive.store(false, Ordering::SeqCst);
            let _ = p.child.kill();
        }
        self.procs.lock().unwrap().clear();
    }
}

fn reader<R: Read + Send + 'static>(mut pipe: R, buf: Arc<Mutex<String>>, alive: Arc<AtomicBool>) {
    let mut chunk = [0u8; 8192];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if let Ok(mut g) = buf.lock() {
                    g.push_str(&String::from_utf8_lossy(&chunk[..n]));
                    let len = g.len();
                    if len > MAX_BUFFER {
                        let keep: String = g.chars().skip(len - MAX_BUFFER).collect();
                        *g = keep;
                    }
                }
            }
            Err(_) => break,
        }
    }
    alive.store(false, Ordering::SeqCst);
}