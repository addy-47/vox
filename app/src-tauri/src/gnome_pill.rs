//! Unix-socket bridge to the bundled GNOME Shell pill extension.
//!
//! The shell owns a `halo.sock` UDS listener in the runtime directory. The
//! extension connects as a client and renders native Clutter frames; this
//! bridge forwards dictation feedback plus gated mic-level frames (~20 Hz,
//! suppressed once tail text is active) as newline-delimited JSON.

/// Resolves (background, accent) hex colors for the current theme mode.
pub fn resolve_theme_colors(
    theme: &str,
    dark_bg: &str,
    light_bg: &str,
    dark_accent: &str,
    light_accent: &str,
) -> (String, String) {
    if theme.to_lowercase().contains("light") {
        (light_bg.to_string(), light_accent.to_string())
    } else {
        (dark_bg.to_string(), dark_accent.to_string())
    }
}

#[cfg(desktop)]
mod desktop {
    #[cfg(target_os = "linux")]
    pub use linux_impl::{socket_path, PillBridge, PillCommand};

    #[cfg(target_os = "linux")]
    mod linux_impl {
        use std::{
            io::{BufRead, BufReader, Write},
            os::unix::{fs::PermissionsExt, net::UnixListener},
            path::PathBuf,
            sync::{
                atomic::{AtomicBool, Ordering},
                mpsc, Arc, Mutex,
            },
            time::{Duration, Instant},
        };

        use vox_core::{
            core::events::{DictationFeedbackPayload, DictationFeedbackPhase},
            utils::paths::HALO_SOCKET_FILENAME,
        };

        const LEVEL_MIN_INTERVAL: Duration = Duration::from_millis(33);

        /// Inbound commands sent by the GNOME Shell extension over `halo.sock`.
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum PillCommand {
            MicStart,
            MicStop,
            ClosePill,
            CopyText(String),
        }

        struct BridgeState {
            last_level_at: Instant,
            last_was_zero: bool,
        }

        /// Forwards pill frames to the connected GNOME Shell extension.
        pub struct PillBridge {
            tx: mpsc::Sender<String>,
            state: Arc<Mutex<BridgeState>>,
            connected: Arc<AtomicBool>,
            theme: Arc<Mutex<(String, String)>>,
        }

        /// Resolves the UDS path: `VOX_HALO_SOCK` override, else
        /// `$XDG_RUNTIME_DIR/vox/halo.sock`, else `~/.vox/run/halo.sock`.
        pub fn socket_path() -> PathBuf {
            if let Ok(override_path) = std::env::var("VOX_HALO_SOCK") {
                if !override_path.is_empty() {
                    return PathBuf::from(override_path);
                }
            }
            if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR") {
                if !runtime_dir.is_empty() {
                    return PathBuf::from(runtime_dir)
                        .join("vox")
                        .join(HALO_SOCKET_FILENAME);
                }
            }
            let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
            PathBuf::from(home)
                .join(".vox/run")
                .join(HALO_SOCKET_FILENAME)
        }

        impl PillBridge {
            /// Binds the listener and spawns the writer thread. Returns
            /// `None` when the socket cannot be bound.
            pub fn start() -> Option<Arc<Self>> {
                Self::start_with_handler(Arc::new(|_| {}))
            }

            /// Binds the listener with an inbound command handler for two-way
            /// `halo.sock` control (`mic_start`, `mic_stop`, `close`, `copy`).
            pub fn start_with_handler(
                on_command: Arc<dyn Fn(PillCommand) + Send + Sync>,
            ) -> Option<Arc<Self>> {
                let path = socket_path();
                if let Some(parent) = path.parent() {
                    if std::fs::create_dir_all(parent).is_err() {
                        return None;
                    }
                    let _ =
                        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
                }
                let _ = std::fs::remove_file(&path);
                let listener = UnixListener::bind(&path).ok()?;
                let (tx, rx) = mpsc::channel::<String>();
                let connected = Arc::new(AtomicBool::new(false));
                let connected_writer = Arc::clone(&connected);
                std::thread::Builder::new()
                    .name("vox-halo-bridge".to_string())
                    .spawn(move || {
                        loop {
                            // Drop anything queued while no client was
                            // connected: stale frames must never replay
                            // into a fresh extension session.
                            while rx.try_recv().is_ok() {}
                            let Ok((mut stream, _)) = listener.accept() else {
                                continue;
                            };
                            connected_writer.store(true, Ordering::Relaxed);
                            if let Ok(read_stream) = stream.try_clone() {
                                let handler = Arc::clone(&on_command);
                                let _ = std::thread::Builder::new()
                                    .name("vox-halo-reader".to_string())
                                    .spawn(move || {
                                        let reader = BufReader::new(read_stream);
                                        for line in reader.lines().map_while(Result::ok) {
                                            if let Some(cmd) = parse_pill_command(&line) {
                                                handler(cmd);
                                            }
                                        }
                                    });
                            }
                            let mut disconnected = false;
                            while let Ok(line) = rx.recv() {
                                if stream.write_all(line.as_bytes()).is_err()
                                    || stream.write_all(b"\n").is_err()
                                {
                                    disconnected = true;
                                    break;
                                }
                            }
                            connected_writer.store(false, Ordering::Relaxed);
                            if !disconnected {
                                // All senders dropped; the bridge is gone.
                                break;
                            }
                            // Client went away; keep accepting the next one.
                        }
                    })
                    .ok()?;
                Some(Arc::new(Self {
                    tx,
                    state: Arc::new(Mutex::new(BridgeState {
                        last_level_at: Instant::now() - LEVEL_MIN_INTERVAL,
                        last_was_zero: false,
                    })),
                    connected,
                    theme: Arc::new(Mutex::new(("#131315".to_string(), "#00dbe9".to_string()))),
                }))
            }

