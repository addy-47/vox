use super::*;

/// PURPOSE:  A capability probe that cannot reach the model must leave the
///           tool support flag alone and must not warn the user; an
///           unreachable endpoint is not evidence that tools are broken.
/// SCENARIO: Point the active model at an unreachable server, start a session
///           and wait for the probe's own failure acknowledgement.
/// ASSERTS:  The harness still reports tool support and no
///           `model_tool_unsupported` notification was written.
/// CLASS:    suppression
/// REQUIRES: none
/// MUTANT:   Treat a failed probe as "unsupported" — the tool-support
///           assertion would fail.
#[tokio::test]
async fn failed_capability_probe_keeps_tools_enabled_and_emits_no_notification() {
    tokio::time::timeout(Duration::from_secs(30), async {
        common::log_capture::install();

        let (_paths_guard, _app, state) = common::harness::setup_isolated_app_state().await;

        let db_path = state.paths.db.clone();
        seed_test_identity_facts(&db_path)
            .await
            .expect("Failed to seed identity facts");

        wire_persistence_worker(&state);

        let (vad_cmd_tx, _vad_cmd_rx) = mpsc::channel::<VadCommand>();
        let (_stt_tx, _pipeline_rx, _pipeline_tx) =
            attach_lifecycle_mock_engine(&state, vad_cmd_tx);

        let cache_dir = state.paths.cache.clone();
        tokio::fs::create_dir_all(&cache_dir)
            .await
            .expect("Failed to create cache dir");
        let cache_file = cache_dir.join("model_capabilities.json");
        if cache_file.exists() {
            let _ = tokio::fs::remove_file(&cache_file).await;
        }

        // Configure active model to an unprobed remote model
        let test_model = "test-model-404".to_string();
        {
            let mut settings = state.settings.write().unwrap();
            settings.llm.active = vox_core::config::ActiveSelection {
                category: "server".to_string(),
                provider: Some("ollama".to_string()),
                model: test_model.clone(),
            };
            settings.providers.llm.servers = vec![vox_core::services::llm::LlmCustomServer {
                id: "test-server".to_string(),
                name: "Test Server".to_string(),
                url: "http://127.0.0.1:9999".to_string(),
                model: test_model.clone(),
                protocol: "ollama".to_string(),
                api_key: None,
            }];
        }

        let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
        let router_handle =
            spawn_router(Arc::clone(&state), event_rx).expect("Failed to spawn router thread");

        event_tx
            .send(VoxEvent::SessionStart {
                owner: InteractionOwner::Assistant,
                session_id: None,
            })
            .expect("Failed to dispatch SessionStart");

        wait_for_state(&state, InteractionState::Ready, Duration::from_secs(5)).await;

        // The probe's own failure line is the acknowledgement that the probe
        // terminated; only a confirmed `unsupported` verdict can notify.
        let captured = wait_for_log("Background probe", Duration::from_secs(20)).await;
        assert!(
            captured.contains("Background probe failed")
                || captured.contains("Background probe timed out")
                || captured.contains("could not determine tool support"),
            "the probe must have failed, timed out or been unable to determine tool support; \
             captured log:\n{}",
            captured
        );

        let harness_supports_tools = state
            .harness
            .lock()
            .as_ref()
            .map(|h| h.supports_tools())
            .unwrap_or(false);
        assert!(
            harness_supports_tools,
            "Failed probe must leave harness.supports_tools untouched"
        );

        let db_conn = state.db.connect().expect("Failed to connect to db");
        let mut rows = db_conn
            .query(
                "SELECT COUNT(*) FROM notifications WHERE group_key = 'model_tool_unsupported';",
                (),
            )
            .await
            .expect("Failed to query notifications");
        let mut unsupported_notification_found = false;
        if let Ok(Some(row)) = rows.next().await {
            let count: i64 = row.get(0).unwrap_or(0);
            unsupported_notification_found = count > 0;
        }
        assert!(
            !unsupported_notification_found,
            "Unreachable probe must NOT emit model_tool_unsupported notification toast"
        );

        shutdown_router(event_tx, router_handle).await;
    })
    .await
    .expect("failed_capability_probe_keeps_tools_enabled_and_emits_no_notification timed out");
}

