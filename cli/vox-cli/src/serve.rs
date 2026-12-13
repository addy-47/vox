//! `vox serve`: foreground Exclusive VoiceHost with ephemeral dictation
//! override, RULE-CLI-07/08 gates, and graceful signal/RPC teardown.

use std::sync::Arc;

use vox_core::{
    config::VoxSettings,
    core::{
        events::{AlertSink, Severity, TransientAlert},
        runtime::{BootError, BootOverride, HostMode, RuntimeProfile, VoxPorts, VoxRuntime},
    },
    pipeline::dictation::{DictationInteractionMode, DictationOutputMode},
    setup::{check_dictation_models, DictationModelsCheck},
};

use crate::{
    ports::{CliAlertSink, CliEventSink, CliHotkeyDriver},
    resolve_paths, ModeArg, OutputArg, ServeArgs,
};

pub fn run(args: &ServeArgs) -> i32 {
    let paths = resolve_paths();
    let settings = VoxSettings::load(&paths);
    let alert_sink = CliAlertSink;

    let mode_flag = args.mode.map(DictationInteractionMode::from);
    let output_flag = args.output.map(DictationOutputMode::from);

    // RULE-CLI-07: settings Tray output has no HUD headless — warn and
    // route effectively to Clipboard unless --output overrides.
    let mut effective_output = output_flag;
    if output_flag.is_none() && settings.dictation.output_mode == DictationOutputMode::Tray {
        let message = "dictation output is Tray, which has no headless surface; routing transcripts to Clipboard for this run";
        anstream::eprintln!("vox serve: warning: {message}");
        alert_sink.deliver_transient(&TransientAlert {
            title: "Dictation output fallback",
            message,
            severity: Severity::Warning,
            duration_ms: Some(5000),
        });
        effective_output = Some(DictationOutputMode::Clipboard);
    }

    let flags_present = args.mode.is_some() || args.output.is_some();
    if !settings.dictation.enabled && !flags_present {
        anstream::eprintln!(
            "vox serve: warning: dictation is disabled in settings; serving idle \
             (pass --mode or --output to arm dictation for this run)"
        );
    }

    let mut boot_override = BootOverride::default();
    if flags_present {
        boot_override.dictation_arm = Some(true);
    }
    boot_override.dictation_interaction_mode = mode_flag;
    boot_override.dictation_output_mode = effective_output;

    let armed = boot_override
        .dictation_arm
        .unwrap_or(settings.dictation.enabled);
    if armed {
        // RULE-CLI-08 fail-closed gate, checked pre-boot so no lock is taken.
        match check_dictation_models(&paths) {
            DictationModelsCheck::Ready => {}
            check => {
                if args.auto_setup {
                    anstream::eprintln!(
                        "vox serve: warning: dictation models missing ({check:?}); \
                         continuing due to --auto-setup (run `vox models pull <id>`)"
                    );
                } else {
                    anstream::eprintln!(
                        "vox serve: dictation models missing ({check:?}); run `vox models pull <id>` first (see `vox models list`)"
                    );
                    return 4;
                }
            }
        }
    }

    let stdout_transcripts = effective_output.unwrap_or(settings.dictation.output_mode)
        == DictationOutputMode::Stdout;

    // The Runtime binding must outlive boot + wait + shutdown: dropping
    // it starts runtime shutdown and cancels the spawn_blocking boot.
    let tokio_runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            anstream::eprintln!("vox serve: failed to build tokio runtime: {e}");
            return 1;
        }
    };
    let runtime_handle = tokio_runtime.handle().clone();

    let ports = VoxPorts {
        event_sink: Arc::new(CliEventSink::new(stdout_transcripts)),
        alert_sink: Arc::new(CliAlertSink),
        hotkey_driver: Arc::new(CliHotkeyDriver::new()),
        runtime_handle: runtime_handle.clone(),
        paths: Arc::clone(&paths),
    };
    let boot_result = runtime_handle.block_on(
        runtime_handle.spawn_blocking(move || {
            VoxRuntime::boot(
                RuntimeProfile::VoiceHost,
                HostMode::Exclusive,
                ports,
                boot_override,
            )
        }),
    );
    let runtime = match boot_result {
        Ok(Ok(runtime)) => runtime,
        Ok(Err(BootError::ExclusiveLockHeld(lock_path))) => {
            anstream::eprintln!(
                "vox serve: another Vox host already holds the lock ({}); exiting",
                lock_path.display()
            );
            return 3;
        }
        Ok(Err(e)) => {
            anstream::eprintln!("vox serve: runtime boot failed: {e}");
            return 1;
        }
        Err(e) => {
            anstream::eprintln!("vox serve: runtime boot task panicked: {e}");
            return 1;
        }
    };

    install_sibling_trigger(&paths);

    // The core fires `notify_one`, which stores a permit, so a shutdown
    // RPC landing between server bind and this registration is not lost.
    let shutdown_signal = runtime.shutdown_signal();
    #[cfg(unix)]
    runtime_handle.block_on(async move {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("SIGTERM handler must install on unix");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = shutdown_signal.notified() => {}
            _ = terminate.recv() => {}
        }
    });
    #[cfg(not(unix))]
    runtime_handle.block_on(async move {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = shutdown_signal.notified() => {}
        }
    });

    runtime_handle.block_on(async move {
        let _ = tokio::task::spawn_blocking(move || runtime.shutdown()).await;
    });
    0
}

/// Best-effort: copy an exe-sibling `vox-trigger` into `run/bin/` so the
/// GNOME binding works after install. Absence is not an error.
fn install_sibling_trigger(paths: &vox_core::utils::paths::VoxPaths) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = exe.parent() else {
        return;
    };
    let sibling_name = if cfg!(windows) {
        "vox-trigger.exe"
    } else {
        "vox-trigger"
    };
    let source = dir.join(sibling_name);
    if !source.exists() || source == paths.trigger_bin {
        return;
    }
    if let Some(parent) = paths.trigger_bin.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            anstream::eprintln!("vox serve: warning: cannot create {}: {e}", parent.display());
            return;
        }
    }
    if let Err(e) = std::fs::copy(&source, &paths.trigger_bin) {
        anstream::eprintln!(
            "vox serve: warning: cannot install vox-trigger to {}: {e}",
            paths.trigger_bin.display()
        );
    }
}

impl From<ModeArg> for DictationInteractionMode {
    fn from(value: ModeArg) -> Self {
        match value {
            ModeArg::Ptt => DictationInteractionMode::Ptt,
            ModeArg::Passive => DictationInteractionMode::Passive,
        }
    }
}

impl From<OutputArg> for DictationOutputMode {
    fn from(value: OutputArg) -> Self {
        match value {
            OutputArg::Paste => DictationOutputMode::Paste,
            OutputArg::Clipboard => DictationOutputMode::Clipboard,
            OutputArg::Stdout => DictationOutputMode::Stdout,
        }
    }
}
