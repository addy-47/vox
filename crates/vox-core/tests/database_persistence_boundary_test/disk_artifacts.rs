use super::*;

/// PURPOSE:  A soft delete must preserve durable brain artifacts while a hard delete must purge them; purging on soft delete destroys user content the UI still lists (RULE-STORAGE-14, RULE-DB-09).
/// SCENARIO: Two sessions each own a `.md` file under `brain/artifacts/<id>/`; one is soft-deleted (`hard=false`), the other hard-deleted (`hard=true`).
/// ASSERTS:  The soft-deleted session's file still exists and its session row remains; the hard-deleted session's artifact directory no longer exists.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   In `persistence/sessions.rs`, guard the brain purge with `if false` instead of `if hard` — the hard-delete directory assertion would fail.
#[tokio::test]
async fn hard_delete_purges_disk_artifacts_soft_delete_preserves_them() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _paths = TempPathsGuard::new();
        let dir = tempdir().expect("Failed to create tempdir");
        let db = VoxDb::open(dir.path().join("test_disk_artifact_delete.db"))
            .await
            .expect("open db");
        let conn = db.connect().expect("connect db");
        run_migrations(&conn, &_paths.paths()).await.expect("run migrations");

        let soft_session = 94_001i64;
        let hard_session = 94_002i64;
        for session_id in [soft_session, hard_session] {
            create_session_with_id(&conn, session_id, Some("default"))
                .await
                .expect("create session");
            let artifact_dir = _paths.paths().brain_artifacts_dir(session_id);
            std::fs::create_dir_all(&artifact_dir).expect("create artifact dir");
            std::fs::write(artifact_dir.join("note.md"), "# Note\nbody")
                .expect("write artifact file");
        }

        delete_session(&conn, soft_session, false, &_paths.paths())
            .await
            .expect("soft delete");
        assert!(
            _paths
                .paths()
                .brain_artifacts_dir(soft_session)
                .join("note.md")
                .exists(),
            "soft delete must preserve brain/artifacts/<id>/"
        );

        let mut rows = conn
            .query("SELECT COUNT(*) FROM sessions WHERE id = ?;", (soft_session,))
            .await
            .expect("query soft-deleted session");
        let soft_rows: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(soft_rows, 1, "soft delete must keep the session row");

        delete_session(&conn, hard_session, true, &_paths.paths())
            .await
            .expect("hard delete");
        assert!(
            !_paths.paths().brain_artifacts_dir(hard_session).exists(),
            "hard delete must purge brain/artifacts/<id>/"
        );
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Artifact listing is a directory scan; a stale or wrong-source listing hides the files the user produced or invents files that do not exist (RULE-STORAGE-14).
/// SCENARIO: A session directory holds an older `.md` with an `# H1`, a newer `.md` without one, and a `.txt` file.
/// ASSERTS:  The scan returns exactly the two `.md` files newest-first; titles are the H1 text and the filename stem; a missing file reads back as `ArtifactReadError::NotFound`.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   In `persistence/artifacts.rs`, sort ascending (`a.updated_at.cmp(&b.updated_at)`) — the newest-first order assertion would fail.
#[tokio::test]
async fn disk_scan_orders_newest_first_with_h1_and_stem_titles() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _paths = TempPathsGuard::new();
        let session_id = 94_010i64;
        let artifact_dir = _paths.paths().brain_artifacts_dir(session_id);
        std::fs::create_dir_all(&artifact_dir).expect("create artifact dir");

        let older = artifact_dir.join("older.md");
        let newer = artifact_dir.join("plain-newer.md");
        std::fs::write(&older, "# Older Report\nbody").expect("write older");
        std::fs::write(&newer, "no heading here").expect("write newer");
        std::fs::write(artifact_dir.join("notes.txt"), "# Ignored").expect("write txt");

        let epoch = std::time::UNIX_EPOCH;
        std::fs::File::options()
            .write(true)
            .open(&older)
            .expect("open older")
            .set_modified(epoch + Duration::from_secs(1_700_000_000))
            .expect("set older mtime");
        std::fs::File::options()
            .write(true)
            .open(&newer)
            .expect("open newer")
            .set_modified(epoch + Duration::from_secs(1_800_000_000))
            .expect("set newer mtime");

        let listed = list_session_artifacts(&_paths.paths(), session_id).expect("list");
        let filenames: Vec<&str> = listed.iter().map(|a| a.filename.as_str()).collect();
        assert_eq!(
            filenames,
            vec!["plain-newer.md", "older.md"],
            "scan must be newest-first and ignore non-.md files"
        );
        assert_eq!(listed[0].title, "plain-newer", "title falls back to filename stem");
        assert_eq!(listed[1].title, "Older Report", "title comes from the first # H1");

        let doc = read_session_artifact(&_paths.paths(), session_id, "older.md").expect("read");
        assert_eq!(doc.summary.title, "Older Report");
        assert_eq!(doc.content, "# Older Report\nbody");

        let missing = read_session_artifact(&_paths.paths(), session_id, "missing.md")
            .expect_err("a missing file must be refused");
        assert!(
            matches!(missing, ArtifactReadError::NotFound(_)),
            "missing file must classify as NotFound, got {missing:?}"
        );
    })
    .await
    .expect("test timed out");
}
