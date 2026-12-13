#![recursion_limit = "256"]

pub mod adapters;
pub mod ipc;
pub mod toast;
pub mod tray;
pub mod window_customizer;
pub mod window_main;
pub mod wizard;

pub use vox_core::{config, core, harness, monitoring, persistence, pipeline, services, setup, utils};

/// Shell-owned Tauri menu handles (moved out of core state in E2 so
/// `vox-core` carries zero Tauri types).
pub struct ShellState {
    #[cfg(desktop)]
    pub hud_menu_item: parking_lot::Mutex<Option<tauri::menu::CheckMenuItem<tauri::Wry>>>,
    #[cfg(not(desktop))]
    pub hud_menu_item: parking_lot::Mutex<Option<()>>,
    #[cfg(desktop)]
    pub restart_menu_item: parking_lot::Mutex<Option<tauri::menu::MenuItem<tauri::Wry>>>,
    #[cfg(not(desktop))]
    pub restart_menu_item: parking_lot::Mutex<Option<()>>,
}

impl Default for ShellState {
    fn default() -> Self {
        Self {
            hud_menu_item: parking_lot::Mutex::new(None),
            restart_menu_item: parking_lot::Mutex::new(None),
        }
    }
}

#[cfg(target_os = "linux")]
use std::env::set_var;
use std::{
    backtrace::Backtrace,
    fs::write,
    panic::set_hook,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        Arc,
    },
    thread::{current, sleep, Builder as ThreadBuilder},
    time::Duration,
};

use tauri::{ipc::InvokeBody, Emitter, Manager, State};

#[cfg(desktop)]
use crate::ipc::tray::toggle_tray_visibility_internal;
#[cfg(target_os = "linux")]
use crate::tray::setup_linux_virtual_layer;
use vox_core::core::{
        error::VoxIpcError,
        events::VoxEvent,
        state::{AppState, InteractionState, RuntimeStatus, TelemetryState},
    };
use vox_core::monitoring::{
        snapshots::spawn_monitoring_collector,
        telemetry::{
            spawn_system_monitor, spawn_telemetry_emitter, TelemetryAggregator,
            TelemetryAggregatorHandles,
        },
    };
use vox_core::persistence::{worker::spawn_persistence_worker, PersistenceEvent};
use vox_core::pipeline::dictation::{DictationInteractionMode, DictationOutputMode};
use vox_core::services::{
        dictation::init_dictation_hotkey_listener,
        llm::catalog::{load_local_baseline_cache, spawn_catalog_sync},
        memory::{
            compaction::reconcile_uncompacted_sessions_on_boot,
            reconcile_crashed_queue_on_boot,
            scheduler::{check_missed_consolidation_on_boot, spawn_consolidation_scheduler},
            spawn_ingestion_sweep, warmup_tokenizer,
        },
        remote::{
            control::{classify_command, is_desktop_command_permitted, CommandClass},
            session::{RemoteLinkState, SessionRole},
        },
        stt::SttCommand,
        vad::VadCommand,
    };
use vox_core::setup::manifest::{AppManifest, VoxManifest};
use vox_core::utils::{check_cpu_governor, hardware::detect_local_gpu, logging};
use crate::{ipc::{
        audio::list_audio_devices,
        catalog::{
            check_provider_health, get_model_capabilities_cache, get_model_catalog,
            get_provider_caps, list_favorite_models, list_llm_models, probe_model_capabilities,
            probe_provider_target, setup_remote_server, toggle_model_favorite,
        },
        memory::{
            consolidate_personal_memory, get_ingestion_stats, get_memory_revisions,
            get_observations, get_personal_memory, get_personal_memory_versions,
            regenerate_personal_memory, resolve_memory_revisions, save_personal_memory,
            set_active_personal_memory_version,
        },
        monitoring::{get_profiler_snapshot, get_runtime_snapshot, record_memory_profile_event},
        notifications::{
            debug_fire_transient, dismiss_notifications, execute_notification_action,
            get_notifications, mark_notifications_read, notification_permission_state,
            request_notification_permission,
        },
        persistence::{
            compact_session, delete_session, get_sessions, get_transcript_history, get_turns,
            list_session_artifacts, read_artifact, search_history, update_session,
        },
        pipeline::{
            continue_session, create_session, end_session, get_active_tasks_count,
            get_session_timeline, get_task_log_tail, launch_engine, list_tasks, pause_session,
            ptt_cancel, ptt_start, ptt_stop, resume_session, set_mic_muted, set_playback_muted,
            set_session_private_mode, start_session, stop_engine, stop_turn, submit_text_input,
            submit_user_answer,
        },
        projects::{create_project, delete_project, get_projects, rename_project},
        remote::{
            approve_pairing, connect_host, disconnect_device, disconnect_host, get_command_routing,
            get_link_state, list_paired_devices, pair_device, pair_new_device, revoke_device,
        },
        settings::{
            apply_settings_patch, get_restart_status, get_settings, get_settings_contract,
            reset_settings, set_appearance, update_setting,
        },
        setup::{
            check_updates, complete_setup_wizard, fetch_manifest, get_onboarding_status,
            get_runtime_report, manage_models, reveal_wizard,
        },
        tray::{hide_tray_window, set_window_click_through, show_main_window},
        voices::{
            add_voice_from_file, add_voice_from_recording, delete_voice, get_voice_scope,
            list_voices, record_voice_used, rename_voice, set_active_voice,
            start_backend_recording, stop_backend_recording, sync_remote_voices,
            synthesize_voice_preview, toggle_voice_favorite,
        },
    }, tray::{ensure_tray_window, refresh_tray_menu}, wizard::ensure_wizard_window};

