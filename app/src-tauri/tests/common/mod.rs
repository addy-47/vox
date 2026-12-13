//! ============================================================================
//! tests/common/mod.rs — Shared Test Harness and Infrastructure Modules
//! ============================================================================
//!
//! Shell-only remainder (Phase 15 B4): pure test support is single-sourced
//! from `crates/vox-core/tests/common/` via #[path] inclusion (paths, audio,
//! and harness::ports). What stays local is what the shell-bound binaries
//! (`harness_loop_test`, `remote_connection_test`) actually use.

#![allow(dead_code)]

#[path = "../../../../crates/vox-core/tests/common/audio.rs"]
pub mod audio;
pub mod harness;
pub mod log_capture;
#[path = "../../../../crates/vox-core/tests/common/paths.rs"]
pub mod paths;

pub const ASSET_SUPERTONIC_01_EN_FILENAME: &str = "supertonic_01_en_briefing.wav";
