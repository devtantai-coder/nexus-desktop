//! Subprocess runner (port of `runProcess` in `util.ts`).
//!
//! Captures stdout/stderr (capped), enforces a timeout, and kills the whole
//! process group on POSIX so child processes do not outlive the call.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Default)]
pub struct ExecResult {
    pub code: i64,
    pub timed_out: bool,
    pub out: String,
    pub err: String,
}

const MAX_OUTPUT: usize = 8 * 1024 * 1024;

/// Run `argv` in `cwd`, returning captured output. `env_extra` entries are
/// `KEY=VALUE` pairs merged over the inherited environment.
pub fn run_process(
    argv: &[String],
    cwd: &str,
    timeout_ms: u64,
    env_extra: &[String],
) -> ExecResult {
    let mut result = ExecResult {
        code: -1,
        timed_out: false,
        out: String::new(),
        err: String::new(),
    };
    if argv.is_empty() {
        result.err = "missing command".to_string();
        return result;
    }
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]);
    if !cwd.is_empty() {
        command.current_dir(cwd);
    }
    for entry in env_extra {
        if let Some(pos) = entry.find('=') {
            if pos > 0 {
                command.env(&entry[..pos], &entry[pos + 1..]);
            }
        }
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Make the child its own process-group leader so we can kill the group.
        unsafe {
            command.pre_exec(|| {
                libc::setpgid(0, 0);
                Ok(())
            });
        }
    }

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            result.err = error.to_string();
            return result;
        }
    };

    let out_buf: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let err_buf: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));

    let out_handle = spawn_reader(child.stdout.take(), out_buf.clone());
    let err_handle = spawn_reader(child.stderr.take(), err_buf.clone());

    let start = Instant::now();
    let timeout = Duration::from_millis(timeout_ms);

    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= start + timeout {
                    result.timed_out = true;
                    result.code = 124;
                    kill(&mut child);
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(error) => {
                result.err = error.to_string();
                let _ = child.kill();
                break None;
            }
        }
    };

    if let Some(status) = status {
        result.code = status.code().unwrap_or(128) as i64;
    }
    let _ = out_handle.join();
    let _ = err_handle.join();
    result.out = out_buf.lock().map(|g| g.clone()).unwrap_or_default();
    result.err = err_buf.lock().map(|g| g.clone()).unwrap_or_default();
    result
}

fn spawn_reader<R: Read + Send + 'static>(
    mut pipe: Option<R>,
    acc: Arc<Mutex<String>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buf = [0u8; 16384];
        while let Some(pipe) = pipe.as_mut() {
            match pipe.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if let Ok(mut guard) = acc.lock() {
                        if guard.len() < MAX_OUTPUT {
                            let room = MAX_OUTPUT - guard.len();
                            let take = n.min(room);
                            guard.push_str(&String::from_utf8_lossy(&buf[..take]));
                        }
                    }
                }
                Err(_) => break,
            }
        }
    })
}

#[cfg(unix)]
fn kill(child: &mut std::process::Child) {
    let pid = child.id() as i32;
    unsafe {
        libc::kill(-pid, libc::SIGKILL);
    }
}

#[cfg(not(unix))]
fn kill(child: &mut std::process::Child) {
    let _ = child.kill();
}