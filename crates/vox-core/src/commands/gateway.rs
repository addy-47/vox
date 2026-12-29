use std::{
    sync::{atomic::Ordering, Arc},
    time::Instant,
};

use crate::{
    commands::{
        catalog,
        memory::{self, ResolveRevisionsRequest},
        monitoring, notifications, observability, persistence, pipeline, projects, settings,
        setup::{self, ManageModelsPayload},
        voices,
    },
    core::{error::VoxIpcError, events::UserQuestionAnswer, state::AppState},
    persistence::notifications::NotificationFilter,
    services::{health::ProviderConfigPayload, llm::config::LlmRuntimeTarget},
};

/// Unified command executor servicing both local webview calls and remote
/// network requests. Absorbed from the shell `ipc/dispatcher.rs` in E6:
/// state-only dispatch, no handle-based state re-resolution (M2 closed).
pub struct CommandGateway;

impl CommandGateway {
    pub async fn dispatch(
        state: &Arc<AppState>,
        command: &str,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value, VoxIpcError> {
        let started = Instant::now();
        let outcome = Self::dispatch_inner(state, command, args).await;
        observability::log_dispatch(command, started.elapsed(), &outcome, args);
        outcome
    }

    async fn dispatch_inner(
        state: &Arc<AppState>,
        command: &str,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value, VoxIpcError> {
        match command {
            // ─── Pipeline Core ───────────────────────────────────────────────────
            "launch_engine" => {
                pipeline::launch_engine(state).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }
            "stop_engine" => {
                pipeline::stop_engine(state).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }
            "start_session" => {
                let session_id = args.get("session_id").and_then(|v| v.as_i64());
                pipeline::start_session(session_id, state).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }
            "end_session" => {
                let force = args.get("force").and_then(|v| v.as_bool());
                pipeline::end_session(state, force).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }
            "pause_session" => {
                pipeline::pause_session(state).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }
            "resume_session" => {
                pipeline::resume_session(state).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }
            "stop_turn" => {
                pipeline::stop_turn(state).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }
            "submit_text_input" => {
                let query = args
                    .get("query")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                pipeline::submit_text_input(query, state).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }

            // ─── Pipeline Controls ───────────────────────────────────────────────
            "set_playback_muted" => {
                let muted = args.get("muted").and_then(|v| v.as_bool()).unwrap_or(false);
                pipeline::set_playback_muted(muted, state).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }
            "set_mic_muted" => {
                let muted = args.get("muted").and_then(|v| v.as_bool()).unwrap_or(false);
                pipeline::set_mic_muted(muted, state).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }
            "set_session_private_mode" => {
                let enabled = args
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                pipeline::set_session_private_mode(enabled, state).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }
            "ptt_start" => {
                pipeline::ptt_start(state).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }
            "ptt_stop" => {
                pipeline::ptt_stop(state).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }
            "ptt_cancel" => {
                pipeline::ptt_cancel(state).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }

            // ─── Settings ────────────────────────────────────────────────────────
            "get_settings" => {
                let boot = settings::get_settings(state).await?;
                serde_json::to_value(&boot).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "get_settings_contract" => {
                let contract = settings::get_settings_contract().await?;
                serde_json::to_value(&contract).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "get_restart_status" => {
                let status = settings::get_restart_status(state).await?;
                serde_json::to_value(&status).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "update_setting" => {
                let domain = args
                    .get("domain")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let key = args
                    .get("key")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let value = args
                    .get("value")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);
                let result = settings::update_setting(state, domain, key, value).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "set_appearance" => {
                let theme = args.get("theme").and_then(|v| v.as_str()).map(String::from);
                let preset = args
                    .get("preset")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let dark_accent = args
                    .get("dark_accent")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let light_accent = args
                    .get("light_accent")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let dark_bg = args
                    .get("dark_bg")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let light_bg = args
                    .get("light_bg")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let result = settings::set_appearance(
                    state,
                    theme,
                    preset,
                    dark_accent,
                    light_accent,
                    dark_bg,
                    light_bg,
                )
                .await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "reset_settings" => {
                let result = settings::reset_settings(state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "apply_settings_patch" => {
                let patch = args.get("patch").cloned().unwrap_or(serde_json::json!({}));
                let result = settings::apply_settings_patch(state, patch).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }

            // ─── Session Management ──────────────────────────────────────────────
            "create_session" => {
                let project_id = args
                    .get("project_id")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let result = pipeline::create_session(project_id, state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "continue_session" => {
                let session_id = args.get("session_id").and_then(|v| v.as_i64()).unwrap_or(0);
                let result = pipeline::continue_session(session_id, state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "update_session" => {
                let session_id = args.get("session_id").and_then(|v| v.as_i64()).unwrap_or(0);
                let title = args.get("title").and_then(|v| v.as_str()).map(String::from);
                let is_pinned = args.get("is_pinned").and_then(|v| v.as_bool());
                let project_id = args
                    .get("project_id")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                persistence::update_session(session_id, title, is_pinned, project_id, state)
                    .await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }
            "delete_session" => {
                let session_id = args.get("session_id").and_then(|v| v.as_i64()).unwrap_or(0);
                let hard = args.get("hard").and_then(|v| v.as_bool());
                persistence::delete_session(session_id, hard, state).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }
            "get_sessions" => {
                let project_id = args
                    .get("project_id")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let result = persistence::get_sessions(project_id, state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "get_turns" => {
                let session_id = args.get("session_id").and_then(|v| v.as_i64()).unwrap_or(0);
                let result = persistence::get_turns(session_id, state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "search_history" => {
                let query = args
                    .get("query")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let project_id = args
                    .get("project_id")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let limit = args.get("limit").and_then(|v| v.as_u64()).map(|u| u as u32);
                let result = persistence::search_history(query, project_id, limit, state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "compact_session" => {
                let session_id = args.get("session_id").and_then(|v| v.as_i64()).unwrap_or(0);
                let result = persistence::compact_session(session_id, state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "get_transcript_history" => {
                let result = persistence::get_transcript_history(state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "submit_user_answer" => {
                let session_id = required_i64(args, "sessionId")?;
                let turn_id = required_u32(args, "turnId")?;
                let call_id = required_string(args, "callId")?;
                let skipped = args
                    .get("skipped")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let answers = parse_answers(args, skipped)?;
                pipeline::submit_user_answer(session_id, turn_id, call_id, answers, skipped, state)
                    .await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }
            "get_session_timeline" => {
                let session_id = required_i64(args, "sessionId")?;
                let result = pipeline::get_session_timeline(session_id, state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "read_artifact" => {
                let session_id = required_i64(args, "sessionId")?;
                let filename = required_string(args, "filename")?;
                let result = persistence::read_artifact(session_id, filename, state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "list_session_artifacts" => {
                let session_id = required_i64(args, "sessionId")?;
                let result = persistence::list_session_artifacts(session_id, state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "get_task_log_tail" => {
                let task_id = required_string(args, "taskId")?;
                let lines = args.get("lines").and_then(|v| v.as_u64()).map(|u| u as u32);
                let result = pipeline::get_task_log_tail(task_id, lines, state).await?;
                Ok(serde_json::json!(result))
            }

            // ─── Projects ────────────────────────────────────────────────────────
            "get_projects" => {
                let result = projects::get_projects(state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "create_project" => {
                let name = args
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let result = projects::create_project(state, name).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "rename_project" => {
                let id = args
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let name = args
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                projects::rename_project(state, id, name).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }
            "delete_project" => {
                let id = args
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                projects::delete_project(state, id).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }

            // ─── Memory ──────────────────────────────────────────────────────────
            "get_personal_memory" => {
                let project_id = args
                    .get("project_id")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let result = memory::get_personal_memory(project_id, state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "save_personal_memory" => {
                let content = args
                    .get("content")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let expected_version = args
                    .get("expected_version")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let project_id = args
                    .get("project_id")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let result =
                    memory::save_personal_memory(content, expected_version, project_id, state)
                        .await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "consolidate_personal_memory" => {
                let comments = args
                    .get("comments")
                    .and_then(|v| serde_json::from_value(v.clone()).ok());
                let project_id = args
                    .get("project_id")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let forced = args.get("forced").and_then(|v| v.as_bool());
                let result =
                    memory::consolidate_personal_memory(comments, project_id, forced, state)
                        .await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "regenerate_personal_memory" => {
                let project_id = args
                    .get("project_id")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let result = memory::regenerate_personal_memory(project_id, state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "get_personal_memory_versions" => {
                let project_id = args
                    .get("project_id")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let result = memory::get_personal_memory_versions(project_id, state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "set_active_personal_memory_version" => {
                let version = args.get("version").and_then(|v| v.as_i64()).unwrap_or(0);
                let project_id = args
                    .get("project_id")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let result =
                    memory::set_active_personal_memory_version(version, project_id, state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "get_observations" => {
                let project_id = args
                    .get("project_id")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let status = args
                    .get("status")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let limit = args.get("limit").and_then(|v| v.as_u64()).map(|u| u as u32);
                let offset = args
                    .get("offset")
                    .and_then(|v| v.as_u64())
                    .map(|u| u as u32);
                let obs_type = args
                    .get("observation_type")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let result =
                    memory::get_observations(project_id, status, limit, offset, obs_type, state)
                        .await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "get_ingestion_stats" => {
                let result = memory::get_ingestion_stats(state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "get_memory_revisions" => {
                let project_id = args
                    .get("project_id")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let result = memory::get_memory_revisions(project_id, state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "resolve_memory_revisions" => {
                let request: ResolveRevisionsRequest = args
                    .get("request")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or(ResolveRevisionsRequest {
                        project_id: None,
                        decisions: Vec::new(),
                    });
                let result = memory::resolve_memory_revisions(request, state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }

            // ─── Models & Catalog ────────────────────────────────────────────────
            "get_model_catalog" => {
                let result = catalog::get_model_catalog(state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "get_provider_caps" => {
                let provider_id = args
                    .get("provider_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let result = catalog::get_provider_caps(provider_id)?;
                serde_json::to_value(result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "check_provider_health" => {
                let kind = args
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("llm")
                    .to_string();
                let provider: Option<ProviderConfigPayload> = args
                    .get("provider")
                    .and_then(|v| serde_json::from_value(v.clone()).ok());
                let result = catalog::check_provider_health(state, kind, provider).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "list_favorite_models" => {
                let result = catalog::list_favorite_models(state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "toggle_model_favorite" => {
                let model_id = args
                    .get("model_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let result = catalog::toggle_model_favorite(model_id, state).await?;
                serde_json::to_value(result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "probe_provider_target" => {
                let kind = args
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("llm")
                    .to_string();
                let provider_id = args
                    .get("provider_id")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let base_url = args
                    .get("base_url")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let api_key = args
                    .get("api_key")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let model = args.get("model").and_then(|v| v.as_str()).map(String::from);
                let result = catalog::probe_provider_target(
                    state,
                    kind,
                    provider_id,
                    base_url,
                    api_key,
                    model,
                )
                .await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "list_llm_models" => {
                let provider: Option<LlmRuntimeTarget> = args
                    .get("provider")
                    .and_then(|v| serde_json::from_value(v.clone()).ok());
                let result = catalog::list_llm_models(state, provider).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "probe_model_capabilities" => {
                let provider: Option<LlmRuntimeTarget> = args
                    .get("provider")
                    .and_then(|v| serde_json::from_value(v.clone()).ok());
                let model_id = args
                    .get("model_id")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let target_cap = args
                    .get("target_cap")
                    .and_then(|v| v.as_u64())
                    .map(|u| u as u32);
                let result =
                    catalog::probe_model_capabilities(state, provider, model_id, target_cap)
                        .await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "get_model_capabilities_cache" => {
                let result = catalog::get_model_capabilities_cache(state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "manage_models" => {
                let payload: ManageModelsPayload = serde_json::from_value(
                    args.get("payload").cloned().unwrap_or_else(|| args.clone()),
                )
                .map_err(|e| {
                    VoxIpcError::InvalidArgument(format!("Invalid manage_models payload: {e}"))
                })?;
                let result = setup::manage_models(state, payload).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }

            // ─── Voices ──────────────────────────────────────────────────────────
            "list_voices" => {
                let scope = args.get("scope").and_then(|v| v.as_str()).map(String::from);
                let result = voices::list_voices(scope, state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "get_voice_scope" => {
                let engine = args
                    .get("engine")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let result = voices::get_voice_scope(engine).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "sync_remote_voices" => {
                let n = voices::sync_remote_voices(state).await?;
                Ok(serde_json::json!({ "synced": n }))
            }
            "synthesize_voice_preview" => {
                let voice_id = args
                    .get("voice_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let prompt = args
                    .get("prompt")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let engine = args
                    .get("engine")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let result =
                    voices::synthesize_voice_preview(voice_id, prompt, engine, state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "toggle_voice_favorite" => {
                let voice_id = args
                    .get("voice_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let result = voices::toggle_voice_favorite(voice_id, state).await?;
                serde_json::to_value(result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "record_voice_used" => {
                let voice_id = args
                    .get("voice_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                voices::record_voice_used(voice_id, state).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }
            "set_active_voice" => {
                let voice_id = args
                    .get("voice_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                voices::set_active_voice(voice_id, state).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }
            "delete_voice" => {
                let id = args
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                voices::delete_voice(id, state).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }
            "rename_voice" => {
                let id = args
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let name = args
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                voices::rename_voice(id, name, state).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }

            // ─── Notifications ───────────────────────────────────────────────────
            "notification_permission_state" => {
                let result = notifications::notification_permission_state(state)?;
                serde_json::to_value(result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "request_notification_permission" => {
                let result = notifications::request_notification_permission(state)?;
                serde_json::to_value(result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "debug_fire_transient" => {
                let severity = args
                    .get("severity")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let outcome = notifications::debug_fire_transient(state, severity)?;
                serde_json::to_value(outcome).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "get_notifications" => {
                let result = notifications::get_notifications(state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "mark_notifications_read" => {
                let filter: Option<NotificationFilter> = args
                    .get("filter")
                    .and_then(|v| serde_json::from_value(v.clone()).ok());
                notifications::mark_notifications_read(filter, state).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }
            "dismiss_notifications" => {
                let filter: Option<NotificationFilter> = args
                    .get("filter")
                    .and_then(|v| serde_json::from_value(v.clone()).ok());
                notifications::dismiss_notifications(filter, state).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }
            "execute_notification_action" => {
                let id = args
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let action = args
                    .get("action")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                notifications::execute_notification_action(id, action, state).await?;
                Ok(serde_json::json!({ "status": "ok" }))
            }

            // ─── Monitoring & Setup ──────────────────────────────────────────────
            "get_runtime_snapshot" => {
                let snap = monitoring::get_runtime_snapshot(state);
                serde_json::to_value(&snap).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "get_profiler_snapshot" => {
                let snap = monitoring::get_profiler_snapshot(
                    state.main_visible.load(Ordering::Relaxed),
                    state.hud_visible.load(Ordering::Relaxed),
                    state.wizard_visible.load(Ordering::Relaxed),
                )
                .await?;
                serde_json::to_value(&snap).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "check_updates" => {
                let scope = args.get("scope").and_then(|v| v.as_str()).map(String::from);
                let result = setup::check_updates(scope, state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "fetch_manifest" => {
                let result = setup::fetch_manifest(state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "get_onboarding_status" => {
                let result = setup::get_onboarding_status(state).await?;
                serde_json::to_value(result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }
            "get_runtime_report" => {
                let result = setup::get_runtime_report(state).await?;
                serde_json::to_value(&result).map_err(|e| VoxIpcError::Internal(e.to_string()))
            }

            _ => Err(VoxIpcError::InvalidArgument(format!(
                "Unknown command: {command}"
            ))),
        }
    }
}

fn required_i64(args: &serde_json::Value, key: &str) -> Result<i64, VoxIpcError> {
    args.get(key)
        .and_then(|v| v.as_i64())
        .ok_or_else(|| VoxIpcError::InvalidArgument(format!("missing or invalid '{key}'")))
}

fn required_u32(args: &serde_json::Value, key: &str) -> Result<u32, VoxIpcError> {
    let value = required_i64(args, key)?;
    u32::try_from(value)
        .map_err(|_| VoxIpcError::InvalidArgument(format!("'{key}' is out of range")))
}

fn required_string(args: &serde_json::Value, key: &str) -> Result<String, VoxIpcError> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(String::from)
        .ok_or_else(|| VoxIpcError::InvalidArgument(format!("missing or invalid '{key}'")))
}

fn parse_answers(
    args: &serde_json::Value,
    skipped: bool,
) -> Result<Vec<UserQuestionAnswer>, VoxIpcError> {
    let raw = match args.get("answers") {
        Some(value) => value.clone(),
        // A skip needs no answers; any other submission must carry the key.
        None if skipped => serde_json::json!([]),
        None => {
            return Err(VoxIpcError::InvalidArgument(
                "missing 'answers'".to_string(),
            ))
        }
    };
    serde_json::from_value(raw)
        .map_err(|e| VoxIpcError::InvalidArgument(format!("invalid 'answers': {e}")))
}
