use std::{
    sync::{atomic::Ordering, mpsc, Arc},
    thread::{Builder, JoinHandle},
};


use super::ROUTER_THREAD_NAME;
use crate::{
    core::{
        events::{
            ActivityEnvelope, InteractionMode, IpcEvent, PipelineMode, StateChangedPayload,
            VoxEvent,
        },
        state::{AppState, AppWindow, InteractionOwner, InteractionState},
    },
    pipeline::dictation::{DictationInteractionMode, DictationSession},
};

#[derive(Debug, Clone, PartialEq)]
pub struct RoutingContext {
    pub pipeline_mode: PipelineMode,
    pub interaction_mode: InteractionMode,
    pub owner: InteractionOwner,
}

impl RoutingContext {
    /// Snapshots the active routing context from settings and current owner with poison-safety.
    pub fn from_app_state(state: &AppState) -> Self {
        let settings = state.settings.read().unwrap_or_else(|p| p.into_inner());
        let owner: InteractionOwner = state.owner.load(Ordering::Relaxed).into();
        let (pipeline_mode, interaction_mode) = match owner {
            InteractionOwner::Dictation => {
                let im = match settings.dictation.interaction_mode {
                    DictationInteractionMode::Passive => InteractionMode::Passive,
                    DictationInteractionMode::Ptt => InteractionMode::PTT,
                };
                (settings.interaction.pipeline_mode, im)
            }
            InteractionOwner::Assistant => (
                settings.interaction.pipeline_mode,
                settings.interaction.mode,
            ),
        };

        Self {
            pipeline_mode,
            interaction_mode,
            owner,
        }
    }
}

/// Resolves the designated Tauri webview window target for a given interaction owner.
pub fn target_window(owner: InteractionOwner) -> AppWindow {
    match owner {
        InteractionOwner::Dictation => AppWindow::Halo,
        InteractionOwner::Assistant => AppWindow::Main,
    }
}

/// Transitions the pipeline turn state, updates atomic flags, and emits state_changed events.
pub fn transition(
    new_state: InteractionState,
    activity: Option<&ActivityEnvelope>,
    ctx: &RoutingContext,
    emitter: &Arc<dyn crate::core::events::EventSink>,
    state: &AppState,
) {
    let activity = match (new_state, activity) {
        (InteractionState::Working, Some(act)) => Some(act.clone()),
        (InteractionState::Working, None) => state.pipeline.current_activity(),
        (InteractionState::Listening | InteractionState::Speaking, act) => {
            act.cloned().or_else(|| state.pipeline.current_activity())
        }
        (_, Some(act)) => {
            log::warn!(
                "[Pipeline] Discarding activity {:?} on terminal state {:?}",
                act.name,
                new_state
            );
            None
        }
        (_, None) => None,
    };

    let previous = state.pipeline.state();
    if previous == new_state {
        let activity_unchanged = match (activity.as_ref(), state.pipeline.current_activity()) {
            (None, None) => true,
            (Some(next), Some(current)) => {
                current.kind == next.kind && current.name.as_str() == next.name.as_str()
            }
            _ => false,
        };
        if activity_unchanged {
            return;
        }
        log::info!(
            "[Pipeline] Re-entering {:?} with new activity {:?}",
            new_state,
            activity.as_ref().map(|a| a.name.as_str())
        );
    } else {
        state.pipeline.set_state(new_state);
    }
    state.pipeline.set_current_activity(activity.as_ref());

    log::info!(
        "[Pipeline] State {:?} -> {:?} (owner {:?}, mode {:?}/{:?}, turn {}, activity {:?})",
        previous,
        new_state,
        ctx.owner,
        ctx.pipeline_mode,
        ctx.interaction_mode,
        state.pipeline.peek_turn_id(),
        activity.as_ref().map(|a| a.name.as_str())
    );
    let target = target_window(ctx.owner);
    let turn_id = state.pipeline.peek_turn_id();
    let state_str = match new_state {
        InteractionState::Idle => "Idle",
        InteractionState::Ready => "Ready",
        InteractionState::Listening => "Listening",
        InteractionState::Thinking => "Thinking",
        InteractionState::Speaking => "Speaking",
        InteractionState::Paused => "Paused",
        InteractionState::Error => "Error",
        InteractionState::Sleeping => "Sleeping",
        InteractionState::Working => "Working",
        InteractionState::AwaitingInput => "AwaitingInput",
    };
    let payload = StateChangedPayload {
        owner: ctx.owner,
        state: state_str.to_string(),
        turn_id,
        activity: activity.clone(),
    };

    if let Err(e) = emitter.emit_to(target, IpcEvent::StateChanged(payload)) {
        log::warn!(
            "[Pipeline] Failed to emit state_changed to {}: {}",
            target,
            e
        );
    }
}

