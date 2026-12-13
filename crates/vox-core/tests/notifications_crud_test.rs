//! ============================================================================
//! notifications_crud_test.rs — notification records are created, updated, resolved, filtered and routed to the right delivery channel without duplicating rows
//! ============================================================================
//! Category  : Integration (Seam 18 — notification centre)
//! Component : src/services/notifications/{service,router,actions,types}.rs, src/persistence/notifications.rs, src/persistence/compactions.rs
//! Binary    : notifications_crud_test
//! Prereqs   : none (isolated temporary VOX_HOME per test)
//! Run       : cargo nextest run --test notifications_crud_test --release --test-threads=1
//! ============================================================================

mod common;
#[path = "notifications_crud_test/compaction_ledger.rs"]
mod compaction_ledger;
#[path = "notifications_crud_test/crud_lifecycle.rs"]
mod crud_lifecycle;
#[path = "notifications_crud_test/routing.rs"]
mod routing;

use std::{collections::HashMap, time::Duration};

use vox_core::{
    core::{error::PipelineImpact, events::Severity},
    persistence::{
        compactions::{
            commit_compaction_results, fetch_latest_compaction_run, fetch_turns_for_compaction,
            fetch_uncompacted_sessions, record_compaction_finish, record_compaction_start,
        },
        notifications::{
            create_notification, dismiss_interactive_by_entity, dismiss_notifications,
            fetch_active_notifications, fetch_notification_by_id, find_active_interactive_by_group,
            mark_notifications_read, resolve_notification_in_place,
            update_interactive_notification, NewNotification, NotificationFilter,
        },
        sessions::{create_session, create_session_with_id},
    },
    services::notifications::{
        execute_notification_action, notify, resolve_channel, Action, ActionPayload,
        DeliveryChannel, NotificationCategory, NotificationParams,
    },
};