#[cfg(desktop)]
fn setup_desktop_plugins<R: tauri::Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    builder
        .plugin(tauri_plugin_positioner::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(window_customizer::PinchZoomDisablePlugin)
}

#[cfg(not(desktop))]
fn setup_desktop_plugins<R: tauri::Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    builder
}

#[cfg(mobile)]
fn setup_mobile_plugins<R: tauri::Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    builder.plugin(tauri_plugin_barcode_scanner::init())
}

#[cfg(not(mobile))]
fn setup_mobile_plugins<R: tauri::Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    builder
}

// The barcode-scanner crate exposes no desktop API, so the registration above
// is mobile-only. This reference keeps the unconditional dependency (required
// for tauri-build permission registration on every target) from tripping the
// unused-dependency lint on desktop builds.
#[cfg(not(mobile))]
use tauri_plugin_barcode_scanner as _;

#[cfg(desktop)]
fn setup_platform_tray(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    use tauri::tray::TrayIconBuilder;

    use crate::tray::{build_main_tray_menu, sync_live_menu_item, sync_restart_menu_item};

    let (tray_menu, live_i, restart_i) = build_main_tray_menu(app.handle())?;
    sync_live_menu_item(app.handle(), &live_i);
    sync_restart_menu_item(app.handle(), &restart_i);

    let mut tray_builder = TrayIconBuilder::with_id("vox-tray").menu(&tray_menu);
    if let Some(icon) = app.default_window_icon() {
        tray_builder = tray_builder.icon(icon.clone());
    } else {
        log::warn!("[Tray] Default window icon not found. Building tray without explicit icon.");
    }

    let _tray = tray_builder
        .on_menu_event(move |app, event| match event.id.as_ref() {
            "launch" => {
                let handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(e) = show_main_window(handle).await {
                        log::warn!("[Tray] Failed to show main window: {}", e);
                    }
                });
            }
            "live" => {
                let handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    toggle_tray_visibility_internal(handle).await;
                });
            }
            "quit" => app.exit(0),
            "restart" => app.restart(),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let tauri::tray::TrayIconEvent::Click {
                button: tauri::tray::MouseButton::Left,
                ..
            } = event
            {
                let app = tray.app_handle().clone();
                let dictation_enabled = {
                    let state: State<'_, Arc<AppState>> = app.state();
                    let s = state.settings.read().unwrap_or_else(|p| {
                        log::warn!("[Tray] Settings RwLock poisoned; recovering inner state.");
                        p.into_inner()
                    });
                    s.dictation.enabled
                };
                if dictation_enabled {
                    tauri::async_runtime::spawn(async move {
                        if let Err(e) = launch_engine(app).await {
                            log::warn!("[Tray] Failed to launch engine on tray click: {}", e);
                        }
                    });
                }
            }
        })
        .build(app)?;

    Ok(())
}

#[cfg(not(desktop))]
fn setup_platform_tray(_app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    Ok(())
}

/// Main entry point for the Vox application.
///
/// Sets up tray icon, menu events, window management, and auto-launches the
/// engine on startup.
fn extract_command_domain_key<'a>(
    _cmd: &str,
    json: &'a Option<serde_json::Value>,
) -> (Option<&'a str>, Option<&'a str>) {
    (
        json.as_ref()
            .and_then(|v| v.get("domain"))
            .and_then(|x| x.as_str()),
        json.as_ref()
            .and_then(|v| v.get("key"))
            .and_then(|x| x.as_str()),
    )
}

fn route_intercepted_invoke(
    invoke: &tauri::ipc::Invoke<tauri::Wry>,
    state: &AppState,
) -> Option<bool> {
    let resolver = invoke.resolver.clone();
    let cmd = invoke.message.command();
    let json = match invoke.message.payload() {
        InvokeBody::Json(v) => Some(v.clone()),
        _ => None,
    };
    let (domain, key) = extract_command_domain_key(cmd, &json);

    if state.remote_manager.role() == SessionRole::Host {
        if !is_desktop_command_permitted(cmd, domain, key, &state.remote_manager.state()) {
            resolver.respond(Err::<(), _>(tauri::ipc::InvokeError::from(
                VoxIpcError::InvalidState(
                    "Remote session active: desktop write command blocked".to_string(),
                ),
            )));
            return Some(true);
        }
        None
    } else if state.remote_manager.state() == RemoteLinkState::Connected {
        if cmd == "get_settings" {
            let manager = Arc::clone(&state.remote_manager);
            let local_settings = state.settings.read().map(|s| s.clone()).ok();
            tauri::async_runtime::spawn(async move {
                match manager
                    .call_remote("get_settings", serde_json::json!({}))
                    .await
                {
                    Ok(mut val) => {
                        if let (Some(loc), Some(obj)) = (local_settings, val.as_object_mut()) {
                            if let Some(host_settings) =
                                obj.get_mut("settings").and_then(|s| s.as_object_mut())
                            {
                                if let Ok(loc_app) = serde_json::to_value(&loc.appearance) {
                                    host_settings.insert("appearance".to_string(), loc_app);
                                }
                            }
                        }
                        resolver.resolve(val)
                    }
                    Err(err) => resolver.reject(err.to_string()),
                }
            });
            return Some(true);
        }
        if cmd == "manage_models" {
            let model_id = json
                .as_ref()
                .and_then(|v| v.get("modelId").or_else(|| v.get("model_id")))
                .and_then(|v| v.as_str());

            let is_vad_model = model_id
                .map(|id| {
                    id == "silero_vad" || id == "ten_vad" || id == "earshot" || id.contains("vad")
                })
                .unwrap_or(false);

            if is_vad_model {
                // VAD models run on the controller; execute manage_models locally
                return None;
            }
        }
        match classify_command(cmd, domain, key) {
            CommandClass::Remote | CommandClass::Split => {
                let manager = Arc::clone(&state.remote_manager);
                let cmd_str = cmd.to_string();
                let args = json.unwrap_or_else(|| serde_json::json!({}));
                tauri::async_runtime::spawn(async move {
                    match manager.call_remote(&cmd_str, args).await {
                        Ok(val) => resolver.resolve(val),
                        Err(err) => resolver.reject(err.to_string()),
                    }
                });
                Some(true)
            }
            CommandClass::Denied => {
                resolver.respond(Err::<(), _>(tauri::ipc::InvokeError::from(
                    VoxIpcError::InvalidState(format!("Command '{cmd}' is denied remotely")),
                )));
                Some(true)
            }
            CommandClass::Local => None,
        }
    } else {
        None
    }
}

