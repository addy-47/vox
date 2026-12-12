use std::sync::Arc;

use futures_util::future::{BoxFuture, FutureExt};
use serde_json::{json, Value};

use super::{
    ToolDefinition, ToolDomain, ToolError, ToolExecutionContext, ToolResult, TruncationPolicy,
};
use crate::core::events::{
    PipelineMode, QuestionItem, QuestionOption, UserAnswerResolution, VoxEvent,
};

const MAX_QUESTIONS: usize = 3;
const MAX_HEADER_CHARS: usize = 30;

/// Built-in tool that suspends the active turn to collect structured user answers.
pub struct AskUserTool;

impl AskUserTool {
    /// Parses and validates the `questions` argument.
    fn parse_questions(args: &Value) -> Result<Vec<QuestionItem>, ToolError> {
        let raw = args
            .get("questions")
            .and_then(Value::as_array)
            .ok_or_else(|| ToolError::InvalidArguments("missing 'questions'".to_string()))?;

        if raw.is_empty() || raw.len() > MAX_QUESTIONS {
            return Err(ToolError::InvalidArguments(format!(
                "'questions' must contain 1 to {MAX_QUESTIONS} items"
            )));
        }

        raw.iter()
            .map(|question| {
                let header = question
                    .get("header")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        ToolError::InvalidArguments("question missing 'header'".into())
                    })?;
                if header.chars().count() > MAX_HEADER_CHARS {
                    return Err(ToolError::InvalidArguments(format!(
                        "'header' must be at most {MAX_HEADER_CHARS} characters"
                    )));
                }
                let prompt = question
                    .get("question")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        ToolError::InvalidArguments("question missing 'question'".into())
                    })?;
                let options = question
                    .get("options")
                    .and_then(Value::as_array)
                    .map(|options| {
                        options
                            .iter()
                            .filter_map(|option| {
                                let label = option.get("label").and_then(Value::as_str)?;
                                Some(QuestionOption {
                                    label: label.to_string(),
                                    description: option
                                        .get("description")
                                        .and_then(Value::as_str)
                                        .map(ToString::to_string),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let multiple = question
                    .get("multiple")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);

                Ok(QuestionItem {
                    header: header.to_string(),
                    question: prompt.to_string(),
                    options,
                    multiple,
                })
            })
            .collect()
    }

    /// Formats the resolved answer set into the tool observation.
    fn format_resolution(resolution: Result<UserAnswerResolution, ()>) -> String {
        match resolution {
            Ok(UserAnswerResolution::Answered { answers }) if !answers.is_empty() => {
                let rendered = answers
                    .iter()
                    .map(|answer| {
                        let selected = answer.selected.join(", ");
                        let custom = answer.custom_text.clone().unwrap_or_default();
                        let value = match (selected.is_empty(), custom.is_empty()) {
                            (false, true) => selected,
                            (true, false) => custom,
                            (false, false) => format!("{selected} ({custom})"),
                            (true, true) => "(no answer)".to_string(),
                        };
                        format!("{}: {value}", answer.header)
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                format!("User answered: {rendered}")
            }
            Ok(UserAnswerResolution::Skipped) | Err(()) => {
                "User skipped the questions.".to_string()
            }
            Ok(UserAnswerResolution::Dismissed) => "User dismissed the questions.".to_string(),
            Ok(UserAnswerResolution::Answered { .. }) => {
                "User submitted an empty answer.".to_string()
            }
        }
    }
}

impl ToolDefinition for AskUserTool {
    fn name(&self) -> &str {
        "ask_user"
    }

    fn domain(&self) -> ToolDomain {
        ToolDomain::Modular
    }

    fn truncation_policy(&self) -> TruncationPolicy {
        TruncationPolicy::None
    }

    fn handles_own_timeout(&self) -> bool {
        true
    }

    fn description(&self, _mode: PipelineMode) -> &str {
        "Asks the user one to three questions and suspends the turn until they answer. Use only when missing information cannot be retrieved with a tool and the answer would change what you do."
    }

    fn parameters_schema(&self, _mode: PipelineMode) -> Value {
        json!({
            "type": "object",
            "properties": {
                "questions": {
                    "type": "array",
                    "maxItems": 3,
                    "description": "One to three questions. The turn waits for the user's answers before continuing.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "header": { "type": "string", "maxLength": 30, "description": "Short label for the question (max 30 characters)." },
                            "question": { "type": "string", "description": "The full question text shown to the user." },
                            "options": {
                                "type": "array",
                                "description": "Optional predefined choices shown to the user.",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "label": { "type": "string", "description": "Choice text shown to the user." },
                                        "description": { "type": "string", "description": "Optional clarification of what this choice means." }
                                    },
                                    "required": ["label"]
                                }
                            },
                            "multiple": { "type": "boolean", "description": "Whether the user may select more than one option." }
                        },
                        "required": ["header", "question"]
                    }
                }
            },
            "required": ["questions"]
        })
    }

    fn execute<'a>(
        &'a self,
        _mode: PipelineMode,
        args: Value,
        ctx: &'a ToolExecutionContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        async move {
            let questions = Self::parse_questions(&args)?;
            let event_tx = ctx.app_state.event_tx.lock().clone().ok_or_else(|| {
                ToolError::ExecutionFailed("event router is not active".to_string())
            })?;

            let (responder, receiver) = tokio::sync::oneshot::channel();
            event_tx
                .send(VoxEvent::QuestionPrompted {
                    turn_id: ctx.turn_id,
                    call_id: ctx.call_id.clone(),
                    questions,
                    responder: Arc::new(parking_lot::Mutex::new(Some(responder))),
                })
                .map_err(|error| {
                    ToolError::ExecutionFailed(format!("failed to prompt user: {error}"))
                })?;

            let resolution = tokio::select! {
                _ = ctx.cancel.cancelled() => return Err(ToolError::Cancelled),
                result = receiver => result.map_err(|_| ()),
            };

            // A stop-turn may dismiss the question and cancel the turn at the same time;
            // cancellation always wins so the observation reads as cancelled.
            if ctx.cancel.is_cancelled() {
                return Err(ToolError::Cancelled);
            }

            Ok(ToolResult::new(Self::format_resolution(resolution)))
        }
        .boxed()
    }
}