/// PURPOSE:  A cached "tools supported" verdict must enable the agentic tools
///           on the very first turn; waiting for a fresh probe would leave
///           the assistant without tools for a whole session.
/// SCENARIO: Write the capability cache with a supported verdict, start a
///           session and wait for the cache-hit acknowledgement.
/// ASSERTS:  The router reports the cached verdict and the harness reports
///           tool support enabled.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Ignore the capability cache in `resolve_model_tool_support` —
///           the tool-support assertion would fail.
#[tokio::test]
async fn cached_supported_capabilities_enable_tools_immediately() {
    tokio::time::timeout(Duration::from_secs(30), async {
        common::log_capture::install();

        let (_paths_guard, _app, state) = common::harness::setup_isolated_app_state().await;

        wire_persistence_worker(&state);

        let (vad_cmd_tx, _vad_cmd_rx) = mpsc::channel::<VadCommand>();
        let (_stt_tx, _pipeline_rx, _pipeline_tx) =
            attach_lifecycle_mock_engine(&state, vad_cmd_tx);

        let cache_dir = state.paths.cache.clone();
        tokio::fs::create_dir_all(&cache_dir)
            .await
            .expect("Failed to create cache dir");
        let cache_file = cache_dir.join("model_capabilities.json");

        let supported_model = "test-agentic-model".to_string();
        let key = format!(
            "{}:{}",
            vox_core::services::llm::catalog::CAP_KIND_SERVER,
            supported_model
        );
        let mut caps_map = std::collections::HashMap::new();
        caps_map.insert(
            key,
            vox_core::services::llm::catalog::ModelCapabilities {
                model_id: supported_model.clone(),
                provider_kind: vox_core::services::llm::catalog::CAP_KIND_SERVER.to_string(),
                supports_tools: vox_core::services::llm::Support::Supported,
                supports_latin: vox_core::services::llm::Support::Supported,
                supports_devanagari: vox_core::services::llm::Support::Supported,
                context_window: Some(8192),
                loaded_context_length: None,
                max_output_tokens: Some(512),
                provenance: vox_core::services::llm::catalog::CapabilityProvenance::CatalogBaseline,
                tps: Some(50.0),
                ttft_ms: Some(120),
                server_has_gpu: false,
                is_gpu_accelerated: false,
                gpu_status: "Test".to_string(),
                vram_bytes: None,
                parameter_size: None,
                quantization: None,
                family: Some("qwen2.5".to_string()),
                tested_at_epoch: 1700000000,
                checks: Vec::new(),
            },
        );
        let json_content = serde_json::to_string_pretty(&caps_map).unwrap();
        tokio::fs::write(&cache_file, json_content)
            .await
            .expect("Failed to write test cache");

        {
            let mut settings = state.settings.write().unwrap();
            settings.llm.active = vox_core::config::ActiveSelection {
                category: "server".to_string(),
                provider: Some("ollama".to_string()),
                model: supported_model.clone(),
            };
        }

        let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
        let router_handle =
            spawn_router(Arc::clone(&state), event_rx).expect("Failed to spawn router thread");

        event_tx
            .send(VoxEvent::SessionStart {
                owner: InteractionOwner::Assistant,
                session_id: None,
            })
            .expect("Failed to dispatch SessionStart");

        wait_for_state(&state, InteractionState::Ready, Duration::from_secs(5)).await;
        wait_for_log("tools supported", Duration::from_secs(10)).await;

        let harness_supports_tools = state
            .harness
            .lock()
            .as_ref()
            .map(|h| h.supports_tools())
            .unwrap_or(false);
        assert!(
            harness_supports_tools,
            "Cached model capabilities must immediately set harness.supports_tools = true"
        );

        shutdown_router(event_tx, router_handle).await;
    })
    .await
    .expect("cached_supported_capabilities_enable_tools_immediately timed out");
}

