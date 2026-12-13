use super::*;

/// PURPOSE:  A manual edit that matches the current document version must be
///           accepted and must bump the version; losing the version bump
///           would let a later stale edit overwrite the newer document.
/// SCENARIO: Save a document with `expected_version == 1` on a fresh record.
/// ASSERTS:  The returned record is version 2 and carries the saved content.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Make `save_personal_memory` store the content without bumping
///           the version — the version assertion would fail.
#[tokio::test]
async fn personal_memory_save_with_matching_version_increments_version() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state
            .db
            .connect()
            .expect("Failed to connect to test database");

        let fact_1 = "User lives in Chicago.";
        let initial = get_personal_memory(&conn, None).await.unwrap();
        assert_eq!(initial.version, 1);

        let doc_v2 = format!(
            r#"{{"sections":[{{"id":"sec_t1","title":"Profile","blocks":[{{"id":"blk_t1","text":"{fact_1}"}}]}}]}}"#
        );
        let updated = save_personal_memory(&conn, None, &doc_v2, 1).await.unwrap();
        assert_eq!(updated.version, 2);
        assert_eq!(updated.content, doc_v2);
    })
    .await
    .expect("personal_memory_save_with_matching_version_increments_version timed out");
}

/// PURPOSE:  A write based on a stale version must be refused; accepting it
///           would silently discard the newer document and lose the user's
///           memory edits.
/// SCENARIO: Save with `expected_version == 1` after the document is already
///           at version 2.
/// ASSERTS:  The call fails and the error message names the version conflict.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Remove the `expected_version` check in `save_personal_memory` —
///           the error assertion would fail.
#[tokio::test]
async fn personal_memory_save_with_stale_version_is_rejected() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state
            .db
            .connect()
            .expect("Failed to connect to test database");

        let fact_1 = "User lives in Chicago.";
        let doc_v2 = format!(
            r#"{{"sections":[{{"id":"sec_t1","title":"Profile","blocks":[{{"id":"blk_t1","text":"{fact_1}"}}]}}]}}"#
        );
        let updated = save_personal_memory(&conn, None, &doc_v2, 1).await.unwrap();
        assert_eq!(updated.version, 2);

        let stale_attempt = save_personal_memory(&conn, None, "# Hijacked Content", 1).await;
        assert!(
            stale_attempt.is_err(),
            "Stale expected_version must be rejected"
        );
        let err_msg = stale_attempt.err().unwrap().to_string();
        assert!(
            err_msg.contains("Optimistic version conflict") || err_msg.contains("expected version"),
            "Error message must specify version conflict, got: {}",
            err_msg
        );
    })
    .await
    .expect("personal_memory_save_with_stale_version_is_rejected timed out");
}

/// PURPOSE:  A rejected stale write must not damage the stored document; the
///           user's memory has to survive the failed edit intact.
/// SCENARIO: Attempt a stale write, then read the document back.
/// ASSERTS:  The stored version is still 2 and the content is byte-identical
///           to the accepted document.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Write the content before validating `expected_version` — the
///           content assertion would fail.
#[tokio::test]
async fn personal_memory_rejected_stale_save_preserves_stored_content() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state
            .db
            .connect()
            .expect("Failed to connect to test database");

        let fact_1 = "User lives in Chicago.";
        let fact_2 = "User prefers Rust for systems programming.";
        let doc_v2 = format!(
            r#"{{"sections":[{{"id":"sec_t1","title":"Profile","blocks":[{{"id":"blk_t1","text":"{fact_1}"}}]}}]}}"#
        );
        save_personal_memory(&conn, None, &doc_v2, 1).await.unwrap();

        let stale_attempt = save_personal_memory(&conn, None, "# Hijacked Content", 1).await;
        assert!(stale_attempt.is_err());

        let current = get_personal_memory(&conn, None).await.unwrap();
        assert_eq!(current.version, 2);
        assert_eq!(current.content, doc_v2);

        // The next accepted write must build on version 2.
        let doc_v3 = format!(
            r#"{{"sections":[{{"id":"sec_t1","title":"Profile","blocks":[{{"id":"blk_t1","text":"{fact_1}"}},{{"id":"blk_t2","text":"{fact_2}"}}]}}]}}"#
        );
        let updated_v3 = save_personal_memory(&conn, None, &doc_v3, 2).await.unwrap();
        assert_eq!(updated_v3.version, 3);
        assert_eq!(updated_v3.content, doc_v3);
    })
    .await
    .expect("personal_memory_rejected_stale_save_preserves_stored_content timed out");
}

