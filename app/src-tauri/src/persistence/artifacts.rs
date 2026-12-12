use turso::Connection;

use crate::{
    core::events::SessionArtifactSummary,
    persistence::{schema::Result, sessions::ensure_session_exists},
};

const ARTIFACT_COLUMNS: &str =
    "artifact_id, session_id, turn_id, call_id, title, kind, filename, version, byte_size, created_at, updated_at";

/// Inserts a new durable artifact metadata row, ensuring the session parent exists.
pub async fn insert_artifact(conn: &Connection, artifact: &SessionArtifactSummary) -> Result<()> {
    ensure_session_exists(conn, artifact.session_id).await?;

    conn.execute(
        "INSERT INTO session_artifacts (artifact_id, session_id, turn_id, call_id, title, kind, filename, version, byte_size, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?);",
        (
            artifact.artifact_id.clone(),
            artifact.session_id,
            artifact.turn_id,
            artifact.call_id.clone(),
            artifact.title.clone(),
            artifact.kind.clone(),
            artifact.filename.clone(),
            artifact.version,
            artifact.byte_size,
            artifact.created_at,
            artifact.updated_at,
        ),
    )
    .await?;

    log::info!(
        "[Persistence::Artifacts] Inserted artifact {} for session {}",
        artifact.artifact_id,
        artifact.session_id
    );

    Ok(())
}

/// Updates the mutable metadata of an existing artifact after a content rewrite.
pub async fn update_artifact(
    conn: &Connection,
    artifact_id: &str,
    title: &str,
    kind: &str,
    version: i64,
    byte_size: i64,
    updated_at: i64,
) -> Result<()> {
    conn.execute(
        "UPDATE session_artifacts
         SET title = ?, kind = ?, version = ?, byte_size = ?, updated_at = ?
         WHERE artifact_id = ?;",
        (
            title.to_string(),
            kind.to_string(),
            version,
            byte_size,
            updated_at,
            artifact_id.to_string(),
        ),
    )
    .await?;

    Ok(())
}

/// Fetches a single artifact summary by id, if it exists.
pub async fn fetch_artifact_by_id(
    conn: &Connection,
    artifact_id: &str,
) -> Result<Option<SessionArtifactSummary>> {
    let mut rows = conn
        .query(
            &format!(
                "SELECT {} FROM session_artifacts WHERE artifact_id = ?;",
                ARTIFACT_COLUMNS
            ),
            (artifact_id.to_string(),),
        )
        .await?;

    match rows.next().await? {
        Some(row) => Ok(Some(read_artifact_row(&row)?)),
        None => Ok(None),
    }
}

/// Fetches all artifacts belonging to a session, most recently updated first.
pub async fn fetch_session_artifacts(
    conn: &Connection,
    session_id: i64,
) -> Result<Vec<SessionArtifactSummary>> {
    let mut rows = conn
        .query(
            &format!(
                "SELECT {} FROM session_artifacts WHERE session_id = ? ORDER BY updated_at DESC, created_at DESC;",
                ARTIFACT_COLUMNS
            ),
            (session_id,),
        )
        .await?;

    let mut artifacts = Vec::new();
    while let Some(row) = rows.next().await? {
        artifacts.push(read_artifact_row(&row)?);
    }
    Ok(artifacts)
}

fn read_artifact_row(row: &turso::Row) -> Result<SessionArtifactSummary> {
    Ok(SessionArtifactSummary {
        artifact_id: row.get(0)?,
        session_id: row.get(1)?,
        turn_id: row.get(2)?,
        call_id: row.get(3).ok(),
        title: row.get(4)?,
        kind: row.get(5)?,
        filename: row.get(6)?,
        version: row.get(7)?,
        byte_size: row.get(8)?,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}
