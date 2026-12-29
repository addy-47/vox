use super::*;

/// Spawns a turn suspended at `ask_user` (`AwaitingInput`) and returns the
/// turn handle plus the pending call id. Shared setup for the pause/resume
/// suspension tests below; the trigger is the real router event seam.
async fn spawn_suspended_ask(
    rig: &Rig,
    turn_id: u32,
) -> (tokio::task::JoinHandle<TurnOutcome>, String) {
    *rig.state.event_tx.lock() = Some(rig.pipeline_tx.clone());
    {
        let mut guard = rig.state.harness.lock();
        guard
            .as_mut()
            .expect("Harness mounted")
            .register_tool(Arc::new(AskUserTool));
    }
    let call_id = format!("call-ask-{turn_id}");
    let step_call_id = call_id.clone();
    rig.scripted_llm.push_step(move |tx| {
        let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
            id: step_call_id,
            name: "ask_user".to_string(),
            arguments: serde_json::json!({
                "questions": [{
                    "header": "Engine",
                    "question": "Which database engine?",
                    "options": [{ "label": "Turso" }, { "label": "Other" }]
                }]
            }),
        }));
        let _ = tx.send(LlmResponse::Finished);
    });
    rig.scripted_llm.push_step(|tx| {
        let _ = tx.send(LlmResponse::Token("All set.".to_string()));
        let _ = tx.send(LlmResponse::Finished);
    });

    let harness = Arc::clone(&rig.state.harness);
    let request = rig.turn_request("ask a question", turn_id);
    let handle = tokio::spawn(async move { Harness::execute_turn(&harness, request).await });

    let prompt = rig
        .wait_for_event(
            |event| matches!(event, VoxEvent::QuestionPrompted { .. }),
            Duration::from_secs(5),
        )
        .await
        .expect("ask_user must emit QuestionPrompted");
    let prompted_call_id = match prompt {
        VoxEvent::QuestionPrompted { call_id, .. } => call_id,
        other => panic!("unexpected event {other:?}"),
    };
    assert_eq!(prompted_call_id, call_id);
    assert!(
        rig.wait_for_state(InteractionState::AwaitingInput, Duration::from_secs(2))
            .await,
        "QuestionPrompted must enter AwaitingInput, got {:?}",
        rig.state.pipeline.state()
    );
    (handle, call_id)
}

fn pending_call_id(rig: &Rig) -> Option<String> {
    rig.state
        .pipeline
        .pending_question
        .lock()
        .as_ref()
        .map(|q| q.call_id.clone())
}

/// PURPOSE:  PauseSession must suspend an open `ask_user` in place, not abort it (ISS-01).
/// SCENARIO: Turn parks at `ask_user` (`AwaitingInput`); PauseSession; ResumeSession; user submits an answer.
/// ASSERTS:  `pending_question` survives the pause with the same call id, the turn cancel token is never cancelled, ResumeSession restores `AwaitingInput`, and the same turn completes after the answer with exactly 2 LLM passes.
/// CLASS:    state-machine
/// REQUIRES: none
/// MUTANT:   `on_pause` dismisses the pending question (or `on_resume` rearms the cancel token) while a question is suspended.
#[tokio::test]
async fn pause_while_awaiting_input_preserves_question_and_resume_restores_it() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let rig = Rig::new().await;
        let turn_id = 1501;
        let (handle, call_id) = spawn_suspended_ask(&rig, turn_id).await;
        let turn_token = rig.state.pipeline.turn_cancel_token();

        rig.send_event(VoxEvent::PauseSession);
        assert!(
            rig.wait_for_state(InteractionState::Paused, Duration::from_secs(5))
                .await,
            "PauseSession during AwaitingInput must enter Paused, got {:?}",
            rig.state.pipeline.state()
        );
        assert_eq!(
            pending_call_id(&rig).as_deref(),
            Some(call_id.as_str()),
            "the pending question must survive PauseSession untouched"
        );
        assert!(
            !turn_token.is_cancelled(),
            "pausing a suspended question must not cancel its turn token"
        );

        rig.send_event(VoxEvent::ResumeSession);
        assert!(
            rig.wait_for_state(InteractionState::AwaitingInput, Duration::from_secs(5))
                .await,
            "ResumeSession must restore AwaitingInput for the suspended question, got {:?}",
            rig.state.pipeline.state()
        );
        assert_eq!(
            pending_call_id(&rig).as_deref(),
            Some(call_id.as_str()),
            "the same question must still be pending after resume"
        );

        rig.send_event(VoxEvent::UserAnswerSubmitted {
            session_id: rig.session_id,
            turn_id,
            call_id: call_id.clone(),
            answers: vec![UserQuestionAnswer {
                question_index: 0,
                header: "Engine".to_string(),
                selected: vec!["Turso".to_string()],
                custom_text: None,
            }],
            skipped: false,
        });

        let outcome = tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect("turn must complete after the post-resume answer")
            .expect("turn task panicked");
        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "the suspended turn must complete after answer, got {outcome:?}"
        );
        assert!(
            !turn_token.is_cancelled(),
            "the turn token must stay armed across pause/resume"
        );
        assert_eq!(
            rig.dispatch_count(),
            2,
            "pause/resume must not add an LLM pass"
        );
    })
    .await
    .expect("pause_while_awaiting_input_preserves_question_and_resume_restores_it timed out");
}

