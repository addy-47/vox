use std::{
    fmt,
    fs,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{
    core::events::{ArtifactDocument, SessionArtifactSummary},
    utils::paths::VoxPaths,
};

/// Failure classification for disk artifact access, mapped at the IPC boundary.
#[derive(Debug)]
pub enum ArtifactReadError {
    NotFound(String),
    InvalidPath(String),
    Io(String),
}

impl fmt::Display for ArtifactReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ArtifactReadError::NotFound(msg) => write!(f, "{msg}"),
            ArtifactReadError::InvalidPath(msg) => write!(f, "{msg}"),
            ArtifactReadError::Io(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for ArtifactReadError {}

pub type Result<T> = std::result::Result<T, ArtifactReadError>;

/// Lists a session's Markdown artifacts from disk, newest first (RULE-STORAGE-14).
///
/// A missing directory is an empty result, not an error: a session that never
/// produced artifacts has no directory yet. Entries escaping the canonical
/// session directory (symlink escapes) are skipped so the listing surface
/// matches what `read_session_artifact` will serve.
pub fn list_session_artifacts(
    paths: &VoxPaths,
    session_id: i64,
) -> Result<Vec<SessionArtifactSummary>> {
    let dir = paths.brain_artifacts_dir(session_id);
    let canonical_dir = match fs::canonicalize(&dir) {
        Ok(dir) => dir,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(ArtifactReadError::Io(format!(
                "Failed to resolve artifact directory for session {}: {}",
                session_id, e
            )))
        }
    };

    let entries = fs::read_dir(&canonical_dir).map_err(|e| {
        ArtifactReadError::Io(format!(
            "Failed to read artifact directory for session {}: {}",
            session_id, e
        ))
    })?;

    let mut summaries = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !is_markdown_file(&path) {
            continue;
        }
        let canonical = match fs::canonicalize(&path) {
            Ok(canonical) => canonical,
            Err(e) => {
                log::warn!(
                    "[Persistence::Artifacts] Skipping unreadable artifact {}: {}",
                    path.display(),
                    e
                );
                continue;
            }
        };
        if canonical.parent() != Some(canonical_dir.as_path()) || !canonical.is_file() {
            log::warn!(
                "[Persistence::Artifacts] Skipping artifact escaping session directory: {}",
                path.display()
            );
            continue;
        }
        let metadata = match fs::metadata(&canonical) {
            Ok(metadata) => metadata,
            Err(e) => {
                log::warn!(
                    "[Persistence::Artifacts] Skipping artifact without metadata {}: {}",
                    path.display(),
                    e
                );
                continue;
            }
        };
        let content = match fs::read_to_string(&canonical) {
            Ok(content) => content,
            Err(e) => {
                log::warn!(
                    "[Persistence::Artifacts] Skipping unreadable artifact {}: {}",
                    path.display(),
                    e
                );
                continue;
            }
        };
        summaries.push(summarize(session_id, &canonical, &metadata, &content));
    }

    summaries.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.filename.cmp(&b.filename))
    });
    Ok(summaries)
}

/// Reads one artifact strictly inside `brain/artifacts/<session_id>/`.
///
/// `filename` must be a plain Markdown file name. Both the session directory
/// and the resolved target are canonicalized; traversal (`../`), absolute
/// paths, and symlink escapes outside the session directory are rejected.
pub fn read_session_artifact(
    paths: &VoxPaths,
    session_id: i64,
    filename: &str,
) -> Result<ArtifactDocument> {
    if filename.is_empty() || filename.contains(['/', '\\']) {
        return Err(ArtifactReadError::InvalidPath(format!(
            "Artifact filename must be a plain file name: {}",
            filename
        )));
    }
    if !Path::new(filename)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
    {
        return Err(ArtifactReadError::InvalidPath(format!(
            "Artifact filename must end in .md: {}",
            filename
        )));
    }

    let dir = paths.brain_artifacts_dir(session_id);
    let canonical_dir = fs::canonicalize(&dir).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ArtifactReadError::NotFound(format!(
                "No artifacts directory for session {}",
                session_id
            ))
        } else {
            ArtifactReadError::Io(format!(
                "Failed to resolve artifact directory for session {}: {}",
                session_id, e
            ))
        }
    })?;

    let candidate = canonical_dir.join(filename);
    let canonical_target = fs::canonicalize(&candidate).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ArtifactReadError::NotFound(format!(
                "Artifact {} not found for session {}",
                filename, session_id
            ))
        } else {
            ArtifactReadError::Io(format!(
                "Failed to resolve artifact {} for session {}: {}",
                filename, session_id, e
            ))
        }
    })?;

    if canonical_target.parent() != Some(canonical_dir.as_path()) || !canonical_target.is_file()
    {
        return Err(ArtifactReadError::InvalidPath(format!(
            "Artifact {} escapes the artifact directory for session {}",
            filename, session_id
        )));
    }

    let metadata = fs::metadata(&canonical_target).map_err(|e| {
        ArtifactReadError::Io(format!(
            "Failed to stat artifact {} for session {}: {}",
            filename, session_id, e
        ))
    })?;
    let content = fs::read_to_string(&canonical_target).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ArtifactReadError::NotFound(format!(
                "Artifact {} not found for session {}",
                filename, session_id
            ))
        } else {
            ArtifactReadError::Io(format!(
                "Failed to read artifact {} for session {}: {}",
                filename, session_id, e
            ))
        }
    })?;

    let summary = summarize(session_id, &canonical_target, &metadata, &content);
    Ok(ArtifactDocument { summary, content })
}