            /// True only while a GNOME Shell extension client is connected.
            pub fn is_connected(&self) -> bool {
                self.connected.load(Ordering::Relaxed)
            }

            fn send(&self, value: serde_json::Value) {
                if !self.connected.load(Ordering::Relaxed) {
                    return;
                }
                let _ = self.tx.send(value.to_string());
            }

            fn theme_frame(&self) -> serde_json::Value {
                let (background, accent) = self
                    .theme
                    .lock()
                    .map(|theme| theme.clone())
                    .unwrap_or_else(|_| ("#131315".to_string(), "#00dbe9".to_string()));
                serde_json::json!({
                    "background": background,
                    "accent": accent,
                })
            }

            /// Updates the pill theme colors and pushes them to the extension.
            pub fn set_theme(&self, background: String, accent: String) {
                if let Ok(mut theme) = self.theme.lock() {
                    *theme = (background, accent);
                }
                self.send(serde_json::json!({"theme": self.theme_frame()}));
            }

            /// Toggles the expanded pill panel in the extension.
            pub fn set_expanded(&self, expanded: bool) {
                self.send(serde_json::json!({"expanded": expanded}));
            }

            /// Shows the pill with the silent energy meter (session start).
            pub fn show(&self) {
                self.send(serde_json::json!({
                    "visible": true,
                    "phase": "listening",
                    "theme": self.theme_frame(),
                }));
            }

            /// Hides the pill immediately (unless a brief terminal flash is active).
            pub fn hide(&self) {
                self.send(serde_json::json!({
                    "visible": false,
                    "phase": "idle",
                }));
            }

            /// Forwards one canonical dictation-feedback payload.
            pub fn feedback(&self, payload: &DictationFeedbackPayload) {
                let phase = match payload.phase {
                    DictationFeedbackPhase::Listening => "listening",
                    DictationFeedbackPhase::Speaking => "speaking",
                    DictationFeedbackPhase::Finalizing => "finalizing",
                    DictationFeedbackPhase::Idle => "idle",
                };
                let visible =
                    payload.phase != DictationFeedbackPhase::Idle || payload.terminal.is_some();
                self.send(serde_json::json!({
                    "visible": visible,
                    "phase": phase,
                    "tailText": payload.tail_text,
                    "terminal": payload.terminal,
                }));
            }

            /// Forwards 3-band mic-energy levels at ~30 Hz for GPU bar scaling.
            pub fn level(&self, energy: f32, low: f32, mid: f32, high: f32) {
                let is_zero = energy <= 0.001 && low <= 0.001 && mid <= 0.001 && high <= 0.001;
                {
                    let mut state = match self.state.lock() {
                        Ok(state) => state,
                        Err(_) => return,
                    };
                    if state.last_level_at.elapsed() < LEVEL_MIN_INTERVAL {
                        return;
                    }
                    if is_zero && state.last_was_zero {
                        return;
                    }
                    state.last_level_at = Instant::now();
                    state.last_was_zero = is_zero;
                }
                let round3 = |v: f32| (v.clamp(0.0, 1.0) * 1000.0).round() / 1000.0;
                self.send(serde_json::json!({
                    "b": [round3(low), round3(mid), round3(high), round3(energy)],
                }));
            }
        }

        fn parse_pill_command(line: &str) -> Option<PillCommand> {
            let value: serde_json::Value = serde_json::from_str(line).ok()?;
            match value.get("cmd")?.as_str()? {
                "mic_start" => Some(PillCommand::MicStart),
                "mic_stop" => Some(PillCommand::MicStop),
                "close" => Some(PillCommand::ClosePill),
                "copy" => {
                    let text = value.get("text")?.as_str()?.to_string();
                    Some(PillCommand::CopyText(text))
                }
                _ => None,
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    mod stub_impl {
        use std::{path::PathBuf, sync::Arc};

        use vox_core::core::events::DictationFeedbackPayload;

        /// No-op bridge on non-Linux desktops (the webview pill renders there).
        pub struct PillBridge {
            _private: (),
        }

        pub fn socket_path() -> PathBuf {
            PathBuf::new()
        }

        impl PillBridge {
            pub fn start() -> Option<Arc<Self>> {
                None
            }

            pub fn is_connected(&self) -> bool {
                false
            }

            pub fn show(&self) {}
            pub fn hide(&self) {}
            pub fn feedback(&self, _payload: &DictationFeedbackPayload) {}
            pub fn level(&self, _energy: f32, _low: f32, _mid: f32, _high: f32) {}
            pub fn set_theme(&self, _background: String, _accent: String) {}
            pub fn set_expanded(&self, _expanded: bool) {}
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub use stub_impl::{socket_path, PillBridge};
}

#[cfg(desktop)]
pub use desktop::*;

#[cfg(not(desktop))]
mod stub {
    use std::{path::PathBuf, sync::Arc};

    pub struct PillBridge {
        _private: (),
    }

    pub fn socket_path() -> PathBuf {
        PathBuf::new()
    }

    impl PillBridge {
        pub fn start() -> Option<Arc<Self>> {
            None
        }

        pub fn is_connected(&self) -> bool {
            false
        }

        pub fn show(&self) {}
        pub fn hide(&self) {}
        pub fn feedback(&self, _payload: &vox_core::core::events::DictationFeedbackPayload) {}
        pub fn level(&self, _energy: f32, _low: f32, _mid: f32, _high: f32) {}
        pub fn set_theme(&self, _background: String, _accent: String) {}
        pub fn set_expanded(&self, _expanded: bool) {}
    }
}

#[cfg(not(desktop))]
pub use stub::*;
