use super::*;

/// PURPOSE:  A notification handed to the store must be readable back with
///           its group key, severity and action type intact; the frontend
///           routes cards on those fields.
/// SCENARIO: Create an interactive task notification and a passive receipt
///           notification, then list the active records.
/// ASSERTS:  Both rows exist, the task card keeps its `group_key`,
///           `severity`, `action_type` and `status`, and there are exactly two
///           active records.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Drop `group_key` from the insert in `create_notification` — the
///           `group_key` assertion would fail.
#[tokio::test]
async fn created_notification_is_persisted_with_its_fields() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (_guard, _app, state) = common::harness::setup_isolated_app_state().await;
        let conn = state.db.connect().expect("Failed to connect to test db");

        let active = fetch_active_notifications(&conn)
            .await
            .expect("Failed to fetch active");
        assert!(active.is_empty(), "Initial notifications must be empty");

        let session_id = create_session(&conn, None)
            .await
            .expect("Failed to create session");
        let group_key = format!("session_compaction:{}", session_id);
        let task_notif = NewNotification {
            id: "notif_task_1".to_string(),
            group_key: group_key.clone(),
            category: "session_compaction".to_string(),
            severity: Severity::Info,
            action_type: "interactive".to_string(),
            action_payload: format!("{{\"action\":\"compact\",\"sessionId\":{session_id}}}"),
            title: "Session Finished".to_string(),
            message: "Session has 5 uncompacted turns".to_string(),
            status: "unread".to_string(),
            session_id: Some(session_id),
            metadata: "{\"uncompacted_turns\": 5, \"resolution\": \"pending\"}".to_string(),
        };
        let rec1 = create_notification(&conn, &task_notif)
            .await
            .expect("Failed to create task notification");

        assert_eq!(rec1.id, "notif_task_1");
        assert_eq!(rec1.group_key, group_key);
        assert_eq!(rec1.status, "unread");
        assert_eq!(rec1.severity, Severity::Info);
        assert_eq!(rec1.action_type, "interactive");

        let receipt_notif = NewNotification {
            id: "notif_receipt_1".to_string(),
            group_key: "memory_consolidation:daily".to_string(),
            category: "memory_consolidation".to_string(),
            severity: Severity::Info,
            action_type: "receipt".to_string(),
            action_payload: "{}".to_string(),
            title: "Memory Consolidated".to_string(),
            message: "Daily profile updated".to_string(),
            status: "unread".to_string(),
            session_id: None,
            metadata: "{}".to_string(),
        };
        create_notification(&conn, &receipt_notif)
            .await
            .expect("Failed to create receipt notification");

        let active = fetch_active_notifications(&conn)
            .await
            .expect("Failed to fetch active");
        assert_eq!(active.len(), 2, "Must have exactly 2 active notifications");
    })
    .await
    .expect("created_notification_is_persisted_with_its_fields timed out");
}

/// PURPOSE:  A compaction card that grows must be updated in place; creating
///           a second card for the same group would spam the drawer with
///           duplicates.
/// SCENARIO: Create an interactive card, then update it through
///           `update_interactive_notification` and read it back by group.
/// ASSERTS:  The message is the updated one and the card is still the only
///           active interactive card in that group.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Make `update_interactive_notification` insert a new row instead
///           of updating — the message assertion would fail.
#[tokio::test]
async fn interactive_notification_updates_in_place() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (_guard, _app, state) = common::harness::setup_isolated_app_state().await;
        let conn = state.db.connect().expect("Failed to connect to test db");

        let session_id = create_session(&conn, None)
            .await
            .expect("Failed to create session");
        let group_key = format!("session_compaction:{}", session_id);
        let task_notif = NewNotification {
            id: "notif_task_1".to_string(),
            group_key: group_key.clone(),
            category: "session_compaction".to_string(),
            severity: Severity::Info,
            action_type: "interactive".to_string(),
            action_payload: format!("{{\"action\":\"compact\",\"sessionId\":{session_id}}}"),
            title: "Session Finished".to_string(),
            message: "Session has 5 uncompacted turns".to_string(),
            status: "unread".to_string(),
            session_id: Some(session_id),
            metadata: "{\"uncompacted_turns\": 5, \"resolution\": \"pending\"}".to_string(),
        };
        create_notification(&conn, &task_notif)
            .await
            .expect("Failed to create task notification");

        let active_task = find_active_interactive_by_group(&conn, &group_key)
            .await
            .expect("Failed to query active interactive task");
        assert!(active_task.is_some());
        assert_eq!(active_task.as_ref().unwrap().id, "notif_task_1");

        update_interactive_notification(
            &conn,
            "notif_task_1",
            "Session has 8 uncompacted turns",
            "{\"uncompacted_turns\": 8, \"resolution\": \"pending\"}",
        )
        .await
        .expect("Failed to update interactive notification in place");

        let updated_task = find_active_interactive_by_group(&conn, &group_key)
            .await
            .expect("Failed to query updated interactive task")
            .expect("Interactive task missing");
        assert_eq!(updated_task.message, "Session has 8 uncompacted turns");
        assert_eq!(
            updated_task.id, "notif_task_1",
            "the update must not create a second card in the same group"
        );
    })
    .await
    .expect("interactive_notification_updates_in_place timed out");
}

