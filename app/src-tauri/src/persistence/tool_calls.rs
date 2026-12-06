use turso::Connection;

use crate::{
    core::events::{ActivityCallStatus, ActivityCallSummary},
    persistence::{schema::Result, sessions::ensure_session_exists, PersistenceEvent},
};

const OUTPUT_PREVIEW_LIMIT: usize = 240;

/// Persists a tool execution record into `session_tool_calls` with self-healing session parent insertion.
pub async fn persist_tool_call(conn: &Connection, event: &PersistenceEvent) -> Result<()> {
    let PersistenceEvent::ToolCallExecuted {
        id,
        session_id,
        turn_id,
        step_id,
        step_index,
        tool_name,
        arguments,
        result,
        is_error,
        duration_ms,
        truncated,
        spillover_path,
        created_at,
    } = event
    else {
        return Ok(());
    };

    ensure_session_exists(conn, *session_id).await?;

    let args_str = serde_json::to_string(arguments).unwrap_or_else(|_| "{}".to_string());
    let is_error_int = if *is_error { 1i64 } else { 0i64 };
    let truncated_int = if *truncated { 1i64 } else { 0i64 };
    let created_at_ms = *created_at as i64;
    // Every tool call in a step belongs to one parallel group; the step id is the stable key.
    let parallel_group_id = step_id.clone();
    let status = if *is_error { "failed" } else { "completed" };
    let metadata: Option<String> = None;

    conn.execute(
        "INSERT INTO session_tool_calls (id, session_id, turn_id, step_id, step_index, tool_name, arguments, result, is_error, duration_ms, truncated, spillover_path, parallel_group_id, status, metadata, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?);",
        (
            id.clone(),
            *session_id,
            *turn_id as i64,
            step_id.clone(),
            *step_index as i64,
            tool_name.clone(),
            args_str,
            result.clone(),
            is_error_int,
            *duration_ms as i64,
            truncated_int,
            spillover_path.clone(),
            parallel_group_id.clone(),
            status.to_string(),
            metadata.clone(),
            created_at_ms,
        ),
    )
    .await?;

    log::info!(
        "[Persistence::ToolCalls] Persisted tool call {} ({}) for session {} turn {}",
        id,
        tool_name,
        session_id,
        turn_id
    );

    Ok(())
}

/// Fetches the persisted tool-call timeline for a session in execution order.
pub async fn fetch_session_tool_calls_timeline(
    conn: &Connection,
    session_id: i64,
) -> Result<Vec<ActivityCallSummary>> {
    let mut rows = conn
        .query(
            "SELECT id, tool_name, status, parallel_group_id, result, is_error, duration_ms, metadata
             FROM session_tool_calls
             WHERE session_id = ?
             ORDER BY created_at ASC, step_index ASC, id ASC;",
            (session_id,),
        )
        .await?;

    let mut activities = Vec::new();
    while let Some(row) = rows.next().await? {
        let raw_status: String = row.get(2).unwrap_or_else(|_| "completed".to_string());
        let result: Option<String> = row.get(4).ok();
        let is_error: i64 = row.get(5).unwrap_or(0);
        let duration_ms: i64 = row.get(6).unwrap_or(0);
        let error = if is_error != 0 { result.clone() } else { None };

        activities.push(ActivityCallSummary {
            call_id: row.get(0)?,
            tool_name: row.get(1)?,
            status: parse_status(&raw_status),
            parallel_group_id: row.get(3).ok(),
            output_preview: result.map(|text| truncate_preview(&text)),
            error,
            duration_ms: duration_ms.max(0) as u64,
            metadata: row.get(7).ok(),
        });
    }
    Ok(activities)
}

fn parse_status(raw: &str) -> ActivityCallStatus {
    match raw {
        "pending" => ActivityCallStatus::Pending,
        "running" => ActivityCallStatus::Running,
        "failed" => ActivityCallStatus::Failed,
        "cancelled" => ActivityCallStatus::Cancelled,
        "backgrounded" => ActivityCallStatus::Backgrounded,
        _ => ActivityCallStatus::Completed,
    }
}

fn truncate_preview(text: &str) -> String {
    if text.len() <= OUTPUT_PREVIEW_LIMIT {
        return text.to_string();
    }
    let end = text
        .char_indices()
        .map(|(index, _)| index)
        .take_while(|index| *index <= OUTPUT_PREVIEW_LIMIT)
        .last()
        .unwrap_or(0);
    format!("{}…", &text[..end])
}
