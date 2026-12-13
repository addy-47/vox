//! Minimal `vox-trigger`: resolve the `vox.sock` control endpoint
//! (RULE-CLI-04, duplicated std-only by spec design — this binary must
//! not link vox-core), send one `hotkey` JSON-line request, read the
//! reply with a bounded timeout, and exit.

use std::{
    env,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

const READ_TIMEOUT: Duration = Duration::from_secs(2);
const USAGE: &str = "usage: vox-trigger <press|release|toggle>";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let action = match args.as_slice() {
        [only] if matches!(only.as_str(), "press" | "release" | "toggle") => only.clone(),
        [only] if only == "-h" || only == "--help" => {
            println!("{USAGE}");
            return ExitCode::from(0);
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };

    match exchange(&action) {
        Ok(true) => ExitCode::from(0),
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("vox-trigger: {e}");
            ExitCode::from(1)
        }
    }
}

/// Sends one hotkey request; returns true iff the host replied ok:true.
fn exchange(action: &str) -> Result<bool, String> {
    let request = format!(
        "{{\"id\":\"1\",\"command\":\"hotkey\",\"args\":{{\"action\":\"{action}\"}}}}\n"
    );
    let response_line = round_trip(&request)?;
    Ok(response_line.contains("\"ok\":true"))
}

#[cfg(unix)]
fn round_trip(request: &str) -> Result<String, String> {
    use std::os::unix::net::UnixStream;

    let socket = resolve_socket_path();
    let mut stream = UnixStream::connect(&socket)
        .map_err(|e| format!("connect to {} failed: {e}", socket.display()))?;
    stream
        .set_read_timeout(Some(READ_TIMEOUT))
        .map_err(|e| format!("set read timeout failed: {e}"))?;
    stream
        .set_write_timeout(Some(READ_TIMEOUT))
        .map_err(|e| format!("set write timeout failed: {e}"))?;
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("write request failed: {e}"))?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|e| format!("read response failed: {e}"))?;
    Ok(line)
}

#[cfg(windows)]
fn round_trip(request: &str) -> Result<String, String> {
    let socket = resolve_socket_path();
    let pipe_name = windows_pipe_name("ctl", Some(&socket));
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&pipe_name)
        .map_err(|e| format!("connect to {pipe_name} failed: {e}"))?;
    file.write_all(request.as_bytes())
        .map_err(|e| format!("write request failed: {e}"))?;
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|e| format!("read response failed: {e}"))?;
    Ok(line)
}

#[cfg(not(any(unix, windows)))]
fn round_trip(_request: &str) -> Result<String, String> {
    Err("vox.sock transport unsupported on this platform".to_string())
}

/// Std-only mirror of core `VoxPaths::resolve` + `resolve_runtime_dir`
/// (RULE-ARCH-08A): `$VOX_RUNTIME_DIR` wins; a non-default root gets its
/// own `<root>/run`; only the platform-default root may use the shared
/// `$XDG_RUNTIME_DIR/vox` dir on Linux; else `<root>/run`.
fn resolve_socket_path() -> PathBuf {
    if let Ok(dir) = env::var("VOX_RUNTIME_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("vox.sock");
        }
    }
    let root = match env::var("VOX_HOME") {
        Ok(value) => PathBuf::from(value),
        Err(_) => platform_default_root(),
    };
    let runtime_dir = if root != platform_default_root() {
        root.join("run")
    } else {
        resolve_default_runtime_dir(&root)
    };
    runtime_dir.join("vox.sock")
}

fn resolve_default_runtime_dir(root: &Path) -> PathBuf {
    #[cfg(target_os = "linux")]
    if let Ok(xdg) = env::var("XDG_RUNTIME_DIR") {
        if !xdg.is_empty() {
            return Path::new(&xdg).join("vox");
        }
    }
    root.join("run")
}

/// Std-only mirror of core `platform_default_root` (`dirs` equivalents).
fn platform_default_root() -> PathBuf {
    #[cfg(target_os = "linux")]
    {
        if let Ok(home) = env::var("HOME") {
            if !home.is_empty() {
                return PathBuf::from(home).join(".vox");
            }
        }
        if let Ok(data) = env::var("XDG_DATA_HOME") {
            if !data.is_empty() {
                return PathBuf::from(data).join("vox");
            }
        }
        current_dir_fallback()
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = env::var("HOME") {
            if !home.is_empty() {
                return PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("vox");
            }
        }
        current_dir_fallback()
    }
    #[cfg(windows)]
    {
        if let Ok(local) = env::var("LOCALAPPDATA") {
            if !local.is_empty() {
                return PathBuf::from(local).join("vox");
            }
        }
        if let Ok(home) = env::var("HOME") {
            if !home.is_empty() {
                return PathBuf::from(home).join(".vox");
            }
        }
        current_dir_fallback()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        if let Ok(home) = env::var("HOME") {
            if !home.is_empty() {
                return PathBuf::from(home).join(".vox");
            }
        }
        current_dir_fallback()
    }
}

fn current_dir_fallback() -> PathBuf {
    env::current_dir()
        .unwrap_or_default()
        .join(".vox")
}

/// Exact mirror of core `windows_pipe_name`: FNV-1a 32-bit over the
/// scoped path's lossy bytes, rendered as 8 lowercase hex chars.
#[cfg(windows)]
fn windows_pipe_name(name: &str, scoped_path: Option<&Path>) -> String {
    match scoped_path {
        None => format!(r"\\.\pipe\vox-{name}"),
        Some(p) => {
            let mut hash: u32 = 0x811c_9dc5;
            for byte in p.to_string_lossy().bytes() {
                hash ^= u32::from(byte);
                hash = hash.wrapping_mul(0x0100_0193);
            }
            format!(r"\\.\pipe\vox-{name}-{hash:08x}")
        }
    }
}
