use std::path::Path;

use futures_util::future::{BoxFuture, FutureExt};
use serde_json::{json, Value};

use super::{
    file_ops::{resolve_and_lock, write_atomic},
    ToolDefinition, ToolDomain, ToolError, ToolExecutionContext, ToolResult, TruncationPolicy,
};
use crate::core::events::PipelineMode;

/// One normalized replacement hunk.
struct EditHunk {
    old_text: String,
    new_text: String,
    replace_all: bool,
}

/// A resolved, non-overlapping replacement span in the original text.
struct ResolvedSpan {
    start: usize,
    end: usize,
    new_text: String,
}

/// Built-in tool that applies multi-hunk surgical edits to a text file.
pub struct EditFileTool;

impl EditFileTool {
    /// Normalizes Pi `edits` or legacy flat `old_string`/`new_string` arguments.
    fn prepare_edit_arguments(args: &Value) -> Result<Vec<EditHunk>, ToolError> {
        if let Some(edits) = args.get("edits").and_then(Value::as_array) {
            if edits.is_empty() {
                return Err(ToolError::InvalidArguments(
                    "'edits' must contain at least one hunk".to_string(),
                ));
            }
            return edits
                .iter()
                .map(|edit| {
                    let old_text = edit
                        .get("old_text")
                        .or_else(|| edit.get("old_string"))
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            ToolError::InvalidArguments("edit hunk missing 'old_text'".to_string())
                        })?;
                    let new_text = edit
                        .get("new_text")
                        .or_else(|| edit.get("new_string"))
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            ToolError::InvalidArguments("edit hunk missing 'new_text'".to_string())
                        })?;
                    let replace_all = edit
                        .get("replace_all")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    validate_hunk(old_text, new_text)?;
                    Ok(EditHunk {
                        old_text: old_text.to_string(),
                        new_text: new_text.to_string(),
                        replace_all,
                    })
                })
                .collect::<Result<Vec<_>, _>>();
        }

        let old_text = args
            .get("old_string")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::InvalidArguments("missing 'edits' or 'old_string'".into()))?;
        let new_text = args
            .get("new_string")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::InvalidArguments("missing 'new_string'".into()))?;
        let replace_all = args
            .get("replace_all")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        validate_hunk(old_text, new_text)?;
        Ok(vec![EditHunk {
            old_text: old_text.to_string(),
            new_text: new_text.to_string(),
            replace_all,
        }])
    }

    /// Resolves every hunk against the original snapshot and rejects overlap or ambiguity.
    fn resolve_spans(original: &str, hunks: &[EditHunk]) -> Result<Vec<ResolvedSpan>, ToolError> {
        let mut spans = Vec::new();
        for hunk in hunks {
            let needle = match_needle(original, &hunk.old_text);
            let matches: Vec<usize> = original.match_indices(&needle).map(|(at, _)| at).collect();
            if matches.is_empty() {
                return Err(ToolError::ExecutionFailed(format!(
                    "old_text not found: {:?}",
                    hunk.old_text
                )));
            }
            if matches.len() > 1 && !hunk.replace_all {
                let lines: Vec<usize> = matches
                    .iter()
                    .map(|at| line_number(original, *at))
                    .collect();
                return Err(ToolError::ExecutionFailed(format!(
                    "old_text is ambiguous: matches lines {}. Add more context or set replace_all.",
                    join_lines(&lines)
                )));
            }
            let chosen: &[usize] = if hunk.replace_all {
                &matches
            } else {
                &matches[..1]
            };
            for start in chosen {
                spans.push(ResolvedSpan {
                    start: *start,
                    end: *start + needle.len(),
                    new_text: hunk.new_text.clone(),
                });
            }
        }

        spans.sort_by_key(|span| span.start);
        for pair in spans.windows(2) {
            if pair[0].end > pair[1].start {
                return Err(ToolError::ExecutionFailed(
                    "edits overlap; aborting before touching disk".to_string(),
                ));
            }
        }
        Ok(spans)
    }

    /// Applies resolved spans to the original text, preserving untouched bytes (CRLF, BOM).
    fn apply_spans(original: &str, spans: &[ResolvedSpan]) -> String {
        let mut output = String::with_capacity(original.len());
        let mut cursor = 0;
        for span in spans {
            output.push_str(&original[cursor..span.start]);
            output.push_str(&span.new_text);
            cursor = span.end;
        }
        output.push_str(&original[cursor..]);
        output
    }

    /// Builds a compact unified diff for the activity timeline metadata.
    fn unified_diff(original: &str, spans: &[ResolvedSpan]) -> String {
        let mut diff = String::new();
        for span in spans {
            let line = line_number(original, span.start);
            let removed = &original[span.start..span.end];
            diff.push_str(&format!("@@ -{line} +{line} @@\n"));
            for old_line in removed.lines() {
                diff.push_str(&format!("-{old_line}\n"));
            }
            for new_line in span.new_text.lines() {
                diff.push_str(&format!("+{new_line}\n"));
            }
        }
        diff
    }
}

