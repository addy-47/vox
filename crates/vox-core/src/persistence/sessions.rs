use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use turso::Connection;

const MAX_CONCURRENT_RETRY_ATTEMPTS: usize = 6;
const RETRY_BASE_DELAY_MS: u64 = 15;

/// Placeholder title written by callers that have no real title yet.
pub const PLACEHOLDER_SESSION_TITLE_UNTITLED: &str = "Untitled Session";
/// Placeholder title meaning "still unassigned". The title CAS treats it as unset
/// because legacy rows stored it before a real title was generated.
pub const PLACEHOLDER_SESSION_TITLE_NEW: &str = "New Session";

use super::{
    compactions::{fetch_latest_compaction_run, fetch_turns_for_compaction},
    personal_memory::get_personal_memory,
};
use crate::utils::json::parse_unified_compaction_json;

/// Data payload required to seed conversation continuation in working memory.
#[derive(Debug, Clone)]
pub struct SessionContinuationData {
    pub personal_memory_markdown: Option<String>,
    pub latest_summary: Option<String>,
    pub turns: Vec<TurnRow>,
    pub max_turn_id: u32,
    pub title_is_set: bool,
}

/// Representation of a stored conversation session.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct SessionRow {
    pub id: i64,
    pub project_id: String,
    pub title: Option<String>,
    pub is_pinned: bool,
    pub deleted_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
    pub turn_count: i64,
    pub first_message: Option<String>,
    pub uncompacted_turns: u32,
}

/// Representation of a single conversation turn in a session.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct TurnRow {
    pub id: i64,
    pub session_id: i64,
    pub turn_id: u32,
    pub user_text: String,
    pub assistant_text: String,
    pub created_at: i64,
}

/// Creates a new session with an optional project ID.
pub async fn create_session(conn: &Connection, project_id: Option<&str>) -> Result<i64> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    create_session_with_id(conn, now, project_id).await
}

/// Creates a session with an explicit session ID and optional project ID.
pub async fn create_session_with_id(
    conn: &Connection,
    session_id: i64,
    project_id: Option<&str>,
) -> Result<i64> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    let proj = project_id.unwrap_or("default");

    conn.execute(
        "INSERT INTO sessions (id, project_id, is_pinned, created_at, updated_at)
         VALUES (?, ?, 0, ?, ?)",
        (session_id, proj.to_string(), now, now),
    )
    .await?;

    Ok(session_id)
}

fn is_transient_db_error(e: &anyhow::Error) -> bool {
    let err = e.to_string().to_lowercase();
    err.contains("concurrent use forbidden") || err.contains("busy") || err.contains("locked")
}

/// Returns all active (non-deleted) sessions, optionally filtered by project, ordered pinned-first then newest.
pub async fn fetch_sessions(
    conn: &Connection,
    project_id: Option<&str>,
) -> Result<Vec<SessionRow>> {
    let mut attempt = 0;
    loop {
        match execute_fetch_sessions(conn, project_id).await {
            Ok(sessions) => return Ok(sessions),
            Err(e) if is_transient_db_error(&e) && attempt < MAX_CONCURRENT_RETRY_ATTEMPTS => {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(RETRY_BASE_DELAY_MS * attempt as u64))
                    .await;
            }
            Err(e) => return Err(e),
        }
    }
}

