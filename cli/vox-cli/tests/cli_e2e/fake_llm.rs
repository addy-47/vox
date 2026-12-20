//! Deterministic fake OpenAI-compatible SSE provider for the `vox run`
//! seams: a loopback `TcpListener` scripting chat-completions replies, plus
//! the matching temp-home config seed. Test infrastructure only — it stands
//! in for a provider endpoint, never for production CLI logic.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::JoinHandle,
    time::Duration,
};

use serde_json::{json, Value};

use vox_core::utils::paths::{PROVIDERS_FILENAME, SETTINGS_FILENAME};

const PROVIDER_ID: &str = "fake-e2e";
const MODEL_ID: &str = "fake-model";
const READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Scripted reply plan for the fake provider.
#[derive(Clone, Copy, Debug)]
pub enum Script {
    /// Answer every request with this assistant token.
    Token(&'static str),
    /// The first request asks one `ask_user` question; the request that
    /// carries the tool result answers with `after_tool`.
    AskUser { after_tool: &'static str },
}

/// Loopback SSE server. Dropping it stops the accept loop and joins the
/// thread, so no fake listener outlives a failed seam.
pub struct FakeLlm {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FakeLlm {
    pub fn start(script: Script) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake LLM listener");
        let addr = listener.local_addr().expect("fake LLM local addr");
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let handle = std::thread::spawn(move || serve(listener, thread_stop, script));
        Self {
            addr,
            stop,
            handle: Some(handle),
        }
    }

    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

impl Drop for FakeLlm {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Wake the blocking accept so the loop observes the stop flag.
        let _ = TcpStream::connect(self.addr);
        if let Some(handle) = self.handle.take() {
            handle.join().expect("fake LLM server thread panicked");
        }
    }
}

/// Seeds `config/settings.jsonc` + `config/providers.jsonc` so `vox run`
/// resolves its LLM target to this fake server (Server category, custom
/// OpenAI-compatible endpoint, no key).
pub fn seed_fake_llm_config(home: &Path, base_url: &str) {
    let config = home.join("config");
    std::fs::create_dir_all(&config).expect("create temp config dir");
    let settings = json!({
        "llm": {
            "active": {
                "category": "server",
                "provider": PROVIDER_ID,
                "model": MODEL_ID,
            }
        }
    });
    let providers = json!({
        "llm": {
            "servers": [{
                "id": PROVIDER_ID,
                "name": "Fake E2E OpenAI",
                "url": base_url,
                "model": MODEL_ID,
                "protocol": "openai",
            }],
            "cloud_keys": {},
        }
    });
    std::fs::write(config.join(SETTINGS_FILENAME), settings.to_string())
        .expect("seed temp settings.jsonc");
    std::fs::write(config.join(PROVIDERS_FILENAME), providers.to_string())
        .expect("seed temp providers.jsonc");
}

fn serve(listener: TcpListener, stop: Arc<AtomicBool>, script: Script) {
    while !stop.load(Ordering::Relaxed) {
        let (mut stream, _) = match listener.accept() {
            Ok(pair) => pair,
            Err(_) => return,
        };
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let Some(body) = read_http_request(&mut stream) else {
            continue;
        };
        let tool_result_seen = body
            .get("messages")
            .and_then(Value::as_array)
            .map(|messages| {
                messages
                    .iter()
                    .any(|message| message.get("role").and_then(Value::as_str) == Some("tool"))
            })
            .unwrap_or(false);
        let chunks = match script {
            Script::Token(token) => token_chunks(token),
            Script::AskUser { after_tool } if tool_result_seen => token_chunks(after_tool),
            Script::AskUser { .. } => ask_user_chunks(),
        };
        write_sse(&mut stream, &chunks);
    }
}

/// Reads one HTTP request (headers + Content-Length body) and returns the
/// parsed JSON body. `None` on a closed or unparsable connection.
fn read_http_request(stream: &mut TcpStream) -> Option<Value> {
    stream.set_read_timeout(Some(READ_TIMEOUT)).ok()?;
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut content_length = 0usize;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().ok()?;
            }
        }
    }
    let mut body = vec![0u8; content_length];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

fn write_sse(stream: &mut TcpStream, chunks: &[Value]) {
    let mut body = String::new();
    for chunk in chunks {
        body.push_str("data: ");
        body.push_str(&chunk.to_string());
        body.push_str("\n\n");
    }
    body.push_str("data: [DONE]\n\n");
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(header.as_bytes())
        .expect("write fake SSE header");
    stream
        .write_all(body.as_bytes())
        .expect("write fake SSE body");
    stream.flush().expect("flush fake SSE body");
}

fn token_chunks(token: &str) -> Vec<Value> {
    vec![
        json!({
            "id": "chatcmpl-fake",
            "object": "chat.completion.chunk",
            "choices": [{
                "index": 0,
                "delta": { "content": token },
                "finish_reason": null,
            }],
        }),
        stop_chunk(),
    ]
}

fn stop_chunk() -> Value {
    json!({
        "id": "chatcmpl-fake",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "stop",
        }],
    })
}

fn ask_user_chunks() -> Vec<Value> {
    let arguments = json!({
        "questions": [{
            "header": "Probe",
            "question": "Proceed?",
            "options": [{ "label": "Yes" }],
        }]
    })
    .to_string();
    vec![json!({
        "id": "chatcmpl-fake",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {
                "tool_calls": [{
                    "index": 0,
                    "id": "call_fake_ask",
                    "type": "function",
                    "function": { "name": "ask_user", "arguments": arguments },
                }]
            },
            "finish_reason": "tool_calls",
        }],
    })]
}
