use std::{
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
    time::Duration,
};

use turso::{Builder, Connection, Database};

use crate::core::error::PersistenceError;

pub const PERSISTENCE_CHANNEL_CAPACITY: usize = 128;
pub const WORKER_EVENT_POLL_TIMEOUT: Duration = Duration::from_millis(100);
pub const PERSISTENCE_RATE_INTERVAL: Duration = Duration::from_secs(1);
pub const MAX_QUEUE_RETRY_ATTEMPTS: u32 = 3;
pub const SQLITE_BUSY_TIMEOUT_MS: u32 = 5000;

pub mod artifacts;
pub mod compactions;
pub mod facts;
pub mod models;
pub mod notifications;
pub mod paired_devices;
pub mod personal_memory;
pub mod projects;
pub mod queue;
pub mod schema;
pub mod sessions;
pub mod steps;
pub mod tasks;
pub mod tool_calls;
pub mod voices;
pub mod worker;

pub use artifacts::{
    fetch_artifact_by_id, fetch_session_artifacts, insert_artifact, update_artifact,
};
pub use compactions::{
    commit_compaction_output, has_in_progress_compaction, record_compaction_start,
    resolve_uncompacted_range, CompactionRecord,
};
pub use facts::{
    deactivate_observation, deactivate_observations_batch, fetch_active_observations_by_type,
    fetch_all_observations, fetch_pending_queue_observations, mark_observations_integrated,
    search_active_episodic_by_query_terms, search_active_episodic_by_vector,
    EpisodicObservationCandidate, ObservationRecord,
};
pub use models::{
    get_all_model_parameters, get_model, get_model_parameters, list_favorite_models,
    toggle_model_favorite, update_model_parameters, upsert_model_active, ModelRecord,
};
pub use notifications::{NewNotification, NotificationRecord};
pub use paired_devices::{
    delete_paired_device, get_paired_device, insert_paired_device, list_paired_devices,
    mark_paired_device_seen, update_paired_device_hints, NewPairedDevice, PairedDevice,
    PairedDeviceRole,
};
pub use personal_memory::{
    fetch_pending_revisions, get_personal_memory, insert_personal_memory_revisions,
    list_personal_memory_versions, reject_all_pending_revisions,
    resolve_batch_revisions_transaction, save_consolidated_memory, save_personal_memory,
    set_active_personal_memory_version, PersonalMemoryRecord, PersonalMemoryRevisionRecord,
    RevisionDecision,
};
pub use projects::ProjectRow;
pub use queue::{
    count_unfinished_items, enqueue_observation, fetch_ingestion_aggregate_stats,
    has_unfinished_items, record_queue_item_failure, reset_failed_queue_items,
    update_queue_item_status, IngestionStatsRecord, QueueItem,
};
pub use sessions::{
    ensure_session_exists, fetch_session_project_id, search_history, set_session_title,
    HistorySearchHit, SessionRow, TurnRow,
};
pub use steps::persist_step;
pub use tool_calls::{fetch_session_tool_calls_timeline, persist_tool_call};

/// Fully-detailed tool-call persistence record carrying real status and group metadata.
#[derive(Debug, Clone)]
pub struct ToolCallRecord {
    pub id: String,
    pub session_id: i64,
    pub turn_id: u32,
    pub step_id: Option<String>,
    pub step_index: u32,
    pub tool_name: String,
    pub arguments: serde_json::Value,
    pub result: String,
    pub is_error: bool,
    pub duration_ms: u64,
    pub truncated: bool,
    pub spillover_path: Option<String>,
    pub parallel_group_id: Option<String>,
    pub status: String,
    pub metadata: Option<String>,
    pub created_at: u64,
}

/// Asynchronous pipeline events offloaded from the voice hot-path to the persistence worker.
#[derive(Debug, Clone)]
pub enum PersistenceEvent {
    SessionStarted {
        session_id: i64,
        timestamp_ms: u64,
    },
    SessionEnded {
        session_id: i64,
        timestamp_ms: u64,
    },
    TurnCompleted {
        session_id: i64,
        turn_id: u32,
        user_text: String,
        assistant_text: String,
    },
    StepCompleted {
        id: String,
        session_id: i64,
        turn_id: u32,
        step_index: u32,
        content: Option<String>,
        tool_count: u32,
        duration_ms: Option<u64>,
        prompt_tokens: Option<u32>,
        completion_tokens: Option<u32>,
        guardrail_strike: u32,
        created_at: u64,
    },
    ToolCallExecuted {
        id: String,
        session_id: i64,
        turn_id: u32,
        step_id: Option<String>,
        step_index: u32,
        tool_name: String,
        arguments: serde_json::Value,
        result: String,
        is_error: bool,
        duration_ms: u64,
        truncated: bool,
        spillover_path: Option<String>,
        created_at: u64,
    },
    /// Detailed tool-call record with real status, parallel group, and metadata.
    ToolCallRecorded(ToolCallRecord),
    UpdateSessionMetadata {
        session_id: i64,
        key: String,
        value: String,
    },
    /// Compare-and-set title write; acknowledges the number of affected rows.
    SetSessionTitle {
        session_id: i64,
        title: String,
        ack: crossbeam_channel::Sender<u64>,
    },
    /// Barrier that acknowledges once every previously queued event has been written.
    Flush {
        ack: crossbeam_channel::Sender<()>,
    },
    Shutdown,
}

