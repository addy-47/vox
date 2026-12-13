use super::*;

/// PURPOSE:  Pruning the history must leave exactly the system prompt and the
///           current user turn; keeping older messages defeats the purpose of
///           compaction.
/// SCENARIO: Apply a session context and prune the history to a base prompt
///           plus one user turn.
/// ASSERTS:  The pruned history has two messages with roles System and User,
///           and the user content is the current turn.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Keep the last assistant message during pruning — the length
///           assertion would fail.
#[test]
fn pruned_history_keeps_only_the_system_and_the_current_user_turn() {
    let mut active_plugin = CompactionStage::new(true);
    active_plugin.apply_session_context("User is building Vox with Turso SQLite and Gemma3 LLM.");

    let base_prompt = "You are Vox, a helpful assistant.";
    let user_turn = "What database am I using?";
    let pruned = active_plugin.prune_history_with_summary(base_prompt, user_turn);

    assert_eq!(pruned.len(), 2);
    assert_eq!(pruned[0].role, vox_core::harness::Role::System);
    assert_eq!(pruned[1].role, vox_core::harness::Role::User);
    assert_eq!(pruned[1].content, user_turn);
}

/// PURPOSE:  The pruned system prompt must carry the session context and the
///           base prompt inside the `<session_context>` envelope; without it
///           the model loses the compacted summary.
/// SCENARIO: Apply a session context, prune the history and inspect the
///           system message.
/// ASSERTS:  The system text contains the opening and closing
///           `<session_context>` tags, the session context text and the base
///           prompt.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Drop the session context from the pruned system prompt — the tag
///           assertion would fail.
#[test]
fn pruned_system_prompt_carries_the_session_context() {
    let mut active_plugin = CompactionStage::new(true);
    let sample_context = "User is building Vox with Turso SQLite and Gemma3 LLM.";
    active_plugin.apply_session_context(sample_context);

    let base_prompt = "You are Vox, a helpful assistant.";
    let user_turn = "What database am I using?";
    let pruned = active_plugin.prune_history_with_summary(base_prompt, user_turn);

    let system_text = &pruned[0].content;
    assert!(system_text.contains("<session_context>"));
    assert!(system_text.contains("</session_context>"));
    assert!(system_text.contains(sample_context));
    assert!(system_text.contains(base_prompt));
}