async fn execute_fetch_sessions(
    conn: &Connection,
    project_id: Option<&str>,
) -> Result<Vec<SessionRow>> {
    let mut rows = if let Some(proj) = project_id {
        conn.query(
            "SELECT s.id, s.project_id, s.title, s.is_pinned, s.deleted_at, s.created_at, s.updated_at,
                    (SELECT COUNT(*) FROM turns t WHERE t.session_id = s.id) as turn_count,
                    (SELECT t.user_text FROM turns t WHERE t.session_id = s.id ORDER BY t.turn_id ASC LIMIT 1) as first_message,
                    ((SELECT COUNT(*) FROM turns t WHERE t.session_id = s.id) - (SELECT COALESCE(MAX(c.to_turn_id), 0) FROM session_compactions c WHERE c.session_id = s.id AND c.status = 'completed')) as uncompacted_turns
             FROM sessions s
             WHERE s.deleted_at IS NULL AND s.project_id = ?
             ORDER BY s.is_pinned DESC, s.updated_at DESC",
            (proj.to_string(),),
        )
        .await?
    } else {
        conn.query(
            "SELECT s.id, s.project_id, s.title, s.is_pinned, s.deleted_at, s.created_at, s.updated_at,
                    (SELECT COUNT(*) FROM turns t WHERE t.session_id = s.id) as turn_count,
                    (SELECT t.user_text FROM turns t WHERE t.session_id = s.id ORDER BY t.turn_id ASC LIMIT 1) as first_message,
                    ((SELECT COUNT(*) FROM turns t WHERE t.session_id = s.id) - (SELECT COALESCE(MAX(c.to_turn_id), 0) FROM session_compactions c WHERE c.session_id = s.id AND c.status = 'completed')) as uncompacted_turns
             FROM sessions s
             WHERE s.deleted_at IS NULL
             ORDER BY s.is_pinned DESC, s.updated_at DESC",
            (),
        )
        .await?
    };

    collect_session_rows(&mut rows).await
}

/// Helper to parse rows into Vec<SessionRow>.
async fn collect_session_rows(rows: &mut turso::Rows) -> Result<Vec<SessionRow>> {
    let mut sessions = Vec::new();
    while let Some(row) = rows.next().await? {
        let is_pinned_int: i64 = row.get(3).unwrap_or(0);
        let uncompacted_raw: i64 = row.get(9).unwrap_or(0);
        sessions.push(SessionRow {
            id: row.get(0)?,
            project_id: row.get(1)?,
            title: row.get(2).ok(),
            is_pinned: is_pinned_int != 0,
            deleted_at: row.get(4).ok(),
            created_at: row.get(5)?,
            updated_at: row.get(6)?,
            turn_count: row.get(7)?,
            first_message: row.get(8).ok(),
            uncompacted_turns: uncompacted_raw.max(0) as u32,
        });
    }
    Ok(sessions)
}

/// Returns the parent project ID for a session, if the session exists.
pub async fn fetch_session_project_id(
    conn: &Connection,
    session_id: i64,
) -> Result<Option<String>> {
    let mut rows = conn
        .query(
            "SELECT project_id FROM sessions WHERE id = ?",
            (session_id,),
        )
        .await?;

    if let Some(row) = rows.next().await? {
        Ok(row.get(0).ok())
    } else {
        Ok(None)
    }
}

/// Returns a single session by its unique ID.
pub async fn fetch_session_by_id(conn: &Connection, session_id: i64) -> Result<Option<SessionRow>> {
    let mut attempt = 0;
    loop {
        match execute_fetch_session_by_id(conn, session_id).await {
            Ok(session) => return Ok(session),
            Err(e) if is_transient_db_error(&e) && attempt < MAX_CONCURRENT_RETRY_ATTEMPTS => {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(RETRY_BASE_DELAY_MS * attempt as u64))
                    .await;
            }
            Err(e) => return Err(e),
        }
    }
}

async fn execute_fetch_session_by_id(
    conn: &Connection,
    session_id: i64,
) -> Result<Option<SessionRow>> {
    let mut rows = conn
        .query(
            "SELECT s.id, s.project_id, s.title, s.is_pinned, s.deleted_at, s.created_at, s.updated_at,
                    (SELECT COUNT(*) FROM turns t WHERE t.session_id = s.id) as turn_count,
                    (SELECT t.user_text FROM turns t WHERE t.session_id = s.id ORDER BY t.turn_id ASC LIMIT 1) as first_message,
                    ((SELECT COUNT(*) FROM turns t WHERE t.session_id = s.id) - (SELECT COALESCE(MAX(c.to_turn_id), 0) FROM session_compactions c WHERE c.session_id = s.id AND c.status = 'completed')) as uncompacted_turns
             FROM sessions s
             WHERE s.id = ?",
            (session_id,),
        )
        .await?;

    if let Some(row) = rows.next().await? {
        let is_pinned_int: i64 = row.get(3).unwrap_or(0);
        let uncompacted_raw: i64 = row.get(9).unwrap_or(0);
        Ok(Some(SessionRow {
            id: row.get(0)?,
            project_id: row.get(1)?,
            title: row.get(2).ok(),
            is_pinned: is_pinned_int != 0,
            deleted_at: row.get(4).ok(),
            created_at: row.get(5)?,
            updated_at: row.get(6)?,
            turn_count: row.get(7)?,
            first_message: row.get(8).ok(),
            uncompacted_turns: uncompacted_raw.max(0) as u32,
        }))
    } else {
        Ok(None)
    }
}