/// PURPOSE:  Resolving a card in place must flip the metadata resolution and
///           keep the record unread, so the user still sees the outcome.
/// SCENARIO: Resolve an interactive card through
///           `resolve_notification_in_place` and inspect the result.
/// ASSERTS:  The message is the resolution text, the metadata carries
///           `"resolution":"resolved"` and the status stays `unread`.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Set the resolved record's status to `read` — the status
///           assertion would fail.
#[tokio::test]
async fn notification_resolution_preserves_unread_status() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (_guard, _app, state) = common::harness::setup_isolated_app_state().await;
        let conn = state.db.connect().expect("Failed to connect to test db");

        let session_id = create_session(&conn, None)
            .await
            .expect("Failed to create session");
        let task_notif = NewNotification {
            id: "notif_task_1".to_string(),
            group_key: format!("session_compaction:{}", session_id),
            category: "session_compaction".to_string(),
            severity: Severity::Info,
            action_type: "interactive".to_string(),
            action_payload: "{}".to_string(),
            title: "Session Finished".to_string(),
            message: "Session has 5 uncompacted turns".to_string(),
            status: "unread".to_string(),
            session_id: Some(session_id),
            metadata: "{\"resolution\": \"pending\"}".to_string(),
        };
        create_notification(&conn, &task_notif)
            .await
            .expect("Failed to create task notification");

        let resolved = resolve_notification_in_place(
            &conn,
            "notif_task_1",
            "resolved",
            Some("Session compacted: extracted 4 facts."),
        )
        .await
        .expect("Resolution failed")
        .expect("Record should exist");

        assert_eq!(resolved.message, "Session compacted: extracted 4 facts.");
        assert!(resolved.metadata.contains("\"resolution\":\"resolved\""));
        assert_eq!(resolved.status, "unread");
    })
    .await
    .expect("notification_resolution_preserves_unread_status timed out");
}

/// PURPOSE:  "Mark as read" is applied per tab; marking the interactive tab
///           must not silently mark the receipt tab as read too.
/// SCENARIO: Create one interactive and one receipt notification, then mark
///           only the interactive ones read.
/// ASSERTS:  The interactive record becomes `read` and the receipt record
///           stays `unread`.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Ignore the `action_type` filter in `mark_notifications_read` —
///           the receipt assertion would fail.
#[tokio::test]
async fn mark_read_applies_only_to_the_filtered_action_type() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (_guard, _app, state) = common::harness::setup_isolated_app_state().await;
        let conn = state.db.connect().expect("Failed to connect to test db");

        let task_notif = NewNotification {
            id: "notif_task_1".to_string(),
            group_key: "session_compaction:1".to_string(),
            category: "session_compaction".to_string(),
            severity: Severity::Info,
            action_type: "interactive".to_string(),
            action_payload: "{}".to_string(),
            title: "Session Finished".to_string(),
            message: "Session has 5 uncompacted turns".to_string(),
            status: "unread".to_string(),
            session_id: Some(1),
            metadata: "{}".to_string(),
        };
        create_notification(&conn, &task_notif)
            .await
            .expect("Failed to create task notification");

        let receipt_notif = NewNotification {
            id: "notif_receipt_1".to_string(),
            group_key: "memory_consolidation:daily".to_string(),
            category: "memory_consolidation".to_string(),
            severity: Severity::Info,
            action_type: "receipt".to_string(),
            action_payload: "{}".to_string(),
            title: "Memory Consolidated".to_string(),
            message: "Daily profile updated".to_string(),
            status: "unread".to_string(),
            session_id: None,
            metadata: "{}".to_string(),
        };
        create_notification(&conn, &receipt_notif)
            .await
            .expect("Failed to create receipt notification");

        mark_notifications_read(
            &conn,
            Some(&NotificationFilter {
                action_type: Some("interactive".to_string()),
                ..Default::default()
            }),
        )
        .await
        .expect("Failed mark read");

        let active = fetch_active_notifications(&conn)
            .await
            .expect("Fetch failed");
        let task_rec = active.iter().find(|n| n.id == "notif_task_1").unwrap();
        let receipt_rec = active.iter().find(|n| n.id == "notif_receipt_1").unwrap();
        assert_eq!(task_rec.status, "read");
        assert_eq!(
            receipt_rec.status, "unread",
            "Receipt status must be untouched"
        );
    })
    .await
    .expect("mark_read_applies_only_to_the_filtered_action_type timed out");
}

