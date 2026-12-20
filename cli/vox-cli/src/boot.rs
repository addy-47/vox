//! Shared Client boot for CLI subcommands that dispatch through
//! `CommandGateway` on local state (`models`, `session`).

use std::sync::Arc;

use vox_core::{
    core::{
        events::EventSink,
        runtime::{BootOverride, HostMode, RuntimeProfile, VoxPorts, VoxRuntime},
        state::AppState,
    },
    utils::paths::VoxPaths,
};

use crate::{
    ports::{CliAlertSink, CliHotkeyDriver},
    resolve_paths,
};

/// Boots Client+HeadlessTextAgent on a throwaway multi-thread runtime,
/// runs the closure against its state, then shuts the runtime down.
/// `context` prefixes boot diagnostics (for example `vox models`).
pub(crate) fn with_client_state<F>(
    context: &str,
    event_sink: Arc<dyn EventSink>,
    action: F,
) -> i32
where
    F: FnOnce(&tokio::runtime::Handle, &Arc<AppState>, &Arc<VoxPaths>) -> i32,
{
    let paths = resolve_paths();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            anstream::eprintln!("{context}: failed to build tokio runtime: {e}");
            return 1;
        }
    };
    let handle = runtime.handle().clone();
    let ports = VoxPorts {
        event_sink,
        alert_sink: Arc::new(CliAlertSink::new(Arc::clone(&paths))),
        hotkey_driver: Arc::new(CliHotkeyDriver::new()),
        runtime_handle: handle.clone(),
        paths: Arc::clone(&paths),
        dictation_surface: vox_core::core::runtime::DictationFeedbackSurface::OsCard,
    };
    let boot = handle.block_on(handle.spawn_blocking(move || {
        VoxRuntime::boot(
            RuntimeProfile::HeadlessTextAgent,
            HostMode::Client,
            ports,
            BootOverride::default(),
        )
    }));
    let vox_runtime = match boot {
        Ok(Ok(runtime)) => runtime,
        Ok(Err(e)) => {
            anstream::eprintln!("{context}: boot failed: {e}");
            return 1;
        }
        Err(e) => {
            anstream::eprintln!("{context}: boot task panicked: {e}");
            return 1;
        }
    };
    let state = Arc::clone(vox_runtime.state());
    let code = action(&handle, &state, &paths);
    handle.block_on(async move {
        let _ = tokio::task::spawn_blocking(move || vox_runtime.shutdown()).await;
    });
    code
}
