use super::*;

/// PURPOSE:  A transient alert must never reach the notification drawer; it
///           is a toast with a duration, not a record.
/// SCENARIO: Resolve the delivery channel for a transient action at two
///           different impact/severity combinations.
/// ASSERTS:  Both resolve to `DeliveryChannel::ToastOnly`.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Let `resolve_channel` fall through to the interactive branch for
///           `Action::Transient` — the channel assertion would fail.
#[test]
fn transient_action_resolves_to_toast_only() {
    assert_eq!(
        resolve_channel(None, Severity::Info, &Action::Transient),
        DeliveryChannel::ToastOnly
    );
    assert_eq!(
        resolve_channel(
            Some(PipelineImpact::SessionHalted),
            Severity::Critical,
            &Action::Transient
        ),
        DeliveryChannel::ToastOnly
    );
}

/// PURPOSE:  A receipt is a persistent record with no user action; routing it
///           to a toast would make it disappear unread.
/// SCENARIO: Resolve the delivery channel for a receipt action.
/// ASSERTS:  The channel is `DeliveryChannel::NotificationOnly`.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Return `ToastOnly` for `Action::Receipt` — the channel
///           assertion would fail.
#[test]
fn receipt_action_resolves_to_notification_only() {
    assert_eq!(
        resolve_channel(None, Severity::Info, &Action::Receipt),
        DeliveryChannel::NotificationOnly
    );
}

/// PURPOSE:  An interactive card only earns a toast when it is urgent; a
///           routine card must stay in the drawer without interrupting.
/// SCENARIO: Resolve the delivery channel for an interactive action at
///           several impact/severity combinations.
/// ASSERTS:  Routine `Info` resolves to `NotificationOnly`, while critical
///           severity, a halted session and an aborted turn all resolve to
///           `ToastAndNotification`.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Always return `NotificationOnly` for interactive actions — the
///           critical-severity assertion would fail.
#[test]
fn interactive_action_routes_to_toast_only_when_urgent() {
    let interactive_action = Action::Interactive(ActionPayload::CompactSession { session_id: 10 });

    assert_eq!(
        resolve_channel(None, Severity::Info, &interactive_action),
        DeliveryChannel::NotificationOnly
    );
    assert_eq!(
        resolve_channel(None, Severity::Critical, &interactive_action),
        DeliveryChannel::ToastAndNotification
    );
    assert_eq!(
        resolve_channel(
            Some(PipelineImpact::SessionHalted),
            Severity::Info,
            &interactive_action
        ),
        DeliveryChannel::ToastAndNotification
    );
    assert_eq!(
        resolve_channel(
            Some(PipelineImpact::TurnAborted),
            Severity::Warning,
            &interactive_action
        ),
        DeliveryChannel::ToastAndNotification
    );
}

/// PURPOSE:  The Zero-DB invariant: a transient alert must not create a row
///           in the notifications table; persistent toasts would grow the
///           database without bound.
/// SCENARIO: Dispatch a transient notification through the universal front
///           door and then count the rows.
/// ASSERTS:  `notify` returns no persistent ID and the notifications table
///           has zero rows.
/// CLASS:    suppression
/// REQUIRES: none
/// MUTANT:   Persist transient notifications before deciding the channel —
///           the row-count assertion would fail.
#[tokio::test]
async fn transient_notification_writes_no_database_row() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (_guard, _app, state) = common::harness::setup_isolated_app_state().await;
        let conn = state.db.connect().expect("Failed to connect to test db");

        let transient_params = NotificationParams {
            group_key: Some("transient_alert"),
            category: NotificationCategory::Hardware,
            severity: Severity::Info,
            impact: None,
            action: Action::Transient,
            title: "Microphone Switched",
            message: "Switched to Headset Microphone",
            session_id: None,
            metadata: None,
            duration_ms: Some(3000),
        };

        let result = notify(
            &state.event_sink,
            &state.alert_sink,
            &state.db,
            transient_params,
        )
        .await
        .expect("notify must succeed for transient action");

        assert!(
            result.is_none(),
            "Transient notification must return None for persistent ID"
        );

        let active_rows = fetch_active_notifications(&conn)
            .await
            .expect("Failed to fetch notifications");
        assert_eq!(
            active_rows.len(),
            0,
            "Zero-DB Invariant Violated: Transient notification was persisted to SQLite"
        );

        let mut all_rows = conn
            .query("SELECT COUNT(*) FROM notifications", ())
            .await
            .expect("Query failed");
        let total_count: i64 = all_rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(
            total_count, 0,
            "Total notifications table row count must be 0 after transient alert"
        );
    })
    .await
    .expect("transient_notification_writes_no_database_row timed out");
}