fn handle_invoke(invoke: tauri::ipc::Invoke<tauri::Wry>) -> bool {
    if let Some(state) = invoke
        .message
        .webview()
        .window()
        .app_handle()
        .try_state::<Arc<AppState>>()
    {
        if let Some(handled) = route_intercepted_invoke(&invoke, &state) {
            return handled;
        }
    }
    let handler: fn(tauri::ipc::Invoke<tauri::Wry>) -> bool = tauri::generate_handler![
        launch_engine,
        stop_engine,
        notification_permission_state,
        request_notification_permission,
        debug_fire_transient,
        start_session,
        end_session,
        get_active_tasks_count,
        list_tasks,
        stop_turn,
        pause_session,
        resume_session,
        submit_text_input,
        set_playback_muted,
        set_mic_muted,
        set_session_private_mode,
        hide_tray_window,
        set_window_click_through,
        show_main_window,
        get_settings,
        get_restart_status,
        get_settings_contract,
        get_model_catalog,
        get_provider_caps,
        check_provider_health,
        probe_provider_target,
        list_llm_models,
        probe_model_capabilities,
        get_model_capabilities_cache,
        list_favorite_models,
        toggle_model_favorite,
        setup_remote_server,
        update_setting,
        set_appearance,
        apply_settings_patch,
        reset_settings,
        ptt_start,
        ptt_stop,
        ptt_cancel,
        // Projects
        get_projects,
        create_project,
        rename_project,
        delete_project,
        // History & Session Continuation
        create_session,
        continue_session,
        get_sessions,
        get_turns,
        search_history,
        update_session,
        delete_session,
        compact_session,
        get_transcript_history,
        // Activity Timeline & Artifacts
        submit_user_answer,
        get_session_timeline,
        read_artifact,
        list_session_artifacts,
        get_task_log_tail,
        // Personal Memory
        get_personal_memory,
        save_personal_memory,
        consolidate_personal_memory,
        regenerate_personal_memory,
        get_personal_memory_versions,
        set_active_personal_memory_version,
        get_observations,
        get_ingestion_stats,
        get_memory_revisions,
        resolve_memory_revisions,
        // Voices
        list_voices,
        get_voice_scope,
        sync_remote_voices,
        synthesize_voice_preview,
        toggle_voice_favorite,
        record_voice_used,
        set_active_voice,
        add_voice_from_file,
        add_voice_from_recording,
        start_backend_recording,
        stop_backend_recording,
        delete_voice,
        rename_voice,
        // Monitoring & Profiler
        get_runtime_snapshot,
        get_profiler_snapshot,
        record_memory_profile_event,
        // Setup
        fetch_manifest,
        check_updates,
        get_onboarding_status,
        get_runtime_report,
        manage_models,
        complete_setup_wizard,
        reveal_wizard,
        // Audio
        list_audio_devices,
        // Notifications & Compaction
        get_notifications,
        mark_notifications_read,
        dismiss_notifications,
        execute_notification_action,
        // Remote Control
        pair_new_device,
        approve_pairing,
        pair_device,
        list_paired_devices,
        revoke_device,
        disconnect_device,
        connect_host,
        disconnect_host,
        get_link_state,
        get_command_routing,
    ];
    handler(invoke)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {

    if let Err(e) = rustls::crypto::ring::default_provider().install_default() {
        log::debug!(
            "[Crypto] Ring default provider already installed or failed: {:?}",
            e
        );
    }

    // Suppress ALSA/Jack noisy logs on Linux
    #[cfg(target_os = "linux")]
    {
        set_var("ALSA_LOG_LEVEL", "0");

        // Best-effort: make glibc's allocator validate the heap on every
        // malloc/free so a corruption from a native library aborts *at the
        // offending write* instead of minutes later at some unrelated large
        // allocation — which is what made the ZipVoice crash undiagnosable.
        //
        // glibc caches its tunables at libc init, so setting this from `main`
        // is only reliable when the process is launched with it already in the
        // environment. For a guaranteed run, prefix the command:
        //     MALLOC_CHECK_=3 pnpm tauri dev
        // Debug builds only: it roughly doubles allocation cost, which would
        // corrupt the benchmark numbers from `cargo bench --release`.
        #[cfg(all(target_os = "linux", debug_assertions))]
        if std::env::var("MALLOC_CHECK_").is_err() {
            set_var("MALLOC_CHECK_", "3");
            log::debug!(
                "[Crash] MALLOC_CHECK_=3 requested in-process; \
                 export it in the shell if allocator validation does not engage"
            );
        }
    }

    let builder = tauri::Builder::default();
    setup_desktop_plugins(setup_mobile_plugins(builder))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            // The `main` webview is constructed LAZILY, never at startup. It was
            // previously declared in tauri.conf.json (`visible: true`), so Tauri
            // built it during bootstrap even on a first run — which put a second
            // window (the "setup not complete" placeholder) on screen beside the
            // wizard. `main` is now created by `window_main::ensure_main_window`
            // only once setup is complete (see bootstrap step 3 and the tray
            // "Launch" action).
            log::info!("[Vox] Bootstrap: deferring 'main' webview construction until setup completes.");

            // ── 0. Paths Resolution & Migration (must be first) ─────────────────────
            // MUST precede every thread spawn below. Resolution is pure
            // (env + supplied root); migration/ensure run before any spawn.
            //
            // Android needs the root supplied by the caller: the process has no
            // usable $HOME, so the env-derived fallback resolves to `/.vox` and
            // every write fails (Read-only file system).
            let vox_paths: Arc<vox_core::utils::paths::VoxPaths> = Arc::new(
                vox_core::utils::paths::VoxPaths::resolve({
                    #[cfg(mobile)]
                    {
                        vox_core::utils::paths::HostPathsConfig::from_app_data_dir(
                            app.path()
                                .app_data_dir()
                                .expect("Android: Context-derived app_data_dir must resolve"),
                        )
                    }
                    #[cfg(not(mobile))]
                    {
                        vox_core::utils::paths::HostPathsConfig::from_env()
                    }
                }),
            );
            vox_core::utils::paths::migrate_legacy_layout(&vox_paths.root);
            vox_paths.ensure_dirs().ok();

            // Global panic containment hook: Captures backtraces, logs at FATAL, and writes emergency reports without dying silently
            let crash_paths = std::sync::Arc::clone(&vox_paths);
            set_hook(Box::new(move |panic_info| {
                let location = panic_info
                    .location()
                    .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                    .unwrap_or_else(|| "unknown location".to_string());

                let payload = if let Some(s) = panic_info.payload().downcast_ref::<&str>() {
                    s.to_string()
                } else if let Some(s) = panic_info.payload().downcast_ref::<String>() {
                    s.clone()
                } else {
                    "Box<Any> panic payload".to_string()
                };

                let backtrace = Backtrace::capture();
                // Always write to stderr. On Android, stderr is surfaced by the platform
                // under the `RustStdoutStderr` logcat tag, so a panic is always
                // recoverable via `adb logcat`. `log::error!` below depends on `tracing`
                // being initialised, which it is NOT during early bootstrap.
                let report = format!(
                    "[FATAL PANIC] Thread '{}' panicked at '{}': {}\nBacktrace:\n{}",
                    current().name().unwrap_or("unnamed"),
                    location,
                    payload,
                    backtrace
                );
                eprintln!("{report}");
                log::error!("{}", report);

                // Emergency write to crashes directory if paths are available
                if let Some(path) = vox_core::utils::crash::write_crash_report(
                    &crash_paths,
                    vox_core::utils::crash::CRASH_KIND_PANIC,
                    &format!("{} at {}", payload, location),
                    &backtrace.to_string(),
                ) {
                    log::error!("[FATAL PANIC] Crash report written to {}", path);
                }
            }));

            // Heap corruption and invalid accesses from native libraries abort without
            // ever reaching the panic hook above, so they get their own handler.
            vox_core::utils::crash::install_native_crash_handler(std::sync::Arc::clone(&vox_paths));

            // Notification channels must exist before any transient alert can be
            // posted; a notification naming an absent channel is silently dropped.
            #[cfg(target_os = "android")]
            crate::adapters::tauri_alert_sink::ensure_channels(app.handle());

            // Pre-warm BPE tokenizer vocabulary to eliminate Turn 1 dispatch latency
            ThreadBuilder::new()
                .name("vox-bpe-warmup".into())
                .spawn(warmup_tokenizer)
                .ok();

            // ── 0.1 Logging (must be initialized immediately after paths) ───────────
            let log_guard = logging::init(vox_paths.logs_dir());

            // ── Background Manifest Caching (fetches once at boot) ──────────────────
            let vox_paths_manifest = Arc::clone(&vox_paths);
            tauri::async_runtime::spawn(async move {
                let cache_dir = vox_paths_manifest.cache_dir();

                // Fetch and cache App Manifest
                match AppManifest::fetch().await {
                    Ok(manifest) => {
                        let path = cache_dir.join("app_manifest.json");
                        if let Ok(content) = serde_json::to_string_pretty(&manifest) {
                            if let Err(e) = write(&path, content) {
                                log::warn!("[BOOTSTRAP] Failed to write app manifest cache: {}", e);
                            } else {
                                log::info!("[BOOTSTRAP] Successfully cached app manifest.");
                            }
                        }
                    }
                    Err(e) => log::warn!("[BOOTSTRAP] Failed to fetch/cache app manifest at boot: {}", e),
                }

                // Fetch and cache Models Manifest
                match VoxManifest::fetch().await {
                    Ok(manifest) => {
                        let path = cache_dir.join("models_manifest.json");
                        if let Ok(content) = serde_json::to_string_pretty(&manifest) {
                            if let Err(e) = write(&path, content) {
                                log::warn!("[BOOTSTRAP] Failed to write models manifest cache: {}", e);
                            } else {
                                log::info!("[BOOTSTRAP] Successfully cached models manifest.");
                            }
                        }
                    }
                    Err(e) => log::warn!("[BOOTSTRAP] Failed to fetch/cache models manifest at boot: {}", e),
                }
            });

            // ── 0.6 Telemetry Aggregator ───────────────────────────────────────────
            let latest_energy = Arc::new(AtomicU32::new(0f32.to_bits()));
            let latest_vad_prob = Arc::new(AtomicU32::new(0f32.to_bits()));
            let latest_low = Arc::new(AtomicU32::new(0f32.to_bits()));
            let latest_mid = Arc::new(AtomicU32::new(0f32.to_bits()));
            let latest_high = Arc::new(AtomicU32::new(0f32.to_bits()));
            let latest_playback_energy = Arc::new(AtomicU32::new(0f32.to_bits()));
            let latest_playback_low = Arc::new(AtomicU32::new(0f32.to_bits()));
            let latest_playback_mid = Arc::new(AtomicU32::new(0f32.to_bits()));
            let latest_playback_high = Arc::new(AtomicU32::new(0f32.to_bits()));
            let latest_sys_cpu = Arc::new(AtomicU32::new(0f32.to_bits()));
            let latest_sys_ram = Arc::new(AtomicU32::new(0f32.to_bits()));
            let latest_vox_cpu = Arc::new(AtomicU32::new(0f32.to_bits()));
            let latest_vox_ram = Arc::new(AtomicU32::new(0));
            let latest_stt_ms = Arc::new(AtomicU32::new(0));
            let latest_ttft_ms = Arc::new(AtomicU32::new(0));
            let latest_voice_latency_ms = Arc::new(AtomicU32::new(0));
            let latest_threads = Arc::new(AtomicU32::new(0));
            let latest_tts_rtf = Arc::new(AtomicU32::new(0f32.to_bits()));
            let latest_playback_start_ms = Arc::new(AtomicU32::new(0));
            let latest_persistence_rate = Arc::new(AtomicU32::new(0f32.to_bits()));
            let is_db_healthy = Arc::new(AtomicBool::new(true));
            let is_private_mode = Arc::new(AtomicBool::new(false));
            let dropped_telemetry_events = Arc::new(AtomicU64::new(0));

            let (telemetry_worker, telemetry_tx) = TelemetryAggregator::new(
                TelemetryAggregatorHandles {
                    latest_energy: Arc::clone(&latest_energy),
                    latest_vad_prob: Arc::clone(&latest_vad_prob),
                    latest_low: Arc::clone(&latest_low),
                    latest_mid: Arc::clone(&latest_mid),
                    latest_high: Arc::clone(&latest_high),
                    latest_sys_cpu: Arc::clone(&latest_sys_cpu),
                    latest_sys_ram: Arc::clone(&latest_sys_ram),
                    latest_vox_cpu: Arc::clone(&latest_vox_cpu),
                    latest_vox_ram: Arc::clone(&latest_vox_ram),
                    dropped_events: Arc::clone(&dropped_telemetry_events),
                },
            );
            telemetry_worker.start();

            let telemetry_state = Arc::new(TelemetryState {
                telemetry_tx,
                latest_energy,
                latest_vad_prob,
                latest_low,
                latest_mid,
                latest_high,
                latest_playback_energy,
                latest_playback_low,
                latest_playback_mid,
                latest_playback_high,
                latest_sys_cpu,
                latest_sys_ram,
                latest_vox_cpu,
                latest_vox_ram,
                latest_stt_ms,
                latest_ttft_ms,
                latest_voice_latency_ms,
                latest_threads,
                latest_tts_rtf,
                latest_playback_start_ms,
                latest_persistence_rate,
                is_db_healthy,
                is_private_mode,
                dropped_telemetry_events,
            });

            // ── 0.7 Database & Persistence Worker ──────────────────────────────────
            let rt_handle = tauri::async_runtime::handle().inner().clone();
            let vox_db = match rt_handle.block_on(persistence::VoxDb::open(&vox_paths.db)) {
                Ok(db) => db,
                Err(e) => {
                    log::error!("[BOOTSTRAP] Failed to open main database: {}", e);
                    panic!("Database initialization failed: {}", e);
                }
            };
            let migration_conn = match vox_db.connect() {
                Ok(conn) => conn,
                Err(e) => {
                    log::error!("[BOOTSTRAP] Failed to vend migration connection: {}", e);
                    panic!("Database connection failed: {}", e);
                }
            };
            if let Err(e) = rt_handle.block_on(persistence::schema::run_migrations(&migration_conn, &vox_paths)) {
                log::error!("[BOOTSTRAP] Database migration failed: {}", e);
                panic!("Database migration failed: {}", e);
            }
            let db = Arc::new(vox_db);

            let persist_tx = spawn_persistence_worker(
                rt_handle.clone(),
                Arc::clone(&vox_paths),
                Arc::clone(&db),
                Arc::clone(&telemetry_state.is_db_healthy),
                Arc::clone(&telemetry_state.latest_persistence_rate),
                Arc::clone(&telemetry_state.is_private_mode),
            );

            // ── 1. App State ────────────────────────────────────────────────────────
            let runtime_handle = tauri::async_runtime::handle().inner().clone();
            let event_sink: Arc<dyn vox_core::core::events::EventSink> = Arc::new(
                crate::adapters::TauriEventSink::new(app.handle().clone(), runtime_handle.clone()),
            );
            let alert_sink: Arc<dyn vox_core::core::events::AlertSink> =
                Arc::new(crate::adapters::TauriAlertSink::new(app.handle().clone()));
            let hotkey_driver: Arc<dyn vox_core::core::events::HotkeyDriver> = {
                #[cfg(desktop)]
                {
                    Arc::new(crate::adapters::TauriHotkeyDriver::new(app.handle().clone()))
                }
                #[cfg(not(desktop))]
                {
                    Arc::new(crate::adapters::NoopHotkeyDriver)
                }
            };

            let mut app_state = AppState::new(
                vox_core::core::state::AppStatePorts {
                    event_sink,
                    alert_sink,
                    runtime_handle,
                    hotkey_driver,
                    paths: Arc::clone(&vox_paths),
                },
                Some(log_guard),
                Arc::clone(&telemetry_state),
                db,
            );
            app_state.persist_tx = parking_lot::Mutex::new(Some(persist_tx));

            // ── 0.8 Hardware GPU & Tier Resolution ─────────────────────────────────
            let local_gpu_info = detect_local_gpu();
            log::info!(
                "[BOOTSTRAP] Hardware GPU Detection: vendor='{}', device='{}', tier='{}'",
                local_gpu_info.vendor,
                local_gpu_info.device_name,
                local_gpu_info.resolved_tier
            );

            // ── 0.9 Model Catalog Baseline (bundled snapshot + background models.dev sync)
            load_local_baseline_cache(&vox_paths);
            spawn_catalog_sync(app_state.runtime_handle.clone(), Arc::clone(&vox_paths));

            // ── 1.5 Monitoring Collector ──────────────────────────────────────────
            let state_arc = Arc::new(app_state);
            app.manage(state_arc.clone());
            app.manage(ShellState::default());
            {
                let app_handle_for_remote_events = app.handle().clone();
                state_arc.remote_manager.set_on_remote_event(Arc::new(
                    move |event_name: &str, payload: serde_json::Value| {
                        let _ = app_handle_for_remote_events.emit(event_name, payload);
                    },
                ));
            }

            spawn_monitoring_collector(Arc::clone(&state_arc));
            spawn_system_monitor(Arc::clone(&state_arc));
            spawn_telemetry_emitter(Arc::clone(&state_arc));
            if let Ok(conn) = state_arc.db.connect() {
                tauri::async_runtime::spawn(async move {
                    let _ = reconcile_crashed_queue_on_boot(&conn).await;
                });
            }
            spawn_ingestion_sweep(Arc::clone(&state_arc), None);
            let is_daily_cadence = state_arc
                .settings
                .read()
                .map(|s| s.memory.consolidation_cadence == "daily")
                .unwrap_or(false);
            if is_daily_cadence {
                spawn_consolidation_scheduler(Arc::clone(&state_arc));
            }
            ipc::remote::spawn_remote_host_listener(Arc::clone(&state_arc));
            {
                use crate::adapters::remote_gateway::RealCommandGateway;
                let gw = Arc::new(RealCommandGateway {
                    app_handle: app.handle().clone(),
                    state: Arc::clone(&state_arc),
                });
                state_arc.remote_manager.set_gateway(gw);
            }
            {
                let remote_mgr = Arc::clone(&state_arc.remote_manager);
                let app_for_pause = app.handle().clone();
                remote_mgr.set_pause_session_fn(Arc::new(move || {
                    let state: State<'_, Arc<AppState>> = app_for_pause.state();
                    if state.pipeline.state() != InteractionState::Idle {
                        let event_tx = state.event_tx.lock().clone();
                        if let Some(tx) = event_tx {
                            let _ = tx.send(VoxEvent::PauseSession);
                        }
                    }
                }));
            }
            {
                let db_clone = Arc::clone(&state_arc.db);
                let remote_mgr = Arc::clone(&state_arc.remote_manager);
                let settings_clone = Arc::clone(&state_arc.settings);
                tauri::async_runtime::spawn(async move {
                    let accepts = settings_clone
                        .read()
                        .map(|s| s.remote.accepts_controllers)
                        .unwrap_or(false);
                    if remote_mgr.role() == vox_core::services::remote::session::SessionRole::Host && !accepts {
                        remote_mgr.set_peer_identity(None);
                        remote_mgr.set_state(vox_core::services::remote::session::RemoteLinkState::Disabled);
                        return;
                    }
                    remote_mgr.hydrate_from_db(&db_clone).await;
                });
            }

            // ── 1.6 Dictation Global Hotkey Registration ──────────────────────────
            {
                let s = state_arc
                    .settings
                    .read()
                    .unwrap_or_else(|p| {
                        log::warn!("[BOOTSTRAP] Settings RwLock poisoned; recovering inner state.");
                        p.into_inner()
                    });
                if s.dictation.enabled {
                    if let Err(e) = init_dictation_hotkey_listener(
                        Arc::clone(&state_arc),
                        &s.dictation.hotkey,
                        state_arc.runtime_handle.clone(),
                        Arc::clone(&state_arc.hotkey_driver),
                    ) {
                        log::warn!("[BOOTSTRAP] Could not register global dictation hotkey: {:?}", e);
                    }
                }
            }

            // ── 1. System Tray ───────────────────────────────────────────────────────
            setup_platform_tray(app)?;


            // ── 1.7.5 CPU Governor Check (Linux only — warns if not "performance") ──
            {
                let state: tauri::State<'_, Arc<AppState>> = app.state();
                if let Some(governor) = check_cpu_governor() {
                    let is_optimal = governor == "performance";
                    // Store in AppState so frontend can read from snapshot (avoids race with listener setup)
                    *state.cpu_governor.lock() = governor.clone();
                    state.cpu_governor_optimal.store(is_optimal, Ordering::Relaxed);

                    if !is_optimal {
                        log::warn!(
                            "[BOOTSTRAP] CPU governor is '{}', not 'performance'. \
                             This may degrade voice pipeline performance significantly. \
                             Consider: echo performance | sudo tee /sys/devices/system/cpu/cpu*/cpufreq/scaling_governor",
                            governor
                        );
                    }
                }
            }

            // ── 1.8 Runtime Ready ───────────────────────────────────────────────────
            {
                let state: State<'_, Arc<AppState>> = app.state();
                state.runtime_status.store(RuntimeStatus::Ready as u32, Ordering::Relaxed);
                log::info!("[BOOTSTRAP] Runtime Ready.");

                {
                    let scope = app.asset_protocol_scope();
                    let cache = vox_paths.cache_dir();
                    let root = vox_paths.root.clone();
                    let _ = scope.allow_directory(&cache, true);
                    let _ = scope.allow_directory(&root, true);
                    log::info!("[BOOTSTRAP] Configured asset protocol scope for cache ({}) and root ({})", cache.display(), root.display());
                }
            }

            // ── 2. Conditionally construct tray HUD on demand ─────────────────────────
            {
                let (should_show_tray, setup_completed) = {
                    let state: State<'_, Arc<AppState>> = app.state();
                    let s = state
                        .settings
                        .read()
                        .unwrap_or_else(|p| {
                            log::warn!("[BOOTSTRAP] Settings RwLock poisoned; recovering inner state.");
                            p.into_inner()
                        });
                    (
                        s.dictation.enabled
                            && s.dictation.output_mode == DictationOutputMode::Tray,
                        s.system.setup_completed,
                    )
                };

                if setup_completed && should_show_tray {
                    log::info!("[BOOTSTRAP] Tray HUD mode active. Lazily constructing tray window...");
                    if let Err(e) = ensure_tray_window(app.handle()) {
                        log::error!("[BOOTSTRAP] Failed to construct tray window on startup: {}", e);
                    }
                } else if !setup_completed {
                    log::info!("[BOOTSTRAP] Onboarding setup not completed. 0 tray webviews spawned.");
                } else {
                    log::info!("[BOOTSTRAP] Tray HUD output mode not selected. 0 tray webviews spawned (saving ~250MB RAM).");
                }
            }

            // ── 3. Conditional auto-launch engine on startup ─────────────────────────────
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let (dictation_enabled, dictation_mode, setup_completed) = {
                    let state: tauri::State<'_, Arc<AppState>> = handle.state();

                    // ── 3.1 Auto-detect existing models ────────────────────────────
                    let mut settings = state
                        .settings
                        .write()
                        .unwrap_or_else(|p| {
                            log::warn!("[BOOTSTRAP] Settings RwLock poisoned; recovering inner state for write.");
                            p.into_inner()
                        });
                    if !settings.system.setup_completed && vox_core::setup::check_setup_health(&vox_paths) {
                        log::info!("[BOOTSTRAP] Existing models detected. Auto-completing setup.");
                        settings.system.setup_completed = true;
                        if let Err(e) = settings.save(&vox_paths) {
                            log::warn!("[BOOTSTRAP] Failed to save settings on auto-completion: {}", e);
                        }
                    }

                    (
                        settings.dictation.enabled,
                        settings.dictation.interaction_mode,
                        settings.system.setup_completed,
                    )
                };

                let state: tauri::State<'_, Arc<AppState>> = handle.state();
                if setup_completed && dictation_enabled {
                    state.pipeline.set_dictation_state(InteractionState::Ready);
                } else {
                    state.pipeline.set_dictation_state(InteractionState::Idle);
                }

                if setup_completed {
                    // `main` is no longer declared in tauri.conf.json, so this is
                    // the first and only construction point on a normal launch.
                    if let Err(e) = window_main::ensure_main_window(&handle) {
                        log::error!("[BOOTSTRAP] Failed to construct main window: {}", e);
                    }
                }

                if setup_completed && dictation_enabled && dictation_mode == DictationInteractionMode::Passive {
                    log::info!("[BOOTSTRAP] Passive Dictation enabled. Auto-launching audio/STT engine...");
                    if let Err(e) = launch_engine(handle).await {
                        log::error!("[BOOTSTRAP] Engine auto-launch failed: {}", e);
                    }
                } else if setup_completed && dictation_enabled && dictation_mode == DictationInteractionMode::Ptt {
                    log::info!("[BOOTSTRAP] PTT Dictation enabled. Zero-idle-RAM preserved (models will load on-demand when hotkey is triggered).");
                } else if !setup_completed {
                    log::info!("[BOOTSTRAP] Setup not completed. Launching onboarding wizard...");
                    if let Ok(wizard_win) = ensure_wizard_window(&handle) {
                        // Deliberately NOT shown here. Mapping the window before
                        // the webview's first paint showed an unpainted white
                        // surface for a few frames. The frontend reveals itself
                        // through `revealWizard()` once React + CSS are mounted;
                        // this fallback only covers the case where that call
                        // never arrives (renderer failure).
                        let fallback_win = wizard_win.clone();
                        tauri::async_runtime::spawn(async move {
                            tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
                            if let Err(e) = fallback_win.show() {
                                log::warn!("[BOOTSTRAP] Fallback wizard reveal failed: {}", e);
                            } else {
                                log::warn!("[BOOTSTRAP] Wizard revealed by fallback; frontend reveal did not fire.");
                                if let Some(state) =
                                    fallback_win.app_handle().try_state::<Arc<AppState>>()
                                {
                                    state.wizard_visible.store(true, Ordering::Relaxed);
                                }
                            }
                        });
                    }
                } else {
                    log::info!("[BOOTSTRAP] Dictation disabled. Skipping engine auto-launch to save resources.");
                }
            });

            // ── 4. Background boot reconciliation for crash-recovery & uncompacted sessions ──
            let boot_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let state: tauri::State<'_, Arc<AppState>> = boot_handle.state();
                if let Err(e) = reconcile_uncompacted_sessions_on_boot(
                    state.inner(),
                )
                .await
                {
                    log::warn!("[BOOTSTRAP] Boot memory compaction reconciliation failed: {}", e);
                }
                check_missed_consolidation_on_boot(state.inner()).await;
            });

            Ok(())
        })
        .on_window_event(|window, event| {
            // Tauri emits no Show/Hide window events; visibility atomics
            // are maintained at the shell show/hide call sites, and the
            // Destroyed event clears them here.
            if matches!(event, tauri::WindowEvent::Destroyed) {
                if let Some(state) = window.app_handle().try_state::<Arc<AppState>>() {
                    match window.label() {
                        "main" => state.main_visible.store(false, Ordering::Relaxed),
                        "wizard" => state.wizard_visible.store(false, Ordering::Relaxed),
                        _ => {}
                    }
                }
            }

            if window.label() == "tray" {
                if let tauri::WindowEvent::Resized(size) = event {
                    if size.width > 0 && size.height > 0 {
                        #[cfg(target_os = "linux")]
                        setup_linux_virtual_layer(window.app_handle(), window.label());
                    }
                }
            }

            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                // Instead of closing, hide the main window to keep app running
                if window.label() == "main" {
                    log::info!("[Window] Close requested for main, hiding instead of closing window.");
                    if let Err(e) = window.hide() {
                        log::warn!("[Window] Failed to hide main window on close request: {}", e);
                    }
                    if let Some(state) = window.app_handle().try_state::<Arc<AppState>>() {
                        state.main_visible.store(false, Ordering::Relaxed);
                    }
                    api.prevent_close();

                    // Evaluate engine offload if the main window is hidden
                    let handle = window.app_handle().clone();
                    tauri::async_runtime::spawn(async move {
                        let state: tauri::State<'_, Arc<AppState>> = handle.state();
                        let dictation_enabled = state.settings.read().map(|s| s.dictation.enabled).unwrap_or(false);

                        if !dictation_enabled && state.pipeline.state() == InteractionState::Idle {
                            log::info!("[Window] Main window hidden, Dictation is disabled, and assistant is Idle. Offloading engine...");
                            if let Err(e) = stop_engine(handle).await {
                                log::warn!("[Window] Failed to stop engine on window hide: {}", e);
                            }
                        } else {
                            log::info!("[Window] Main window hidden. Engine kept alive.");
                        }
                    });
                }
            }
        })
        .invoke_handler(handle_invoke)
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            match event {
                tauri::RunEvent::Exit => {
                    log::info!("[Vox] Shutting down engine...");
                    let state: State<'_, Arc<AppState>> = app_handle.state();

                    // Flush any pending debounced settings save immediately
                    let debounce = state.save_debounce.blocking_lock().take();
                    if let Some(handle) = debounce {
                        handle.abort();
                        let snapshot = state
                            .settings
                            .read()
                            .unwrap_or_else(|p| p.into_inner())
                            .clone();
                        if let Err(e) = snapshot.save(&state.paths) {
                            log::error!("[Vox] Final settings flush failed: {}", e);
                        } else {
                            log::info!("[Vox] Final settings flush completed.");
                        }
                    }

                    // Clear engine (this will drop VoxEngine and close channels)
                    let mut engine_lock = state.engine.blocking_lock();
                    if let Some(engine) = engine_lock.take() {
                        if let Err(e) = engine.pipeline_tx.send(VoxEvent::Shutdown) {
                            log::trace!("[Vox] Pipeline worker already closed: {}", e);
                        }
                        if let Err(e) = engine.stt_tx.send(SttCommand::Shutdown) {
                            log::trace!("[Vox] STT worker already closed: {}", e);
                        }
                        if let Err(e) = engine.vad_tx.send(VadCommand::Shutdown) {
                            log::trace!("[Vox] VAD worker already closed: {}", e);
                        }
                    }

                    #[cfg(not(target_os = "android"))]
                    vox_core::services::sidecar::global_sidecar_supervisor().shutdown_all();


                    // Gracefully signal persistence worker to flush and shutdown
                    {
                        let mut persist_tx_lock = state.persist_tx.lock();
                        if let Some(tx) = persist_tx_lock.take() {
                            log::info!("[Vox] Sending Shutdown signal to persistence worker...");
                            if let Err(e) = tx.send(PersistenceEvent::Shutdown) {
                                log::trace!("[Vox] Persistence worker already closed: {}", e);
                            }
                        }
                    }

                    // Allow time for threads to join
                    sleep(Duration::from_millis(150));
                }
                tauri::RunEvent::WindowEvent {
                    label,
                    event: tauri::WindowEvent::Destroyed,
                    ..
                } if label == "main" => {
                    log::warn!(
                        "[Vox] Main window destroyed (renderer crash?). Marking for rebuild on next Launch."
                    );
                    let state = app_handle.state::<Arc<AppState>>();
                    state
                        .main_window_destroyed
                        .store(true, Ordering::Relaxed);
                    refresh_tray_menu(app_handle);
                }
                _ => {}
            }
        });
}
