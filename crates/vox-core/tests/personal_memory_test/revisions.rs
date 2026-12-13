use super::*;

/// PURPOSE:  Staging an empty operation set must be a clean no-op; creating
///           revision rows for nothing would make the review queue show
///           phantom changes.
/// SCENARIO: Stage an empty slice and list the pending revisions.
/// ASSERTS:  Zero rows are staged and no pending revision exists.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Insert one placeholder row for an empty slice — the emptiness
///           assertion would fail.
#[tokio::test]
async fn staging_an_empty_revision_set_is_a_noop() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state.db.connect().expect("test db must connect");

        let initial_record = get_personal_memory(&conn, None).await.unwrap();

        let staged_zero = stage_revisions(&conn, &initial_record, vec![])
            .await
            .expect("empty revision slice must be a no-op Ok");
        assert_eq!(staged_zero, 0);

        let empty = fetch_pending_revisions(&conn, None)
            .await
            .expect("fetch must succeed");
        assert!(
            empty.is_empty(),
            "empty insert must not create revision rows"
        );
    })
    .await
    .expect("staging_an_empty_revision_set_is_a_noop timed out");
}

/// PURPOSE:  A staged revision must be pending and anchored to the memory
///           version it was computed against; a wrong anchor would apply the
///           change on top of a document the user never reviewed.
/// SCENARIO: Stage two block creations against the current record and read
///           them back.
/// ASSERTS:  Two pending revisions exist, both with op `create_block`, and
///           both anchored to the record's version.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Store `base_memory_version` as 0 — the anchor assertion would
///           fail.
#[tokio::test]
async fn staged_revisions_are_pending_and_anchored_to_the_base_version() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state.db.connect().expect("test db must connect");

        let initial_record = get_personal_memory(&conn, None).await.unwrap();

        let op1 = ResolvedOp::CreateBlock {
            section_id: "sec_seed".to_string(),
            text: "User enjoys badminton.".to_string(),
        };
        let op2 = ResolvedOp::CreateBlock {
            section_id: "sec_seed".to_string(),
            text: "User relocated to Seattle.".to_string(),
        };

        let staged = stage_revisions(&conn, &initial_record, vec![op1, op2])
            .await
            .expect("stage_revisions must succeed");
        assert_eq!(staged, 2);

        // Only pending rows are returned, ordered oldest created_at first.
        let pending = fetch_pending_revisions(&conn, None)
            .await
            .expect("fetch_pending_revisions must succeed");
        assert_eq!(pending.len(), 2, "both revisions must be pending");
        assert_eq!(pending[0].op, "create_block");
        assert_eq!(pending[1].op, "create_block");

        assert_eq!(
            revision_base_version(&conn, &pending[0].id).await,
            initial_record.version
        );
        assert_eq!(
            revision_base_version(&conn, &pending[1].id).await,
            initial_record.version
        );
    })
    .await
    .expect("staged_revisions_are_pending_and_anchored_to_the_base_version timed out");
}

