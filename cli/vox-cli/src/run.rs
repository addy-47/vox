//! `vox run`: one headless agent turn in Client mode. Core builds the
//! harness request (`harness::headless`); this module owns prompt input,
//! event formatting, and `ask_user` handling.

use std::{
    io::{IsTerminal, Read, Write},
    sync::{atomic::Ordering, mpsc, Arc},
};

use serde_json::{json, Value};
use vox_core::{
    commands::gateway::CommandGateway,
    core::{
        events::{
            EventSink, HaloWindowAction, IpcEvent, QuestionItem, QuestionPromptedPayload,
            ToolActivityPayload, UserQuestionAnswer,
        },
        state::{AppState, AppWindow},
    },
    harness::{run_text_turn, SessionSelection, TextTurnOutcome, TurnOutcome},
};

use crate::{boot::with_client_state, RunArgs, RunFormat};

/// Messages from the turn's event sink (and its completion) to the main thread.
enum RunMessage {
    Event(IpcEvent),
    Done(Result<TextTurnOutcome, String>),
}

/// Forwards core events to the main thread instead of printing them.
struct RunEventSink {
    tx: mpsc::Sender<RunMessage>,
}

impl RunEventSink {
    fn new(tx: mpsc::Sender<RunMessage>) -> Self {
        Self { tx }
    }
}

impl EventSink for RunEventSink {
    fn emit(&self, event: IpcEvent) -> Result<(), String> {
        self.tx
            .send(RunMessage::Event(event))
            .map_err(|e| e.to_string())
    }

    fn emit_to(&self, _target: AppWindow, event: IpcEvent) -> Result<(), String> {
        self.emit(event)
    }

    fn halo_window_action(&self, _action: HaloWindowAction) {}
}

/// Formats streamed events and the final outcome for one run.
struct Renderer {
    format: RunFormat,
    printed_token: bool,
    response: String,
}

impl Renderer {
    fn new(format: RunFormat) -> Self {
        Self {
            format,
            printed_token: false,
            response: String::new(),
        }
    }

    fn stream_event(&mut self, event: &IpcEvent) {
        match self.format {
            RunFormat::Text => self.render_text(event),
            RunFormat::Json => {}
            RunFormat::StreamJson => self.render_stream_json(event),
        }
    }

    fn render_text(&mut self, event: &IpcEvent) {
        match event {
            IpcEvent::LlmToken(payload) => {
                let mut out = anstream::stdout();
                let _ = write!(out, "{}", payload.token);
                let _ = out.flush();
                self.printed_token = true;
                self.response.push_str(&payload.token);
            }
            IpcEvent::ToolActivity(payload) => self.render_text_activity(payload),
            _ => {}
        }
    }

    fn render_text_activity(&mut self, payload: &ToolActivityPayload) {
        let line = match payload {
            ToolActivityPayload::CallStarted(call) => format!("[tool] {}", call.tool_name),
            ToolActivityPayload::CallFinished(call) => {
                format!("[tool] {} {:?}", call.call_id, call.status)
            }
            ToolActivityPayload::QuestionResolved(resolved) => {
                format!("[question] {}", resolved.status)
            }
            ToolActivityPayload::ArtifactReady(artifact) => {
                format!("[artifact] {}", artifact.artifact.filename)
            }
            ToolActivityPayload::StepGroupStarted(_)
            | ToolActivityPayload::QuestionPrompted(_) => return,
        };
        if self.printed_token {
            anstream::println!();
            self.printed_token = false;
        }
        anstream::println!("{line}");
    }

    fn render_stream_json(&self, event: &IpcEvent) {
        let payload = serde_json::to_value(event).unwrap_or(Value::Null);
        anstream::println!("{}", json!({ "type": event.name(), "payload": payload }));
    }

