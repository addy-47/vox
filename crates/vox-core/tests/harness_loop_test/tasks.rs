use super::*;

/// PURPOSE:  Catch pipe buffer deadlocks or missing stderr redirection when a promoted background task writes incremental output streams.
/// SCENARIO: Invoke `bash` with `async_after_ms: 200`. Spawn a command that writes "STDOUT_LINE_1\n" to stdout and "STDERR_LINE_1\n" to stderr, then waits on a temp file flag before exiting.
/// ASSERTS:  While the task is still `Running`, reading `log_path` directly from disk under `paths::session_tasks_dir(session_id)` contains both "STDOUT_LINE_1" and "STDERR_LINE_1".
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   In `BackgroundTaskManager::spawn_command`, redirect only `stdout` to `log_file` and leave `stderr` as `Stdio::null()`.
#[tokio::test]
async fn background_task_streams_stdout_and_stderr_directly_to_disk_log_without_buffering() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 5004;

        let tmp = tempfile::tempdir().expect("tempdir");
        let flag_path = tmp.path().join("hold.flag");
        std::fs::write(&flag_path, "hold").expect("write flag");

        let cmd = format!(
            "printf 'STDOUT_LINE_1\\n' && printf 'STDERR_LINE_1\\n' >&2 && while [ -f '{}' ]; do sleep 0.05; done",
            flag_path.display()
        );

        rig.scripted_llm.push_step({
            let cmd_clone = cmd.clone();
            move |tx| {
                let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                    id: "call-bash-streams-1".to_string(),
                    name: "bash".to_string(),
                    arguments: serde_json::json!({
                        "command": cmd_clone,
                        "description": "Stream task output",
                        "async_after_ms": 200,
                    }),
                }));
                let _ = tx.send(LlmResponse::Finished);
            }
        });

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Background task started.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("Stream test", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;
        assert!(matches!(outcome, TurnOutcome::Completed { .. }));

        let log_path = {
            let guard = rig.state.harness.lock();
            let harness = guard.as_ref().expect("Harness mounted");
            let tool_obs = harness
                .messages()
                .iter()
                .find(|m| m.role == Role::Tool)
                .expect("Tool observation");
            let parsed: serde_json::Value = serde_json::from_str(&tool_obs.content)
                .expect("Valid JSON observation");
            let log_path_str = parsed["log_path"].as_str().expect("log_path string");
            std::path::PathBuf::from(log_path_str)
        };

        // Poll log file on disk while process is held by flag_path
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut log_content = String::new();
        while std::time::Instant::now() < deadline {
            if log_path.exists() {
                if let Ok(c) = std::fs::read_to_string(&log_path) {
                    if c.contains("STDOUT_LINE_1") && c.contains("STDERR_LINE_1") {
                        log_content = c;
                        break;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        assert!(
            log_content.contains("STDOUT_LINE_1"),
            "Log file on disk must contain STDOUT_LINE_1 without buffering"
        );
        assert!(
            log_content.contains("STDERR_LINE_1"),
            "Log file on disk must contain STDERR_LINE_1 without buffering"
        );

        let _ = std::fs::remove_file(&flag_path);
        rig.state.tasks.kill_all(&rig.state.runtime_handle, rig.session_id);
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Catch stale task status reporting or full-file memory reads when inspecting a multi-hundred-line background task log via `manage_task`.
/// SCENARIO: Promote a `bash` command that writes 120 numbered lines (LINE_001 .. LINE_120) to its log file and stays running; in the next step, model calls `manage_task({"action": "list"})` and `manage_task({"action": "status", "task_id": task_id})` in a single parallel wave.
/// ASSERTS:  Both `manage_task` calls execute concurrently; `list` returns the active `task_id` with `status: "running"`; `status` returns the last 50 lines (containing "LINE_120" and "LINE_071", excluding "LINE_001") AND reports the requested task's own `running` status, not a session-wide boolean.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   In `ManageTaskTool`, return only the first 50 lines (head) instead of seeking the last 50 lines (tail) of `log_path`.
#[tokio::test]
async fn manage_task_list_and_status_read_live_state_and_log_tail_from_disk() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 5005;

        let tmp = tempfile::tempdir().expect("tempdir");
        let flag_path = tmp.path().join("hold_5005.flag");
        std::fs::write(&flag_path, "hold").expect("write flag");

        let cmd = format!(
            "for i in $(seq -w 1 120); do echo \"LINE_$i\"; done; while [ -f '{}' ]; do sleep 0.05; done",
            flag_path.display()
        );

        // Turn 1: Spawn and promote background task
        rig.scripted_llm.push_step({
            let cmd_clone = cmd.clone();
            move |tx| {
                let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                    id: "call-bash-tail-1".to_string(),
                    name: "bash".to_string(),
                    arguments: serde_json::json!({
                        "command": cmd_clone,
                        "description": "Read task log",
                        "async_after_ms": 200,
                    }),
                }));
                let _ = tx.send(LlmResponse::Finished);
            }
        });

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Task started in background.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req1 = rig.turn_request("Start task", turn_id);
        let outcome1 = Harness::execute_turn(&rig.state.harness, req1).await;
        assert!(matches!(outcome1, TurnOutcome::Completed { .. }));

        let task_id = {
            let guard = rig.state.harness.lock();
            let harness = guard.as_ref().expect("Harness mounted");
            let tool_obs = harness
                .messages()
                .iter()
                .find(|m| m.role == Role::Tool)
                .expect("Tool observation");
            let parsed: serde_json::Value = serde_json::from_str(&tool_obs.content)
                .expect("Valid JSON observation");
            parsed["task_id"].as_str().expect("task_id string").to_string()
        };

        // Turn 2: Inspect via manage_task parallel wave (list + status)
        let turn_id_2 = 5006;
        rig.scripted_llm.push_step({
            let task_id_clone = task_id.clone();
            move |tx| {
                let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                    id: "call-manage-list".to_string(),
                    name: "manage_task".to_string(),
                    arguments: serde_json::json!({ "action": "list" }),
                }));
                let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                    id: "call-manage-status".to_string(),
                    name: "manage_task".to_string(),
                    arguments: serde_json::json!({ "action": "status", "task_id": task_id_clone }),
                }));
                let _ = tx.send(LlmResponse::Finished);
            }
        });

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Status checked.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req2 = rig.turn_request("Check status", turn_id_2);
        let outcome2 = Harness::execute_turn(&rig.state.harness, req2).await;
        assert!(matches!(outcome2, TurnOutcome::Completed { .. }));

        let guard = rig.state.harness.lock();
        let harness = guard.as_ref().expect("Harness mounted");
        let tool_observations: Vec<_> = harness
            .messages()
            .iter()
            .filter(|m| m.role == Role::Tool)
            .collect();

        let status_obs = tool_observations
            .iter()
            .find(|m| m.content.contains("LINE_120"))
            .expect("status observation must contain LINE_120");
        assert!(
            status_obs.content.contains("LINE_071"),
            "Tail must contain line 71 (last 50 lines of 120)"
        );
        assert!(
            !status_obs.content.contains("LINE_001"),
            "Tail must NOT contain line 001 (head line outside last 50)"
        );
        assert!(
            status_obs.content.contains(&task_id),
            "status observation must name the requested task_id"
        );
        assert!(
            status_obs.content.contains("running"),
            "status observation must report the requested task's own 'running' status, not a session-wide boolean"
        );

        let list_obs = tool_observations
            .iter()
            .find(|m| m.content.contains(&task_id) && m.content.contains("running"))
            .expect("list observation must contain task_id and running status");
        assert!(list_obs.content.contains(&task_id));
        drop(guard);

        let _ = std::fs::remove_file(&flag_path);
        rig.state.tasks.kill_all(&rig.state.runtime_handle, rig.session_id);
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Catch orphaned grandchild processes when `manage_task(action="kill")` kills only the parent shell PID (+pid) instead of the negative process group ID (-pgid).
/// SCENARIO: Promote a `bash` command that spawns a detached subshell grandchild (`sh -c 'sleep 60 & echo $! > <tmp>/grandchild.pid; wait'`). Wait until grandchild.pid is written on disk and parse grandchild_pid: i32. Model invokes `manage_task({"action": "kill", "task_id": task_id})`.
/// ASSERTS:  `manage_task` returns `status: "killed"`; `state.tasks.active_tasks_count(session_id) == 0`; `session_tasks` row in Turso DB has `status = 'killed'`; polling `unsafe { libc::kill(grandchild_pid, 0) }` returns -1 (ESRCH, proving the grandchild process was reaped along with the parent shell).
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   In `kill_process_group` (`services/tasks/manager.rs`), change `libc::kill(-(pid as i32), libc::SIGKILL)` to `libc::kill(pid as i32, libc::SIGKILL)` (positive PID).
#[tokio::test]
async fn manage_task_kill_terminates_entire_process_group_including_grandchildren() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 5007;

        let tmp = tempfile::tempdir().expect("tempdir");
        let pid_file = tmp.path().join("grandchild.pid");

        let cmd = format!(
            "sh -c 'sleep 60 & echo $! > \"{}\"; wait'",
            pid_file.display()
        );

        rig.scripted_llm.push_step({
            let cmd_clone = cmd.clone();
            move |tx| {
                let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                    id: "call-bash-grandchild".to_string(),
                    name: "bash".to_string(),
                    arguments: serde_json::json!({
                        "command": cmd_clone,
                        "description": "Spawn grandchild process",
                        "async_after_ms": 200,
                    }),
                }));
                let _ = tx.send(LlmResponse::Finished);
            }
        });

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Spawned grandchild.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("Spawn grandchild", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;
        assert!(matches!(outcome, TurnOutcome::Completed { .. }));

        let task_id = {
            let guard = rig.state.harness.lock();
            let harness = guard.as_ref().expect("Harness mounted");
            let tool_obs = harness
                .messages()
                .iter()
                .find(|m| m.role == Role::Tool)
                .expect("Tool observation");
            let parsed: serde_json::Value =
                serde_json::from_str(&tool_obs.content).expect("Valid JSON observation");
            parsed["task_id"].as_str().expect("task_id").to_string()
        };

        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut grandchild_pid: i32 = 0;
        while std::time::Instant::now() < deadline {
            if pid_file.exists() {
                if let Ok(content) = std::fs::read_to_string(&pid_file) {
                    if let Ok(pid) = content.trim().parse::<i32>() {
                        grandchild_pid = pid;
                        break;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            grandchild_pid > 0,
            "grandchild PID must be written and parsed"
        );

        // POSIX-only liveness proof; the crate does not link libc on Windows.
        #[cfg(unix)]
        assert_eq!(
            unsafe { libc::kill(grandchild_pid, 0) },
            0,
            "grandchild process must be alive before kill"
        );

        // Turn 2: Invoke manage_task kill
        let turn_id_2 = 5008;
        rig.scripted_llm.push_step({
            let task_id_clone = task_id.clone();
            move |tx| {
                let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                    id: "call-manage-kill".to_string(),
                    name: "manage_task".to_string(),
                    arguments: serde_json::json!({
                        "action": "kill",
                        "task_id": task_id_clone,
                    }),
                }));
                let _ = tx.send(LlmResponse::Finished);
            }
        });

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Killed task.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req2 = rig.turn_request("Kill task", turn_id_2);
        let outcome2 = Harness::execute_turn(&rig.state.harness, req2).await;
        assert!(matches!(outcome2, TurnOutcome::Completed { .. }));

        // The tool's own observation, not only the persisted row, must report the kill.
        {
            let guard = rig.state.harness.lock();
            let harness = guard.as_ref().expect("Harness mounted");
            let kill_obs = harness
                .messages()
                .iter()
                .rfind(|m| m.role == Role::Tool)
                .expect("manage_task kill observation must be committed");
            assert!(
                kill_obs.content.contains("killed"),
                "manage_task kill observation must report status 'killed', got: {}",
                kill_obs.content
            );
        }

        assert_eq!(
            rig.state.tasks.active_tasks_count(rig.session_id),
            0,
            "active_tasks_count must be 0 after kill"
        );

        // Quiescence: kill() persists the terminal status asynchronously. Require
        // the row to exist (and reach 'killed') within a bounded deadline; never
        // skip the assertion when the row is absent.
        let conn = rig.state.db.connect().expect("db connect");
        let db_deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut killed_status: Option<String> = None;
        while std::time::Instant::now() < db_deadline {
            let mut rows = conn
                .query(
                    "SELECT status FROM session_tasks WHERE task_id = ?;",
                    (task_id.clone(),),
                )
                .await
                .expect("query session_tasks");
            let status: Option<String> = rows
                .next()
                .await
                .expect("read session_tasks row")
                .map(|row| row.get::<String>(0).expect("status column"));
            if status.as_deref() == Some("killed") {
                killed_status = status;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            killed_status.as_deref(),
            Some("killed"),
            "kill must persist a session_tasks row with status='killed' within the deadline"
        );

        #[cfg(unix)]
        {
            let kill_deadline = std::time::Instant::now() + Duration::from_secs(3);
            let mut grandchild_dead = false;
            while std::time::Instant::now() < kill_deadline {
                if unsafe { libc::kill(grandchild_pid, 0) } == -1 {
                    grandchild_dead = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }

            assert!(
                grandchild_dead,
                "grandchild process group must be terminated via SIGKILL to negative PGID"
            );
        }
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Catch a dropped proactive-turn dispatch or a de-enriched wakeup payload for `TaskFinished` in Ready within the active window.
/// SCENARIO: Router is in `InteractionState::Ready` with activity <5m; a Completed(exit 0) `TaskFinished` carrying description and log tail is injected at the router seam. Real supervisor emission is covered by `supervised_task_natural_exit_emits_task_finished_with_completed_status_and_notification`.
/// ASSERTS:  The proactive LLM request carries the formatted wakeup with task_id, status, description, and log tail; `session_tasks` persists status='completed' exit_code=0; the NotificationCreated(category="task") message carries the description; TTS receives the model's spoken completion summary.
/// CLASS:    happy-path
/// REQUIRES: none
/// MUTANT:   In `pipeline/assistant/tasks.rs` (`format_task_wakeup`), drop `description` and `log_tail` from the formatted message (return only task_id/status).
#[tokio::test]
async fn task_finished_in_ready_within_active_window_triggers_proactive_spoken_turn() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let task_id = "task-proactive-007";
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;

        rig.state
            .pipeline
            .last_user_activity_ms
            .store(now - 10_000, Ordering::Relaxed);
        rig.state.pipeline.set_state(InteractionState::Ready);

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token(
                "Your build completed successfully with exit code 0.".to_string(),
            ));
            let _ = tx.send(LlmResponse::Finished);
        });

        rig.send_event(VoxEvent::TaskFinished {
            task_id: task_id.to_string(),
            session_id: rig.session_id,
            status: vox_core::core::events::TaskStatus::Completed {
                exit_code: 0,
                duration_ms: 1500,
                completed_at: now,
            },
            description: "Build the release".to_string(),
            log_tail: "step 3/3: packaging complete\nexit: ok".to_string(),
        });

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut heard_speech = false;
        while std::time::Instant::now() < deadline {
            let cmds = rig.drain_tts_commands();
            if cmds.iter().any(|cmd| {
                if let TtsCommand::Generate { text, .. } = cmd {
                    text.contains("completed successfully")
                } else {
                    false
                }
            }) {
                heard_speech = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        assert!(
            heard_speech,
            "Router must dispatch proactive spoken turn when task finishes within active user window (<5m) in Ready"
        );

        let prompt = rig
            .scripted_llm
            .prompts()
            .into_iter()
            .find(|p| p.contains(task_id))
            .expect("proactive LLM request must carry the task wakeup");
        assert!(
            prompt.contains("task_id=task-proactive-007") && prompt.contains("status=completed"),
            "wakeup must identify the finished task and status, got: {prompt}"
        );
        assert!(
            prompt.contains("description=Build the release"),
            "wakeup must carry the task description so the model avoids a manage_task round-trip, got: {prompt}"
        );
        assert!(
            prompt.contains("packaging complete") && prompt.contains("exit: ok"),
            "wakeup must carry the bounded log tail, got: {prompt}"
        );

        // Bounded DB barrier: on_task_finished persists the terminal state asynchronously.
        let conn = rig.state.db.connect().expect("db connect");
        let db_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut completed_row = None;
        while tokio::time::Instant::now() < db_deadline {
            let mut rows = conn
                .query(
                    "SELECT status, exit_code FROM session_tasks WHERE task_id = ?;",
                    (task_id.to_string(),),
                )
                .await
                .expect("query session_tasks");
            if let Some(row) = rows.next().await.expect("read session_tasks row") {
                let status: String = row.get(0).expect("status column");
                let exit_code: Option<i64> = row.get(1).expect("exit_code column");
                if status == "completed" {
                    completed_row = Some((status, exit_code));
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let (status, exit_code) = completed_row.expect("task row must reach completed within 5s");
        assert_eq!(status, "completed");
        assert_eq!(exit_code, Some(0), "completed task must persist exit_code 0");

        // Capture sink installed in Rig::new before any event is sent: this is the
        // production `EventSink::emit(NotificationCreated)` boundary, recorded
        // by the rig's capturing MockEventSink.
        let notification = rig
            .wait_for_ipc_event(
                |v| {
                    v["category"].as_str() == Some("task")
                        && v["group_key"]
                            .as_str()
                            .is_some_and(|key| key.contains(task_id))
                },
                Duration::from_secs(5),
            )
            .await
            .expect("NotificationCreated(category=task) must be emitted at the IPC boundary");
        assert_eq!(notification["category"].as_str(), Some("task"));
        assert!(
            notification["message"]
                .as_str()
                .is_some_and(|m| m.contains("Build the release")),
            "task notification message must include the description, got: {}",
            notification["message"]
        );
    })
    .await
    .expect("test timed out");
}

/// Quiescence proof for a suppressed `VoxEvent::TaskFinished` (testing-style-guide §5.1).
///
/// The negative assertions (zero LLM dispatch, zero TTS commands) are valid only
/// after the producer is proven finished. No bare sleep is used as that proof:
///  1. the Rig event tap (installed in `Rig::new`, before any event is sent)
///     captures the `TaskFinished` — the ack that it entered vox-router's channel;
///  2. a FIFO `LlmFinished` sentinel sent immediately after proves the router
///     progressed past `TaskFinished` in its single-threaded event pump;
///  3. the `session_tasks` terminal row is a positive barrier proving
///     `on_task_finished` actually ran;
///  4. the `notification_created` IPC payload is captured at the production emit
///     boundary, proving the notification-only half of the contract;
///  5. a bounded state-invariant watch then proves no later transition can stage
///     a proactive turn (every proactive dispatch transitions to Thinking first).
/// PURPOSE:  Catch unsolicited voice wake-ups when a background task finishes after the user has been quiet for >5 minutes in Ready or while the session is Paused.
/// SCENARIO: Set `last_user_activity_ms` to now - 6 minutes in `InteractionState::Ready` (and repeat in `InteractionState::Paused`). Trigger `VoxEvent::TaskFinished` through `vox-router`.
/// ASSERTS:  The router consumes each `TaskFinished` (tap ack + FIFO sentinel + `session_tasks` 'completed' barrier); `IpcEvent::NotificationCreated` carries category "task"; pipeline state stays in Ready (or Paused) across a bounded invariant watch; zero LLM dispatches (`llm_dispatch_count == 0`) and zero TTS commands are dispatched.
/// CLASS:    suppression
/// REQUIRES: none
/// MUTANT:   In `pipeline/assistant/tasks.rs`, bypass the 5-minute `last_user_activity_ms` check in Ready (or allow proactive turn dispatch in Paused).
#[tokio::test]
async fn task_finished_in_ready_after_quiet_window_or_in_paused_suppresses_speech_and_emits_notification_only(
) {
    tokio::time::timeout(Duration::from_secs(20), async {
        let rig = Rig::new().await;
        let task_id = "task-quiet-008";
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;

        // Part 1: Quiet window (>5 minutes) in Ready state
        rig.state
            .pipeline
            .last_user_activity_ms
            .store(now - 6 * 60 * 1000, Ordering::Relaxed);
        rig.state.pipeline.set_state(InteractionState::Ready);

        let initial_dispatches = rig.dispatch_count();
        let _ = rig.drain_tts_commands();

        rig.send_event(VoxEvent::TaskFinished {
            task_id: format!("{}-ready", task_id),
            session_id: rig.session_id,
            status: vox_core::core::events::TaskStatus::Completed {
                exit_code: 0,
                duration_ms: 3000,
                completed_at: now,
            },
            description: "Quiet-window build".to_string(),
            log_tail: "tail-line-ready".to_string(),
        });

        assert_task_finished_suppressed_after_router_ack(
            &rig,
            &format!("{}-ready", task_id),
            InteractionState::Ready,
            initial_dispatches,
            8_008_001,
        )
        .await;

        // Part 2: Session in Paused state
        rig.state.pipeline.set_state(InteractionState::Paused);
        rig.state
            .pipeline
            .last_user_activity_ms
            .store(now, Ordering::Relaxed);

        let paused_dispatches = rig.dispatch_count();
        let _ = rig.drain_tts_commands();

        rig.send_event(VoxEvent::TaskFinished {
            task_id: format!("{}-paused", task_id),
            session_id: rig.session_id,
            status: vox_core::core::events::TaskStatus::Completed {
                exit_code: 0,
                duration_ms: 4000,
                completed_at: now,
            },
            description: "Paused-window build".to_string(),
            log_tail: "tail-line-paused".to_string(),
        });

        assert_task_finished_suppressed_after_router_ack(
            &rig,
            &format!("{}-paused", task_id),
            InteractionState::Paused,
            paused_dispatches,
            8_008_002,
        )
        .await;
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Catch premature step-boundary release when TaskFinished arrives during a held voice turn, and voice leaking into StepInbox.
/// SCENARIO: A tool step commits in Working; the user speaks (hold engaged); a task finishes with description/log tail; TranscriptFinal("Also check the logs") rides both notices into one staged user turn.
/// ASSERTS:  After tap ack + FIFO sentinel + DB barrier the hold is still active; the next LLM request's staged user text contains the enriched task notice (task_id/status/description/log tail) and "Also check the logs"; StepInbox holds no voice text; the hold is released.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   In `pipeline/assistant/tasks.rs`, call `inbox.push(...)` (which sets `speech_hold_active = false`) instead of `inbox.push_task_notification(...)`.
#[tokio::test]
async fn task_finished_in_working_buffers_in_step_inbox_without_releasing_active_speech_hold() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 5009;

        // Commit real tool work so the barge-in path sees a non-empty history.
        {
            let mut guard = rig.state.harness.lock();
            let harness = guard.as_mut().expect("Harness mounted");
            harness.register_tool(Arc::new(SimpleTestTool {
                name: "step_tool".to_string(),
            }));
        }
        rig.state.pipeline.turn_id.store(turn_id, Ordering::Relaxed);
        rig.state.pipeline.set_state(InteractionState::Working);

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-step-009".to_string(),
                name: "step_tool".to_string(),
                arguments: serde_json::json!({}),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Steering handled.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let inbox = Arc::clone(rig.state.harness.lock().as_ref().unwrap().inbox());
        // Engage before spawn: the coordinator parks at the step boundary, so the
        // second pass cannot consume the steering step before the user speaks.
        inbox.engage_speech_hold();

        let req = rig.turn_request("Working tool turn", turn_id);
        let harness_arc = Arc::clone(&rig.state.harness);
        let turn_handle = tokio::spawn(async move {
            Harness::execute_turn(&harness_arc, req).await
        });

        let tool_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            // Inner scope: the guard-derived borrow must die before the await below.
            let committed = {
                let guard = rig.state.harness.lock();
                guard
                    .as_ref()
                    .is_some_and(|h| h.messages().iter().any(|m| m.role == Role::Tool))
            };
            if committed {
                break;
            }
            assert!(
                tokio::time::Instant::now() < tool_deadline,
                "Step 0 tool observation must commit before barge-in"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        // 1. Router receives SpeechStart and engages the hold.
        rig.send_event(VoxEvent::SpeechStart {
            owner: InteractionOwner::Assistant,
        });
        assert!(
            rig.wait_for_state(InteractionState::Listening, Duration::from_millis(500)).await,
            "SpeechStart must transition state to Listening"
        );
        assert!(inbox.is_speech_held(), "Speech hold must be active after SpeechStart");

        // 2. Background task finishes through the router while the hold is active.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        rig.send_event(VoxEvent::TaskFinished {
            task_id: "task-009".to_string(),
            session_id: rig.session_id,
            status: vox_core::core::events::TaskStatus::Completed {
                exit_code: 0,
                duration_ms: 1200,
                completed_at: now,
            },
            description: "Check deployment logs".to_string(),
            log_tail: "log: deploy step 7 ok".to_string(),
        });

        // Quiescence: tap ack proves the event entered the router channel; the FIFO
        // sentinel proves the router consumed it; the DB row proves on_task_finished ran.
        rig.wait_for_event(
            |ev| matches!(ev, VoxEvent::TaskFinished { task_id: id, .. } if id == "task-009"),
            Duration::from_secs(5),
        )
        .await
        .expect("TaskFinished must be captured at the router seam");
        rig.send_event(VoxEvent::LlmFinished {
            turn_id: 9_009_001,
        });
        rig.wait_for_event(
            |ev| matches!(ev, VoxEvent::LlmFinished { turn_id } if *turn_id == 9_009_001),
            Duration::from_secs(5),
        )
        .await
        .expect("FIFO sentinel must be captured after TaskFinished");
        let conn = rig.state.db.connect().expect("db connect");
        let db_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut saw_completed = false;
        while tokio::time::Instant::now() < db_deadline {
            let mut rows = conn
                .query(
                    "SELECT status FROM session_tasks WHERE task_id = ?;",
                    ("task-009".to_string(),),
                )
                .await
                .expect("query session_tasks");
            let status: Option<String> = rows
                .next()
                .await
                .expect("read session_tasks row")
                .map(|row| row.get::<String>(0).expect("status column"));
            if status.as_deref() == Some("completed") {
                saw_completed = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(saw_completed, "on_task_finished must persist status='completed'");

        assert!(
            inbox.is_speech_held(),
            "speech_hold_active must remain TRUE after TaskFinished while user speaks (anti-clobber invariant)"
        );

        // 3. TranscriptFinal rides the held task notice and the voice into one turn.
        rig.send_event(VoxEvent::TranscriptFinal {
            turn_id,
            text: "Also check the logs".to_string(),
            owner: InteractionOwner::Assistant,
        });

        let hold_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < hold_deadline && inbox.is_speech_held() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            !inbox.is_speech_held(),
            "Speech hold must be released when user finishes speaking"
        );

        // Observe the staged user text on the real LLM request, not a downstream buffer.
        let prompt_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut steering_prompt = None;
        while tokio::time::Instant::now() < prompt_deadline {
            if let Some(prompt) = rig
                .scripted_llm
                .prompts()
                .into_iter()
                .find(|p| p.contains("Also check the logs"))
            {
                steering_prompt = Some(prompt);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let prompt = steering_prompt.expect("staged LLM request must carry the steering message");
        assert!(
            prompt.contains("task-009") && prompt.contains("completed"),
            "staged request must carry the background task notice, got: {}",
            prompt
        );
        assert!(
            prompt.contains("description=Check deployment logs"),
            "staged request must carry the task description, got: {}",
            prompt
        );
        assert!(
            prompt.contains("log: deploy step 7 ok"),
            "staged request must carry the bounded log tail, got: {}",
            prompt
        );
        assert!(
            prompt.contains("Also check the logs"),
            "staged request must carry the user steering message, got: {}",
            prompt
        );

        // RULE-HARN-18: voice must never be re-inserted into StepInbox.
        let remaining = inbox.drain_immediate();
        assert!(
            remaining.iter().all(|m| !m.text.contains("Also check the logs")),
            "StepInbox is strictly non-voice; user speech must never be injected"
        );
        assert!(
            remaining.is_empty(),
            "the held task notice must be consumed into the staged turn, not left buffered"
        );

        let outcome = turn_handle.await.expect("turn worker panicked");
        assert!(
            matches!(outcome, TurnOutcome::Cancelled { .. }),
            "non-empty barge-in must cancel the prior turn, got {:?}",
            outcome
        );
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Catch premature model weight offload (`Sleeping`) while background tasks are running (`RULE-EVT-12`) or unconfirmed session teardown leaving orphan processes (`RULE-EVT-13`).
/// SCENARIO: Start `spawn_idle_monitor_with_timeouts` with `paused_timeout = Duration::from_millis(60)`. Promote a long-running background task (recording `grandchild.pid`), pause session (`VoxEvent::PauseSession`), and wait 120ms past `paused_timeout`. Then resume to Ready, send `VoxEvent::EndSession { force: false }`, verify rejection, and send `VoxEvent::EndSession { force: true }`.
/// ASSERTS:  While the background task is running, pipeline remains in Paused past 120ms and NEVER transitions to Sleeping; in Ready, EndSession { force: false } leaves pipeline in Ready with task still running; EndSession { force: true } kills the process group (`libc::kill(grandchild_pid, 0) == -1`), marks the task killed, and transitions pipeline to Idle.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   In `lifecycle.rs`, remove the `!state.tasks.has_running_tasks()` guard before transitioning to `InteractionState::Sleeping` (or in `session.rs` `on_end`, ignore `force == false` when active tasks exist).
#[tokio::test]
async fn running_background_task_inhibits_paused_to_sleeping_offload_and_disengage_enforces_force_guard(
) {
    tokio::time::timeout(Duration::from_secs(15), async {
        let rig = Rig::new().await;
        let turn_id = 5010;

        let tmp = tempfile::tempdir().expect("tempdir");
        let pid_file = tmp.path().join("grandchild_5010.pid");

        let cmd = format!(
            "sh -c 'sleep 60 & echo $! > \"{}\"; wait'",
            pid_file.display()
        );

        rig.scripted_llm.push_step({
            let cmd_clone = cmd.clone();
            move |tx| {
                let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                    id: "call-bash-task10".to_string(),
                    name: "bash".to_string(),
                    arguments: serde_json::json!({
                        "command": cmd_clone,
                        "description": "Start background task",
                        "async_after_ms": 200,
                    }),
                }));
                let _ = tx.send(LlmResponse::Finished);
            }
        });

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Task running in background.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("Start task", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;
        assert!(matches!(outcome, TurnOutcome::Completed { .. }));

        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut grandchild_pid: i32 = 0;
        while std::time::Instant::now() < deadline {
            if pid_file.exists() {
                if let Ok(content) = std::fs::read_to_string(&pid_file) {
                    if let Ok(pid) = content.trim().parse::<i32>() {
                        grandchild_pid = pid;
                        break;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(grandchild_pid > 0, "grandchild PID must be written and parsed");

        // Start idle monitor with 60ms timeout
        vox_core::pipeline::lifecycle::spawn_idle_monitor_with_timeouts(
            Arc::clone(&rig.state),
            Duration::from_millis(100),
            Duration::from_millis(60),
        );

        // Pause session
        rig.send_event(VoxEvent::PauseSession);
        assert!(
            rig.wait_for_state(InteractionState::Paused, Duration::from_millis(500)).await,
            "Session must transition to Paused"
        );

        // RULE-EVT-12: watch the full horizon (> 2x paused_timeout of 60ms) instead
        // of sleeping then sampling once. A watched invariant catches a transient
        // Paused -> Sleeping -> Paused flapping that a single sample would miss.
        common::harness::assert_pipeline_state_stable(
            || rig.state.pipeline.state(),
            InteractionState::Paused,
            Duration::from_millis(150),
            "background task must inhibit Paused -> Sleeping (RULE-EVT-12)",
        )
        .await;

        // Resume to Ready
        rig.send_event(VoxEvent::ResumeSession);
        assert!(
            rig.wait_for_state(InteractionState::Ready, Duration::from_millis(500)).await,
            "Session must resume to Ready"
        );

        // RULE-EVT-13 Backend Force Guard: EndSession { force: false } must be rejected while tasks run!
        rig.send_event(VoxEvent::EndSession { force: false });

        // Quiescence: tap ack + FIFO sentinel prove the router consumed EndSession
        // before the invariant watch begins; no bare sleep asserts absence.
        rig.wait_for_event(
            |ev| matches!(ev, VoxEvent::EndSession { force: false }),
            Duration::from_secs(5),
        )
        .await
        .expect("unforced EndSession must be captured at the router seam");
        rig.send_event(VoxEvent::LlmFinished {
            turn_id: 10_010_001,
        });
        rig.wait_for_event(
            |ev| matches!(ev, VoxEvent::LlmFinished { turn_id } if *turn_id == 10_010_001),
            Duration::from_secs(5),
        )
        .await
        .expect("FIFO sentinel must be captured after unforced EndSession");

        common::harness::assert_pipeline_state_stable(
            || rig.state.pipeline.state(),
            InteractionState::Ready,
            Duration::from_millis(200),
            "unforced EndSession must be rejected while background tasks run (RULE-EVT-13)",
        )
        .await;
        assert_eq!(
            rig.state.tasks.active_tasks_count(rig.session_id),
            1,
            "Task must still be running after rejected unforced EndSession"
        );

        // Confirmed force teardown: EndSession { force: true }
        rig.send_event(VoxEvent::EndSession { force: true });
        assert!(
            rig.wait_for_state(InteractionState::Idle, Duration::from_millis(500)).await,
            "Forced EndSession must transition pipeline to Idle"
        );

        assert_eq!(
            rig.state.tasks.active_tasks_count(rig.session_id),
            0,
            "Active tasks count must be 0 after forced EndSession"
        );

        // The kill is persisted asynchronously: require the terminal row, never skip it.
        let conn = rig.state.db.connect().expect("db connect");
        let status_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut killed_status = None;
        while tokio::time::Instant::now() < status_deadline {
            let mut rows = conn
                .query(
                    "SELECT status FROM session_tasks WHERE session_id = ? ORDER BY started_at DESC LIMIT 1;",
                    (rig.session_id,),
                )
                .await
                .expect("query session_tasks");
            let status: Option<String> = rows
                .next()
                .await
                .expect("read session_tasks row")
                .map(|row| row.get::<String>(0).expect("status column"));
            if status.as_deref() == Some("killed") {
                killed_status = status;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            killed_status.as_deref(),
            Some("killed"),
            "forced EndSession must persist the task as killed"
        );

        #[cfg(unix)]
        {
            let kill_deadline = std::time::Instant::now() + Duration::from_secs(3);
            let mut grandchild_dead = false;
            while std::time::Instant::now() < kill_deadline {
                if unsafe { libc::kill(grandchild_pid, 0) } == -1 {
                    grandchild_dead = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert!(
                grandchild_dead,
                "Process group must be killed on forced EndSession"
            );
        }
    })
    .await
    .expect("test timed out");
}

/// PURPOSE:  Catch a silent supervisor-to-router handoff when a promoted task exits on its own.
/// SCENARIO: A bash command outlives the 200ms `async_after_ms` window, is promoted, then exits with code 0. No TaskFinished is injected by the test.
/// ASSERTS:  The supervisor emits VoxEvent::TaskFinished(Completed, exit_code 0) at the tap; `session_tasks` persists status='completed', exit_code=0 and tool_call_id="call-natural-exit"; IpcEvent::NotificationCreated(category="task") is emitted; TTS receives the spoken completion summary.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   In `services/tasks/manager.rs`, delete the `tx.send(VoxEvent::TaskFinished { ... })` call in the supervisor's `is_promoted` branch.
#[tokio::test]
async fn supervised_task_natural_exit_emits_task_finished_with_completed_status_and_notification() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let rig = Rig::new().await;
        let turn_id = 5011;

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        rig.state
            .pipeline
            .last_user_activity_ms
            .store(now - 10_000, Ordering::Relaxed);
        rig.state.pipeline.set_state(InteractionState::Ready);

        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-natural-exit".to_string(),
                name: "bash".to_string(),
                arguments: serde_json::json!({
                    "command": "sleep 0.6 && printf 'NATURAL_EXIT_OK'",
                    "description": "Run natural exit",
                    "async_after_ms": 200,
                }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Your task completed successfully.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("Promote task then let it exit", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;
        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "promotion turn must complete, got {:?}",
            outcome
        );

        // Read the task id from the real promotion observation. Do NOT inject an event.
        let task_id = {
            let guard = rig.state.harness.lock();
            let harness = guard.as_ref().expect("Harness mounted");
            let obs = harness
                .messages()
                .iter()
                .find(|m| m.role == Role::Tool)
                .expect("promotion observation must be committed");
            let parsed: serde_json::Value =
                serde_json::from_str(&obs.content).expect("promotion observation must be JSON");
            assert_eq!(parsed["status"].as_str(), Some("running_in_background"));
            parsed["task_id"].as_str().expect("task_id").to_string()
        };

        // Tap ack: only the supervisor can emit this event in this test.
        rig.wait_for_event(
            |ev| {
                matches!(
                    ev,
                    VoxEvent::TaskFinished {
                        task_id: id,
                        status: vox_core::core::events::TaskStatus::Completed { exit_code: 0, .. },
                        ..
                    } if id.as_str() == task_id
                )
            },
            Duration::from_secs(8),
        )
        .await
        .expect("supervisor must emit TaskFinished(Completed, exit_code=0) without test injection");

        // Bounded DB barrier: supervisor writes the terminal row itself.
        let conn = rig.state.db.connect().expect("db connect");
        let db_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut terminal_row = None;
        while tokio::time::Instant::now() < db_deadline {
            let mut rows = conn
                .query(
                    "SELECT status, exit_code, tool_call_id FROM session_tasks WHERE task_id = ?;",
                    (task_id.clone(),),
                )
                .await
                .expect("query session_tasks");
            if let Some(row) = rows.next().await.expect("read session_tasks row") {
                let status: String = row.get(0).expect("status column");
                if status == "completed" {
                    let exit_code: Option<i64> = row.get(1).expect("exit_code column");
                    let tool_call_id: Option<String> = row.get(2).expect("tool_call_id column");
                    terminal_row = Some((status, exit_code, tool_call_id));
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let (status, exit_code, tool_call_id) =
            terminal_row.expect("supervisor must persist a completed task row within 5s");
        assert_eq!(status, "completed");
        assert_eq!(exit_code, Some(0));
        assert_eq!(
            tool_call_id.as_deref(),
            Some("call-natural-exit"),
            "BashTool must pass the canonical call id through to session_tasks"
        );

        // Notification is emitted through the production EventSink boundary
        // and recorded by the rig's capturing MockEventSink.
        let notification = rig
            .wait_for_ipc_event(
                |v| {
                    v["category"].as_str() == Some("task")
                        && v["group_key"]
                            .as_str()
                            .is_some_and(|key| key.contains(&task_id))
                },
                Duration::from_secs(5),
            )
            .await
            .expect("NotificationCreated(category=task) must be emitted for the natural exit");
        assert_eq!(notification["category"].as_str(), Some("task"));

        // Router must turn the supervisor event into a proactive spoken turn.
        let tts_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut heard_speech = false;
        while tokio::time::Instant::now() < tts_deadline {
            if rig
                .drain_tts_commands()
                .iter()
                .any(|cmd| matches!(cmd, TtsCommand::Generate { text, .. } if text.contains("completed successfully")))
            {
                heard_speech = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            heard_speech,
            "TaskFinished from the real supervisor must dispatch a spoken completion summary"
        );
    })
    .await
    .expect("test timed out");
}

/// PURPOSE: Catch a dropped task result or a duplicate proactive turn when a promoted task finishes during speech without a step-boundary hold.
/// SCENARIO: Ready with recent activity; a promoted bash task exits while the user is Listening (no hold engaged); SpeechEnd moves to Thinking; a non-empty TranscriptFinal arrives.
/// ASSERTS: The single user LLM request's staged text carries BOTH the task result and the user words; StepInbox is empty after the fold; no second proactive dispatch occurs (tap ack + FIFO sentinel + DB barrier + watched dispatch-count invariant).
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   In `transcript.rs`, in the non-held TranscriptFinal path, replace `drain_inbox_prefix(state)` with `String::new()`.
#[tokio::test]
async fn task_result_without_speech_hold_folds_into_single_user_turn() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let rig = Rig::new().await;
        let turn_id = 5012;

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        rig.state
            .pipeline
            .last_user_activity_ms
            .store(now - 10_000, Ordering::Relaxed);
        rig.state.pipeline.set_state(InteractionState::Ready);

        // Pass 0 promotes the command; pass 1 ends the promotion turn.
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::ToolCall(CanonicalToolCall {
                id: "call-fold-no-hold".to_string(),
                name: "bash".to_string(),
                arguments: serde_json::json!({
                    "command": "sleep 0.6 && printf 'TASK_RESULT_OK'",
                    "description": "Fold task result",
                    "async_after_ms": 200,
                }),
            }));
            let _ = tx.send(LlmResponse::Finished);
        });
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token(
                "Task started in background.".to_string(),
            ));
            let _ = tx.send(LlmResponse::Finished);
        });
        // Pass 2 is the single user turn that must carry both notices.
        rig.scripted_llm.push_step(|tx| {
            let _ = tx.send(LlmResponse::Token("Combined turn complete.".to_string()));
            let _ = tx.send(LlmResponse::Finished);
        });

        let req = rig.turn_request("Start task then speak", turn_id);
        let outcome = Harness::execute_turn(&rig.state.harness, req).await;
        assert!(
            matches!(outcome, TurnOutcome::Completed { .. }),
            "promotion turn must complete, got {:?}",
            outcome
        );

        let task_id = {
            let guard = rig.state.harness.lock();
            let harness = guard.as_ref().expect("Harness mounted");
            let obs = harness
                .messages()
                .iter()
                .find(|m| m.role == Role::Tool)
                .expect("promotion observation must be committed");
            let parsed: serde_json::Value =
                serde_json::from_str(&obs.content).expect("promotion observation must be JSON");
            assert_eq!(parsed["status"].as_str(), Some("running_in_background"));
            parsed["task_id"].as_str().expect("task_id").to_string()
        };
        let baseline_dispatches = rig.dispatch_count();

        // The mock playback engine never emits PlaybackFinished, so the router
        // stays in Speaking after the promotion turn. Establish the real scene's
        // Ready precondition explicitly before driving SpeechStart.
        rig.state.pipeline.set_state(InteractionState::Ready);

        // Real router trigger: Ready -> Listening. SpeechStart in Ready does not
        // engage the step-boundary hold, which is the path under test.
        rig.send_event(VoxEvent::SpeechStart {
            owner: InteractionOwner::Assistant,
        });
        assert!(
            rig.wait_for_state(InteractionState::Listening, Duration::from_millis(500))
                .await,
            "SpeechStart must transition Ready -> Listening"
        );
        {
            let guard = rig.state.harness.lock();
            assert!(
                !guard
                    .as_ref()
                    .expect("Harness mounted")
                    .inbox()
                    .is_speech_held(),
                "Ready-path SpeechStart must NOT engage the step-boundary hold"
            );
        }

        // Wait for the supervisor-emitted TaskFinished while the user is speaking.
        rig.wait_for_event(
            |ev| {
                matches!(
                    ev,
                    VoxEvent::TaskFinished {
                        task_id: id,
                        status: vox_core::core::events::TaskStatus::Completed { exit_code: 0, .. },
                        ..
                    } if id.as_str() == task_id
                )
            },
            Duration::from_secs(8),
        )
        .await
        .expect("supervisor must emit TaskFinished while the user is Listening");

        // DB barrier proves on_task_finished ran and buffered the task notice.
        let conn = rig.state.db.connect().expect("db connect");
        let db_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut task_completed = false;
        while tokio::time::Instant::now() < db_deadline {
            let mut rows = conn
                .query(
                    "SELECT status FROM session_tasks WHERE task_id = ?;",
                    (task_id.clone(),),
                )
                .await
                .expect("query session_tasks");
            let status: Option<String> = rows
                .next()
                .await
                .expect("read session_tasks row")
                .map(|row| row.get::<String>(0).expect("status column"));
            if status.as_deref() == Some("completed") {
                task_completed = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(task_completed, "supervisor must persist status='completed'");
        // Bounded, non-destructive quiescence poll: the tap ack and the DB row
        // can precede the router's inbox write on a loaded machine. `is_empty`
        // observes the buffer without consuming the notification the production
        // fold needs later.
        {
            let inbox_ready = {
                let guard = rig.state.harness.lock();
                let harness = guard.as_ref().expect("Harness mounted");
                !harness.inbox().is_speech_held() && !harness.inbox().is_empty()
            };
            let buffer_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            let mut buffered = inbox_ready;
            while !buffered && tokio::time::Instant::now() < buffer_deadline {
                tokio::time::sleep(Duration::from_millis(20)).await;
                let guard = rig.state.harness.lock();
                let harness = guard.as_ref().expect("Harness mounted");
                buffered = !harness.inbox().is_speech_held() && !harness.inbox().is_empty();
            }
            assert!(
                !rig.state
                    .harness
                    .lock()
                    .as_ref()
                    .expect("Harness mounted")
                    .inbox()
                    .is_speech_held(),
                "task notice buffering must not engage a hold in the normal speech path"
            );
            assert!(
                buffered,
                "task result must be buffered in StepInbox within 2s before TranscriptFinal"
            );
        }

        // SpeechEnd is the real Listening -> Thinking trigger before the final.
        rig.send_event(VoxEvent::SpeechEnd {
            owner: InteractionOwner::Assistant,
        });
        assert!(
            rig.wait_for_state(InteractionState::Thinking, Duration::from_millis(500))
                .await,
            "SpeechEnd must transition Listening -> Thinking"
        );
        rig.send_event(VoxEvent::TranscriptFinal {
            turn_id: rig.state.pipeline.peek_turn_id(),
            text: "and check the logs".to_string(),
            owner: InteractionOwner::Assistant,
        });

        // Observe the staged user text on the real LLM request.
        let prompt_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut user_prompt = None;
        while tokio::time::Instant::now() < prompt_deadline {
            if let Some(prompt) = rig
                .scripted_llm
                .prompts()
                .into_iter()
                .find(|p| p.contains("and check the logs"))
            {
                user_prompt = Some(prompt);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let prompt = user_prompt.expect("exactly one user request must carry the user words");
        assert!(
            prompt.contains(&task_id) && prompt.contains("completed"),
            "single user request must carry the buffered task result, got: {}",
            prompt
        );
        assert!(
            prompt.contains("and check the logs"),
            "single user request must carry the user words, got: {}",
            prompt
        );
        {
            let guard = rig.state.harness.lock();
            assert!(
                guard
                    .as_ref()
                    .expect("Harness mounted")
                    .inbox()
                    .drain_immediate()
                    .is_empty(),
                "inbox must be drained into the user turn, leaving nothing for a second turn"
            );
        }
        assert_eq!(
            rig.dispatch_count(),
            baseline_dispatches + 1,
            "one user turn must be dispatched, not a task turn plus a user turn"
        );

        // Quiescence: FIFO sentinel proves the router consumed the user turn;
        // the mock playback engine never emits PlaybackFinished, so liveness is
        // proven by the dispatch count staying flat across a watched window.
        rig.send_event(VoxEvent::LlmFinished { turn_id: 9_012_002 });
        rig.wait_for_event(
            |ev| matches!(ev, VoxEvent::LlmFinished { turn_id } if *turn_id == 9_012_002),
            Duration::from_secs(5),
        )
        .await
        .expect("FIFO sentinel must be captured after the user turn");
        let steady_dispatches = rig.dispatch_count();
        let watch_deadline = tokio::time::Instant::now() + Duration::from_millis(500);
        while tokio::time::Instant::now() < watch_deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert_eq!(
                rig.dispatch_count(),
                steady_dispatches,
                "a buffered task result must not spawn a second proactive turn"
            );
        }
        assert_eq!(
            rig.dispatch_count(),
            baseline_dispatches + 1,
            "no second proactive turn may be dispatched after quiescence"
        );
    })
    .await
    .expect("test timed out");
}