/// Returns all turns for a given session, ordered by turn_id ascending.
pub async fn fetch_turns(conn: &Connection, session_id: i64) -> Result<Vec<TurnRow>> {
    let mut attempt = 0;
    loop {
        match execute_fetch_turns(conn, session_id).await {
            Ok(turns) => return Ok(turns),
            Err(e) if is_transient_db_error(&e) && attempt < MAX_CONCURRENT_RETRY_ATTEMPTS => {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(RETRY_BASE_DELAY_MS * attempt as u64))
                    .await;
            }
            Err(e) => return Err(e),
        }
    }
}

async fn execute_fetch_turns(conn: &Connection, session_id: i64) -> Result<Vec<TurnRow>> {
    let mut rows = conn
        .query(
            "SELECT id, session_id, turn_id, user_text, assistant_text, created_at
             FROM turns WHERE session_id = ? ORDER BY turn_id ASC",
            (session_id,),
        )
        .await?;

    let mut turns = Vec::new();
    while let Some(row) = rows.next().await? {
        let turn_id_i64: i64 = row.get(2)?;
        turns.push(TurnRow {
            id: row.get(0)?,
            session_id: row.get(1)?,
            turn_id: turn_id_i64 as u32,
            user_text: row.get(3)?,
            assistant_text: row.get(4)?,
            created_at: row.get(5)?,
        });
    }

    Ok(turns)
}

/// Updates session metadata fields (title, is_pinned, and/or project_id).
/// Metadata-only writes never touch `updated_at`; recency is owned solely by the TurnCompleted path.
pub async fn update_session_metadata(
    conn: &Connection,
    session_id: i64,
    title: Option<&str>,
    is_pinned: Option<bool>,
    project_id: Option<&str>,
) -> Result<()> {
    if let Some(t) = title {
        conn.execute(
            "UPDATE sessions SET title = ? WHERE id = ?",
            (t.to_string(), session_id),
        )
        .await?;
    }

    if let Some(p) = is_pinned {
        conn.execute(
            "UPDATE sessions SET is_pinned = ? WHERE id = ?",
            ((if p { 1i64 } else { 0i64 }), session_id),
        )
        .await?;
    }

    if let Some(pid) = project_id {
        conn.execute(
            "UPDATE sessions SET project_id = ? WHERE id = ?",
            (pid.to_string(), session_id),
        )
        .await?;
    }

    Ok(())
}

/// Idempotently ensures the session parent record exists in the database.
pub async fn ensure_session_exists(
    conn: &Connection,
    session_id: i64,
) -> std::result::Result<(), turso::Error> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    conn.execute(
        "INSERT OR IGNORE INTO sessions (id, project_id, is_pinned, created_at, updated_at) VALUES (?, 'default', 0, ?, ?);",
        (session_id, now, now),
    )
    .await?;
    Ok(())
}

/// Sets the title of a session, idempotently ensuring the session record exists first.
pub async fn set_session_title(conn: &Connection, session_id: i64, title: &str) -> Result<()> {
    ensure_session_exists(conn, session_id)
        .await
        .map_err(|e| anyhow!(e))?;
    update_session_metadata(conn, session_id, Some(title), None, None).await
}

/// Assigns `title` only when the session has no real title, returning affected rows.
///
/// Placeholder titles count as unassigned. One SQL statement makes the check and the
/// write atomic, so a concurrent title write cannot be overwritten.
pub async fn set_session_title_if_unset(
    conn: &Connection,
    session_id: i64,
    title: &str,
) -> Result<u64> {
    let affected = conn
        .execute(
            "UPDATE sessions SET title = ?1
             WHERE id = ?2
               AND (title IS NULL OR trim(title) = '' OR trim(title) IN (?3, ?4))",
            (
                title.to_string(),
                session_id,
                PLACEHOLDER_SESSION_TITLE_UNTITLED,
                PLACEHOLDER_SESSION_TITLE_NEW,
            ),
        )
        .await?;
    Ok(affected)
}

