//! ============================================================================
//! dictation_headless_test.rs — headless dictation hotkey seam
//! ============================================================================
//! Category  : Integration (Seam — HotkeyDriver press → dictation round-trip)
//! Component : core/runtime.rs (VoiceHost+Exclusive boot, hotkey init),
//!             services/dictation/hotkey.rs (listener loop),
//!             pipeline/router.rs + pipeline/dictation/* (PTT dispatch, output)
//! Binary    : dictation_headless_test
//! Prereqs   : subtests 1-2 need the local Nemotron STT model under the models
//!             root (logically asserted before use); subtest 3 needs none.
//! Run       : cargo nextest run -p vox-core --test dictation_headless_test --release --test-threads=1
//! ============================================================================

mod common;

use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

use vox_core::{
    config::{AudioOutputMode, VoxSettings},
    core::{
        events::{HaloWindowAction, HotkeyAction, InteractionMode, IpcEvent, VoxEvent},
        runtime::{BootOverride, HostMode, RuntimeProfile},
        state::{InteractionOwner, InteractionState},
    },
    pipeline::dictation::{transition_dictation, DictationInteractionMode, DictationOutputMode},
    services::{
        stt::{
            actor::{spawn_stt_worker, SttActorChannels, SttActorHandles},
            EmbeddedSttProvider, SttProvider, NEMOTRON_MODEL_DIR,
        },
        vad::{actor::VadActorConfig, VadCommand},
    },
    utils::paths::{HostPathsConfig, VoxPaths},
};

use common::harness::{boot_runtime_test, boot_runtime_test_with_override, TestPorts};

const SEEDED_HOTKEY: &str = "Ctrl+Alt+D";
const DEADLINE: Duration = Duration::from_secs(15);

/// Real models root (the TempPathsGuard symlink source), pinned into the
/// booted paths so the seam never depends on ambient env resolution.
fn real_models_dir() -> PathBuf {
    if let Ok(m) = std::env::var("VOX_MODELS_DIR") {
        return PathBuf::from(m);
    }
    dirs::home_dir()
        .expect("home dir")
        .join(".vox")
        .join("models")
}

/// Seeds a settings file into the temp root before boot: dictation enabled,
/// PTT interaction, the given output mode, and a distinctive hotkey string
/// so registration assertions prove the seeded value reached the driver.
fn seed_settings(paths: &VoxPaths, output_mode: DictationOutputMode) {
    paths.ensure_dirs().expect("ensure dirs");
    let mut settings = VoxSettings::default();
    settings.dictation.enabled = true;
    settings.dictation.interaction_mode = DictationInteractionMode::Ptt;
    settings.dictation.hotkey = SEEDED_HOTKEY.to_string();
    settings.dictation.output_mode = output_mode;
    settings.save(paths).expect("seed settings file");
}

/// Seeds a settings file with an explicit dictation enabled flag and
/// interaction/output modes, for boot-state seams that vary the seeded
/// trio. Stands in for a user's on-disk settings at process start.
fn seed_dictation_settings(
    paths: &VoxPaths,
    enabled: bool,
    interaction_mode: DictationInteractionMode,
    output_mode: DictationOutputMode,
) {
    paths.ensure_dirs().expect("ensure dirs");
    let mut settings = VoxSettings::default();
    settings.dictation.enabled = enabled;
    settings.dictation.interaction_mode = interaction_mode;
    settings.dictation.hotkey = SEEDED_HOTKEY.to_string();
    settings.dictation.output_mode = output_mode;
    settings.save(paths).expect("seed settings file");
}

/// PURPOSE:  VoiceHost+Exclusive boot must arm the dictation hotkey through
///           the injected driver with the configured shortcut, or no press
///           can ever start dictation on a headless host.
/// SCENARIO: Seed settings (enabled, PTT, distinctive hotkey), boot
///           VoiceHost+Exclusive with mock ports on a temp root.
/// ASSERTS:  Boot succeeds and the mock driver recorded exactly the seeded
///           shortcut string, with a captured action sender.
/// CLASS:    contract
/// REQUIRES: none (registration precedes any model load)
/// MUTANT:   Drop the `hotkey_driver.register(...)` call at the end of
///           `init_dictation_hotkey_listener` — no registration recorded.
#[tokio::test]
async fn voicehost_exclusive_boot_registers_seeded_dictation_hotkey() {
    let _session = pin_non_gnome_session();
    let dir = tempfile::tempdir().expect("tempdir");
    let mut paths = VoxPaths::resolve(HostPathsConfig::from_app_data_dir(dir.path().to_path_buf()));
    paths.models = real_models_dir();
    let paths = Arc::new(paths);
    seed_settings(&paths, DictationOutputMode::Stdout);

    let ports = TestPorts::new();
    let runtime = boot_runtime_test(
        RuntimeProfile::VoiceHost,
        HostMode::Exclusive,
        &ports,
        Arc::clone(&paths),
    )
    .await
    .expect("VoiceHost+Exclusive boot must succeed");

    assert_eq!(
        ports.hotkey_driver.registered.lock().clone(),
        vec![SEEDED_HOTKEY.to_string()],
        "driver must record exactly the seeded shortcut"
    );
    assert!(
        ports.hotkey_driver.captured_sender().is_some(),
        "driver must capture the action sender for press injection"
    );

    drop(runtime);
}

