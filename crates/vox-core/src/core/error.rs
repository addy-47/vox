use std::{io::Error, path::PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Unified error payload for pipeline subsystem errors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipelineError {
    pub turn_id: u32,
    pub message: String,
    pub source: String,
    pub impact: PipelineImpact,
}

/// Execution and state machine impact of an error on the pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PipelineImpact {
    /// Zero impact; informational or silent recovery.
    None,
    /// Pipeline does not stop; turn completes with degraded fidelity. State transition: None.
    Degraded,
    /// Active turn fails cleanly; resets state directly to Ready without locking into Error.
    TurnAborted,
    /// Unrecoverable failure; transitions state to Error.
    SessionHalted,
}

/// Master unified error hierarchy for the Vox application.
#[derive(Error, Debug)]
pub enum VoxError {
    #[error("Audio subsystem error: {0}")]
    Audio(#[from] AudioError),

    #[error("STT engine error: {0}")]
    Stt(#[from] SttError),

    #[error("TTS engine error: {0}")]
    Tts(#[from] TtsError),

    #[error("LLM engine error: {0}")]
    Llm(#[from] LlmError),

    #[error("Memory subsystem error: {0}")]
    Memory(#[from] MemoryError),

    #[error("Persistence error: {0}")]
    Persistence(#[from] PersistenceError),

    #[error("Dictation error: {0}")]
    Dictation(#[from] DictationError),

    #[error("I/O error: {0}")]
    Io(#[from] Error),
}

/// Audio subsystem domain error types.
#[derive(Error, Debug)]
pub enum AudioError {
    #[error("Device initialization failed: {message}")]
    DeviceInitFailed { message: String },

    #[error("Stream creation failed: {message}")]
    StreamError { message: String },

    #[error("Unsupported sample format or rate: {0}")]
    InvalidFormat(String),
}

/// Speech-to-Text (STT) domain error types.
#[derive(Error, Debug)]
pub enum SttError {
    #[error("Model asset missing at path: {path}")]
    ModelMissing { path: PathBuf },

    #[error("ASR engine initialization failed: {message}")]
    InitFailed { message: String },

    #[error("Transcription inference failed: {message}")]
    TranscriptionFailed { message: String },
}

/// Text-to-Speech (TTS) domain error types.
#[derive(Error, Debug)]
pub enum TtsError {
    #[error("TTS model asset missing at path: {path}")]
    ModelMissing { path: PathBuf },

    #[error("TTS synthesis failed: {message}")]
    SynthesisFailed { message: String },

    #[error("TTS cloud authentication failed: {message}")]
    Auth { message: String },

    #[error("TTS cloud quota exhausted: {message}")]
    Quota { message: String },

    #[error("TTS cloud rate limited: {message}")]
    RateLimited { message: String },

    #[error("TTS voice not found: {voice}")]
    VoiceNotFound { voice: String },

    #[error("TTS synthesis cancelled")]
    Cancelled,

    #[error("Mutex lock poisoned on TTS provider: {0}")]
    LockPoisoned(String),
}

/// Large Language Model (LLM) domain error types.
#[derive(Error, Debug)]
pub enum LlmError {
    #[error("GGUF model file not found at path: {path}")]
    ModelNotFound { path: PathBuf },

    #[error("llama.cpp backend error: {message}")]
    BackendError { message: String },

    #[error("Context window budget exhausted")]
    ContextOverflow,
}

/// Cognitive Memory subsystem domain error types.
#[derive(Error, Debug)]
pub enum MemoryError {
    #[error("Model asset missing at path: {path}")]
    MissingAsset { path: PathBuf },

    #[error("ONNX inference failure: {message}")]
    InferenceFailed { message: String },

    #[error("Tokenizer error: {message}")]
    TokenizerError { message: String },

    #[error("Database error: {0}")]
    DatabaseError(String),

    #[error("Worker background queue error: {0}")]
    WorkerError(String),

    #[error("Memory compaction failed: {message}")]
    CompactionFailed { message: String },
}

/// Database & Persistence domain error types.
#[derive(Error, Debug)]
pub enum PersistenceError {
    #[error("Turso/SQLite database error: {0}")]
    Database(#[from] turso::Error),

    #[error("I/O error in persistence: {0}")]
    Io(#[from] Error),

    #[error("Schema migration failed for version {version}: {message}")]
    MigrationError { version: u32, message: String },

    #[error("Invalid stored record: {message}")]
    InvalidRecord { message: String },

    #[error("Record not found: {id}")]
    NotFound { id: String },

    #[error("Persistence channel unavailable: {message}")]
    ChannelUnavailable { message: String },
}

/// Dictation subsystem domain error types.
#[derive(Error, Debug)]
pub enum DictationError {
    #[error("Clipboard operation failed: {message}")]
    ClipboardFailed { message: String },

    #[error("Input simulation failed: {message}")]
    InputSimulationFailed { message: String },

    #[error("Global hotkey registration failed: {message}")]
    HotkeyRegistrationFailed { message: String },

    #[error("Dictation engine not ready: {message}")]
    EngineNotReady { message: String },
}

/// Unified IPC error type serialized across Tauri command boundary.
#[derive(Error, Debug, serde::Serialize)]
#[serde(tag = "error_type", content = "message")]
pub enum VoxIpcError {
    #[error("Internal error: {0}")]
    Internal(String),

    #[error("Invalid argument: {0}")]
    InvalidArgument(String),

    #[error("State error: {0}")]
    InvalidState(String),

    #[error("Resource not found: {0}")]
    NotFound(String),

    #[error("Database error: {0}")]
    Database(String),

    #[error("Model/Audio engine error: {0}")]
    Engine(String),

    #[error("Network/Remote error: {0}")]
    Network(String),

    #[error("Version conflict: {0}")]
    Conflict(String),

    #[error("Pipeline error: {0}")]
    Pipeline(String),
}

impl From<String> for VoxIpcError {
    fn from(s: String) -> Self {
        VoxIpcError::Internal(s)
    }
}

impl From<&str> for VoxIpcError {
    fn from(s: &str) -> Self {
        VoxIpcError::Internal(s.to_string())
    }
}

impl From<turso::Error> for VoxIpcError {
    fn from(e: turso::Error) -> Self {
        VoxIpcError::Database(e.to_string())
    }
}

impl From<PersistenceError> for VoxIpcError {
    fn from(e: PersistenceError) -> Self {
        VoxIpcError::Database(e.to_string())
    }
}

impl From<Error> for VoxIpcError {
    fn from(e: Error) -> Self {
        VoxIpcError::Internal(e.to_string())
    }
}

impl From<serde_json::Error> for VoxIpcError {
    fn from(e: serde_json::Error) -> Self {
        VoxIpcError::InvalidArgument(e.to_string())
    }
}

impl VoxIpcError {
    /// Closed wire category for this error (`ipc-spec.md` RULE-IPC-04).
    pub fn category(&self) -> &'static str {
        match self {
            Self::Internal(_) => "Internal",
            Self::InvalidArgument(_) => "InvalidArgument",
            Self::InvalidState(_) => "InvalidState",
            Self::NotFound(_) => "NotFound",
            Self::Database(_) => "Database",
            Self::Engine(_) => "Engine",
            Self::Network(_) => "Network",
            Self::Conflict(_) => "Conflict",
            Self::Pipeline(_) => "Pipeline",
        }
    }
}
