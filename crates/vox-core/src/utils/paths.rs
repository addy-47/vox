use std::{
    env::{current_dir, var},
    fs::{create_dir_all, read_dir, remove_dir_all, remove_file, rename},
    io::Result,
    path::{Path, PathBuf},
};

pub const DB_FILENAME: &str = "vox.db";
pub const SETTINGS_FILENAME: &str = "settings.jsonc";
pub const PROVIDERS_FILENAME: &str = "providers.jsonc";
pub const AGENT_FILENAME: &str = "agent.jsonc";
pub const DICTATION_HISTORY_FILENAME: &str = "dictation.jsonl";
pub const ICON_FILENAME: &str = "vox.png";
/// The file the device's private key half lives in.
///
/// The key is never in the database: the database is exported and backed up.
/// On desktop this is `~/.vox/device.key`; on Android the root is the
/// app-private data directory, so the key is app-private storage.
pub const DEVICE_KEY_FILENAME: &str = "device.key";

/// Fully-resolved 6-tier filesystem layout for the Vox application.
#[derive(Clone, Debug)]
pub struct VoxPaths {
    pub root: PathBuf,
    pub config: PathBuf,
    pub settings: PathBuf,
    pub providers: PathBuf,
    pub agent: PathBuf,
    pub data: PathBuf,
    pub data_db: PathBuf,
    pub db: PathBuf,
    pub data_history: PathBuf,
    pub dictation_history: PathBuf,
    pub voices: PathBuf,
    pub models: PathBuf,
    pub cache: PathBuf,
    pub brain: PathBuf,
    pub temp: PathBuf,
    pub diagnostics: PathBuf,
    pub logs: PathBuf,
    pub crashes: PathBuf,
    pub run: PathBuf,
    pub runtime_dir: PathBuf,
    pub pid: PathBuf,
    pub socket: PathBuf,
    pub trigger_script: PathBuf,
    pub icon: PathBuf,
    pub device_key: PathBuf,
}

/// Host-supplied storage roots (RULE-ARCH-03.4). The shell builds one
/// config at boot (`from_env` on desktop, `from_app_data_dir` on Android)
/// and the core resolves it into an owned [`VoxPaths`].
#[derive(Debug, Clone)]
pub struct HostPathsConfig {
    pub root: PathBuf,
    pub runtime_dir: Option<PathBuf>,
}

impl HostPathsConfig {
    /// Desktop env-derived config: `$VOX_HOME` else `~/.vox` (with the
    /// existing local-data/current-dir fallbacks).
    ///
    /// **On Android this is not usable.** A NativeActivity process has no
    /// meaningful `$HOME`: `dirs::home_dir()` returns `/`, so the fallbacks
    /// resolve to `/.vox` and every write fails. Android shells must use
    /// [`Self::from_app_data_dir`] with the Tauri app-private directory.
    pub fn from_env() -> Self {
        let root = if let Ok(env_path) = var("VOX_HOME") {
            PathBuf::from(env_path)
        } else {
            #[cfg(target_os = "linux")]
            {
                if let Some(home) = dirs::home_dir() {
                    home.join(".vox")
                } else if let Some(data_dir) = dirs::data_local_dir() {
                    data_dir.join("vox")
                } else {
                    current_dir().unwrap_or_default().join(".vox")
                }
            }
            #[cfg(not(target_os = "linux"))]
            {
                if let Some(data_dir) = dirs::data_local_dir() {
                    data_dir.join("vox")
                } else if let Some(home) = dirs::home_dir() {
                    home.join(".vox")
                } else {
                    current_dir().unwrap_or_default().join(".vox")
                }
            }
        };
        Self {
            root,
            runtime_dir: None,
        }
    }

    /// Android app-private config. Callers pass
    /// `app.path().app_data_dir()`, which resolves through the Activity
    /// `Context` to `/data/user/0/<pkg>/files` — writable and private.
    pub fn from_app_data_dir(root: PathBuf) -> Self {
        Self {
            root,
            runtime_dir: None,
        }
    }
}

