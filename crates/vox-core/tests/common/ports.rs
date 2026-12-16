//! ============================================================================
//! tests/common/ports.rs — Single-sourced mock host ports (TestPorts trio)
//! ============================================================================
//!
//! Path-included as `harness::ports` by BOTH test commons (vox-core native,
//! shell via #[path]); each harness re-exports the trio so existing
//! `common::harness::{TestPorts, make_test_ports, test_runtime_handle}`
//! call sites are unchanged. The mock sink/driver types themselves stay in
//! each tree's harness.rs (the shell copy carries the shell_app Rig);
//! this module reaches them via `super::`.

use std::sync::Arc;

use vox_core::core::{
    events::{AlertSink, EventSink, HotkeyDriver},
    runtime::{DictationFeedbackSurface, VoxPorts, VoxRuntime},
};

use super::{MockAlertSink, MockEventSink, MockHotkeyDriver};

/// Shared multi-thread test runtime. The handle handed to `AppState` must
/// stay valid for the whole test, so the runtime is leaked for the process
/// lifetime instead of being rebuilt (and dropped) per fixture.
pub fn test_runtime_handle() -> tokio::runtime::Handle {
    static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("Failed to build shared test runtime")
        })
        .handle()
        .clone()
}

/// The mock host ports handed to `VoxRuntime::boot` by every core-bound
/// fixture. After boot the returned `VoxRuntime` is stored here so it stays
/// alive for the whole test scope and drops before the `TempPathsGuard`
/// (locals drop in reverse declaration order at scope end).
pub struct TestPorts {
    pub event_sink: Arc<MockEventSink>,
    pub alert_sink: Arc<MockAlertSink>,
    pub hotkey_driver: Arc<MockHotkeyDriver>,
    pub runtime_handle: tokio::runtime::Handle,
    pub runtime: Option<VoxRuntime>,
    pub dictation_surface: DictationFeedbackSurface,
}

impl TestPorts {
    pub fn new() -> Self {
        Self::new_with_surface(DictationFeedbackSurface::OsCard)
    }

    pub fn new_with_surface(dictation_surface: DictationFeedbackSurface) -> Self {
        Self {
            event_sink: Arc::new(MockEventSink::new()),
            alert_sink: Arc::new(MockAlertSink::new()),
            hotkey_driver: Arc::new(MockHotkeyDriver::new()),
            runtime_handle: test_runtime_handle(),
            runtime: None,
            dictation_surface,
        }
    }

    /// Builds the production `VoxPorts` value from these test doubles.
    pub fn to_vox_ports(&self, paths: Arc<vox_core::utils::paths::VoxPaths>) -> VoxPorts {
        VoxPorts {
            event_sink: Arc::clone(&self.event_sink) as Arc<dyn EventSink>,
            alert_sink: Arc::clone(&self.alert_sink) as Arc<dyn AlertSink>,
            runtime_handle: self.runtime_handle.clone(),
            hotkey_driver: Arc::clone(&self.hotkey_driver) as Arc<dyn HotkeyDriver>,
            paths,
            dictation_surface: self.dictation_surface,
        }
    }
}

impl Default for TestPorts {
    fn default() -> Self {
        Self::new()
    }
}

/// Mock-ports factory for core-bound fixtures: fresh capturing/recording
/// doubles on the shared test runtime. Replaces the deleted
/// `get_test_app_handle()` MockRuntime fixture.
pub fn make_test_ports() -> TestPorts {
    TestPorts::new()
}