/// Deletes a session. If hard is true, executes hard deletion (cascades to turns and compactions);
/// otherwise marks deleted_at timestamp (soft delete).
pub async fn delete_session(
    conn: &Connection,
    session_id: i64,
    hard: bool,
    paths: &crate::utils::paths::VoxPaths,
) -> Result<()> {
    if hard {
        conn.execute("DELETE FROM sessions WHERE id = ?", (session_id,))
            .await?;
    } else {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;
        let affected = conn
            .execute(
                "UPDATE sessions SET deleted_at = ? WHERE id = ?",
                (now, session_id),
            )
            .await?;
        if affected == 0 {
            return Err(anyhow!("Session not found: {}", session_id));
        }
    }

    let cache_dir = paths.session_tool_outputs_dir(session_id);
    if cache_dir.exists() {
        let _ = std::fs::remove_dir_all(&cache_dir);
        log::info!(
            "[Persistence::Sessions] Purged tool outputs directory for session_id={}",
            session_id
        );
    }

    let tasks_dir = paths.session_tasks_dir(session_id);
    if tasks_dir.exists() {
        let _ = std::fs::remove_dir_all(&tasks_dir);
        log::info!(
            "[Persistence::Sessions] Purged task logs directory for session_id={}",
            session_id
        );
    }

    if hard {
        let brain_dir = paths.brain_artifacts_dir(session_id);
        if brain_dir.exists() {
            let _ = std::fs::remove_dir_all(&brain_dir);
            log::info!(
                "[Persistence::Sessions] Purged Vox Brain artifacts for hard-deleted session_id={}",
                session_id
            );
        }
    }

    Ok(())
}

/// Deletes inactive sessions older than 60 seconds that contain zero turns.
///
/// Disk-only artifacts (RULE-STORAGE-14) replace the former DB guard: a
/// zero-turn session whose `brain/artifacts/<id>/` directory holds Markdown
/// files must survive, or the brain orphan sweep would purge its only
/// content on the next boot. Candidate ids come from the DB; the artifact
/// check is a directory scan per candidate.
pub async fn cleanup_zero_turn_sessions(
    conn: &Connection,
    paths: &crate::utils::paths::VoxPaths,
) -> Result<u64> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    let cutoff = now - 60_000;

    let mut rows = conn
        .query(
            "SELECT id FROM sessions
             WHERE id NOT IN (SELECT DISTINCT session_id FROM turns)
               AND created_at < ?;",
            (cutoff,),
        )
        .await?;

    let mut candidates = Vec::new();
    while let Some(row) = rows.next().await? {
        candidates.push(row.get::<i64>(0)?);
    }

    let mut deleted = 0u64;
    for session_id in candidates {
        if super::artifacts::session_has_artifacts(paths, session_id) {
            continue;
        }
        deleted += conn
            .execute("DELETE FROM sessions WHERE id = ?;", (session_id,))
            .await?;
    }
    Ok(deleted)
}

