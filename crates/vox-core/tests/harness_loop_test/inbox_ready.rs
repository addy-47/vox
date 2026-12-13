use super::*;

/// PURPOSE:  With pipeline in Ready (after first Esc stops the turn), a second Esc (EndSession) disengages the session to Idle and unmounts the harness.
/// SCENARIO: Turn is in Working; first Esc sends StopTurn transitioning to Ready (harness mounted); second Esc sends EndSession.
/// ASSERTS:  First Esc leaves pipeline in Ready with harness mounted; second Esc transitions pipeline to Idle and unmounts harness.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   In on_end, return early if current_state == InteractionState::Ready.
#[tokio::test]
async fn ready_state_disengages_session_to_idle_on_second_esc() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 1202;

        let (entered_tx, mut entered_rx) = tokio::sync::mpsc::channel(1);
        let (release_tx, release_rx) = tokio::sync::mpsc::channel(1);
        let tool = Arc::new(HoldTool {
            entered_tx,
            release_rx: tokio::sync::Mutex::new(release_rx),
        });

        {
            let mut guard = rig.state.harness.lock();
            let harness = guard.as_mut().expect("Harness must be mounted");
            harness.register_tool(tool);
        }

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-esc-2".to_string(),
                name: "hold_tool".to_string(),
                arguments: serde_json::json!({}),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("Query for two-step Esc", turn_id);
        let harness_arc = Arc::clone(&rig.state.harness);
        let handle = tokio::spawn(async move { Harness::execute_turn(&harness_arc, req).await });

        entered_rx.recv().await.expect("tool entered");
        assert_eq!(rig.state.pipeline.state(), InteractionState::Working);

        // Esc Step 1: StopTurn aborts active turn to Ready
        rig.send_event(VoxEvent::StopTurn);
        assert!(
            rig.wait_for_state(InteractionState::Ready, Duration::from_millis(500))
                .await,
            "first Esc must transition pipeline to Ready"
        );
        assert!(
            rig.state.harness.lock().is_some(),
            "harness must remain mounted after first Esc"
        );

        // Esc Step 2: EndSession disengages session from Ready to Idle
        rig.send_event(VoxEvent::EndSession { force: false });
        assert!(
            rig.wait_for_state(InteractionState::Idle, Duration::from_millis(500))
                .await,
            "second Esc must transition pipeline to Idle"
        );
        assert!(
            rig.state.harness.lock().is_none(),
            "harness must be unmounted after second Esc"
        );

        // The turn may already have been cancelled by EndSession, so the unblock
        // receiver can be gone. Only the joined outcome must be failure-free.
        let _ = release_tx.send(()).await;
        let _ = handle.await.expect("turn task panicked");
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  StepInbox partitions messages by delivery: drain_immediate returns Immediate messages while retaining TurnBoundary messages; coordinator injects Immediate into history at step boundary.
/// SCENARIO: Both Immediate and TurnBoundary messages are pushed into StepInbox; execute_turn executes a tool step.
/// ASSERTS:  drain_immediate returns only Immediate messages; TurnBoundary messages remain buffered in inbox; during turn execution Immediate message is injected into history.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   In StepInbox::drain_immediate, drain all messages unconditionally.
#[tokio::test]
async fn step_inbox_drains_immediate_messages_and_retains_turn_boundary_messages() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 1208;

        // 1. Unit invariant check on StepInbox
        let inbox = StepInbox::new();
        inbox.push(InboxMessage::new(
            "immediate 1".to_string(),
            QueuedMessageDelivery::Immediate,
            1,
        ));
        inbox.push(InboxMessage::new(
            "turn boundary 1".to_string(),
            QueuedMessageDelivery::TurnBoundary,
            2,
        ));
        inbox.push(InboxMessage::new(
            "immediate 2".to_string(),
            QueuedMessageDelivery::Immediate,
            3,
        ));

        let drained = inbox.drain_immediate();
        assert_eq!(
            drained.len(),
            2,
            "drain_immediate must return exactly the 2 Immediate messages"
        );
        assert!(drained
            .iter()
            .all(|m| m.delivery == QueuedMessageDelivery::Immediate));
        assert_eq!(inbox.len(), 1, "TurnBoundary message must remain in inbox");

        // 2. Seam invariant check: coordinator drains Immediate messages into history at step boundary
        let simple_tool = Arc::new(SimpleTestTool {
            name: "simple_inbox_tool".to_string(),
        });
        {
            let mut guard = rig.state.harness.lock();
            let harness = guard.as_mut().expect("Harness must be mounted");
            harness.register_tool(simple_tool);
        }

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-inbox-drain".to_string(),
                name: "simple_inbox_tool".to_string(),
                arguments: serde_json::json!({}),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Drained and completed.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        {
            let guard = rig.state.harness.lock();
            let harness = guard.as_ref().unwrap();
            harness.inbox().push(InboxMessage::new(
                "Immediate steering in harness".to_string(),
                QueuedMessageDelivery::Immediate,
                10,
            ));
            harness.inbox().push(InboxMessage::new(
                "Queued next turn in harness".to_string(),
                QueuedMessageDelivery::TurnBoundary,
                11,
            ));
        }

        let req = rig.turn_request("Initial query for inbox seam", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;
        assert!(matches!(outcome, TurnOutcome::Completed { .. }));

        // Assert Immediate was drained into history, while TurnBoundary remains in harness.inbox()
        let guard = rig.state.harness.lock();
        let harness = guard.as_ref().unwrap();
        let messages = harness.messages();
        assert!(
            messages
                .iter()
                .any(|m| m.role == Role::User && m.content == "Immediate steering in harness"),
            "coordinator must drain Immediate message and inject it into history at step boundary"
        );
        assert_eq!(
            harness.inbox().len(),
            1,
            "TurnBoundary message must remain retained in inbox across step boundaries"
        );
    })
    .await
    .expect("test timed out");
}

