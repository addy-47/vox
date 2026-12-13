//! ============================================================================
//! tests/common/mod.rs — Shared Test Harness and Infrastructure Modules
//! ============================================================================
//!
//! Shell-only remainder (Phase 15 B4): pure test support migrated to
//! `crates/vox-core/tests/common/`. What stays here is what the shell-bound
//! binaries (`harness_loop_test`, `remote_connection_test`) actually use.

#![allow(dead_code)]

pub mod audio;
pub mod harness;
pub mod log_capture;
pub mod paths;

pub const ASSET_SUPERTONIC_01_EN_FILENAME: &str = "supertonic_01_en_briefing.wav";