/// PURPOSE:  Accepting a revision must apply its operation to the document
///           and bump the version; a rejected or ignored operation would
///           leave the accepted change invisible.
/// SCENARIO: Stage a block creation, accept it through the production service
///           seam and inspect the resulting document.
/// ASSERTS:  The document is version 3 and contains the new block text.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Skip the operation application in `batch_resolve_memory_revisions`
///           — the content assertion would fail.
#[tokio::test]
async fn accepted_revision_applies_its_operation_and_bumps_the_version() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state.db.connect().expect("test db must connect");

        let v2_doc = r#"{"sections":[{"id":"sec_t1","title":"Profile","blocks":[{"id":"blk_t1","text":"User lives in Chicago."}]}]}"#;
        let v2_record = save_personal_memory(&conn, None, v2_doc, 1)
            .await
            .expect("v2 document must be saved");
        assert_eq!(v2_record.version, 2);

        let op1 = ResolvedOp::CreateBlock {
            section_id: "sec_t1".to_string(),
            text: "User enjoys badminton.".to_string(),
        };
        let op2 = ResolvedOp::CreateBlock {
            section_id: "sec_t1".to_string(),
            text: "User relocated to Seattle.".to_string(),
        };

        stage_revisions(&conn, &v2_record, vec![op1, op2])
            .await
            .expect("stage_revisions must succeed");

        let pending = fetch_pending_revisions(&conn, None)
            .await
            .expect("fetch_pending_revisions must succeed");
        assert_eq!(pending.len(), 2);
        let rev1_id = pending[0].id.clone();
        let rev2_id = pending[1].id.clone();

        let v3_record = batch_resolve_memory_revisions(
            &conn,
            None,
            &[RevisionDecision {
                id: rev1_id.clone(),
                action: "accept".to_string(),
            }],
        )
        .await
        .expect("batch_resolve_memory_revisions must succeed for rev1");

        assert_eq!(
            v3_record.version, 3,
            "Accepting a revision must increment document version to 3"
        );
        assert!(
            v3_record.content.contains("User enjoys badminton."),
            "Memory content must contain newly created block text"
        );
        assert_eq!(
            revision_status(&conn, &rev1_id).await,
            "accepted",
            "Accepted revision status must flip to 'accepted'"
        );
        assert_eq!(
            revision_status(&conn, &rev2_id).await,
            "pending",
            "Unresolved revision must remain 'pending'"
        );
    })
    .await
    .expect("accepted_revision_applies_its_operation_and_bumps_the_version timed out");
}

/// PURPOSE:  Accepting a second revision must build on the newly committed
///           document, not on the original one; applying against a stale base
///           would lose the first change.
/// SCENARIO: Stage two revisions, accept them one after the other and inspect
///           the final document and revision list.
/// ASSERTS:  The document reaches version 4 with both block texts, the
///           second revision is accepted, and no pending revision remains.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Apply the second revision against version 2 instead of version
///           3 — the content assertion would fail.
#[tokio::test]
async fn second_accepted_revision_bumps_the_version_again() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state.db.connect().expect("test db must connect");

        let v2_doc = r#"{"sections":[{"id":"sec_t1","title":"Profile","blocks":[{"id":"blk_t1","text":"User lives in Chicago."}]}]}"#;
        let v2_record = save_personal_memory(&conn, None, v2_doc, 1)
            .await
            .expect("v2 document must be saved");

        let op1 = ResolvedOp::CreateBlock {
            section_id: "sec_t1".to_string(),
            text: "User enjoys badminton.".to_string(),
        };
        let op2 = ResolvedOp::CreateBlock {
            section_id: "sec_t1".to_string(),
            text: "User relocated to Seattle.".to_string(),
        };
        stage_revisions(&conn, &v2_record, vec![op1, op2])
            .await
            .expect("stage_revisions must succeed");

        let pending = fetch_pending_revisions(&conn, None)
            .await
            .expect("fetch_pending_revisions must succeed");
        let rev1_id = pending[0].id.clone();
        let rev2_id = pending[1].id.clone();

        batch_resolve_memory_revisions(
            &conn,
            None,
            &[RevisionDecision {
                id: rev1_id,
                action: "accept".to_string(),
            }],
        )
        .await
        .expect("first accept must succeed");

        let v4_record = batch_resolve_memory_revisions(
            &conn,
            None,
            &[RevisionDecision {
                id: rev2_id.clone(),
                action: "accept".to_string(),
            }],
        )
        .await
        .expect("batch_resolve_memory_revisions must succeed for rev2");

        assert_eq!(
            v4_record.version, 4,
            "Accepting second revision must increment version to 4"
        );
        assert!(v4_record.content.contains("User enjoys badminton."));
        assert!(v4_record.content.contains("User relocated to Seattle."));
        assert_eq!(
            revision_status(&conn, &rev2_id).await,
            "accepted",
            "Second revision status must flip to 'accepted'"
        );

        let final_pending = fetch_pending_revisions(&conn, None)
            .await
            .expect("fetch must succeed");
        assert!(final_pending.is_empty(), "Zero pending revisions should remain");
    })
    .await
    .expect("second_accepted_revision_bumps_the_version_again timed out");
}