/// PURPOSE:  Dismissal is applied per tab; dismissing the receipt tab must
///           leave the interactive card in the drawer.
/// SCENARIO: Create one interactive and one receipt notification, then dismiss
///           only the receipts.
/// ASSERTS:  Exactly one active record remains and it is the interactive
///           task card.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Ignore the `action_type` filter in `dismiss_notifications` — the
///           remaining-count assertion would fail.
#[tokio::test]
async fn dismiss_applies_only_to_the_filtered_action_type() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (_guard, _app, state) = common::harness::setup_isolated_app_state().await;
        let conn = state.db.connect().expect("Failed to connect to test db");

        let task_notif = NewNotification {
            id: "notif_task_1".to_string(),
            group_key: "session_compaction:1".to_string(),
            category: "session_compaction".to_string(),
            severity: Severity::Info,
            action_type: "interactive".to_string(),
            action_payload: "{}".to_string(),
            title: "Session Finished".to_string(),
            message: "Session has 5 uncompacted turns".to_string(),
            status: "unread".to_string(),
            session_id: Some(1),
            metadata: "{}".to_string(),
        };
        create_notification(&conn, &task_notif)
            .await
            .expect("Failed to create task notification");

        let receipt_notif = NewNotification {
            id: "notif_receipt_1".to_string(),
            group_key: "memory_consolidation:daily".to_string(),
            category: "memory_consolidation".to_string(),
            severity: Severity::Info,
            action_type: "receipt".to_string(),
            action_payload: "{}".to_string(),
            title: "Memory Consolidated".to_string(),
            message: "Daily profile updated".to_string(),
            status: "unread".to_string(),
            session_id: None,
            metadata: "{}".to_string(),
        };
        create_notification(&conn, &receipt_notif)
            .await
            .expect("Failed to create receipt notification");

        dismiss_notifications(
            &conn,
            Some(&NotificationFilter {
                action_type: Some("receipt".to_string()),
                ..Default::default()
            }),
        )
        .await
        .expect("Failed dismiss receipts");

        let remaining = fetch_active_notifications(&conn)
            .await
            .expect("Fetch failed");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, "notif_task_1");
    })
    .await
    .expect("dismiss_applies_only_to_the_filtered_action_type timed out");
}

/// PURPOSE:  Dismissing by entity group must remove the interactive card for
///           that entity and leave the drawer empty; a no-op here leaves
///           resolved cards visible forever.
/// SCENARIO: Dismiss the interactive notifications of one group key and list
///           the remaining active records.
/// ASSERTS:  No active notifications remain.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Make `dismiss_interactive_by_entity` a no-op — the emptiness
///           assertion would fail.
#[tokio::test]
async fn dismiss_interactive_by_entity_clears_the_group() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (_guard, _app, state) = common::harness::setup_isolated_app_state().await;
        let conn = state.db.connect().expect("Failed to connect to test db");

        let session_id = create_session(&conn, None)
            .await
            .expect("Failed to create session");
        let group_key = format!("session_compaction:{}", session_id);
        let task_notif = NewNotification {
            id: "notif_task_1".to_string(),
            group_key: group_key.clone(),
            category: "session_compaction".to_string(),
            severity: Severity::Info,
            action_type: "interactive".to_string(),
            action_payload: "{}".to_string(),
            title: "Session Finished".to_string(),
            message: "Session has 5 uncompacted turns".to_string(),
            status: "unread".to_string(),
            session_id: Some(session_id),
            metadata: "{}".to_string(),
        };
        create_notification(&conn, &task_notif)
            .await
            .expect("Failed to create task notification");

        dismiss_interactive_by_entity(&conn, &group_key)
            .await
            .expect("Failed to dismiss interactive by entity");

        let remaining_after = fetch_active_notifications(&conn)
            .await
            .expect("Fetch failed");
        assert!(
            remaining_after.is_empty(),
            "All notifications must now be dismissed"
        );
    })
    .await
    .expect("dismiss_interactive_by_entity_clears_the_group timed out");
}