/// Floating-point vector byte-blob encoding helper for Turso F32_BLOB columns.
pub fn encode_f32_blob(floats: &[f32]) -> Vec<u8> {
    floats.iter().flat_map(|f| f.to_le_bytes()).collect()
}

/// Decodes byte-blob into a float vector. Returns empty vector and logs warning if misaligned.
pub fn decode_f32_blob(bytes: &[u8]) -> Vec<f32> {
    if !bytes.len().is_multiple_of(4) {
        log::warn!(
            "[Persistence] Misaligned f32 blob length {} (not a multiple of 4)",
            bytes.len()
        );
        return Vec::new();
    }
    bytes
        .chunks_exact(4)
        .map(|chunk| f32::from_le_bytes(chunk.try_into().unwrap_or_default()))
        .collect()
}

/// Global static cell to hold the main Tokio runtime handle.
pub static TOKIO_HANDLE: once_cell::sync::OnceCell<tokio::runtime::Handle> =
    once_cell::sync::OnceCell::new();

/// Returns the active Tokio runtime handle, falling back to a lightweight local runtime if not initialized.
pub fn get_tokio_handle() -> tokio::runtime::Handle {
    TOKIO_HANDLE.get().cloned().unwrap_or_else(|| {
        tokio::runtime::Handle::try_current().unwrap_or_else(|_| {
            static FALLBACK_RT: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("[Persistence::Db] Failed to create fallback tokio runtime")
            });
            FALLBACK_RT.handle().clone()
        })
    })
}

/// Thread-safe database engine wrapper for Turso.
#[derive(Clone)]
pub struct VoxDb {
    db: Arc<Database>,
    path: PathBuf,
}

impl VoxDb {
    /// Opens the local database engine and runs initial pragmas on a bootstrap connection.
    pub async fn open(path: impl AsRef<Path>) -> Result<Self, PersistenceError> {
        let path_buf = path.as_ref().to_path_buf();
        let path_str = path_buf.to_string_lossy().to_string();
        let db = Builder::new_local(&path_str)
            .experimental_index_method(true)
            .build()
            .await?;

        // Single bootstrap connection to initialize PRAGMAs
        let conn = db.connect()?;
        if let Err(e) = conn.pragma_update("journal_mode", "'mvcc'").await {
            log::warn!("[Persistence::Db] Failed to set journal_mode mvcc: {}", e);
        }
        if let Err(e) = conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS as u64)) {
            log::warn!("[Persistence::Db] Failed to set busy_timeout: {}", e);
        }
        if let Err(e) = conn.pragma_update("foreign_keys", "ON").await {
            log::warn!("[Persistence::Db] Failed to enable foreign_keys: {}", e);
        }

        Ok(Self {
            db: Arc::new(db),
            path: path_buf,
        })
    }

    /// Vends an independent connection execution context sharing the underlying page cache & WAL.
    pub fn connect(&self) -> Result<Connection, PersistenceError> {
        let conn = self.db.connect()?;
        if let Err(e) = conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS as u64)) {
            log::warn!(
                "[Persistence::Db] Failed to set busy_timeout on vended connection: {}",
                e
            );
        }
        Ok(conn)
    }

    /// Vends a connection with foreign-key enforcement for cascade deletes.
    ///
    /// `PRAGMA foreign_keys` is per-connection, so callers that depend on
    /// `ON DELETE CASCADE` must use this helper instead of `connect()`.
    pub async fn connect_with_foreign_keys(&self) -> Result<Connection, PersistenceError> {
        let conn = self.connect()?;
        if let Err(e) = conn.pragma_update("foreign_keys", "ON").await {
            log::warn!(
                "[Persistence::Db] Failed to enable foreign_keys on cascade connection: {}",
                e
            );
        }
        Ok(conn)
    }

    /// Returns the database file path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Checks if a Turso error is a retryable MVCC conflict or busy condition.
    pub fn is_retryable(e: &turso::Error) -> bool {
        matches!(e, turso::Error::Busy(_) | turso::Error::BusySnapshot(_))
            || matches!(e, turso::Error::Error(msg) if msg.contains("conflict"))
    }

    /// Checks if an anyhow-wrapped error represents a retryable Turso conflict or busy condition.
    pub fn is_retryable_anyhow(e: &anyhow::Error) -> bool {
        if let Some(turso_err) = e.downcast_ref::<turso::Error>() {
            Self::is_retryable(turso_err)
        } else {
            let msg = e.to_string();
            msg.contains("conflict") || msg.contains("Busy") || msg.contains("busy")
        }
    }
}
