//! ============================================================================
//! tests/common/paths.rs — Path Resolution Helpers for Integration Tests
//! ============================================================================

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use vox_core::{
    services::{
        llm::{GEMMA_MODEL_DIR, GEMMA_MODEL_FILE, QWEN_MODEL_DIR, QWEN_MODEL_FILE},
        stt::{NEMOTRON_MODEL_DIR, QWEN_ASR_MODEL_DIR},
        tts::{CHATTERBOX_MODEL_DIR, KOKORO_MODEL_DIR, SUPERTONIC_MODEL_DIR},
        vad::{MODEL_DIR_VAD, MODEL_FILE_VAD, MODEL_FILE_VAD_SILERO},
    },
    utils::paths::{HostPathsConfig, VoxPaths},
};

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

/// Panics when `path` resolves outside `paths.root`.
///
/// Call this before writing model fixtures. A test root may symlink the real
/// models tree (see [`TempPathsGuard`]); a lexical check is not enough, so the
/// nearest existing ancestor is canonicalized before comparison.
pub fn assert_within_test_root(paths: &VoxPaths, path: &Path) {
    fn resolve(path: &Path) -> PathBuf {
        if let Ok(canonical) = path.canonicalize() {
            return canonical;
        }
        path.parent()
            .and_then(|parent| parent.canonicalize().ok())
            .map(|parent| parent.join(path.file_name().unwrap_or_default()))
            .unwrap_or_else(|| path.to_path_buf())
    }

    let resolved = resolve(path);
    let root = resolve(&paths.root);
    assert!(
        resolved.starts_with(&root),
        "refusing to write {} outside the test root {}",
        resolved.display(),
        root.display()
    );
}

/// Resolves path to a test asset in `tests/assets/` directory.
/// Self-containment rule: integration tests may ONLY use clips shipped in
/// `tests/assets/` (the 4 golden clips). No fallback outside `tests/` —
/// unknown files fail loudly here instead of silently resolving elsewhere.
pub fn get_asset_path(filename: &str) -> PathBuf {
    let candidates = [
        PathBuf::from("tests/assets").join(filename),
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
    get_asset_path(vox_core::utils::paths::DICTATION_HISTORY_FILENAME)
}

/// Resolves the local Nemotron STT model directory.
pub fn get_nemotron_model_dir() -> PathBuf {
    let models_dir = resolve_env_paths().models.clone();
    let nemotron_dir = models_dir.join(NEMOTRON_MODEL_DIR);
    assert!(
        nemotron_dir.exists(),
        "Nemotron model directory does not exist at {:?}",
        nemotron_dir
    );
    nemotron_dir
}

/// Resolves the local Qwen ASR model directory.
pub fn get_qwen_asr_model_dir() -> PathBuf {
    let models_dir = resolve_env_paths().models.clone();
    models_dir.join(QWEN_ASR_MODEL_DIR)
}

/// Resolves the local Supertonic TTS model directory.
pub fn get_supertonic_model_dir() -> PathBuf {
    let models_dir = resolve_env_paths().models.clone();
    let supertonic_dir = models_dir.join(SUPERTONIC_MODEL_DIR);
    assert!(
        supertonic_dir.exists(),
        "Supertonic model directory does not exist at {:?}",
        supertonic_dir
    );
    supertonic_dir
}

/// Resolves the local Kokoro TTS model directory.
pub fn get_kokoro_model_dir() -> PathBuf {
    let models_dir = resolve_env_paths().models.clone();
    let kokoro_dir = models_dir.join(KOKORO_MODEL_DIR);
    assert!(
        kokoro_dir.exists(),
        "Kokoro model directory does not exist at {:?}",
        kokoro_dir
    );
    kokoro_dir
}

/// Resolves the local Chatterbox TTS model directory.
pub fn get_chatterbox_model_dir() -> PathBuf {
    let models_dir = resolve_env_paths().models.clone();
    models_dir.join(CHATTERBOX_MODEL_DIR)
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

/// Resolves the local Qwen LLM model path.
pub fn get_qwen_model_path() -> PathBuf {
    let models_dir = resolve_env_paths().models.clone();
    models_dir.join(QWEN_MODEL_DIR).join(QWEN_MODEL_FILE)
}

/// Resolves the local Gemma LLM model path.
pub fn get_gemma_model_path() -> PathBuf {
    let models_dir = resolve_env_paths().models.clone();
    models_dir.join(GEMMA_MODEL_DIR).join(GEMMA_MODEL_FILE)
}

/// Resolves a dataset file under `crates/vox-core/tests/assets/datasets/` from
/// any test working directory (workspace root, crate root, or `app/src-tauri/`).
pub fn find_dataset_file(relative: &str) -> PathBuf {
    let clean_relative = relative.strip_prefix("100-turns/").unwrap_or(relative);
    let candidates = [
        PathBuf::from("crates/vox-core/tests/assets/datasets").join(relative),
        PathBuf::from("tests/assets/datasets").join(relative),
        PathBuf::from("../../crates/vox-core/tests/assets/datasets").join(relative),
        PathBuf::from("../crates/vox-core/tests/assets/datasets").join(relative),
        PathBuf::from("crates/vox-core/tests/assets/datasets/legacy").join(clean_relative),
        PathBuf::from("tests/assets/datasets/legacy").join(clean_relative),
        PathBuf::from("../../crates/vox-core/tests/assets/datasets/legacy").join(clean_relative),
        PathBuf::from("../crates/vox-core/tests/assets/datasets/legacy").join(clean_relative),
    ];
    candidates
        .into_iter()
        .find(|p| p.exists())
        .unwrap_or_else(|| {
            panic!(
                "Dataset file '{}' not found under crates/vox-core/tests/assets/datasets.",
                relative
            )
        })
}

/// Reads and parses a JSON dataset file under `crates/vox-core/tests/assets/datasets/`.
pub fn load_json_dataset<T>(relative: &str) -> T
where
    T: serde::de::DeserializeOwned,
{
    let path = find_dataset_file(relative);
    let content = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("Failed to read dataset {}: {}", path.display(), e));
    serde_json::from_str(&content)
        .unwrap_or_else(|e| panic!("Failed to parse dataset {}: {}", path.display(), e))
}

/// RAII guard owning the resolved `VoxPaths` for a temporary root directory
/// and isolated test database. The guard holds the owned paths value itself;
/// there is no process-global to restore on drop.
///
/// The real models tree is symlinked into the temp root for read access. A
/// test that writes model fixtures must call
/// [`assert_within_test_root`] first, or it can mutate the user's real models.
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
                .join(vox_core::utils::paths::DICTATION_HISTORY_FILENAME);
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

/// Resolves an API key from system environment variables or candidate `temp/.env` paths.
pub fn load_api_key_from_env(key_name: &str) -> Option<String> {
    if let Ok(k) = std::env::var(key_name) {
        let trimmed = k.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    let candidates = [
        PathBuf::from("temp/.env"),
        PathBuf::from("../../temp/.env"),
        PathBuf::from("../temp/.env"),
        PathBuf::from("/home/addy/projects/apps/vox/temp/.env"),
    ];
    for p in &candidates {
        if let Ok(content) = std::fs::read_to_string(p) {
            let prefix = format!("{}=", key_name);
            for line in content.lines() {
                if let Some(rest) = line.strip_prefix(&prefix) {
                    let val = rest.trim();
                    if !val.is_empty() {
                        return Some(val.to_string());
                    }
                }
            }
        }
    }
    None
}