    fn finish(mut self, result: &Result<TextTurnOutcome, String>) -> i32 {
        let code = exit_code(result);
        match self.format {
            RunFormat::Text => {
                self.finish_text(result);
            }
            RunFormat::Json => {
                anstream::println!(
                    "{}",
                    serde_json::to_string_pretty(&outcome_value(result))
                        .unwrap_or_else(|_| outcome_value(result).to_string())
                );
            }
            RunFormat::StreamJson => {
                let mut line = json!({ "type": "done" });
                if let (Some(target), Value::Object(fields)) =
                    (line.as_object_mut(), outcome_value(result))
                {
                    target.extend(fields);
                }
                anstream::println!("{line}");
            }
        }
        code
    }

    fn finish_text(&mut self, result: &Result<TextTurnOutcome, String>) -> i32 {
        if self.printed_token {
            anstream::println!();
        }
        match result {
            Ok(turn) => match &turn.outcome {
                TurnOutcome::Completed {
                    assistant_response, ..
                } => {
                    if !self.printed_token && !assistant_response.is_empty() {
                        anstream::println!("{assistant_response}");
                    }
                    0
                }
                TurnOutcome::DuplicateIgnored { turn_id } => {
                    anstream::eprintln!(
                        "vox run: turn {turn_id} was a duplicate; nothing executed"
                    );
                    0
                }
                TurnOutcome::Cancelled { turn_id } => {
                    anstream::eprintln!("vox run: turn {turn_id} cancelled");
                    1
                }
                TurnOutcome::Error { turn_id, message } => {
                    anstream::eprintln!("vox run: turn {turn_id} failed: {message}");
                    1
                }
            },
            Err(message) => {
                anstream::eprintln!("vox run: {message}");
                1
            }
        }
    }
}

fn outcome_value(result: &Result<TextTurnOutcome, String>) -> Value {
    match result {
        Ok(turn) => {
            let (status, response, error) = match &turn.outcome {
                TurnOutcome::Completed {
                    assistant_response, ..
                } => ("completed", assistant_response.as_str(), Value::Null),
                TurnOutcome::DuplicateIgnored { .. } => ("duplicate_ignored", "", Value::Null),
                TurnOutcome::Cancelled { .. } => ("cancelled", "", Value::Null),
                TurnOutcome::Error { message, .. } => {
                    ("error", "", Value::String(message.clone()))
                }
            };
            json!({
                "session_id": turn.session_id,
                "turn_id": turn.turn_id,
                "status": status,
                "response": response,
                "error": error,
            })
        }
        Err(message) => json!({
            "session_id": Value::Null,
            "turn_id": Value::Null,
            "status": "failed",
            "response": "",
            "error": message,
        }),
    }
}

fn exit_code(result: &Result<TextTurnOutcome, String>) -> i32 {
    match result {
        Ok(turn) => match turn.outcome {
            TurnOutcome::Completed { .. } | TurnOutcome::DuplicateIgnored { .. } => 0,
            TurnOutcome::Cancelled { .. } | TurnOutcome::Error { .. } => 1,
        },
        Err(_) => 1,
    }
}

/// Entry point: resolve the prompt, boot Client state, run the turn on the
/// runtime, and consume its events on the main thread.
pub fn run(args: &RunArgs) -> i32 {
    let prompt = match resolve_prompt(args) {
        Ok(prompt) => prompt,
        Err(code) => return code,
    };
    let (tx, rx) = mpsc::channel::<RunMessage>();
    with_client_state(
        "vox run",
        Arc::new(RunEventSink::new(tx.clone())),
        |handle, state, _paths| {
            let turn_state = Arc::clone(state);
            let event_state = Arc::clone(state);
            let selection = SessionSelection {
                session_id: args.session,
                continue_latest: args.continue_session,
            };
            let model = args.model.clone();
            handle.spawn(async move {
                let result = run_text_turn(&turn_state, prompt, selection, model).await;
                let _ = tx.send(RunMessage::Done(result));
            });
            consume_events(handle, &event_state, &rx, args)
        },
    )
}