/// Retrieves the continuation state for a given session: Personal Memory,
/// the latest compaction context summary, and uncompacted recent turns.
pub async fn fetch_session_continuation(
    conn: &Connection,
    session_id: i64,
) -> Result<SessionContinuationData> {
    let personal_memory_markdown = match get_personal_memory(conn, None).await {
        Ok(rec) if !rec.markdown.trim().is_empty() => Some(rec.markdown),
        _ => None,
    };

    let (latest_summary, last_compacted) =
        match fetch_latest_compaction_run(conn, session_id).await? {
            Some(run) if run.status == "completed" => {
                let summary = parse_unified_compaction_json(&run.compaction_output).and_then(|p| {
                    if !p.context_summary.trim().is_empty() {
                        Some(p.context_summary.trim().to_string())
                    } else {
                        let formatted = p.format_session_context();
                        if !formatted.trim().is_empty() {
                            Some(formatted)
                        } else {
                            None
                        }
                    }
                });
                let compacted_turn = if summary.is_some() { run.to_turn_id } else { 0 };
                (summary, compacted_turn)
            }
            _ => (None, 0),
        };

    let turns = fetch_turns_for_compaction(conn, session_id, last_compacted + 1, u32::MAX).await?;

    let max_turn_id = {
        let mut rows = conn
            .query(
                "SELECT COALESCE(MAX(turn_id), 0) FROM turns WHERE session_id = ?",
                (session_id,),
            )
            .await?;
        if let Some(row) = rows.next().await? {
            let mt: i64 = row.get(0)?;
            mt as u32
        } else {
            0
        }
    };

    let title_is_set = {
        let mut rows = conn
            .query("SELECT title FROM sessions WHERE id = ?", (session_id,))
            .await?;
        if let Some(row) = rows.next().await? {
            let t: Option<String> = row.get(0)?;
            t.map(|s| !s.trim().is_empty()).unwrap_or(false)
        } else {
            false
        }
    };

    Ok(SessionContinuationData {
        personal_memory_markdown,
        latest_summary,
        turns,
        max_turn_id,
        title_is_set,
    })
}

/// Representation of a search hit across conversation sessions and turns.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct HistorySearchHit {
    pub session: SessionRow,
    pub match_type: String, // "title" | "turn" | "first_message"
    pub matched_snippet: Option<String>,
    pub matched_role: Option<String>, // "user" | "assistant"
    pub turn_index: Option<u32>,
}

fn extract_snippet(text: &str, query: &str, max_len: usize) -> String {
    let lower_text = text.to_lowercase();
    let lower_q = query.to_lowercase();
    if let Some(idx) = lower_text.find(&lower_q) {
        let target_start = idx.saturating_sub(max_len / 3);
        let safe_start = text
            .char_indices()
            .map(|(i, _)| i)
            .find(|&i| i >= target_start)
            .unwrap_or(0);

        let target_end = (idx + query.len() + (max_len * 2 / 3)).min(text.len());
        let safe_end = text
            .char_indices()
            .map(|(i, _)| i)
            .rfind(|&i| i <= target_end)
            .unwrap_or(text.len());

        let mut snippet = text[safe_start..safe_end].trim().to_string();
        if safe_start > 0 {
            snippet = format!("…{snippet}");
        }
        if safe_end < text.len() {
            snippet = format!("{snippet}…");
        }
        snippet
    } else {
        let safe_end = text
            .char_indices()
            .map(|(i, _)| i)
            .take(max_len)
            .last()
            .unwrap_or(text.len());
        text[..safe_end].to_string()
    }
}

/// Searches conversation sessions and turns directly via Turso SQL.
pub async fn search_history(
    conn: &Connection,
    query: &str,
    project_id: Option<&str>,
    limit: u32,
) -> Result<Vec<HistorySearchHit>> {
    let mut attempt = 0;
    loop {
        match execute_search_history(conn, query, project_id, limit).await {
            Ok(hits) => return Ok(hits),
            Err(e) if is_transient_db_error(&e) && attempt < MAX_CONCURRENT_RETRY_ATTEMPTS => {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(RETRY_BASE_DELAY_MS * attempt as u64))
                    .await;
            }
            Err(e) => return Err(e),
        }
    }
}

