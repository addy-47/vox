//! ============================================================================
//! tests/common/mod.rs — Shared Test Harness and Infrastructure Modules
//! ============================================================================
//!
//! Shell-only remainder (Phase 15 B4): pure test support is single-sourced
//! from `crates/vox-core/tests/common/` via #[path] inclusion (paths and
//! harness::ports). What stays local is what the shell-bound binaries
//! (`ipc_command_registration_test`, shell-retained `remote_connection_test`
//! fanout subtest) actually use. The audio helpers are no longer included:
//! their last consumer (`harness_loop_test`) moved to vox-core tests.

#![allow(dead_code)]

pub mod harness;
pub mod log_capture;
#[path = "../../../../crates/vox-core/tests/common/paths.rs"]
pub mod paths;

pub const ASSET_SUPERTONIC_01_EN_FILENAME: &str = "supertonic_01_en_briefing.wav";
