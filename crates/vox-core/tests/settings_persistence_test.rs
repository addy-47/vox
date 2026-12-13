//! ============================================================================
//! settings_persistence_test.rs — settings mutations are applied, persisted to disk, reloaded field-for-field, and recovered from corrupt config files
//! ============================================================================
//! Category  : Integration (Seam 15 — settings persistence)
//! Component : src/config/, src/core/settings.rs, src/ipc/settings/mutation.rs, src/utils/paths.rs
//! Binary    : settings_persistence_test
//! Prereqs   : none (isolated temporary VOX_HOME per test)
//! Run       : cargo nextest run --test settings_persistence_test --release --test-threads=1
//! ============================================================================

mod common;
#[path = "settings_persistence_test/file_fallback.rs"]
mod file_fallback;
#[path = "settings_persistence_test/mutation_patch.rs"]
mod mutation_patch;
#[path = "settings_persistence_test/policy_secrets.rs"]
mod policy_secrets;

use std::{fs, time::Duration};

use common::paths::TempPathsGuard;
use vox_core::{
    config::{
        apply_setting_mutation, apply_settings_patch_tree, build_settings_contract, classify_known,
        get_setting_reload_policy, is_secret_key, secret_keys, supported_keys_for_domain,
        SettingReloadPolicy, VoxSettings,
    },
    core::events::PipelineMode,
    pipeline::dictation::DictationOutputMode,
    services::vad::VadBackendOption,
};

