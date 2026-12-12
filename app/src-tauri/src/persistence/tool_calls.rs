use turso::Connection;

use crate::{
    core::events::{ActivityCallStatus, ActivityCallSummary, ActivityStepGroup},
    persistence::{
        schema::Result, sessions::ensure_session_exists, PersistenceEvent, ToolCallRecord,
    },
};

const OUTPUT_PREVIEW_LIMIT: usize = 240;

/// Persists a tool execution record into `session_tool_calls` with self-healing session parent insertion.
pub async fn persist_tool_call(conn: &Connection, event: &PersistenceEvent) -> Result<()> {
    let record = match event {
        PersistenceEvent::ToolCallExecuted {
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
        } => ToolCallRecord {
            id: id.clone(),
            session_id: *session_id,
            turn_id: *turn_id,
            step_id: step_id.clone(),
            step_index: *step_index,
            tool_name: tool_name.clone(),
            arguments: arguments.clone(),
            result: result.clone(),
            is_error: *is_error,
            duration_ms: *duration_ms,
            truncated: *truncated,
            spillover_path: spillover_path.clone(),
            parallel_group_id: step_id.clone(),
            status: if *is_error { "failed" } else { "completed" }.to_string(),
            metadata: None,
            created_at: *created_at,
        },
        PersistenceEvent::ToolCallRecorded(record) => record.clone(),
        _ => return Ok(()),
    };

    ensure_session_exists(conn, record.session_id).await?;

    let args_str = serde_json::to_string(&record.arguments).unwrap_or_else(|_| "{}".to_string());
    let is_error_int = if record.is_error { 1i64 } else { 0i64 };
    let truncated_int = if record.truncated { 1i64 } else { 0i64 };
    let created_at_ms = record.created_at as i64;

    conn.execute(
        "INSERT INTO session_tool_calls (id, session_id, turn_id, step_id, step_index, tool_name, arguments, result, is_error, duration_ms, truncated, spillover_path, parallel_group_id, status, metadata, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?);",
        (
            record.id.clone(),
            record.session_id,
            record.turn_id as i64,
            record.step_id.clone(),
            record.step_index as i64,
            record.tool_name.clone(),
            args_str,
            record.result.clone(),
            is_error_int,
            record.duration_ms as i64,
            truncated_int,
            record.spillover_path.clone(),
            record.parallel_group_id.clone(),
            record.status.clone(),
            record.metadata.clone(),
            created_at_ms,
        ),
    )
    .await?;

    log::info!(
        "[Persistence::ToolCalls] Persisted tool call {} ({}) for session {} turn {} status={}",
        record.id,
        record.tool_name,
        record.session_id,
        record.turn_id,
        record.status
    );

    Ok(())
}

/// Fetches the persisted tool-call timeline for a session as step groups.
///
/// Each group carries the real turn id, step index, and parallel group id so the UI
/// can attach hydrated calls to the correct turn instead of guessing.
pub async fn fetch_session_activity_groups(
    conn: &Connection,
    session_id: i64,
) -> Result<Vec<ActivityStepGroup>> {
    let mut rows = conn
        .query(
            "SELECT id, tool_name, status, parallel_group_id, result, is_error, duration_ms, metadata,
                    step_id, turn_id, step_index
             FROM session_tool_calls
             WHERE session_id = ?
             ORDER BY turn_id ASC, step_index ASC, created_at ASC, id ASC;",
            (session_id,),
        )
        .await?;

    let mut groups: Vec<ActivityStepGroup> = Vec::new();
    while let Some(row) = rows.next().await? {
        let raw_status: String = row.get(2).unwrap_or_else(|_| "completed".to_string());
        let result: Option<String> = row.get(4).ok();
        let is_error: i64 = row.get(5).unwrap_or(0);
        let duration_ms: i64 = row.get(6).unwrap_or(0);
        let error = if is_error != 0 { result.clone() } else { None };
        let parallel_group_id: Option<String> = row.get(3).ok().flatten();
        let step_id: Option<String> = row.get(8).ok().flatten();
        let turn_id: i64 = row.get(9).unwrap_or(0);
        let step_index: i64 = row.get(10).unwrap_or(0);

        let call = ActivityCallSummary {
            call_id: row.get(0)?,
            tool_name: row.get(1)?,
            status: parse_status(&raw_status),
            parallel_group_id: parallel_group_id.clone(),
            output_preview: result.map(|text| truncate_preview(&text)),
            error,
            duration_ms: duration_ms.max(0) as u64,
            metadata: row.get(7).ok(),
        };

        let turn_id = turn_id.max(0) as u32;
        let step_index = step_index.max(0) as u32;
        let group_id = parallel_group_id
            .or(step_id)
            .unwrap_or_else(|| format!("{turn_id}-{step_index}"));

        match groups.last_mut() {
            Some(group)
                if group.group_id == group_id
                    && group.turn_id == turn_id
                    && group.step_index == step_index =>
            {
                group.calls.push(call);
            }
            _ => groups.push(ActivityStepGroup {
                group_id,
                turn_id,
                step_index,
                calls: vec![call],
            }),
        }
    }
    Ok(groups)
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
