//! `vox service start|stop|status|restart`: detached `vox serve`
//! lifecycle over `vox.sock` (RULE-CLI-08/11 mechanics).

use std::{
    fs::OpenOptions,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use crate::{client, resolve_paths, ModeArg, OutputArg, ServeArgs};

const READY_POLL_TIMEOUT: Duration = Duration::from_secs(5);
const READY_POLL_INTERVAL: Duration = Duration::from_millis(100);
const QUERY_TIMEOUT: Duration = Duration::from_millis(500);
const STOP_TIMEOUT: Duration = Duration::from_secs(2);
const RELEASE_TIMEOUT: Duration = Duration::from_secs(5);

pub fn start(args: &ServeArgs) -> i32 {
    let paths = resolve_paths();
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            anstream::eprintln!("vox service: cannot resolve current executable: {e}");
            return 1;
        }
    };
    let _ = std::fs::create_dir_all(paths.logs_dir());
    let log_path = paths.logs_dir().join("vox-serve.log");
    let log_file = match OpenOptions::new().create(true).append(true).open(&log_path) {
        Ok(file) => file,
        Err(e) => {
            anstream::eprintln!("vox service: cannot open log {}: {e}", log_path.display());
            return 1;
        }
    };
    let log_err = match log_file.try_clone() {
        Ok(file) => file,
        Err(e) => {
            anstream::eprintln!("vox service: cannot clone log handle: {e}");
            return 1;
        }
    };

    let mut command = Command::new(&exe);
    command
        .arg("serve")
        .args(serve_flag_args(args))
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_err));
    detach(&mut command);

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            anstream::eprintln!("vox service: failed to spawn detached serve: {e}");
            return 1;
        }
    };

    let deadline = Instant::now() + READY_POLL_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let code = status.code().unwrap_or(1);
                anstream::eprintln!(
                    "vox service: serve exited early with code {code}; see {}",
                    log_path.display()
                );
                return code;
            }
            Ok(None) => {}
            Err(e) => {
                anstream::eprintln!("vox service: failed to poll child: {e}");
                return 1;
            }
        }
        if client::snapshot_query(&paths.socket, QUERY_TIMEOUT)
            .map(|response| response.ok)
            .unwrap_or(false)
        {
            // Re-check the child: a probe can be answered by a previous
            // host while this child already exited (lock conflict) —
            // propagate its code instead of false-greening.
            match child.try_wait() {
                Ok(Some(status)) => return status.code().unwrap_or(1),
                Ok(None) => {
                    anstream::println!("vox service: running (ready)");
                    return 0;
                }
                Err(e) => {
                    anstream::eprintln!("vox service: failed to poll child: {e}");
                    return 1;
                }
            }
        }
        if Instant::now() >= deadline {
            anstream::eprintln!(
                "vox service: serve did not become ready within {:?}; see {}",
                READY_POLL_TIMEOUT,
                log_path.display()
            );
            return 1;
        }
        std::thread::sleep(READY_POLL_INTERVAL);
    }
}

pub fn stop() -> i32 {
    let paths = resolve_paths();
    if !paths.socket.exists() {
        // Choice: stopping an absent host is idempotent success.
        anstream::println!("vox service: not running");
        return 0;
    }
    match client::exchange(
        &paths.socket,
        "shutdown",
        serde_json::json!({}),
        STOP_TIMEOUT,
    ) {
        Ok(response) if response.ok => {}
        Ok(response) => {
            let detail = response
                .error
                .map(|e| format!("{}: {}", e.code, e.message))
                .unwrap_or_else(|| "unknown error".to_string());
            anstream::eprintln!("vox service: shutdown RPC rejected: {detail}");
            return 1;
        }
        Err(e) => {
            anstream::eprintln!("vox service: shutdown RPC failed: {e}");
            return 1;
        }
    }
    let deadline = Instant::now() + RELEASE_TIMEOUT;
    loop {
        if !paths.socket.exists() && pid_lock_released(&paths.pid) {
            anstream::println!("vox service: stopped");
            return 0;
        }
        if Instant::now() >= deadline {
            anstream::eprintln!("vox service: socket not released within {RELEASE_TIMEOUT:?}");
            return 1;
        }
        std::thread::sleep(READY_POLL_INTERVAL);
    }
}

pub fn status() -> i32 {
    let paths = resolve_paths();
    match client::snapshot_query(&paths.socket, QUERY_TIMEOUT) {
        Ok(response) if response.ok => {
            anstream::println!("vox service: running");
            0
        }
        _ => {
            anstream::println!("vox service: stopped");
            0
        }
    }
}

pub fn restart(args: &ServeArgs) -> i32 {
    // Stop result intentionally ignored: stop() already tolerates a
    // not-running host (exit 0), and a stop that timed out surfaces as
    // the start child's lock-conflict exit code (3).
    let _ = stop();
    start(args)
}

/// True when no live host holds the instance lock: the pid file is gone
/// or its advisory `try_lock` succeeds (probe file is dropped at once).
fn pid_lock_released(pid_path: &std::path::Path) -> bool {
    let Ok(file) = OpenOptions::new().write(true).open(pid_path) else {
        return true;
    };
    file.try_lock().is_ok()
}

fn serve_flag_args(args: &ServeArgs) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(mode) = args.mode {
        out.push("--mode".to_string());
        out.push(mode_arg_str(mode).to_string());
    }
    if let Some(output) = args.output {
        out.push("--output".to_string());
        out.push(output_arg_str(output).to_string());
    }
    if args.auto_setup {
        out.push("--auto-setup".to_string());
    }
    out
}

fn mode_arg_str(mode: ModeArg) -> &'static str {
    match mode {
        ModeArg::Ptt => "ptt",
        ModeArg::Passive => "passive",
    }
}

fn output_arg_str(output: OutputArg) -> &'static str {
    match output {
        OutputArg::Paste => "paste",
        OutputArg::Clipboard => "clipboard",
        OutputArg::Stdout => "stdout",
    }
}

/// Unix: `setsid` pre_exec so the child leads a new session and ignores
/// the terminal's SIGHUP (chosen over the setsid(1) wrapper because the
/// wrapper may fork, losing the pid and the exact early-exit code).
#[cfg(unix)]
fn detach(command: &mut Command) {
    use std::os::unix::process::CommandExt;

    // SAFETY: setsid() is async-signal-safe; the closure only calls it
    // and reports failure via the standard pre_exec error channel.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
}

/// Windows best effort: DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP.
#[cfg(windows)]
fn detach(command: &mut Command) {
    use std::os::windows::process::CommandExt;

    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
}

#[cfg(not(any(unix, windows)))]
fn detach(_command: &mut Command) {}
