//! ============================================================================
//! benches/common/pipeline_harness.rs — E2E Audio-In to Audio-Out Pipeline Harness
//! ============================================================================

use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc, Arc,
    },
};

use ringbuf::{traits::Split, HeapRb};
use vox_lib::{
    config::{AudioOutputMode, VoxSettings},
    core::{
        error::DictationError,
        events::{
            AlertSink, DeliveryOutcome, EventSink, HotkeyAction, HotkeyDriver, Severity,
            InteractionMode, IpcEvent, TransientAlert, TrayWindowAction, VoxEvent,
        },
        state::{AppState, AppStatePorts, AppWindow, TelemetryState, VoxEngine},
    },
    services::{
        audio::{
            aec::{spawn_aec_worker, AecCommand, AecProcessor},
            playback::PlaybackEngineHandles,
            sink::{PlaybackReferenceTap, PlaybackStreamContext},
            AudioStream, PlaybackEngine, AEC_REFERENCE_BUFFER_SAMPLES, PLAYBACK_BUFFER_SAMPLES,
        },
        stt::{
            actor::{spawn_stt_worker, SttActorChannels, SttActorHandles, SttCommand},
            EmbeddedSttProvider, SttProvider,
        },
        vad::{
            actor::{spawn_vad_actor, VadActorChannels, VadActorConfig, VadActorHandles},
            earshot_vad::EarshotVadEngine,
            VadBackend, VadCommand,
        },
    },
};

const BENCH_DB_FILENAME: &str = "bench.db";

/// RAII guard to initialize VoxPaths with an isolated temporary root directory and benchmark fixture database.
pub struct BenchPathsGuard {
    _dir: tempfile::TempDir,
    prev_vox_home: Option<String>,
    paths: Arc<vox_lib::utils::paths::VoxPaths>,
}

impl BenchPathsGuard {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("Failed to create temporary directory for benchmark");
        let temp_path = dir.path().to_path_buf();

        // Seed benchmark database from benches/assets/bench_vox.db if available
        let candidates = [
            PathBuf::from("benches/assets/bench_vox.db"),
            PathBuf::from("app/src-tauri/benches/assets/bench_vox.db"),
            PathBuf::from("../benches/assets/bench_vox.db"),
            PathBuf::from("tests/assets/test_vox.db"),
            PathBuf::from("app/src-tauri/tests/assets/test_vox.db"),
        ];
        for c in &candidates {
            if c.exists() {
                let target_db = temp_path.join(BENCH_DB_FILENAME);
                let _ = std::fs::copy(c, &target_db);
                break;
            }
        }

        // Symlink existing models and voices directory from ~/.vox so embedded providers can load weights
        if let Some(home) = dirs::home_dir() {
            let real_vox = home.join(".vox");
            let real_models = real_vox.join("models");
            if real_models.exists() {
                #[cfg(unix)]
                let _ = std::os::unix::fs::symlink(&real_models, temp_path.join("models"));
            }
            let real_voices = real_vox.join("voices");
            if real_voices.exists() {
                #[cfg(unix)]
                let _ = std::os::unix::fs::symlink(&real_voices, temp_path.join("voices"));
            }
        }

        let prev_vox_home = std::env::var("VOX_HOME").ok();
        std::env::set_var("VOX_HOME", &temp_path);
        let paths = Arc::new(vox_lib::utils::paths::VoxPaths::resolve(
            vox_lib::utils::paths::HostPathsConfig::from_app_data_dir(temp_path.clone()),
        ));

        Self {
            _dir: dir,
            prev_vox_home,
            paths,
        }
    }
}

impl BenchPathsGuard {
    /// Returns the owned paths resolved for this guard's root.
    pub fn paths(&self) -> Arc<vox_lib::utils::paths::VoxPaths> {
        Arc::clone(&self.paths)
    }
}

impl Drop for BenchPathsGuard {
    fn drop(&mut self) {
        if let Some(ref prev) = self.prev_vox_home {
            std::env::set_var("VOX_HOME", prev);
        } else {
            std::env::remove_var("VOX_HOME");
        }
    }
}

