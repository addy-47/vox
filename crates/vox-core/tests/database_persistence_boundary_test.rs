//! ============================================================================
//! database_persistence_boundary_test.rs — the Turso schema migrates to the current version, enforces its foreign-key and unique constraints, and stores vectors without loss
//! ============================================================================
//! Category  : Integration (Seam 20 — persistence boundary)
//! Component : src/persistence/{db,schema,worker,sessions,projects,facts,compactions,notifications}.rs
//! Binary    : database_persistence_boundary_test
//! Prereqs   : none (temporary Turso database per test)
//! Run       : cargo nextest run --test database_persistence_boundary_test --release --test-threads=1
//! ============================================================================

mod common;
#[path = "database_persistence_boundary_test/compaction_tasks.rs"]
mod compaction_tasks;
#[path = "database_persistence_boundary_test/disk_artifacts.rs"]
mod disk_artifacts;
#[path = "database_persistence_boundary_test/migrations_schema.rs"]
mod migrations_schema;
#[path = "database_persistence_boundary_test/session_cascade.rs"]
mod session_cascade;
#[path = "database_persistence_boundary_test/tool_calls_steps.rs"]
mod tool_calls_steps;
#[path = "database_persistence_boundary_test/worker_search_devices.rs"]
mod worker_search_devices;

use std::{
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc,
    },
    time::Duration,
};

use common::paths::TempPathsGuard;
use tempfile::tempdir;
use vox_core::{
    persistence::{
        artifacts::{list_session_artifacts, read_session_artifact, ArtifactReadError},
        compactions::record_compaction_start,
        decode_f32_blob, encode_f32_blob,
        facts::{insert_observation, insert_vector, ObservationRecord},
        notifications::{create_notification, NewNotification, Severity},
        paired_devices::{
            delete_paired_device, get_paired_device, insert_paired_device, list_paired_devices,
            mark_paired_device_seen, update_paired_device_hints, NewPairedDevice, PairedDeviceRole,
        },
        personal_memory::get_personal_memory,
        projects::{delete_project, get_project_by_id},
        schema::{run_migrations, SCHEMA_VERSION},
        sessions::{cleanup_zero_turn_sessions, create_session_with_id, delete_session},
        tasks::record_task_promoted,
        worker::spawn_persistence_worker,
        PersistenceEvent, VoxDb,
    },
};
