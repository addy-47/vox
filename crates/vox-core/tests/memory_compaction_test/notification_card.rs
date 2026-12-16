use super::*;

/// PURPOSE:  The "session needs compaction" card must exist in the drawer
///           with a pending resolution; without it the user never learns that
///           the session grew too large.
/// SCENARIO: Emit the notification for a session with 15 uncompacted turns
///           and read the card back from the database.
/// ASSERTS:  The card exists under the `session_compaction:<id>` group, is
///           interactive and its metadata resolution is `pending`.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Skip the notification insert in
///           `CompactionCoordinator::notify_uncompacted_session` — the card
///           assertion would fail.
#[tokio::test]
async fn uncompacted_session_notification_is_created_as_a_pending_card() {
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state.db.connect().unwrap();
        let session_id = 9105;

        let _notif_id = CompactionCoordinator::notify_uncompacted_session(
            &state.event_sink,
            &state.alert_sink,
            &state.db,
            session_id,
            15,
        )
        .await
        .unwrap()
        .expect("Must emit notification ID");

        let group_key = format!("session_compaction:{}", session_id);
        let card = find_notification_by_group(&conn, &group_key)
            .await
            .unwrap()
            .expect("Card must exist in DB");
        assert_eq!(card.group_key, group_key);
        assert_eq!(card.action_type, "interactive");
        let card_meta: serde_json::Value =
            serde_json::from_str(&card.metadata).expect("Must be valid JSON");
        assert_eq!(card_meta["resolution"], "pending");
    })
    .await
    .expect("uncompacted_session_notification_is_created_as_a_pending_card timed out");
}

/// PURPOSE:  When the compaction finishes the card must be resolved in place
///           so the user sees the outcome instead of a stale "pending" card.
/// SCENARIO: Resolve the emitted card through
///           `resolve_notification_in_place` and inspect the record.
/// ASSERTS:  The resolved record keeps the same id, stays `unread`, its
///           metadata resolution is `resolved` and its message names the
///           compacted turns.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Mark the card as `dismissed` instead of resolving it in place —
///           the status assertion would fail.
#[tokio::test]
async fn compaction_card_is_resolved_in_place_on_completion() {
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state.db.connect().unwrap();
        let session_id = 9105;

        let notif_id = CompactionCoordinator::notify_uncompacted_session(
            &state.event_sink,
            &state.alert_sink,
            &state.db,
            session_id,
            15,
        )
        .await
        .unwrap()
        .expect("Must emit notification ID");

        let resolved = vox_core::persistence::notifications::resolve_notification_in_place(
            &conn,
            &notif_id,
            "resolved",
            Some("Compacted 15 turns into 3 facts."),
        )
        .await
        .unwrap()
        .expect("Card must resolve in-place");

        assert_eq!(resolved.id, notif_id);
        assert_eq!(resolved.status, "unread");
        let resolved_meta: serde_json::Value =
            serde_json::from_str(&resolved.metadata).expect("Must be valid JSON");
        assert_eq!(resolved_meta["resolution"], "resolved");
        assert!(resolved.message.contains("Compacted 15 turns"));
    })
    .await
    .expect("compaction_card_is_resolved_in_place_on_completion timed out");
}