/// PURPOSE:  A hotkey press through the driver's own channel must drive a
///           full dictation round-trip, or the headless host's primary voice
///           entry point is dead on arrival.
/// SCENARIO: VoiceHost+Exclusive boot (Stdout event-only output, seeded
///           hotkey); wire a
///           real VAD actor + real STT worker + router onto the booted state
///           without touching the listener's engine slot; Toggle-press via
///           the captured sender, stream the briefing clip at realtime pace,
///           Toggle-release; the transcript must land on the mock event sink.
/// ASSERTS:  A targeted `TranscriptFinal` (owner Dictation) reaches
///           `MockEventSink` with text similar to the clip ground truth, and
///           the recorded halo actions are exactly `[Show]`.
/// CLASS:    happy-path
/// REQUIRES: Nemotron STT model under the models root
/// MUTANT:   Drop the `VoxEvent::PttStart` send in the dictation listener
///           loop — no dictation session ever starts.
#[tokio::test]
async fn hotkey_press_round_trips_dictation_to_halo_transcript() {
    let _session = pin_non_gnome_session();
    let dir = tempfile::tempdir().expect("tempdir");
    let mut paths = VoxPaths::resolve(HostPathsConfig::from_app_data_dir(dir.path().to_path_buf()));
    paths.models = real_models_dir();
    let paths = Arc::new(paths);
    seed_settings(&paths, DictationOutputMode::Stdout);

    let nemotron_dir = paths.models.join(NEMOTRON_MODEL_DIR);
    assert!(
        nemotron_dir.exists(),
        "Nemotron model dir must exist at {nemotron_dir:?}"
    );

    let ports = TestPorts::new();
    let runtime = boot_runtime_test(
        RuntimeProfile::VoiceHost,
        HostMode::Exclusive,
        &ports,
        Arc::clone(&paths),
    )
    .await
    .expect("VoiceHost+Exclusive boot must succeed");
    let state = Arc::clone(runtime.state());

    let press_tx = ports
        .hotkey_driver
        .captured_sender()
        .expect("boot must capture the hotkey action sender");

    let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();

    // Real STT worker onto the router channel (E2eVoiceRig pattern).
    let (stt_tx, stt_rx) = mpsc::channel();
    let stt_provider = Box::new(
        EmbeddedSttProvider::new(&nemotron_dir, "nemotron", 2)
            .expect("Failed to instantiate EmbeddedSttProvider with Nemotron"),
    ) as Box<dyn SttProvider>;
    let stt_channels = SttActorChannels {
        rx: stt_rx,
        pipeline_event_tx: Some(event_tx.clone()),
        partial_emitter: None,
        diagnostics_audio_dir: None,
    };
    let stt_handles = SttActorHandles {
        cancel_flag: Arc::new(AtomicBool::new(false)),
        engine_shutdown: Arc::clone(&state.pipeline.engine_shutdown),
    };
    let stt_join =
        spawn_stt_worker(stt_channels, stt_provider, stt_handles).expect("spawn STT worker");

    let vad_config = VadActorConfig {
        paths: Arc::clone(&state.paths),
        initial_threshold: vox_core::core::defaults::DEFAULT_VAD_THRESHOLD,
        initial_silence_duration_ms: vox_core::core::defaults::DEFAULT_VAD_SILENCE_DURATION_MS,
        initial_speech_onset_ms: vox_core::core::defaults::DEFAULT_VAD_SPEECH_ONSET_MS,
        initial_mode: InteractionMode::PTT,
        initial_audio_mode: AudioOutputMode::Headset,
    };
    let vad_shutdown = Arc::new(AtomicBool::new(false));
    let (vad_cmd_tx, mut producer, vad_join) = common::harness::setup_vad_actor(
        common::harness::create_test_vad_backend(
            vox_core::services::vad::VadBackendOption::SileroVad,
            vox_core::core::defaults::DEFAULT_VAD_THRESHOLD,
        ),
        stt_tx.clone(),
        vad_config,
        Arc::clone(&state.pipeline.assistant_state_atomic),
        Arc::clone(&state.pipeline.turn_id),
        Arc::new(AtomicBool::new(false)),
        Arc::clone(&state.pipeline.ingestion_gate),
        Arc::clone(&vad_shutdown),
        event_tx.clone(),
    );
    // Pre-attach the rig engine + event_tx so the listener's Press dispatch
    // reaches this router instead of booting the production audio engine.
    common::harness::attach_mock_engine_with_llm_vad_to_state(
        &state,
        stt_tx,
        vad_cmd_tx.clone(),
        None,
    );
    *state.event_tx.lock() = Some(event_tx.clone());
    let router_join = vox_core::pipeline::router::spawn_router(Arc::clone(&state), event_rx)
        .expect("spawn production router");

    {
        let mut settings = state.settings.write().unwrap();
        settings.interaction.mode = InteractionMode::PTT;
    }
    state
        .owner
        .store(InteractionOwner::Dictation as u32, Ordering::Relaxed);
    state.pipeline.set_state(InteractionState::Ready);
    transition_dictation(InteractionState::Ready, &state);
    state.pipeline.update_ingestion_gate();

    // Press ONLY through the captured driver sender (no direct VoxEvent).
    press_tx
        .send(HotkeyAction::Toggle)
        .expect("press via captured mock driver sender");
    assert!(
        common::harness::wait_for_dictation_state(&state, InteractionState::Listening, DEADLINE,)
            .await,
        "dictation must reach Listening after press, saw {:?}",
        state.pipeline.dictation_state()
    );

    let clip_path = common::paths::get_asset_path(common::ASSET_SUPERTONIC_01_EN_FILENAME);
    let audio = common::audio::decode_wav_to_mono_16k(&clip_path)
        .unwrap_or_else(|e| panic!("Failed to decode {}: {}", clip_path.display(), e));
    common::audio::stream_audio_to_ring_buffer_paced(&audio, &mut producer, Some(1.0));
    common::audio::wait_for_buffer_drain(&producer, 5);

    press_tx
        .send(HotkeyAction::Toggle)
        .expect("release via captured mock driver sender");

    // Positive exit: the final transcript on the mock sink (targeted Halo).
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut transcript: Option<String> = None;
    while Instant::now() < deadline {
        for (target, event) in ports.event_sink.targeted_snapshot() {
            if let IpcEvent::TranscriptFinal(payload) = event {
                assert_eq!(target, vox_core::core::state::AppWindow::Halo);
                assert_eq!(payload.owner, Some(InteractionOwner::Dictation));
                transcript = Some(payload.text);
                break;
            }
        }
        if transcript.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let text = transcript.expect("final dictation transcript must reach MockEventSink");
    assert!(
        common::scoring::calculate_similarity(&text, common::CLIP_01_EN_GROUND_TRUTH) >= 0.80,
        "transcript {text:?} must match clip ground truth"
    );
    assert_eq!(
        ports.event_sink.halo_actions.lock().clone(),
        vec![HaloWindowAction::Show, HaloWindowAction::Destroy],
        "Halo output must record Show on open and Destroy on session close"
    );

    // Teardown: router, VAD, STT joins are all expected, never swallowed.
    let _ = event_tx.send(VoxEvent::Shutdown);
    router_join.join().expect("router thread panicked");
    let _ = vad_cmd_tx.send(VadCommand::Shutdown);
    vad_shutdown.store(true, Ordering::Relaxed);
    vad_join.join().expect("VAD actor thread panicked");
    state
        .pipeline
        .engine_shutdown
        .store(true, Ordering::Relaxed);
    stt_join.join().expect("STT worker thread panicked");

    drop(runtime);
}

/// PURPOSE:  With no STT weights on disk, boot and press must stay lazy and
///           fabricate nothing — weights load on-demand (RULE-DICT-04), so a
///           missing model must never turn into a phantom transcript.
/// SCENARIO: VoiceHost+Exclusive boot against an empty models dir (Paste
///           output, so the listening notification acts as a sentinel);
///           Toggle-press twice via the captured sender. Traced production
///           behavior: `EmbeddedSttProvider::new` defers weight loading to
///           first inference, so the on-demand engine boot on press still
///           succeeds; only an actual transcription would fail to load.
/// ASSERTS:  Boot succeeds and registers; press #1 reaches Listening
///           (router accepts PttStart from the boot-initialized Ready)
///           and press #2 — sent past the listener's 600ms auto-repeat
///           guard, so it is a Release — returns dictation to Ready
///           via the no-speech/error recovery paths; the engine slot
///           is `Some` (lazy on-demand boot), no `TranscriptFinal` was
///           emitted, and no halo action was recorded. (The pre-F3
///           second-Listening-sentinel proof encoded the old
///           Idle-at-boot defect and was replaced by this cycle proof.)
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Eagerly construct the Nemotron engine inside
///           `EmbeddedSttProvider::new` — press-time engine boot would fail
///           on the empty models dir and the slot would stay `None`.
#[tokio::test]
async fn missing_stt_model_press_boots_engine_lazily_without_transcript() {
    if common::env_guard::skip_if_unavailable(common::env_guard::audio_input_available()) {
        return;
    }
    let _session = pin_non_gnome_session();
    let dir = tempfile::tempdir().expect("tempdir");
    let mut paths = VoxPaths::resolve(HostPathsConfig::from_app_data_dir(dir.path().to_path_buf()));
    let empty_models = dir.path().join("empty-models");
    std::fs::create_dir_all(&empty_models).expect("create empty models dir");
    paths.models = empty_models;
    let paths = Arc::new(paths);
    seed_settings(&paths, DictationOutputMode::Paste);

    let ports = TestPorts::new();
    let runtime = boot_runtime_test(
        RuntimeProfile::VoiceHost,
        HostMode::Exclusive,
        &ports,
        Arc::clone(&paths),
    )
    .await
    .expect("boot must succeed lazily without STT weights (RULE-DICT-04)");
    let state = Arc::clone(runtime.state());

    assert_eq!(
        ports.hotkey_driver.registered.lock().clone(),
        vec![SEEDED_HOTKEY.to_string()],
        "registration must happen even with no models on disk"
    );
    let press_tx = ports
        .hotkey_driver
        .captured_sender()
        .expect("boot must capture the hotkey action sender");

    // Sentinel channel (traced): the feedback actor's `show_listening` calls
    // `show_replaceable` (mock returns 0), falls back to `notify_transient`,
    // whose deterministic channel for (Dictation, Info, Transient) delivers
    // a toast — recorded by the mock alert sink under title "Dictation".
    let dictation_notifications = |ports: &TestPorts| {
        ports
            .alert_sink
            .delivered
            .lock()
            .iter()
            .filter(|(title, _)| title == "Dictation")
            .count()
    };

    let pressed_at = Instant::now();
    press_tx
        .send(HotkeyAction::Toggle)
        .expect("press via captured mock driver sender");

    // Sentinel 1: the listener mapped the Toggle to a Press and fired the
    // listening notification before attempting the engine boot.
    let deadline = Instant::now() + DEADLINE;
    while dictation_notifications(&ports) < 1 {
        assert!(
            Instant::now() < deadline,
            "first press must produce the listening notification sentinel"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Press #1 completion proof (post-F3): the router accepted PttStart
    // from the boot-initialized Ready state and moved dictation to
    // Listening. Bounded poll on the production state read.
    let deadline = Instant::now() + DEADLINE;
    while state.pipeline.dictation_state() != InteractionState::Listening {
        assert!(
            Instant::now() < deadline,
            "first press must reach Listening (PttStart accepted), saw {:?}",
            state.pipeline.dictation_state()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Respect the listener's 600ms auto-repeat guard (and 300ms
    // re-trigger throttle) measured from press #1, so press #2 is a
    // true Release rather than an ignored toggle.
    while pressed_at.elapsed() < Duration::from_millis(700) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    press_tx
        .send(HotkeyAction::Toggle)
        .expect("second press via captured mock driver sender");

    // Cycle completion proof: Release -> PttStop -> the no-speech Ready
    // short-circuit, or STT load failure -> error recovery to Ready.
    // Bounded poll on the production state read.
    let deadline = Instant::now() + DEADLINE;
    while state.pipeline.dictation_state() != InteractionState::Ready {
        assert!(
            Instant::now() < deadline,
            "second press (Release) must return dictation to Ready, saw {:?}",
            state.pipeline.dictation_state()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    assert!(
        state.engine.lock().await.is_some(),
        "on-demand engine boot must succeed lazily (weights deferred to first inference)"
    );
    let targeted = ports.event_sink.targeted_snapshot();
    assert!(
        !targeted
            .iter()
            .any(|(_, e)| matches!(e, IpcEvent::TranscriptFinal(_))),
        "no transcript may be emitted when the STT model is missing"
    );
    assert_eq!(
        ports.event_sink.halo_actions.lock().clone(),
        vec![HaloWindowAction::Show, HaloWindowAction::Destroy],
        "Paste output must record Show on open and Destroy on session close (feedback is always-on)"
    );

    drop(runtime);
}

/// PURPOSE:  With dictation enabled on disk, boot must leave the
///           dictation atomic at Ready before any press, or the first
///           hotkey press on a headless host races a not-yet-armed
///           pipeline (HITL defect: shell used to patch this up).
/// SCENARIO: Seed settings (enabled, PTT, Paste), boot
///           VoiceHost+Exclusive; no press, no shell, no setter called
///           by the test.
/// SEAM:     VoxRuntime::boot -> AppState construction init ->
///           state.pipeline.dictation_state().
/// USES:     boot_runtime_test rig; production state read only.
/// ASSERTS:  Immediately after boot, dictation_state() == Ready.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   In `PipelineAtomics::new` (pipeline/atomics.rs), initialize
///           `dictation_state_atomic` to Idle unconditionally (ignore
///           the `dictation_enabled` argument).
#[tokio::test]
async fn enabled_seeded_boot_leaves_dictation_ready_without_press() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut paths = VoxPaths::resolve(HostPathsConfig::from_app_data_dir(dir.path().to_path_buf()));
    paths.models = real_models_dir();
    let paths = Arc::new(paths);
    seed_dictation_settings(
        &paths,
        true,
        DictationInteractionMode::Ptt,
        DictationOutputMode::Paste,
    );

    let ports = TestPorts::new();
    let runtime = boot_runtime_test(
        RuntimeProfile::VoiceHost,
        HostMode::Exclusive,
        &ports,
        Arc::clone(&paths),
    )
    .await
    .expect("VoiceHost+Exclusive boot must succeed");

    assert_eq!(
        runtime.state().pipeline.dictation_state(),
        InteractionState::Ready,
        "enabled seeded settings must boot dictation at Ready"
    );

    drop(runtime);
}

/// PURPOSE:  With dictation disabled on disk, boot must leave the
///           dictation atomic at Idle, or a disabled feature presents
///           as armed to every hotkey/router consumer.
/// SCENARIO: Seed settings (disabled, PTT, Paste), boot
///           VoiceHost+Exclusive; no press, no override.
/// SEAM:     VoxRuntime::boot -> AppState construction init ->
///           state.pipeline.dictation_state().
/// USES:     boot_runtime_test rig; production state read only.
/// ASSERTS:  Immediately after boot, dictation_state() == Idle.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   In `PipelineAtomics::new` (pipeline/atomics.rs), initialize
///           `dictation_state_atomic` to Ready unconditionally (ignore
///           the `dictation_enabled` argument).
#[tokio::test]
async fn disabled_seeded_boot_leaves_dictation_idle() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut paths = VoxPaths::resolve(HostPathsConfig::from_app_data_dir(dir.path().to_path_buf()));
    paths.models = real_models_dir();
    let paths = Arc::new(paths);
    seed_dictation_settings(
        &paths,
        false,
        DictationInteractionMode::Ptt,
        DictationOutputMode::Paste,
    );

    let ports = TestPorts::new();
    let runtime = boot_runtime_test(
        RuntimeProfile::VoiceHost,
        HostMode::Exclusive,
        &ports,
        Arc::clone(&paths),
    )
    .await
    .expect("VoiceHost+Exclusive boot must succeed");

    assert_eq!(
        runtime.state().pipeline.dictation_state(),
        InteractionState::Idle,
        "disabled seeded settings must boot dictation at Idle"
    );

    drop(runtime);
}

/// PURPOSE:  An ephemeral `dictation_arm=true` override must move the
///           boot-initialized Idle atomic to Ready, or `vox serve
///           --mode/--output` arms registration without arming state.
/// SCENARIO: Seed settings (disabled, PTT, Paste); boot
///           VoiceHost+Exclusive with
///           BootOverride{ dictation_arm: Some(true) }.
/// SEAM:     VoxRuntime::boot -> apply_boot_override ->
///           transition_dictation -> dictation_state().
/// USES:     boot_runtime_test_with_override rig; production state
///           read only (the test never calls a setter).
/// ASSERTS:  Immediately after boot, dictation_state() == Ready even
///           though the on-disk settings remain disabled.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Delete the `transition_dictation(target, state)` call in
///           `apply_boot_override` (core/runtime.rs) — the settings
///           flag flips but the atomic stays Idle.
#[tokio::test]
async fn override_arm_true_on_disabled_seed_leaves_dictation_ready() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut paths = VoxPaths::resolve(HostPathsConfig::from_app_data_dir(dir.path().to_path_buf()));
    paths.models = real_models_dir();
    let paths = Arc::new(paths);
    seed_dictation_settings(
        &paths,
        false,
        DictationInteractionMode::Ptt,
        DictationOutputMode::Paste,
    );

    let ports = TestPorts::new();
    let runtime = boot_runtime_test_with_override(
        RuntimeProfile::VoiceHost,
        HostMode::Exclusive,
        &ports,
        Arc::clone(&paths),
        BootOverride {
            dictation_arm: Some(true),
            ..BootOverride::default()
        },
    )
    .await
    .expect("VoiceHost+Exclusive boot with override must succeed");

    assert_eq!(
        runtime.state().pipeline.dictation_state(),
        InteractionState::Ready,
        "arm override must move dictation from Idle to Ready at boot"
    );

    drop(runtime);
}

/// PURPOSE:  An ephemeral `dictation_arm=false` override must move the
///           boot-initialized Ready atomic to Idle, or a serve run
///           that disarms dictation still accepts presses as armed.
/// SCENARIO: Seed settings (enabled, PTT, Paste); boot
///           VoiceHost+Exclusive with
///           BootOverride{ dictation_arm: Some(false) }.
/// SEAM:     VoxRuntime::boot -> apply_boot_override ->
///           transition_dictation -> dictation_state().
/// USES:     boot_runtime_test_with_override rig; production state
///           read only (the test never calls a setter).
/// ASSERTS:  Immediately after boot, dictation_state() == Idle even
///           though the on-disk settings remain enabled.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Swap the transition targets in `apply_boot_override`
///           (arm -> Idle, disarm -> Ready) — both override seams then
///           read the opposite state.
#[tokio::test]
async fn override_arm_false_on_enabled_seed_leaves_dictation_idle() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut paths = VoxPaths::resolve(HostPathsConfig::from_app_data_dir(dir.path().to_path_buf()));
    paths.models = real_models_dir();
    let paths = Arc::new(paths);
    seed_dictation_settings(
        &paths,
        true,
        DictationInteractionMode::Ptt,
        DictationOutputMode::Paste,
    );

    let ports = TestPorts::new();
    let runtime = boot_runtime_test_with_override(
        RuntimeProfile::VoiceHost,
        HostMode::Exclusive,
        &ports,
        Arc::clone(&paths),
        BootOverride {
            dictation_arm: Some(false),
            ..BootOverride::default()
        },
    )
    .await
    .expect("VoiceHost+Exclusive boot with override must succeed");

    assert_eq!(
        runtime.state().pipeline.dictation_state(),
        InteractionState::Idle,
        "disarm override must move dictation from Ready to Idle at boot"
    );

    drop(runtime);
}

/// Runs one standby-unload phase: boot with a 2s seeded idle timeout,
/// Toggle-press to boot the engine lazily and open a session, put the
/// Assistant to Sleeping first when `sleeping_phase` is set, then
/// Toggle-release back to Ready with the engine warm, and require the
/// standby monitor to empty the engine slot while dictation stays
/// Ready and the Assistant state is preserved. One boot/stop cycle per
/// process (testing-style-guide §13: repeated Sherpa init/teardown in
/// one process segfaults — observed SIGSEGV on the second cycle).
/// Stands in for a manual session end followed by standby inactivity.
async fn standby_unload_phase(sleeping_phase: bool) {
    if common::env_guard::skip_if_unavailable(common::env_guard::audio_input_available()) {
        return;
    }
    let _session = pin_non_gnome_session();
    let dir = tempfile::tempdir().expect("tempdir");
    let mut paths = VoxPaths::resolve(HostPathsConfig::from_app_data_dir(dir.path().to_path_buf()));
    paths.models = real_models_dir();
    let paths = Arc::new(paths);
    seed_settings(&paths, DictationOutputMode::Paste);
    let mut seeded = VoxSettings::load(&paths);
    seeded.dictation.session_idle_timeout_secs = 2;
    seeded.save(&paths).expect("seed 2s idle timeout");

    let ports = TestPorts::new();
    let runtime = boot_runtime_test(
        RuntimeProfile::VoiceHost,
        HostMode::Exclusive,
        &ports,
        Arc::clone(&paths),
    )
    .await
    .expect("VoiceHost+Exclusive boot must succeed");
    let state = Arc::clone(runtime.state());
    let press_tx = ports
        .hotkey_driver
        .captured_sender()
        .expect("boot must capture the hotkey action sender");

    let expected_assistant = if sleeping_phase {
        InteractionState::Sleeping
    } else {
        InteractionState::Idle
    };

    // Press 1: lazy engine boot + session open.
    let press1_at = Instant::now();
    press_tx
        .send(HotkeyAction::Toggle)
        .expect("press 1 via captured mock driver sender");
    assert!(
        common::harness::wait_for_dictation_state(&state, InteractionState::Listening, DEADLINE,)
            .await,
        "press 1 must reach Listening, saw {:?}",
        state.pipeline.dictation_state()
    );
    assert!(
        state.engine.lock().await.is_some(),
        "press 1 must boot the engine lazily"
    );

    if sleeping_phase {
        state.pipeline.set_state(InteractionState::Sleeping);
    }

    // Press 2 (past the toggle throttle): session closes, engine warm.
    while press1_at.elapsed() < Duration::from_millis(700) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    press_tx
        .send(HotkeyAction::Toggle)
        .expect("press 2 via captured mock driver sender");
    assert!(
        common::harness::wait_for_dictation_state(&state, InteractionState::Ready, DEADLINE,).await,
        "press 2 must return dictation to Ready, saw {:?}",
        state.pipeline.dictation_state()
    );

    // Standby unload: engine slot empties while both track states hold.
    let deadline = Instant::now() + DEADLINE;
    while state.engine.lock().await.is_some() {
        assert!(
            Instant::now() < deadline,
            "standby timeout must unload the engine (sleeping_phase={sleeping_phase})"
        );
        assert_eq!(
            state.pipeline.dictation_state(),
            InteractionState::Ready,
            "dictation must stay Ready across standby unload"
        );
        assert_eq!(
            state.pipeline.state(),
            expected_assistant,
            "Assistant state must be preserved across standby unload"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        state.pipeline.dictation_state(),
        InteractionState::Ready,
        "dictation must stay Ready after standby unload"
    );
    assert_eq!(
        state.pipeline.state(),
        expected_assistant,
        "Assistant state must survive standby unload"
    );

    drop(runtime);
}

/// PURPOSE:  After a manual session end, standby in `Ready` beyond
///           `session_idle_timeout_secs` under Assistant Idle must
///           unload STT/capture while keeping dictation `Ready`, or
///           idle RAM and a lit microphone persist forever after the
///           first press (RULE-DICT-04.2).
/// SCENARIO: VoiceHost+Exclusive boot with seeded
///           session_idle_timeout_secs=2; Toggle-press boots the
///           engine lazily, second Toggle returns to Ready with the
///           engine warm; the standby monitor must then unload.
/// SEAM:     hotkey Toggle -> router PttToggle -> Ready ->
///           spawn_dictation_idle_monitor standby timeout ->
///           stop_audio_engine (engine slot emptied, Idle preserved).
/// ASSERTS:  Engine slot becomes None while dictation stays Ready and
///           Assistant stays Idle.
/// CLASS:    contract
/// REQUIRES: none (real engine boot on press, as in the missing-model seam)
/// MUTANT:   Replace the `stop_audio_engine(&state).await` call in the
///           standby branch of `spawn_dictation_idle_monitor_with_timeout`
///           (pipeline/lifecycle.rs) with a no-op — the engine slot
///           never empties and the unload poll times out.
#[tokio::test]
async fn standby_timeout_unloads_engine_under_assistant_idle() {
    standby_unload_phase(false).await;
}

/// PURPOSE:  The same standby unload under Assistant Sleeping must
///           preserve `Sleeping` (RULE-DICT-04.2/04.3): unloading must
///           not resurrect the Assistant track to Idle/Ready.
/// SCENARIO: As the Idle phase, but the Assistant is put to Sleeping
///           while the session is Listening, before release to Ready.
/// SEAM:     hotkey Toggle -> router PttToggle -> Ready (Assistant
///           Sleeping) -> standby timeout -> stop_audio_engine
///           (engine slot emptied, Sleeping preserved).
/// ASSERTS:  Engine slot becomes None while dictation stays Ready and
///           Assistant stays Sleeping.
/// CLASS:    contract
/// REQUIRES: none (real engine boot on press, as in the missing-model seam)
/// MUTANT:   In the standby predicate of
///           `spawn_dictation_idle_monitor_with_timeout`
///           (pipeline/lifecycle.rs), reduce the Assistant match to
///           `InteractionState::Idle` only — the Sleeping phase never
///           unloads and its poll times out.
#[tokio::test]
async fn standby_timeout_unloads_engine_under_assistant_sleeping() {
    standby_unload_phase(true).await;
}

// ============================================================================
// GNOME Wayland shortcut gate (b96d9d0aa) — init-time registration decision
// ============================================================================

/// Restores the session env vars the gate subtests overwrite.
struct SessionEnvGuard {
    saved: Vec<(&'static str, Option<String>)>,
}

impl SessionEnvGuard {
    fn new(vars: &[&'static str]) -> Self {
        Self {
            saved: vars.iter().map(|v| (*v, std::env::var(v).ok())).collect(),
        }
    }
}

impl Drop for SessionEnvGuard {
    fn drop(&mut self) {
        for (var, value) in &self.saved {
            match value {
                Some(value) => std::env::set_var(var, value),
                None => std::env::remove_var(var),
            }
        }
    }
}

/// Pins a non-GNOME session for subtests that exercise the in-process
/// registration path, whose behavior the GNOME Wayland gate suppresses.
/// Without the pin those subtests pass or fail with the host session.
fn pin_non_gnome_session() -> SessionEnvGuard {
    let guard = SessionEnvGuard::new(&[
        "XDG_SESSION_TYPE",
        "XDG_CURRENT_DESKTOP",
        "WAYLAND_DISPLAY",
        "VOX_MODELS_DIR",
    ]);
    std::env::set_var("XDG_SESSION_TYPE", "x11");
    std::env::set_var("XDG_CURRENT_DESKTOP", "KDE");
    std::env::remove_var("WAYLAND_DISPLAY");
    // A prior subtest's TempPathsGuard drop leaves VOX_HOME pointing at an
    // isolated dummy root; env-resolved model paths then miss the real
    // models. Pin the models root the pinned subtests already boot against.
    if std::env::var("VOX_MODELS_DIR").is_err() {
        std::env::set_var("VOX_MODELS_DIR", real_models_dir());
    }
    guard
}

/// Runs init_dictation_hotkey_listener under a pinned session env and
/// returns the shortcuts the injected driver was asked to register.
/// GSETTINGS_BACKEND=memory keeps the GNOME media-key sync the init
/// performs from touching the host dconf database.
#[cfg(target_os = "linux")]
async fn hotkey_registration_under_session(
    session_type: &str,
    desktop: &str,
    wayland_display: Option<&str>,
) -> Vec<String> {
    use vox_core::{
        core::events::HotkeyDriver, services::dictation::hotkey::init_dictation_hotkey_listener,
    };

    let _env = SessionEnvGuard::new(&[
        "XDG_SESSION_TYPE",
        "XDG_CURRENT_DESKTOP",
        "WAYLAND_DISPLAY",
        "GSETTINGS_BACKEND",
    ]);
    std::env::set_var("XDG_SESSION_TYPE", session_type);
    std::env::set_var("XDG_CURRENT_DESKTOP", desktop);
    match wayland_display {
        Some(value) => std::env::set_var("WAYLAND_DISPLAY", value),
        None => std::env::remove_var("WAYLAND_DISPLAY"),
    }
    std::env::set_var("GSETTINGS_BACKEND", "memory");

    let (_guard, ports, state) = common::harness::setup_isolated_app_state().await;
    let driver: Arc<dyn HotkeyDriver> = Arc::clone(&ports.hotkey_driver) as Arc<dyn HotkeyDriver>;
    let _tx = init_dictation_hotkey_listener(
        state,
        SEEDED_HOTKEY,
        tokio::runtime::Handle::current(),
        driver,
    )
    .expect("hotkey listener init must succeed");

    let registered = ports.hotkey_driver.registered.lock().clone();
    registered
}

/// PURPOSE:  On GNOME Wayland, registering the dictation shortcut in-process
///           is a dead grab: the media-keys binding via vox-trigger owns it,
///           and a duplicate registration can only fail or shadow the real
///           path (the b96d9d0aa gate).
/// SCENARIO: Init the dictation hotkey listener under a pinned GNOME
///           Wayland session env with a recording driver.
/// ASSERTS:  Init succeeds (listener armed on the returned channel) and the
///           driver records zero registrations.
/// CLASS:    regression
/// REQUIRES: Linux; gsettings writes isolated via GSETTINGS_BACKEND=memory
/// MUTANT:   Remove the gnome_wayland_media_keys branch so register() runs
///           unconditionally in init_dictation_hotkey_listener.
// SCENE:    GNOME Wayland dictation shortcut is owned by vox-trigger, not the process
// SEAM:     init_dictation_hotkey_listener -> HotkeyDriver::register calls
// ASSERTS:  zero registrations under GNOME Wayland; init still returns Ok
// MUTANT:   Delete the `if gnome_wayland_media_keys { ... } else` gate in hotkey.rs
#[cfg(target_os = "linux")]
#[tokio::test]
async fn gnome_wayland_init_skips_in_process_hotkey_registration() {
    let registered = hotkey_registration_under_session("wayland", "GNOME", Some("wayland-1")).await;
    assert!(
        registered.is_empty(),
        "GNOME Wayland must skip in-process registration, got {registered:?}"
    );
}

/// PURPOSE:  The GNOME gate must not swallow registration on sessions where
///           the in-process driver is the only shortcut path (X11/KDE):
///           skipping there leaves dictation with no trigger at all.
/// SCENARIO: Init the dictation hotkey listener under a pinned non-GNOME
///           X11 session env with a recording driver.
/// ASSERTS:  The driver records exactly the configured shortcut string.
/// CLASS:    regression
/// REQUIRES: Linux
/// MUTANT:   Invert the gate condition so registration is skipped on
///           non-GNOME sessions and attempted on GNOME Wayland.
// SCENE:    Non-GNOME sessions keep the in-process global-shortcut registration
// SEAM:     init_dictation_hotkey_listener -> HotkeyDriver::register calls
// ASSERTS:  exactly [SEEDED_HOTKEY] registered under X11/KDE
// MUTANT:   Negate `gnome_wayland_media_keys` in the registration gate
#[cfg(target_os = "linux")]
#[tokio::test]
async fn non_gnome_init_registers_dictation_hotkey_in_process() {
    let registered = hotkey_registration_under_session("x11", "KDE", None).await;
    assert_eq!(
        registered,
        vec![SEEDED_HOTKEY.to_string()],
        "non-GNOME session must register the configured shortcut in-process"
    );
}