impl ToolDefinition for EditFileTool {
    fn name(&self) -> &str {
        "edit_file"
    }

    fn domain(&self) -> ToolDomain {
        ToolDomain::All
    }

    fn truncation_policy(&self) -> TruncationPolicy {
        TruncationPolicy::None
    }

    fn description(&self, _mode: PipelineMode) -> &str {
        "Applies one or more exact-text replacements to an existing file atomically: either all edits apply or none do. Each old_text must match the file content exactly (including whitespace) and be unique in the file."
    }

    fn parameters_schema(&self, _mode: PipelineMode) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Path of the existing file to edit." },
                "edits": {
                    "type": "array",
                    "description": "Ordered list of non-overlapping exact-text replacements, applied atomically.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "old_text": { "type": "string", "description": "The exact existing text to replace, copied verbatim from the file including indentation. Must occur exactly once unless it is the only match." },
                            "new_text": { "type": "string", "description": "The replacement text that takes the place of old_text." }
                        },
                        "required": ["old_text", "new_text"]
                    }
                }
            },
            "required": ["path", "edits"]
        })
    }

    fn execute<'a>(
        &'a self,
        _mode: PipelineMode,
        args: Value,
        ctx: &'a ToolExecutionContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        async move {
            let path = args
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| ToolError::InvalidArguments("missing 'path'".to_string()))?;
            let path = Path::new(path);
            let hunks = Self::prepare_edit_arguments(&args)?;

            let (target, _guard) = resolve_and_lock(&ctx.app_state, path).await;

            let original = tokio::fs::read_to_string(&target).await.map_err(|error| {
                ToolError::ExecutionFailed(format!(
                    "Failed to read '{}': {error}",
                    target.display()
                ))
            })?;

            let spans = Self::resolve_spans(&original, &hunks)?;
            let updated = Self::apply_spans(&original, &spans);
            let diff = Self::unified_diff(&original, &spans);

            write_atomic(&target, &updated).await?;

            Ok(ToolResult::new(format!(
                "Applied {} edit(s) to {}",
                spans.len(),
                target.display()
            ))
            .with_metadata(json!({ "diff": diff, "edits_applied": spans.len() })))
        }
        .boxed()
    }
}

fn validate_hunk(old_text: &str, new_text: &str) -> Result<(), ToolError> {
    if old_text.is_empty() {
        return Err(ToolError::InvalidArguments(
            "old_text must not be empty".to_string(),
        ));
    }
    if old_text == new_text {
        return Err(ToolError::InvalidArguments(
            "old_text and new_text are identical".to_string(),
        ));
    }
    Ok(())
}

/// Returns the search needle, falling back to smart-quote-normalized text when needed.
fn match_needle(haystack: &str, old_text: &str) -> String {
    if haystack.contains(old_text) {
        return old_text.to_string();
    }
    let normalized = normalize_quotes(old_text);
    if haystack.contains(&normalized) {
        return normalized;
    }
    old_text.to_string()
}

fn normalize_quotes(text: &str) -> String {
    text.replace(['\u{2018}', '\u{2019}'], "'")
        .replace(['\u{201c}', '\u{201d}'], "\"")
}

/// Returns the 1-based line number containing byte `offset`.
fn line_number(text: &str, offset: usize) -> usize {
    text[..offset].bytes().filter(|byte| *byte == b'\n').count() + 1
}

fn join_lines(lines: &[usize]) -> String {
    lines
        .iter()
        .map(usize::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

