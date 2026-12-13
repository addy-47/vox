//! ============================================================================
//! tests/common/paths.rs — Path Resolution Helpers for Integration Tests
//! ============================================================================

use std::path::PathBuf;

use vox_lib::services::vad::{MODEL_DIR_VAD, MODEL_FILE_VAD, MODEL_FILE_VAD_SILERO};

use std::sync::Arc;

use vox_lib::utils::paths::{HostPathsConfig, VoxPaths};

/// Resolves owned paths from the host config derived from the environment
/// (`$VOX_HOME` else `~/.vox`). Replaces the deleted `paths::init()` +
/// `paths::get()` singleton pair: each call resolves fresh, exactly like
/// the old init-then-get sequence did at first use.
pub fn resolve_env_paths() -> Arc<VoxPaths> {
    Arc::new(VoxPaths::resolve(HostPathsConfig::from_env()))
}

/// Resolves owned paths for an explicit root directory.
pub fn resolve_root_paths(root: PathBuf) -> Arc<VoxPaths> {
    Arc::new(VoxPaths::resolve(HostPathsConfig::from_app_data_dir(root)))
}

/// Resolves path to a test asset in `tests/assets/` directory.
/// Self-containment rule: integration tests may ONLY use clips shipped in
/// `tests/assets/` (the 4 golden clips). No fallback outside `tests/` —
/// unknown files fail loudly here instead of silently resolving elsewhere.
pub fn get_asset_path(filename: &str) -> PathBuf {
    let candidates = [
        PathBuf::from("crates/vox-core/tests/assets").join(filename),
        PathBuf::from("../../crates/vox-core/tests/assets").join(filename),
    ];
    for c in &candidates {
        if c.exists() {
            return c.clone();
        }
    }
    panic!(
        "Test asset '{}' not found in candidate paths: {:?}",
        filename, candidates
    );
}

/// Resolves the test dictation history fixture path in `tests/assets/`.
pub fn get_dictation_fixture_path() -> PathBuf {
    get_asset_path(vox_lib::utils::paths::DICTATION_HISTORY_FILENAME)
}

/// Resolves the local Ten VAD model file path.
pub fn get_ten_vad_model_path() -> PathBuf {
    let models_dir = resolve_env_paths().models.clone();
    models_dir.join(MODEL_DIR_VAD).join(MODEL_FILE_VAD)
}

/// Resolves the local Silero VAD model file path.
pub fn get_silero_vad_model_path() -> PathBuf {
    let models_dir = resolve_env_paths().models.clone();
    models_dir.join(MODEL_DIR_VAD).join(MODEL_FILE_VAD_SILERO)
}

/// RAII guard owning the resolved `VoxPaths` for a temporary root directory
/// and isolated test database. The guard holds the owned paths value itself;
/// there is no process-global to restore on drop.
pub struct TempPathsGuard {
    _dir: tempfile::TempDir,
    prev_vox_home: Option<String>,
    paths: Arc<VoxPaths>,
}

impl TempPathsGuard {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("Failed to create temporary directory for test");
        let temp_path = dir.path().to_path_buf();

        // Prepare clean data/history/ directory for test dictation output
        let data_history_dir = temp_path.join("data").join("history");
        let _ = std::fs::create_dir_all(&data_history_dir);

        // Symlink models directory from real models if available to enable test fixtures
        if let Some(home) = dirs::home_dir() {
            let real_models = std::env::var("VOX_MODELS_DIR")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|_| home.join(".vox").join("models"));
            if real_models.exists() {
                let target_models = temp_path.join("models");
                #[cfg(unix)]
                let _ = std::os::unix::fs::symlink(&real_models, &target_models);
            }
        }

        let prev_vox_home = std::env::var("VOX_HOME").ok();
        std::env::set_var("VOX_HOME", &temp_path);
        let paths = resolve_root_paths(temp_path);
        let _ = paths.ensure_dirs();

        Self {
            _dir: dir,
            prev_vox_home,
            paths,
        }
    }

    /// Returns the path to the temporary directory managed by this guard.
    /// Use this to write test fixture files (e.g. export/import roundtrip paths).
    pub fn temp_dir(&self) -> std::path::PathBuf {
        self._dir.path().to_path_buf()
    }

    /// Returns the owned paths resolved for this guard's root. Pass this into
    /// ports/fixtures that need production paths instead of resolving again.
    pub fn paths(&self) -> Arc<VoxPaths> {
        Arc::clone(&self.paths)
    }

    /// Seeds dictation history fixture from `tests/assets/dictation.jsonl` into the sandbox.
    pub fn seed_dictation_history(&self) {
        let asset_dictation = get_dictation_fixture_path();
        if asset_dictation.exists() {
            let target_dictation = self
                .temp_dir()
                .join("data")
                .join("history")
                .join(vox_lib::utils::paths::DICTATION_HISTORY_FILENAME);
            let _ = std::fs::copy(&asset_dictation, &target_dictation);
        }
    }
}

impl Drop for TempPathsGuard {
    fn drop(&mut self) {
        if let Some(ref prev) = self.prev_vox_home {
            std::env::set_var("VOX_HOME", prev);
        } else {
            // DO NOT reset back to user default ~/.vox. Pointing VOX_HOME at
            // an isolated dummy sandbox prevents subsequent tests or async workers
            // from ever mutating the user's real ~/.vox directory via an
            // env-derived resolve.
            let dummy = std::env::temp_dir().join("vox_test_isolated_dead");
            std::env::set_var("VOX_HOME", dummy);
        }
    }
}