/// PURPOSE:  Rejecting a revision must leave the document untouched; a reject
///           that still applies the operation would change the user's memory
///           without their consent.
/// SCENARIO: Stage a block creation, reject it and inspect the document.
/// ASSERTS:  The version stays 2, the content is byte-identical, and the
///           revision status is `rejected`.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   Apply the operation regardless of the decision — the content
///           assertion would fail.
#[tokio::test]
async fn rejected_revision_leaves_the_document_unchanged() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state.db.connect().expect("test db must connect");

        let doc = r#"{"sections":[{"id":"sec_t1","title":"Profile","blocks":[{"id":"blk_t1","text":"User lives in Chicago."}]}]}"#;
        let record = save_personal_memory(&conn, None, doc, 1)
            .await
            .expect("document must be saved");

        let op = ResolvedOp::CreateBlock {
            section_id: "sec_t1".to_string(),
            text: "User dislikes morning meetings.".to_string(),
        };
        stage_revisions(&conn, &record, vec![op])
            .await
            .expect("revision must be staged");

        let pending = fetch_pending_revisions(&conn, None).await.unwrap();
        assert_eq!(pending.len(), 1);
        let rev_id = pending[0].id.clone();

        let updated = batch_resolve_memory_revisions(
            &conn,
            None,
            &[RevisionDecision {
                id: rev_id.clone(),
                action: "reject".to_string(),
            }],
        )
        .await
        .expect("rejecting must succeed");

        assert_eq!(
            updated.version, 2,
            "reject must NOT bump the document version"
        );
        assert_eq!(
            updated.content, doc,
            "reject must leave the active document byte-identical"
        );
        assert_eq!(
            revision_status(&conn, &rev_id).await,
            "rejected",
            "resolved revision must flip to 'rejected'"
        );
    })
    .await
    .expect("rejected_revision_leaves_the_document_unchanged timed out");
}

/// PURPOSE:  Every candidate fact must transition straight to `integrated`;
///           a fact left `active` is re-consolidated on the next cycle and
///           the user's memory accumulates duplicates.
/// SCENARIO: Seed three candidate facts, mark them integrated and read their
///           statuses back.
/// ASSERTS:  All three facts are `integrated` and no active personal fact
///           remains.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   Make `mark_observations_integrated` a no-op — the status
///           assertion would fail.
#[tokio::test]
async fn integrated_facts_leave_no_active_personal_fact() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let _guard = TempPathsGuard::new();
        let (_app, state) = get_test_app_and_state().await;
        let conn = state.db.connect().expect("test db must connect");

        let session_id = create_session_with_id(&conn, 14403, Some("default"))
            .await
            .expect("session must be created");
        let compaction_id = record_compaction_start(&conn, session_id, "manual", 1, 3)
            .await
            .expect("compaction run must be recorded");

        let observation_ids = ["fact_alpha", "fact_beta", "fact_gamma"];
        for id in observation_ids {
            seed_staged_candidate(
                &conn,
                session_id,
                compaction_id,
                id,
                "personal",
                "Fact text",
            )
            .await;
        }

        let facts_to_consolidate = observation_ids
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>();
        mark_observations_integrated(&conn, &facts_to_consolidate)
            .await
            .expect("facts must be marked integrated");

        for id in observation_ids {
            assert_eq!(
                fact_status(&conn, id).await,
                "integrated",
                "fact '{}' must be 'integrated', never left 'active'",
                id
            );
        }

        let active = fetch_active_observations_by_type(&conn, "personal")
            .await
            .expect("active query must succeed");
        assert!(
            active.is_empty(),
            "zero candidate facts must remain 'active'"
        );
    })
    .await
    .expect("integrated_facts_leave_no_active_personal_fact timed out");
}

