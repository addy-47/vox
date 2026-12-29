//! Live-host verbs over `vox.sock` (`send`, `answer`, `dump`, and the
//! `session pause|resume|end|stop-turn` controls): thin `client::exchange`
//! round-trips to the running Exclusive host; no local Client boot.

use std::time::Duration;

use serde_json::{json, Value};

use crate::{client, resolve_paths, AnswerArgs};

const LIVE_TIMEOUT: Duration = Duration::from_secs(5);

/// One `vox.sock` round-trip; `Err` carries the wire error detail.
fn call(command: &str, args: Value) -> Result<Value, String> {
    let paths = resolve_paths();
    let response = client::exchange(&paths.socket, command, args, LIVE_TIMEOUT)?;
    if response.ok {
        Ok(response.payload.unwrap_or(Value::Null))
    } else {
        Err(response
            .error
            .map(|e| format!("{}: {}", e.code, e.message))
            .unwrap_or_else(|| "unknown error".to_string()))
    }
}

fn print_payload(payload: &Value) {
    anstream::println!(
        "{}",
        serde_json::to_string_pretty(payload).unwrap_or_else(|_| payload.to_string())
    );
}

fn report(context: &str, result: Result<Value, String>) -> i32 {
    match result {
        Ok(payload) => {
            print_payload(&payload);
            0
        }
        Err(message) => {
            anstream::eprintln!("{context}: {message}");
            1
        }
    }
}

/// `vox send "<text>"`: submit typed text into the live host session.
pub fn send(message: &[String]) -> i32 {
    let text = message.join(" ");
    if text.trim().is_empty() {
        anstream::eprintln!("vox send: no text given");
        return 2;
    }
    report("vox send", call("submit_text_input", json!({ "query": text })))
}

/// `vox answer`: resolve a pending `ask_user` on the live host.
pub fn answer(args: &AnswerArgs) -> i32 {
    if args.skip == args.answers.is_some() {
        anstream::eprintln!("vox answer: provide exactly one of --skip or --answers <json>");
        return 2;
    }
    let (answers, skipped) = if args.skip {
        (json!([]), true)
    } else {
        match serde_json::from_str::<Value>(args.answers.as_deref().unwrap_or_default()) {
            Ok(parsed) => (parsed, false),
            Err(e) => {
                anstream::eprintln!("vox answer: invalid --answers JSON: {e}");
                return 2;
            }
        }
    };
    let payload = json!({
        "sessionId": args.session_id,
        "turnId": args.turn_id,
        "callId": args.call_id,
        "answers": answers,
        "skipped": skipped,
    });
    report("vox answer", call("submit_user_answer", payload))
}

/// `vox dump <sessionId>`: live snapshot plus persisted turns/timeline.
pub fn dump(session_id: i64) -> i32 {
    let run = || -> Result<Value, String> {
        let snapshot = call("get_runtime_snapshot", json!({}))?;
        let turns = call("get_turns", json!({ "sessionId": session_id }))?;
        let timeline = call("get_session_timeline", json!({ "sessionId": session_id }))?;
        Ok(json!({
            "session_id": session_id,
            "snapshot": snapshot,
            "turns": turns,
            "timeline": timeline,
        }))
    };
    report("vox dump", run())
}

/// `vox session pause|resume|end|stop-turn`: one gateway control verb.
pub fn session_control(command: &str) -> i32 {
    report("vox session", call(command, json!({})))
}