/// Returns true when the session directory holds at least one Markdown file.
///
/// Used by startup cleanup: a zero-turn session that owns disk artifacts must
/// survive, or the brain orphan sweep would purge its only content next boot.
pub fn session_has_artifacts(paths: &VoxPaths, session_id: i64) -> bool {
    let dir = paths.brain_artifacts_dir(session_id);
    let Ok(entries) = fs::read_dir(&dir) else {
        return false;
    };
    entries.flatten().any(|entry| is_markdown_file(&entry.path()))
}

fn is_markdown_file(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
}

fn summarize(
    session_id: i64,
    path: &Path,
    metadata: &fs::Metadata,
    content: &str,
) -> SessionArtifactSummary {
    let filename = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let updated_at = metadata
        .modified()
        .ok()
        .map(epoch_ms)
        .unwrap_or_default();
    let created_at = metadata
        .created()
        .ok()
        .map(epoch_ms)
        .unwrap_or(updated_at);

    SessionArtifactSummary {
        session_id,
        title: extract_title(path, content),
        filename,
        byte_size: metadata.len() as i64,
        created_at,
        updated_at,
    }
}

/// Derives the display title from the first `# H1` heading, else the filename stem.
fn extract_title(path: &Path, content: &str) -> String {
    for line in content.lines() {
        let trimmed = line.trim_start();
        if let Some(heading) = trimmed.strip_prefix("# ") {
            let title = heading.trim();
            if !title.is_empty() {
                return title.to_string();
            }
        }
    }
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn epoch_ms(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_paths() -> (tempfile::TempDir, VoxPaths) {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths =
            VoxPaths::resolve(crate::utils::paths::HostPathsConfig::from_app_data_dir(
                dir.path().to_path_buf(),
            ));
        (dir, paths)
    }

    #[test]
    fn list_derives_title_and_orders_newest_first() {
        let (_dir, paths) = temp_paths();
        let session_dir = paths.brain_artifacts_dir(7);
        fs::create_dir_all(&session_dir).expect("mkdir");
        fs::write(session_dir.join("old.md"), "# Older Report\nbody").expect("write");
        fs::write(session_dir.join("plain.md"), "no heading here").expect("write");
        fs::write(session_dir.join("notes.txt"), "# Ignored").expect("write");

        let listed = list_session_artifacts(&paths, 7).expect("list");
        assert_eq!(listed.len(), 2);
        let titles: Vec<&str> = listed.iter().map(|a| a.title.as_str()).collect();
        assert!(titles.contains(&"Older Report"));
        assert!(titles.contains(&"plain"));

        let doc = read_session_artifact(&paths, 7, "old.md").expect("read");
        assert_eq!(doc.summary.title, "Older Report");
        assert_eq!(doc.content, "# Older Report\nbody");
    }

    #[test]
    fn read_rejects_traversal_and_non_markdown() {
        let (_dir, paths) = temp_paths();
        let session_dir = paths.brain_artifacts_dir(7);
        fs::create_dir_all(&session_dir).expect("mkdir");
        fs::write(session_dir.join("ok.md"), "# Ok").expect("write");
        fs::write(paths.brain_dir().join("secret.md"), "# Secret").expect("write");

        for bad in ["../secret.md", "..\\secret.md", "/etc/passwd.md", "notes.txt"] {
            let err = read_session_artifact(&paths, 7, bad).expect_err("must reject");
            assert!(
                matches!(err, ArtifactReadError::InvalidPath(_)),
                "{bad} classified as {err:?}"
            );
        }
        assert!(read_session_artifact(&paths, 7, "ok.md").is_ok());
        assert!(matches!(
            read_session_artifact(&paths, 7, "missing.md"),
            Err(ArtifactReadError::NotFound(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn read_rejects_symlink_escape() {
        let (_dir, paths) = temp_paths();
        let session_dir = paths.brain_artifacts_dir(7);
        fs::create_dir_all(&session_dir).expect("mkdir");
        let outside = paths.brain_dir().join("outside.md");
        fs::write(&outside, "# Outside").expect("write");
        std::os::unix::fs::symlink(&outside, session_dir.join("link.md")).expect("symlink");

        let err = read_session_artifact(&paths, 7, "link.md").expect_err("must reject");
        assert!(matches!(err, ArtifactReadError::InvalidPath(_)), "{err:?}");
        assert!(list_session_artifacts(&paths, 7).expect("list").is_empty());
    }
}