fn consume_events(
    handle: &tokio::runtime::Handle,
    state: &Arc<AppState>,
    rx: &mpsc::Receiver<RunMessage>,
    args: &RunArgs,
) -> i32 {
    let mut renderer = Renderer::new(args.format);
    loop {
        match rx.recv() {
            Ok(RunMessage::Event(event)) => {
                renderer.stream_event(&event);
                if let IpcEvent::ToolActivity(ToolActivityPayload::QuestionPrompted(prompt)) =
                    &event
                {
                    answer_question(handle, state, prompt, args.non_interactive);
                }
            }
            Ok(RunMessage::Done(result)) => return renderer.finish(&result),
            Err(_) => {
                anstream::eprintln!("vox run: event channel closed before the turn finished");
                return 1;
            }
        }
    }
}

/// Answers a pending `ask_user` call, or submits a skip when non-interactive
/// or stdin is closed.
fn answer_question(
    handle: &tokio::runtime::Handle,
    state: &Arc<AppState>,
    prompt: &QuestionPromptedPayload,
    non_interactive: bool,
) {
    let (answers, skipped) = if non_interactive {
        (Vec::new(), true)
    } else {
        match read_answers(&prompt.questions) {
            Some(answers) => (answers, false),
            None => (Vec::new(), true),
        }
    };
    let args = json!({
        "sessionId": state.conversation_id.load(Ordering::Relaxed) as i64,
        "turnId": prompt.turn_id,
        "callId": prompt.call_id,
        "answers": answers,
        "skipped": skipped,
    });
    if let Err(error) = handle.block_on(CommandGateway::dispatch(
        state,
        "submit_user_answer",
        &args,
    )) {
        anstream::eprintln!("vox run: submit_user_answer failed: {error}");
        state.pipeline.cancel_active_turn();
    }
}

/// Reads one answer per question from stdin; `None` means stdin is closed.
fn read_answers(questions: &[QuestionItem]) -> Option<Vec<UserQuestionAnswer>> {
    let stdin = std::io::stdin();
    let mut answers = Vec::new();
    for (index, question) in questions.iter().enumerate() {
        anstream::eprintln!("[{}] {}", question.header, question.question);
        for (option_index, option) in question.options.iter().enumerate() {
            anstream::eprintln!("  {}. {}", option_index + 1, option.label);
        }
        anstream::eprint!("answer: ");
        let line = read_line(&stdin)?;
        answers.push(build_answer(index, question, line.trim()));
    }
    Some(answers)
}

fn read_line(stdin: &std::io::Stdin) -> Option<String> {
    let mut line = String::new();
    match stdin.read_line(&mut line) {
        Ok(0) => None,
        Ok(_) => Some(line),
        Err(_) => None,
    }
}

fn build_answer(index: usize, question: &QuestionItem, input: &str) -> UserQuestionAnswer {
    let (selected, custom_text) = if input.is_empty() {
        (Vec::new(), None)
    } else if let Ok(choice) = input.parse::<usize>() {
        match question.options.get(choice.saturating_sub(1)) {
            Some(option) if choice > 0 => (vec![option.label.clone()], None),
            _ => (Vec::new(), Some(input.to_string())),
        }
    } else if let Some(option) = question
        .options
        .iter()
        .find(|option| option.label == input)
    {
        (vec![option.label.clone()], None)
    } else {
        (Vec::new(), Some(input.to_string()))
    };
    UserQuestionAnswer {
        question_index: index,
        header: question.header.clone(),
        selected,
        custom_text,
    }
}

/// Prompt from `<message...>`, else piped stdin; interactive TTY without a
/// prompt is a usage error (RULE-CLI-09).
fn resolve_prompt(args: &RunArgs) -> Result<String, i32> {
    if !args.message.is_empty() {
        return Ok(args.message.join(" "));
    }
    if std::io::stdin().is_terminal() {
        anstream::eprintln!("vox run: no prompt given (pass <message...> or pipe stdin)");
        return Err(2);
    }
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        anstream::eprintln!("vox run: failed to read stdin");
        return Err(2);
    }
    if input.trim().is_empty() {
        anstream::eprintln!("vox run: no prompt given on stdin");
        return Err(2);
    }
    Ok(input.trim_end().to_string())
}