/// PURPOSE:  The version history must list every saved revision newest first
///           and mark exactly one of them active; otherwise the UI cannot
///           offer a rollback target.
/// SCENARIO: Save three versions and list them.
/// ASSERTS:  Three versions are listed, ordered 3, 2, 1, and only version 3
///           is active.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Sort the version list ascending — the ordering assertion would
///           fail.
#[tokio::test]
async fn personal_memory_versions_are_listed_newest_first() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state
            .db
            .connect()
            .expect("Failed to connect to test database");
        vox_core::persistence::schema::run_migrations(&conn, &common::paths::resolve_env_paths())
            .await
            .unwrap();

        let v1 = get_personal_memory(&conn, None).await.unwrap();
        assert_eq!(v1.version, 1);
        assert_eq!(v1.is_active, 1);

        let v2 = save_personal_memory(&conn, None, r#"{"sections":[{"id":"sec_t1","title":"V2","blocks":[{"id":"blk_t1","text":"User likes coffee."}]}]}"#, 1)
            .await
            .unwrap();
        assert_eq!(v2.version, 2);
        assert_eq!(v2.is_active, 1);

        let v3 = save_personal_memory(&conn, None, r#"{"sections":[{"id":"sec_t1","title":"V3","blocks":[{"id":"blk_t1","text":"User likes tea."}]}]}"#, 2)
            .await
            .unwrap();
        assert_eq!(v3.version, 3);
        assert_eq!(v3.is_active, 1);

        let versions = list_personal_memory_versions(&conn, None).await.unwrap();
        assert_eq!(versions.len(), 3);
        assert_eq!(versions[0].version, 3);
        assert_eq!(versions[0].is_active, 1);
        assert_eq!(versions[1].version, 2);
        assert_eq!(versions[1].is_active, 0);
        assert_eq!(versions[2].version, 1);
        assert_eq!(versions[2].is_active, 0);
    })
    .await
    .expect("personal_memory_versions_are_listed_newest_first timed out");
}

/// PURPOSE:  Switching the active version must make that version the one the
///           app reads; otherwise the rollback button reports success while
///           the old document stays active.
/// SCENARIO: Save two versions, switch the active version back to the first
///           one and read the active document.
/// ASSERTS:  The restored record is version 2 and active, and the active
///           memory contains the first version's content.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Update the version row without clearing the other versions'
///           active flags — the `is_active` assertion would fail.
#[tokio::test]
async fn active_personal_memory_version_can_be_switched_back() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state
            .db
            .connect()
            .expect("Failed to connect to test database");
        vox_core::persistence::schema::run_migrations(&conn, &common::paths::resolve_env_paths())
            .await
            .unwrap();

        save_personal_memory(&conn, None, r#"{"sections":[{"id":"sec_t1","title":"V2","blocks":[{"id":"blk_t1","text":"User likes coffee."}]}]}"#, 1)
            .await
            .unwrap();
        save_personal_memory(&conn, None, r#"{"sections":[{"id":"sec_t1","title":"V3","blocks":[{"id":"blk_t1","text":"User likes tea."}]}]}"#, 2)
            .await
            .unwrap();

        let restored = set_active_personal_memory_version(&conn, None, 2)
            .await
            .unwrap();
        assert_eq!(restored.version, 2);
        assert_eq!(restored.is_active, 1);

        let active = get_personal_memory(&conn, None).await.unwrap();
        assert_eq!(active.version, 2);
        assert!(active.markdown.contains("User likes coffee"));
    })
    .await
    .expect("active_personal_memory_version_can_be_switched_back timed out");
}

/// PURPOSE:  A manual save re-mints every entity id, so any pending revision
///           that referenced the old ids must be rejected; a stale revision
///           would later re-apply a change the user already overwrote.
/// SCENARIO: Stage a revision, save a manual markdown document and read the
///           revision state back.
/// ASSERTS:  The document is version 3 with the new content, no revision is
///           pending, and the superseded revision is `rejected`.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Skip the bulk rejection in `save_personal_memory_from_markdown`
///           — the pending-revision assertion would fail.
#[tokio::test]
async fn manual_markdown_save_rejects_superseded_revisions() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state.db.connect().expect("test db must connect");

        let initial_doc = r#"{"sections":[{"id":"sec_t1","title":"Profile","blocks":[{"id":"blk_t1","text":"User lives in Chicago."}]}]}"#;
        let v2_record = save_personal_memory(&conn, None, initial_doc, 1)
            .await
            .expect("document must be saved");

        let op = ResolvedOp::UpdateBlock {
            block_id: "blk_t1".to_string(),
            text: "User moved to Seattle.".to_string(),
        };
        stage_revisions(&conn, &v2_record, vec![op]).await.unwrap();

        let pending_before = fetch_pending_revisions(&conn, None).await.unwrap();
        assert_eq!(pending_before.len(), 1);
        let stale_rev_id = pending_before[0].id.clone();

        let md = "## Personal Profile\nUser relocated to Denver.\n";
        let saved = save_personal_memory_from_markdown(&conn, None, md, 2)
            .await
            .expect("manual markdown save must succeed");

        assert_eq!(saved.version, 3);
        assert!(saved.markdown.contains("Personal Profile"));
        assert!(saved.markdown.contains("User relocated to Denver."));

        let pending_after = fetch_pending_revisions(&conn, None).await.unwrap();
        assert!(
            pending_after.is_empty(),
            "Zero revisions must remain pending after manual save"
        );

        assert_eq!(
            revision_status(&conn, &stale_rev_id).await,
            "rejected",
            "Superseded revision must transition to 'rejected'"
        );
    })
    .await
    .expect("manual_markdown_save_rejects_superseded_revisions timed out");
}