/// PURPOSE:  A late async `Cancelled` from around PauseSession must never un-pause a suspended session (ISS-01 defense-in-depth).
/// SCENARIO: Turn parks at `ask_user`; PauseSession; a `Cancelled` for the still-active turn arrives while `Paused`.
/// ASSERTS:  Pipeline stays `Paused` for the full watch window after a FIFO sentinel proves the Cancelled was consumed; `pending_question` is preserved; resume + skip then completes the same turn.
/// CLASS:    state-machine
/// REQUIRES: none
/// MUTANT:   `on_cancelled` transitions to `Ready` without the Paused/Sleeping guard.
#[tokio::test]
async fn cancelled_while_paused_stays_paused_and_preserves_question() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let rig = Rig::new().await;
        let turn_id = 1502;
        let (handle, call_id) = spawn_suspended_ask(&rig, turn_id).await;

        rig.send_event(VoxEvent::PauseSession);
        assert!(
            rig.wait_for_state(InteractionState::Paused, Duration::from_secs(5))
                .await,
            "PauseSession during AwaitingInput must enter Paused, got {:?}",
            rig.state.pipeline.state()
        );

        rig.send_event(VoxEvent::Cancelled {
            owner: InteractionOwner::Assistant,
            turn_id,
        });
        // FIFO sentinel: the tap forwards in order, so observing the sentinel
        // proves the router consumed the Cancelled ahead of it.
        rig.send_event(VoxEvent::LlmFinished {
            turn_id: 10_015_002,
        });
        rig.wait_for_event(
            |ev| matches!(ev, VoxEvent::LlmFinished { turn_id: tid } if *tid == 10_015_002),
            Duration::from_secs(5),
        )
        .await
        .expect("FIFO sentinel must be captured after Cancelled");

        common::harness::assert_pipeline_state_stable(
            || rig.state.pipeline.state(),
            InteractionState::Paused,
            Duration::from_millis(500),
            "Cancelled while Paused must not flip the pipeline to Ready",
        )
        .await;
        assert_eq!(
            pending_call_id(&rig).as_deref(),
            Some(call_id.as_str()),
            "Cancelled while Paused must preserve the suspended question"
        );

        // Cleanup path also re-proves resume: skip finishes the parked turn.
        rig.send_event(VoxEvent::ResumeSession);
        assert!(
            rig.wait_for_state(InteractionState::AwaitingInput, Duration::from_secs(5))
                .await,
            "ResumeSession must restore AwaitingInput, got {:?}",
            rig.state.pipeline.state()
        );
        rig.send_event(VoxEvent::UserAnswerSubmitted {
            session_id: rig.session_id,
            turn_id,
            call_id,
            answers: Vec::new(),
            skipped: true,
        });
        let outcome = tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect("skipped turn must complete")
            .expect("turn task panicked");
        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "the suspended turn must complete after skip, got {outcome:?}"
        );
    })
    .await
    .expect("cancelled_while_paused_stays_paused_and_preserves_question timed out");
}