pub type CapturePublishedTap = (
    Arc<parking_lot::Mutex<Vec<f32>>>,
    Arc<AtomicBool>,
    std::thread::JoinHandle<()>,
);

/// Bench-local capturing `EventSink`: benchmark assertions read the
/// `VoxEvent` channels, not IPC, so events are only counted, never routed.
pub struct BenchEventSink {
    pub emitted: Arc<parking_lot::Mutex<Vec<IpcEvent>>>,
}

impl EventSink for BenchEventSink {
    fn emit(&self, event: IpcEvent) -> Result<(), String> {
        self.emitted.lock().push(event);
        Ok(())
    }

    fn emit_to(&self, _target: AppWindow, event: IpcEvent) -> Result<(), String> {
        self.emitted.lock().push(event);
        Ok(())
    }

    fn tray_window_action(&self, _action: TrayWindowAction) {}
}

struct BenchAlertSink;

impl AlertSink for BenchAlertSink {
    fn deliver_transient(&self, _alert: &TransientAlert<'_>) -> DeliveryOutcome {
        DeliveryOutcome::Shown
    }

    fn show_replaceable(
        &self,
        _title: &str,
        _message: &str,
        _severity: Severity,
        _duration_ms: u64,
    ) -> u32 {
        0
    }

    fn update_replaceable(
        &self,
        _server_id: u32,
        _title: &str,
        _message: &str,
        _severity: Severity,
        _duration_ms: u64,
    ) {
    }
}

/// Shared multi-thread bench runtime, replacing the deleted persistence
/// `get_tokio_handle()` global: leaked for the bench process lifetime so
/// `block_on` setup and spawned workers stay driven.
pub fn bench_runtime_handle() -> tokio::runtime::Handle {
    static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("Failed to build shared bench runtime")
        })
        .handle()
        .clone()
}

struct BenchHotkeyDriver;

impl HotkeyDriver for BenchHotkeyDriver {
    fn register(
        &self,
        _shortcut_str: &str,
        _hotkey_tx: tokio::sync::mpsc::UnboundedSender<HotkeyAction>,
    ) -> Result<(), DictationError> {
        Ok(())
    }
}

pub type E2ePipelineSetup = (
    Arc<BenchEventSink>,
    Arc<AppState>,
    Arc<parking_lot::Mutex<ringbuf::HeapProd<f32>>>,
    CapturePublishedTap,
    mpsc::Receiver<VoxEvent>,
    BenchPathsGuard,
);