/// Resolves the runtime directory (socket/pid dir) per RULE-ARCH-08A:
/// `$VOX_RUNTIME_DIR` wins, then an explicitly configured `$VOX_HOME`
/// root (`<root>/run`), then the platform default (`$XDG_RUNTIME_DIR/vox`
/// on Linux, `<root>/run` elsewhere). Android always uses the sandbox
/// `<root>/run`.
pub fn resolve_runtime_dir(root: &Path) -> PathBuf {
    if cfg!(target_os = "android") {
        return root.join("run");
    }
    if let Ok(dir) = var("VOX_RUNTIME_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Ok(home) = var("VOX_HOME") {
        if Path::new(&home) == root {
            return root.join("run");
        }
    }
    #[cfg(target_os = "linux")]
    if let Ok(xdg) = var("XDG_RUNTIME_DIR") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("vox");
        }
    }
    root.join("run")
}

/// Deterministic Windows named-pipe name for a control endpoint
/// (`\\.\pipe\vox-<name>-<hash8>`), per RULE-ARCH-08A. Pure helper;
/// no Windows transport is built on it this phase.
#[cfg(windows)]
pub fn windows_pipe_name(name: &str) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in name.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!(r"\\.\pipe\vox-{}-{:08x}", name, hash)
}

impl VoxPaths {
    /// Resolves a host config into the full owned layout.
    pub fn resolve(config: HostPathsConfig) -> Self {
        let root = config.root;
        let runtime_dir = config
            .runtime_dir
            .unwrap_or_else(|| resolve_runtime_dir(&root));

        let config_dir = root.join("config");
        let settings = config_dir.join(SETTINGS_FILENAME);
        let providers = config_dir.join(PROVIDERS_FILENAME);
        let agent = config_dir.join(AGENT_FILENAME);

        let data = root.join("data");
        let data_db = data.join("db");
        let db = data_db.join(DB_FILENAME);
        let data_history = data.join("history");
        let dictation_history = data_history.join(DICTATION_HISTORY_FILENAME);
        let voices = data.join("voices");

        let models = if let Ok(env_models) = var("VOX_MODELS_DIR") {
            PathBuf::from(env_models)
        } else {
            root.join("models")
        };

        let cache = root.join("cache");
        let brain = root.join("brain");
        let temp = cache.join("temp");

        let diagnostics = root.join("diagnostics");
        let logs = diagnostics.join("logs");
        let crashes = diagnostics.join("crashes");

        let run = runtime_dir.clone();
        let socket = runtime_dir.join("vox.sock");
        let pid = runtime_dir.join("vox.pid");
        let trigger_script = run.join("bin").join("vox-trigger");
        let icon = cache.join(ICON_FILENAME);
        let device_key = root.join(DEVICE_KEY_FILENAME);

        Self {
            root,
            config: config_dir,
            settings,
            providers,
            agent,
            data,
            data_db,
            db,
            data_history,
            dictation_history,
            voices,
            models,
            cache,
            brain,
            temp,
            diagnostics,
            logs,
            crashes,
            run,
            runtime_dir,
            pid,
            socket,
            trigger_script,
            icon,
            device_key,
        }
    }