/// Applies a harness phase update with epoch, cancellation, and duplex audio guards.
pub fn transition_harness_phase(
    turn_id: u32,
    new_state: InteractionState,
    activity: Option<&ActivityEnvelope>,
    ctx: &RoutingContext,
    emitter: &Arc<dyn crate::core::events::EventSink>,
    state: &AppState,
) {
    if turn_id != state.pipeline.peek_turn_id()
        || state.pipeline.is_turn_cancelled()
        || state.pipeline.state() == InteractionState::Listening
    {
        return;
    }

    state.pipeline.set_current_activity(activity);
    if state.pipeline.state() == InteractionState::Speaking {
        return;
    }
    transition(new_state, None, ctx, emitter, state);
}

/// Routes an incoming pipeline event to canonical handlers based on snapshot context.
fn route_event(state: &Arc<AppState>, session: &mut Option<DictationSession>, event: VoxEvent) {
    let ctx = RoutingContext::from_app_state(state);
    log::debug!("[Router] Routing {:?}", event);
    log::info!(
        "[Pipeline::Router::Trace] event={:?} owner={:?} target={} dictation_state={:?} assistant_state={:?}",
        event,
        ctx.owner,
        target_window(ctx.owner),
        state.pipeline.dictation_state(),
        state.pipeline.state()
    );

    match event {
        // Dictation Track Dispatch: strictly by event owner/identity, never
        // by sniffing dictation_state to hijack Assistant events.
        VoxEvent::PttToggle {
            owner: InteractionOwner::Dictation,
        }
        | VoxEvent::DictationOutputComplete { .. }
        | VoxEvent::DictationIdleTimeout { .. }
        | VoxEvent::PttStart {
            owner: InteractionOwner::Dictation,
        }
        | VoxEvent::PttStop {
            owner: InteractionOwner::Dictation,
        }
        | VoxEvent::PttCancel {
            owner: InteractionOwner::Dictation,
        }
        | VoxEvent::SpeechStart {
            owner: InteractionOwner::Dictation,
        }
        | VoxEvent::SpeechEnd {
            owner: InteractionOwner::Dictation,
        }
        | VoxEvent::TranscriptFinal {
            owner: InteractionOwner::Dictation,
            ..
        }
        | VoxEvent::Cancelled {
            owner: InteractionOwner::Dictation,
            ..
        } => {
            super::dictation::handle_event(state, session, event);
        }

        // Assistant takeover: close any open dictation session inside the
        // router before the Assistant session mounts (RULE-DICT-03.4).
        VoxEvent::SessionStart { owner, session_id } => {
            #[cfg(desktop)]
            super::dictation::ptt::end_session_for_assistant_takeover(state, session);
            super::assistant::handle_event(
                state,
                &ctx,
                VoxEvent::SessionStart { owner, session_id },
            );
        }

        // System
        VoxEvent::Error(err) => {
            if err.source.starts_with("Dictation") {
                super::dictation::handle_event(state, session, VoxEvent::Error(err));
            } else {
                super::assistant::error::on_error(err, state, &ctx);
            }
        }
        VoxEvent::Shutdown => {}

        // Assistant Domain Dispatch
        _ => {
            super::assistant::handle_event(state, &ctx, event);
        }
    }
}

/// Spawns the central non-blocking event pump thread for VoxEvent routing.
pub fn spawn_router(
    state: Arc<AppState>,
    event_rx: mpsc::Receiver<VoxEvent>,
) -> Result<JoinHandle<()>, String> {
    Builder::new()
        .name(ROUTER_THREAD_NAME.to_string())
        .spawn(move || {
            if let Err(e) =
                thread_priority::set_current_thread_priority(thread_priority::ThreadPriority::Max)
            {
                log::debug!("[Router] Could not elevate thread priority: {:?}", e);
            }

            log::info!("[Router] Central VoxEvent router pump started");

            let mut dictation_session: Option<DictationSession> = None;
            while let Ok(event) = event_rx.recv() {
                if let VoxEvent::Shutdown = event {
                    log::info!("[Router] Shutdown event received. Exiting router pump.");
                    break;
                }
                route_event(&state, &mut dictation_session, event);
            }

            log::info!("[Router] Central VoxEvent router pump terminated");
        })
        .map_err(|e| format!("[Router] Failed to spawn router thread: {}", e))
}