/// PURPOSE:  A cached "tools unsupported" verdict must disable the agentic
///           tools and warn the user; silently running without tools leaves
///           the user waiting for actions that never happen.
/// SCENARIO: Write the capability cache with an unsupported verdict, start a
///           session and wait for the cache-hit acknowledgement.
/// ASSERTS:  The router reports the cached verdict, the harness reports tool
///           support disabled and a `model_tool_unsupported` notification
///           exists.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   Skip the notification in the cached-unsupported branch — the
///           notification assertion would fail.
#[tokio::test]
async fn cached_unsupported_capabilities_disable_tools_and_notify() {
    tokio::time::timeout(Duration::from_secs(30), async {
        common::log_capture::install();

        let (_paths_guard, _app, state) = common::harness::setup_isolated_app_state().await;

        wire_persistence_worker(&state);

        let (vad_cmd_tx, _vad_cmd_rx) = mpsc::channel::<VadCommand>();
        let (_stt_tx, _pipeline_rx, _pipeline_tx) =
            attach_lifecycle_mock_engine(&state, vad_cmd_tx);

        let cache_dir = state.paths.cache.clone();
        tokio::fs::create_dir_all(&cache_dir)
            .await
            .expect("Failed to create cache dir");
        let cache_file = cache_dir.join("model_capabilities.json");

        let supported_model = "test-agentic-model".to_string();
        let key = format!(
            "{}:{}",
            vox_core::services::llm::catalog::CAP_KIND_SERVER,
            supported_model
        );
        let mut unsupported_map = std::collections::HashMap::new();
        unsupported_map.insert(
            key,
            vox_core::services::llm::catalog::ModelCapabilities {
                model_id: supported_model.clone(),
                provider_kind: vox_core::services::llm::catalog::CAP_KIND_SERVER.to_string(),
                supports_tools: vox_core::services::llm::Support::Unsupported,
                supports_latin: vox_core::services::llm::Support::Supported,
                supports_devanagari: vox_core::services::llm::Support::Unknown,
                context_window: Some(8192),
                loaded_context_length: None,
                max_output_tokens: Some(512),
                provenance: vox_core::services::llm::catalog::CapabilityProvenance::ProbedServer,
                tps: None,
                ttft_ms: None,
                server_has_gpu: false,
                is_gpu_accelerated: false,
                gpu_status: "Test".to_string(),
                vram_bytes: None,
                parameter_size: None,
                quantization: None,
                family: Some("qwen2.5".to_string()),
                tested_at_epoch: 1700000000,
                checks: Vec::new(),
            },
        );
        let json_content = serde_json::to_string_pretty(&unsupported_map).unwrap();
        tokio::fs::write(&cache_file, json_content)
            .await
            .expect("Failed to write test cache");

        {
            let mut settings = state.settings.write().unwrap();
            settings.llm.active = vox_core::config::ActiveSelection {
                category: "server".to_string(),
                provider: Some("ollama".to_string()),
                model: supported_model.clone(),
            };
        }

        let (event_tx, event_rx) = mpsc::channel::<VoxEvent>();
        let router_handle =
            spawn_router(Arc::clone(&state), event_rx).expect("Failed to spawn router thread");

        event_tx
            .send(VoxEvent::SessionStart {
                owner: InteractionOwner::Assistant,
                session_id: None,
            })
            .expect("Failed to dispatch SessionStart");

        wait_for_state(&state, InteractionState::Ready, Duration::from_secs(5)).await;
        wait_for_log("tools unsupported", Duration::from_secs(10)).await;

        let harness_supports_tools = state
            .harness
            .lock()
            .as_ref()
            .map(|h| h.supports_tools())
            .unwrap_or(true);
        assert!(
            !harness_supports_tools,
            "Confirmed-unsupported cache hit must set harness.supports_tools = false"
        );

        let db_conn = state.db.connect().expect("Failed to connect to db");
        let poll_unsupported = Instant::now() + Duration::from_secs(10);
        let mut unsupported_notification_found = false;
        while Instant::now() < poll_unsupported {
            let mut rows = db_conn
                .query(
                    "SELECT COUNT(*) FROM notifications WHERE group_key = 'model_tool_unsupported';",
                    (),
                )
                .await
                .expect("Failed to query notifications");
            if let Ok(Some(row)) = rows.next().await {
                let count: i64 = row.get(0).unwrap_or(0);
                if count > 0 {
                    unsupported_notification_found = true;
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            unsupported_notification_found,
            "Confirmed-unsupported model must emit model_tool_unsupported notification toast"
        );

        shutdown_router(event_tx, router_handle).await;
    })
    .await
    .expect("cached_unsupported_capabilities_disable_tools_and_notify timed out");
}
