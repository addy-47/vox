use super::*;

/// PURPOSE:  Catch background titling that never runs or that disturbs the turn: the deferred title request must consume the next LLM pass after the turn and land in the sessions row.
/// SCENARIO: Turn 1 on the default Local tier scripts [search_memory call, final answer, title tokens].
/// ASSERTS:  The turn returns the scripted answer, the third LLM dispatch carries the title instruction, and the sessions row stores the sanitized title.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Delete `spawn_title_generation(job)` after `execute_turn_inner` in `harness/loop.rs`.
#[tokio::test]
async fn deferred_titling_writes_the_session_title_without_touching_the_turn() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-title-turn-search".to_string(),
                name: "search_memory".to_string(),
                arguments: serde_json::json!({ "query": "titling" }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Answer complete.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Deterministic Title".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let request = rig.turn_request("Name this conversation", 1);
        let outcome = Harness::execute_turn(&rig.state.harness, request).await;
        match outcome {
            TurnOutcome::Completed {
                assistant_response, ..
            } => {
                assert_eq!(assistant_response, "Answer complete.");
            }
            other => panic!("expected Completed, got {other:?}"),
        }

        let title = rig
            .wait_for_session_title("Deterministic Title", Duration::from_secs(5))
            .await;
        assert_eq!(
            title.as_deref(),
            Some("Deterministic Title"),
            "the deferred title request must write the sessions row"
        );

        let dispatches = rig.scripted_llm.prompts();
        assert_eq!(
            dispatches.len(),
            3,
            "two turn passes plus one title pass: {dispatches:?}"
        );
        assert!(
            dispatches[2].contains("Write a 3-5 word title"),
            "the third dispatch must be the title request, got: {}",
            dispatches[2]
        );
    })
    .await
    .expect("deferred_titling_writes_the_session_title_without_touching_the_turn timed out");
}