    /// Removes stale unix sockets from the runtime dir plus the legacy
    /// root `vox.sock`. Called only from Exclusive-mode boot (E4), after
    /// instance-lock acquisition; Client mode never sweeps.
    pub fn sweep_stale_sockets(&self) {
        if let Ok(entries) = read_dir(&self.runtime_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) == Some("sock") {
                    let _ = remove_file(&path);
                    log::debug!("[Storage] Swept stale socket {:?}", path);
                }
            }
        }
        let legacy_sock = self.root.join("vox.sock");
        if legacy_sock.exists() {
            let _ = remove_file(&legacy_sock);
            log::debug!("[Storage] Swept legacy root socket {:?}", legacy_sock);
        }
    }

    /// Ensures all required directories exist on disk with appropriate permissions.
    pub fn ensure_dirs(&self) -> Result<()> {
        create_dir_all(&self.root)?;
        create_dir_all(&self.config)?;
        create_dir_all(&self.data_db)?;
        create_dir_all(&self.data_history)?;
        create_dir_all(&self.voices)?;
        create_dir_all(&self.models)?;
        create_dir_all(&self.cache)?;
        create_dir_all(&self.brain)?;
        create_dir_all(self.brain.join("artifacts"))?;
        create_dir_all(&self.temp)?;
        create_dir_all(&self.logs)?;
        create_dir_all(&self.crashes)?;
        create_dir_all(&self.run)?;
        create_dir_all(&self.runtime_dir)?;
        create_dir_all(self.run.join("bin"))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.data_db, std::fs::Permissions::from_mode(0o700));
            let _ = std::fs::set_permissions(&self.run, std::fs::Permissions::from_mode(0o700));
            let _ = std::fs::set_permissions(&self.runtime_dir, std::fs::Permissions::from_mode(0o700));
            let _ = std::fs::set_permissions(&self.brain, std::fs::Permissions::from_mode(0o700));
        }

        #[cfg(target_os = "linux")]
        {
            if !self.icon.exists() {
                static VOX_ICON_BYTES: &[u8] =
                    include_bytes!("../../../../app/src-tauri/icons/128x128.png");
                let _ = std::fs::write(&self.icon, VOX_ICON_BYTES);
            }
        }

        Ok(())
    }

    pub fn models_dir(&self) -> PathBuf {
        self.models.clone()
    }

    pub fn db_path(&self) -> PathBuf {
        self.db.clone()
    }

    pub fn settings_path(&self) -> PathBuf {
        self.settings.clone()
    }

    pub fn providers_path(&self) -> PathBuf {
        self.providers.clone()
    }

    pub fn agent_path(&self) -> PathBuf {
        self.agent.clone()
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.cache.clone()
    }

    pub fn brain_dir(&self) -> PathBuf {
        self.brain.clone()
    }

    /// Returns the durable artifact directory for a session: `brain/artifacts/<session_id>/`.
    pub fn brain_artifacts_dir(&self, session_id: i64) -> PathBuf {
        self.brain_dir().join("artifacts").join(session_id.to_string())
    }

    pub fn tool_outputs_dir(&self) -> PathBuf {
        self.cache_dir().join("tool_outputs")
    }

    pub fn session_tool_outputs_dir(&self, session_id: i64) -> PathBuf {
        self.tool_outputs_dir().join(session_id.to_string())
    }

    pub fn tasks_dir(&self) -> PathBuf {
        self.cache_dir().join("tasks")
    }

    pub fn session_tasks_dir(&self, session_id: i64) -> PathBuf {
        self.tasks_dir().join(session_id.to_string())
    }

    pub fn task_log_path(&self, session_id: i64, task_id: &str) -> PathBuf {
        self.session_tasks_dir(session_id)
            .join(format!("{}.log", task_id))
    }

    pub fn data_dir(&self) -> PathBuf {
        self.data.clone()
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.logs.clone()
    }

    pub fn run_dir(&self) -> PathBuf {
        self.run.clone()
    }

    pub fn socket_path(&self) -> PathBuf {
        self.socket.clone()
    }

    /// The path of the device key file: `~/.vox/device.key` on desktop, and
    /// app-private storage on Android.
    pub fn device_key_path(&self) -> PathBuf {
        self.device_key.clone()
    }

    pub fn dictation_history_file(&self) -> PathBuf {
        self.dictation_history.clone()
    }

    pub fn voices_dir(&self) -> PathBuf {
        self.voices.clone()
    }

    /// Returns the absolute path to a specific model subdirectory.
    pub fn model_dir(&self, name: &str) -> PathBuf {
        self.models.join(name)
    }

    /// Returns the directory for a specific voice entry: `~/.vox/data/voices/{id}/`
    pub fn voice_dir(&self, id: &str) -> PathBuf {
        self.voices.join(id)
    }

    /// Returns the path string to the application notification icon, falling back to a standard
    /// desktop theme icon if unavailable.
    pub fn notification_icon(&self) -> String {
        #[cfg(target_os = "linux")]
        {
            if !self.icon.exists() {
                static VOX_ICON_BYTES: &[u8] =
                    include_bytes!("../../../../app/src-tauri/icons/128x128.png");
                let _ = std::fs::write(&self.icon, VOX_ICON_BYTES);
            }
        }
        if self.icon.exists() {
            return self.icon.to_string_lossy().to_string();
        }
        "dialog-information".to_string()
    }
}

