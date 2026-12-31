pub mod actor;
pub mod config;
pub mod factory;
pub mod providers;
pub mod segmenter;
pub mod turn_detector;

pub use actor::{
    spawn_vad_actor, VadActorChannels, VadActorConfig, VadActorHandles, VadCommand,
    VadOperationalMode, VadValidationResult,
};
pub use config::{VadBackendOption, VadSettings};
pub use factory::{create_vad_instance_from_settings, VadInitOutput};
pub use providers::{
    earshot_vad, silero_onnx, ten_onnx, EarshotVadEngine, SileroVadEngine, TenVadEngine,
    VadBackend, VadEngine,
};
pub use segmenter::PreRollBuffer;
pub use turn_detector::SmartTurnDetector;

pub const MODEL_DIR_VAD: &str = "vad";
pub const MODEL_FILE_VAD: &str = "ten_vad.onnx";
pub const MODEL_FILE_VAD_SILERO: &str = "silero_vad.onnx";
pub const MODEL_FILE_SMART_TURN: &str = "smart_turn_v3.onnx";

/// Input sample rate (Hz) of audio frames evaluated by the VAD actor.
pub const VAD_INPUT_SAMPLE_RATE: u32 = 16000;
pub const VAD_CHUNK_SIZE: usize = 256;
/// Ring buffer capacity (16,000 samples = 1.0s @ 16kHz) retained continuously before speech onset.
pub const VAD_PRE_ROLL_CAPACITY: usize = 16000;
/// Optimal pre-roll slice (9,600 samples = 600ms @ 16kHz) flushed into utterance start on SpeechStart
/// so soft rising edges and unvoiced plosives are preserved without prepending excessive silence.
pub const VAD_PRE_ROLL_FLUSH_SAMPLES: usize = 9600;
pub const VAD_SPEECH_START_FRAMES: usize = 4;
pub const VAD_SPEECH_END_FRAMES: usize = 38;
/// Minimum voiced span for a finalizable utterance (100 ms @ 16 kHz).
/// This is the sole minimum-utterance constant; duplicate minimum-window
/// constants were removed under ZBC.
pub const VAD_MIN_UTTERANCE_SAMPLES: usize = 1600;
/// Trailing silence appended when trimming a windowed utterance so the final
/// phonetic boundary is not clipped before STT inference.
pub const VAD_TRAILING_PAD_SAMPLES: usize = 4800;
/// Energy floor used to keep the visual meter quiet during digital silence.
/// This is a display-only gate and never affects speech detection.
pub const VAD_TELEMETRY_ENERGY_FLOOR: f32 = 0.0005;
pub const VAD_PARTIAL_INTERVAL_SAMPLES: usize = 12800;
pub const VAD_MAX_PARTIAL_WINDOW_SAMPLES: usize = 240000;

/// Idle sleep duration for the synchronous VAD actor thread when the ring buffer lacks a full chunk.
pub const VAD_ACTOR_IDLE_SLEEP_MS: u64 = 5;

/// Maximum timeout when awaiting synchronous windowed speech validation from the VAD actor.
pub const VAD_VALIDATION_TIMEOUT_MS: u64 = 500;