/// Sets up production-wiring for an E2E pipeline run without CPAL hardware.
pub fn setup_e2e_pipeline(settings: VoxSettings) -> E2ePipelineSetup {
    let event_sink = Arc::new(BenchEventSink {
        emitted: Arc::new(parking_lot::Mutex::new(Vec::new())),
    });
    let (telemetry_tx, _telemetry_rx) = crossbeam_channel::unbounded();
    let telemetry = Arc::new(TelemetryState {
        telemetry_tx,
        latest_energy: Arc::new(AtomicU32::new(0)),
        latest_vad_prob: Arc::new(AtomicU32::new(0)),
        latest_low: Arc::new(AtomicU32::new(0)),
        latest_mid: Arc::new(AtomicU32::new(0)),
        latest_high: Arc::new(AtomicU32::new(0)),
        latest_playback_energy: Arc::new(AtomicU32::new(0)),
        latest_playback_low: Arc::new(AtomicU32::new(0)),
        latest_playback_mid: Arc::new(AtomicU32::new(0)),
        latest_playback_high: Arc::new(AtomicU32::new(0)),
        latest_sys_cpu: Arc::new(AtomicU32::new(0)),
        latest_sys_ram: Arc::new(AtomicU32::new(0)),
        latest_vox_cpu: Arc::new(AtomicU32::new(0)),
        latest_vox_ram: Arc::new(AtomicU32::new(0)),
        latest_stt_ms: Arc::new(AtomicU32::new(0)),
        latest_ttft_ms: Arc::new(AtomicU32::new(0)),
        latest_voice_latency_ms: Arc::new(AtomicU32::new(0)),
        latest_threads: Arc::new(AtomicU32::new(0)),
        latest_tts_rtf: Arc::new(AtomicU32::new(0)),
        latest_playback_start_ms: Arc::new(AtomicU32::new(0)),
        latest_persistence_rate: Arc::new(AtomicU32::new(0)),
        is_db_healthy: Arc::new(AtomicBool::new(true)),
        is_private_mode: Arc::new(AtomicBool::new(false)),
        dropped_telemetry_events: Arc::new(AtomicU64::new(0)),
    });

    // RAII isolated bench paths guard: copies benches/assets/bench_vox.db to temp VOX_HOME
    let _bench_guard = BenchPathsGuard::new();
    let rt_handle = bench_runtime_handle();
    let db_conn = rt_handle
        .block_on(vox_lib::persistence::VoxDb::open(
            &_bench_guard.paths().db,
        ))
        .expect("Failed to open bench database");
    let db = Arc::new(db_conn);
    let ports = AppStatePorts {
        event_sink: Arc::clone(&event_sink) as Arc<dyn EventSink>,
        alert_sink: Arc::new(BenchAlertSink) as Arc<dyn AlertSink>,
        runtime_handle: rt_handle.clone(),
        hotkey_driver: Arc::new(BenchHotkeyDriver) as Arc<dyn HotkeyDriver>,
        paths: _bench_guard.paths(),
    };
    let state = Arc::new(AppState::new(ports, None, telemetry, db));
    *state.settings.write().unwrap() = settings.clone();

    let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
    *state.event_tx.lock() = Some(event_tx.clone());

    // 1. Playback: real sink (consumer side) driven headlessly with the AEC
    // reference tap, mirroring src/core/engine.rs.
    let playback_rb = HeapRb::<f32>::new(PLAYBACK_BUFFER_SAMPLES);
    let (pb_prod, pb_cons) = playback_rb.split();

    let aec_ref_rb = HeapRb::<f32>::new(AEC_REFERENCE_BUFFER_SAMPLES);
    let (aec_ref_prod, aec_ref_cons) = aec_ref_rb.split();
    let reference_tap = PlaybackReferenceTap::new(aec_ref_prod);

    let pb_handles = PlaybackEngineHandles {
        cancel_flag: Arc::new(AtomicBool::new(false)),
        state_atomic: state.pipeline.assistant_state_atomic.clone(),
        current_turn_id: state.pipeline.turn_id.clone(),
        pending_synthesis_jobs: state.pipeline.pending_tts_jobs.clone(),
        sink_occupied: state.pipeline.sink_occupied.clone(),
        event_tx: event_tx.clone(),
        is_playback_muted: state.pipeline.is_playback_muted.clone(),
        turn_metrics: Some(state.turn_metrics.clone()),
    };
    let discard_request_pb = Arc::new(AtomicBool::new(false));
    let turn_armed_pb = Arc::new(AtomicBool::new(false));

    let telemetry_pb = vox_lib::services::audio::PlaybackTelemetryHandles {
        energy: state.telemetry.latest_playback_energy.clone(),
        low: state.telemetry.latest_playback_low.clone(),
        mid: state.telemetry.latest_playback_mid.clone(),
        high: state.telemetry.latest_playback_high.clone(),
        underruns: state.pipeline.playback_underruns.clone(),
    };
    let sink = PlaybackStreamContext::new(
        pb_cons,
        pb_handles.clone(),
        Arc::clone(&discard_request_pb),
        Arc::clone(&turn_armed_pb),
        Arc::new(AtomicBool::new(false)),
        &telemetry_pb,
        Some(reference_tap),
    );
    let playback_engine = Arc::new(PlaybackEngine::from_parts(
        pb_prod,
        pb_handles,
        discard_request_pb,
        turn_armed_pb,
        None,
        rt_handle.clone(),
    ));

    // Headless audio sink: pumps process_output_buffer and records the 48 kHz
    // downmix (left channel) that CPAL would deliver to the DAC.
    let captured_audio = Arc::new(parking_lot::Mutex::new(Vec::<f32>::new()));
    let audio_shutdown = Arc::new(AtomicBool::new(false));
    let pump_sink = Arc::new(parking_lot::Mutex::new(sink));
    let sink_for_thread = Arc::clone(&pump_sink);
    let captured_for_thread = Arc::clone(&captured_audio);
    let audio_shutdown_for_thread = Arc::clone(&audio_shutdown);
    let playback_pump = std::thread::Builder::new()
        .name("bench-audio-sink-pump".to_string())
        .spawn(move || {
            let mut stereo_out = [0.0f32; 960]; // 10 ms @ 48 kHz stereo
            while !audio_shutdown_for_thread.load(Ordering::Relaxed) {
                {
                    let mut sink = sink_for_thread.lock();
                    sink.process_output_buffer(&mut stereo_out);
                }
                let mut mono = captured_for_thread.lock();
                for frame in stereo_out.as_chunks::<2>().0.iter() {
                    mono.push(frame[0]);
                }
            }
        })
        .expect("Failed to spawn bench-audio-sink-pump");

    // 2. VAD Input RingBuffer & Actor (production defaults, not bench-local magic numbers)
    let input_rb = HeapRb::<f32>::new(65536);
    let (in_prod, in_cons) = input_rb.split();
    let in_prod_arc = Arc::new(parking_lot::Mutex::new(in_prod));

    let vad_engine = EarshotVadEngine::new(vox_lib::core::defaults::DEFAULT_VAD_THRESHOLD)
        .expect("Failed to initialize Earshot VAD");
    let vad_backend = VadBackend::Earshot(vad_engine);
    let (vad_cmd_tx, vad_cmd_rx) = mpsc::channel::<VadCommand>();

    // Capture -> AEC -> clean stream (production topology).
    let clean_rb = HeapRb::<f32>::new(65536);
    let (clean_prod, clean_cons) = clean_rb.split();
    let (aec_cmd_tx, aec_rx) = mpsc::channel::<AecCommand>();
    let aec = AecProcessor::new(Some(aec_ref_cons)).expect("Failed to create AecProcessor");
    let aec_handle = spawn_aec_worker(
        aec,
        in_cons,
        clean_prod,
        state.pipeline.engine_shutdown.clone(),
        Some(aec_rx),
    )
    .expect("Failed to spawn AEC worker");
    let in_cons = clean_cons; // VAD reads the clean stream, not the raw mic.

    // 3. STT Worker (Nemotron, resolved through the bench VOX_HOME so overrides are honored)
    let nemotron_dir = _bench_guard
        .paths()
        .models
        .join(vox_lib::services::stt::NEMOTRON_MODEL_DIR);
    let stt_provider = Box::new(
        EmbeddedSttProvider::new(&nemotron_dir, "nvidia_nemotron", 4)
            .expect("Failed to load Nemotron provider"),
    ) as Box<dyn SttProvider>;

    let (stt_tx, stt_rx) = mpsc::channel::<SttCommand>();
    let partial_emitter: Option<Arc<dyn Fn(u32, String) + Send + Sync>> = None;
    let stt_channels = SttActorChannels {
        rx: stt_rx,
        pipeline_event_tx: Some(event_tx.clone()),
        partial_emitter,
    };
    let stt_handles = SttActorHandles {
        cancel_flag: Arc::new(AtomicBool::new(false)),
        engine_shutdown: state.pipeline.engine_shutdown.clone(),
    };
    let stt_handle = spawn_stt_worker(stt_channels, stt_provider, stt_handles)
        .expect("Failed to spawn STT worker");

    let vad_config = VadActorConfig {
        paths: _bench_guard.paths(),
        initial_threshold: vox_lib::core::defaults::DEFAULT_VAD_THRESHOLD,
        initial_noise_gate: vox_lib::core::defaults::DEFAULT_VAD_PTT_NOISE_GATE,
        initial_silence_duration_ms: settings.vad.silence_duration_ms,
        initial_speech_onset_ms: vox_lib::core::defaults::DEFAULT_VAD_SPEECH_ONSET_MS,
        initial_mode: InteractionMode::Passive,
        initial_audio_mode: AudioOutputMode::Headset,
    };
    let vad_channels = VadActorChannels {
        stt_tx: stt_tx.clone(),
        vad_rx: vad_cmd_rx,
        telemetry_tx: state.telemetry.telemetry_tx.clone(),
        vox_event_tx: Some(event_tx.clone()),
    };
    let vad_handles = VadActorHandles {
        state_atomic: state.pipeline.assistant_state_atomic.clone(),
        turn_id_atomic: state.pipeline.turn_id.clone(),
        audio_suppressed: Arc::new(AtomicBool::new(false)),
        engine_shutdown: state.pipeline.engine_shutdown.clone(),
        dropped_counter: Arc::new(AtomicU64::new(0)),
        purged_frames_counter: Arc::new(AtomicU64::new(0)),
        ingestion_gate: state.pipeline.ingestion_gate.clone(),
        owner_atomic: state.owner.clone(),
    };

    let vad_handle = std::thread::Builder::new()
        .name("bench-vad-actor".to_string())
        .spawn(move || {
            let _ = spawn_vad_actor(vad_backend, in_cons, vad_channels, vad_handles, vad_config);
        })
        .expect("Failed to spawn bench-vad-actor");

    // 4. Central Router with Benchmark Observer Split
    let (router_tx, router_rx) = mpsc::channel::<VoxEvent>();
    let (bench_tx, bench_rx) = mpsc::channel::<VoxEvent>();
    let bench_tx_tee = bench_tx.clone();

    // Forward events from actors to BOTH the router pump (driving state) and bench_tx (measuring latency).
    // Tee threads exit cleanly on Shutdown instead of leaking until process exit (§7.2).
    let router_tx_clone = router_tx.clone();
    std::thread::Builder::new()
        .name("bench-event-tee".to_string())
        .spawn(move || {
            while let Ok(ev) = event_rx.recv() {
                let is_shutdown = matches!(ev, VoxEvent::Shutdown);
                let _ = bench_tx_tee.send(ev.clone());
                let _ = router_tx_clone.send(ev);
                if is_shutdown {
                    break;
                }
            }
        })
        .expect("Failed to spawn bench-event-tee");

    let router_handle = vox_lib::pipeline::router::spawn_router(Arc::clone(&state), router_rx)
        .expect("Failed to spawn router");

    // BENCH-ONLY tee: wrap pipeline_tx so LLM/TTS worker events (LlmFinished, Cancelled,
    // Error) are also mirrored to bench_tx. The router still owns its events for
    // production routing; the bench observes the same production events flowing through.
    let pipeline_tx = {
        let (tee_tx, tee_rx) = mpsc::channel::<VoxEvent>();
        let bench_tx_clone = bench_tx.clone();
        let router_tx_clone2 = router_tx.clone();
        std::thread::Builder::new()
            .name("bench-pipeline-tee".to_string())
            .spawn(move || {
                while let Ok(ev) = tee_rx.recv() {
                    let is_shutdown = matches!(ev, VoxEvent::Shutdown);
                    let _ = bench_tx_clone.send(ev.clone());
                    let _ = router_tx_clone2.send(ev);
                    if is_shutdown {
                        break;
                    }
                }
            })
            .expect("Failed to spawn bench-pipeline-tee");
        tee_tx
    };

    // Connect Engine
    let engine = VoxEngine {
        audio_stream: AudioStream::mock(),
        stt_tx,
        vad_tx: vad_cmd_tx,
        aec_tx: Some(aec_cmd_tx),
        llm_tx: None,
        tts_tx: None,
        telemetry_tx: state.telemetry.telemetry_tx.clone(),
        pipeline_tx,
        playback_engine,
        aec_handle: Some(aec_handle),
        stt_handle: Some(stt_handle),
        vad_handle: Some(vad_handle),
        route_watcher_handle: None,
        llm_handle: None,
        tts_handle: None,
        orchestrator_handle: Some(router_handle),
    };

    *state.engine.blocking_lock() = Some(engine);

    // Warm up modular LLM + TTS workers asynchronously
    vox_lib::core::engine::ensure_modular_workers_sync(&state)
        .expect("Failed to warm up modular workers");
    (
        event_sink,
        state,
        in_prod_arc,
        (captured_audio, audio_shutdown, playback_pump),
        bench_rx,
        _bench_guard,
    )
}
