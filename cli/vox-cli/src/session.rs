//! `vox session list|show|delete`: Client `HeadlessTextAgent` boot via the
//! shared CLI boot helper, session CRUD through `CommandGateway`.

use std::sync::Arc;

use serde_json::{json, Value};
use vox_core::{commands::gateway::CommandGateway, core::state::AppState};

use crate::{boot::with_client_state, live, ports::CliEventSink, SessionFormat};

const SESSION_CONTEXT: &str = "vox session";

/// Lists active (non-deleted) sessions, pinned first then newest.
pub fn list(format: SessionFormat) -> i32 {
    with_client_state(SESSION_CONTEXT, Arc::new(CliEventSink::new(false)), |handle, state, _paths| {
        let sessions = match dispatch(handle, state, "get_sessions", &json!({})) {
            Ok(sessions) => sessions,
            Err(message) => return report_failure(&message),
        };
        match format {
            SessionFormat::Json => print_json(&json!({ "sessions": sessions })),
            SessionFormat::Text => print_session_list(&sessions),
        }
        0
    })
}

/// Prints one session's metadata and its finalized turns.
pub fn show(id: i64, format: SessionFormat) -> i32 {
    with_client_state(SESSION_CONTEXT, Arc::new(CliEventSink::new(false)), |handle, state, _paths| {
        let sessions = match dispatch(handle, state, "get_sessions", &json!({})) {
            Ok(sessions) => sessions,
            Err(message) => return report_failure(&message),
        };
        let Some(session) = find_session(&sessions, id) else {
            return report_failure(&format!("session {id} not found"));
        };
        let turns = match dispatch(handle, state, "get_turns", &json!({ "session_id": id })) {
            Ok(turns) => turns,
            Err(message) => return report_failure(&message),
        };
        match format {
            SessionFormat::Json => print_json(&json!({ "session": session, "turns": turns })),
            SessionFormat::Text => print_session_detail(&session, &turns),
        }
        0
    })
}

/// Soft-deletes a session by default; `hard` permanently deletes it.
pub fn delete(id: i64, hard: bool, format: SessionFormat) -> i32 {
    with_client_state(SESSION_CONTEXT, Arc::new(CliEventSink::new(false)), |handle, state, _paths| {
        let args = json!({ "session_id": id, "hard": hard });
        if let Err(message) = dispatch(handle, state, "delete_session", &args) {
            return report_failure(&message);
        }
        match format {
            SessionFormat::Json => {
                print_json(&json!({ "status": "ok", "session_id": id, "hard": hard }))
            }
            SessionFormat::Text => anstream::println!(
                "deleted session {id} ({})",
                if hard { "hard" } else { "soft" }
            ),
        }
        0
    })
}

/// Pauses the live host session over `vox.sock`.
pub fn pause() -> i32 {
    live::session_control("pause_session")
}

/// Resumes the live host session over `vox.sock`.
pub fn resume() -> i32 {
    live::session_control("resume_session")
}

/// Ends the live host session over `vox.sock`.
pub fn end() -> i32 {
    live::session_control("end_session")
}

/// Stops the active turn on the live host over `vox.sock`.
pub fn stop_turn() -> i32 {
    live::session_control("stop_turn")
}

fn dispatch(
    handle: &tokio::runtime::Handle,
    state: &Arc<AppState>,
    command: &str,
    args: &Value,
) -> Result<Value, String> {
    handle
        .block_on(CommandGateway::dispatch(state, command, args))
        .map_err(|e| format!("{command} failed: {e}"))
}

fn report_failure(message: &str) -> i32 {
    anstream::eprintln!("{SESSION_CONTEXT}: {message}");
    1
}

fn print_json(value: &Value) {
    anstream::println!(
        "{}",
        serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
    );
}

fn print_session_list(sessions: &Value) {
    let rows = sessions.as_array().map(Vec::as_slice).unwrap_or_default();
    for session in rows {
        let id = session.get("id").and_then(Value::as_i64).unwrap_or(0);
        let turns = session
            .get("turn_count")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let project = session
            .get("project_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        anstream::println!("{id:<8} {turns:>5}  {project:<14} {}", title_of(session));
    }
}

fn print_session_detail(session: &Value, turns: &Value) {
    let id = session.get("id").and_then(Value::as_i64).unwrap_or(0);
    anstream::println!("# session {id}: {}", title_of(session));
    anstream::println!(
        "project: {}",
        session
            .get("project_id")
            .and_then(Value::as_str)
            .unwrap_or("")
    );
    anstream::println!(
        "turns: {}",
        session
            .get("turn_count")
            .and_then(Value::as_i64)
            .unwrap_or(0)
    );
    let rows = turns.as_array().map(Vec::as_slice).unwrap_or_default();
    for turn in rows {
        let turn_id = turn.get("turn_id").and_then(Value::as_u64).unwrap_or(0);
        let user_text = turn
            .get("user_text")
            .and_then(Value::as_str)
            .unwrap_or("");
        let assistant_text = turn
            .get("assistant_text")
            .and_then(Value::as_str)
            .unwrap_or("");
        anstream::println!();
        anstream::println!("## turn {turn_id}");
        anstream::println!("user: {user_text}");
        anstream::println!("assistant: {assistant_text}");
    }
}

fn find_session(sessions: &Value, id: i64) -> Option<Value> {
    sessions
        .as_array()?
        .iter()
        .find(|session| session.get("id").and_then(Value::as_i64) == Some(id))
        .cloned()
}

fn title_of(session: &Value) -> String {
    session
        .get("title")
        .and_then(Value::as_str)
        .filter(|title| !title.trim().is_empty())
        .or_else(|| session.get("first_message").and_then(Value::as_str))
        .unwrap_or("(untitled)")
        .to_string()
}