async fn execute_search_history(
    conn: &Connection,
    query: &str,
    project_id: Option<&str>,
    limit: u32,
) -> Result<Vec<HistorySearchHit>> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(Vec::new());
    }

    let pattern = format!("%{q}%");
    let cap = limit.clamp(1, 100) as i64;

    let mut rows = if let Some(proj) = project_id {
        conn.query(
            "SELECT s.id, s.project_id, s.title, s.is_pinned, s.deleted_at, s.created_at, s.updated_at,
                    (SELECT COUNT(*) FROM turns t WHERE t.session_id = s.id) as turn_count,
                    (SELECT t.user_text FROM turns t WHERE t.session_id = s.id ORDER BY t.turn_id ASC LIMIT 1) as first_message,
                    ((SELECT COUNT(*) FROM turns t WHERE t.session_id = s.id) - (SELECT COALESCE(MAX(c.to_turn_id), 0) FROM session_compactions c WHERE c.session_id = s.id AND c.status = 'completed')) as uncompacted_turns
             FROM sessions s
             WHERE s.deleted_at IS NULL AND s.project_id = ?
               AND (
                 s.title LIKE ?
                 OR EXISTS (SELECT 1 FROM turns t WHERE t.session_id = s.id AND (t.user_text LIKE ? OR t.assistant_text LIKE ?))
               )
             ORDER BY s.is_pinned DESC, s.updated_at DESC
             LIMIT ?",
            (proj.to_string(), pattern.clone(), pattern.clone(), pattern.clone(), cap),
        )
        .await?
    } else {
        conn.query(
            "SELECT s.id, s.project_id, s.title, s.is_pinned, s.deleted_at, s.created_at, s.updated_at,
                    (SELECT COUNT(*) FROM turns t WHERE t.session_id = s.id) as turn_count,
                    (SELECT t.user_text FROM turns t WHERE t.session_id = s.id ORDER BY t.turn_id ASC LIMIT 1) as first_message,
                    ((SELECT COUNT(*) FROM turns t WHERE t.session_id = s.id) - (SELECT COALESCE(MAX(c.to_turn_id), 0) FROM session_compactions c WHERE c.session_id = s.id AND c.status = 'completed')) as uncompacted_turns
             FROM sessions s
             WHERE s.deleted_at IS NULL
               AND (
                 s.title LIKE ?
                 OR EXISTS (SELECT 1 FROM turns t WHERE t.session_id = s.id AND (t.user_text LIKE ? OR t.assistant_text LIKE ?))
               )
             ORDER BY s.is_pinned DESC, s.updated_at DESC
             LIMIT ?",
            (pattern.clone(), pattern.clone(), pattern.clone(), cap),
        )
        .await?
    };

    let sessions = collect_session_rows(&mut rows).await?;
    let mut hits = Vec::with_capacity(sessions.len());
    let lower_q = q.to_lowercase();

    for session in sessions {
        if let Some(ref title) = session.title {
            if title.to_lowercase().contains(&lower_q) {
                hits.push(HistorySearchHit {
                    session,
                    match_type: "title".to_string(),
                    matched_snippet: None,
                    matched_role: None,
                    turn_index: None,
                });
                continue;
            }
        }

        let mut turn_rows = conn
            .query(
                "SELECT turn_id, user_text, assistant_text FROM turns
                 WHERE session_id = ? AND (user_text LIKE ? OR assistant_text LIKE ?)
                 ORDER BY turn_id ASC LIMIT 1",
                (session.id, pattern.clone(), pattern.clone()),
            )
            .await?;

        if let Some(t_row) = turn_rows.next().await? {
            let turn_id_i64: i64 = t_row.get(0)?;
            let turn_id = turn_id_i64 as u32;
            let user_text: String = t_row.get(1)?;
            let assistant_text: String = t_row.get(2)?;

            if user_text.to_lowercase().contains(&lower_q) {
                hits.push(HistorySearchHit {
                    session,
                    match_type: "turn".to_string(),
                    matched_snippet: Some(extract_snippet(&user_text, q, 90)),
                    matched_role: Some("user".to_string()),
                    turn_index: Some(turn_id),
                });
                continue;
            } else if assistant_text.to_lowercase().contains(&lower_q) {
                hits.push(HistorySearchHit {
                    session,
                    match_type: "turn".to_string(),
                    matched_snippet: Some(extract_snippet(&assistant_text, q, 90)),
                    matched_role: Some("assistant".to_string()),
                    turn_index: Some(turn_id),
                });
                continue;
            }
        }

        if let Some(ref first_msg) = session.first_message {
            if first_msg.to_lowercase().contains(&lower_q) {
                let snippet = extract_snippet(first_msg, q, 90);
                hits.push(HistorySearchHit {
                    session,
                    match_type: "first_message".to_string(),
                    matched_snippet: Some(snippet),
                    matched_role: Some("user".to_string()),
                    turn_index: None,
                });
            }
        }
    }

    Ok(hits)
}