/// Performs a one-way atomic migration of legacy root files into the 6-tier layout.
/// Enforces Zero Backward Compatibility (ZBC): moves files directly without symlinks.
pub fn migrate_legacy_layout(root: &Path) {
    let legacy_db = root.join(DB_FILENAME);
    let target_db_dir = root.join("data").join("db");
    let target_db = target_db_dir.join(DB_FILENAME);

    if legacy_db.exists() && create_dir_all(&target_db_dir).is_ok() {
        if !target_db.exists() {
            let _ = rename(&legacy_db, &target_db);
            let legacy_wal = root.join("vox.db-wal");
            if legacy_wal.exists() {
                let _ = rename(&legacy_wal, target_db_dir.join("vox.db-wal"));
            }
            let legacy_log = root.join("vox.db-log");
            if legacy_log.exists() {
                let _ = rename(&legacy_log, target_db_dir.join("vox.db-log"));
            }
            log::info!("[Storage] Migrated legacy vox.db to data/db/vox.db");
        } else {
            let _ = remove_file(&legacy_db);
            let legacy_wal = root.join("vox.db-wal");
            if legacy_wal.exists() {
                let _ = remove_file(&legacy_wal);
            }
            let legacy_log = root.join("vox.db-log");
            if legacy_log.exists() {
                let _ = remove_file(&legacy_log);
            }
            log::info!("[Storage] Swept stale legacy vox.db and wal/log from root");
        }
    }

    // Debris sweep: clean up stale *.tmp and *.corrupt.* files in config/
    let target_config_dir = root.join("config");
    if let Ok(entries) = read_dir(&target_config_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if let Some(name) = path.file_name().and_then(|f| f.to_str()) {
                if name.ends_with(".tmp") || name.contains(".corrupt.") {
                    let _ = remove_file(&path);
                    log::debug!("[Storage] Swept stale config debris: {:?}", path);
                }
            }
        }
    }

    let legacy_history = root.join("cache").join("dictation_history.jsonl");
    let target_history_dir = root.join("data").join("history");
    let target_history = target_history_dir.join(DICTATION_HISTORY_FILENAME);

    if legacy_history.exists() && create_dir_all(&target_history_dir).is_ok() {
        if !target_history.exists() {
            let _ = rename(&legacy_history, &target_history);
            log::info!("[Storage] Migrated dictation history to data/history/dictation.jsonl");
        } else {
            let _ = remove_file(&legacy_history);
        }
    }

    let legacy_crashes = root.join("crash_reports");
    let target_crashes = root.join("diagnostics").join("crashes");
    if legacy_crashes.exists() && create_dir_all(&target_crashes).is_ok() {
        if let Ok(entries) = read_dir(&legacy_crashes) {
            for entry in entries.flatten() {
                let dest = target_crashes.join(entry.file_name());
                let _ = rename(entry.path(), dest);
            }
        }
        let _ = remove_dir_all(&legacy_crashes);
        log::info!("[Storage] Migrated crash reports to diagnostics/crashes");
    }

    let legacy_logs = root.join("logs");
    let target_logs = root.join("diagnostics").join("logs");
    if legacy_logs.exists() && !target_logs.exists() {
        let _ = create_dir_all(root.join("diagnostics"));
        let _ = rename(&legacy_logs, &target_logs);
        log::info!("[Storage] Migrated logs to diagnostics/logs");
    }

    let legacy_bin = root.join("bin");
    let legacy_trigger = legacy_bin.join("vox-trigger");
    let target_run_bin = root.join("run").join("bin");
    let target_trigger = target_run_bin.join("vox-trigger");

    if legacy_trigger.exists() && create_dir_all(&target_run_bin).is_ok() {
        let _ = rename(&legacy_trigger, &target_trigger);
        let _ = remove_dir_all(&legacy_bin);
        log::info!("[Storage] Migrated vox-trigger to run/bin/vox-trigger");
    }

    let legacy_icons = root.join("icons");
    let legacy_icon_file = legacy_icons.join("vox.png");
    let target_icon = root.join("cache").join("vox.png");
    if legacy_icon_file.exists() && !target_icon.exists() {
        let _ = rename(&legacy_icon_file, &target_icon);
        let _ = remove_dir_all(&legacy_icons);
        log::info!("[Storage] Migrated vox.png to cache/vox.png");
    }
    let legacy_cache_icons = root.join("cache").join("icons");
    if legacy_cache_icons.exists() {
        let nested_icon = legacy_cache_icons.join("vox.png");
        if nested_icon.exists() && !target_icon.exists() {
            let _ = rename(&nested_icon, &target_icon);
        }
        let _ = remove_dir_all(&legacy_cache_icons);
    }

    let legacy_lib = root.join("lib");
    if legacy_lib.exists() {
        let _ = remove_dir_all(&legacy_lib);
        log::info!("[Storage] Cleaned abandoned legacy lib directory");
    }
}

