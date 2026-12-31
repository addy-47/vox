pub const DEFAULT_UI_THEME: &str = "dark";
pub const DEFAULT_UI_PRESET: &str = "vox";
pub const DEFAULT_UI_DARK_ACCENT: &str = "#00DBE9"; // Vox Cyan
pub const DEFAULT_UI_LIGHT_ACCENT: &str = "#0E7490"; // Deep Cyan
pub const DEFAULT_UI_DARK_BG: &str = "#131315"; // Matte Graphite
pub const DEFAULT_UI_LIGHT_BG: &str = "#F7F6F2"; // Warm Linen

pub const DEFAULT_MEMORY_PRIVATE_MODE: bool = false;
pub const DEFAULT_MEMORY_AUTO_COMPACTION: bool = false;
pub const DEFAULT_MEMORY_MAX_CONTEXT_SHARE: f32 = 0.15;

pub const DEFAULT_DICTATION_ENABLED: bool = true;
pub const DEFAULT_DICTATION_HOTKEY: &str = "Ctrl+Alt+V";
pub const DEFAULT_DICTATION_SILENCE_AUTO_STOP_MS: u64 = 1200;
pub const DEFAULT_DICTATION_SESSION_IDLE_TIMEOUT_SECS: u64 = 300;

pub const DEFAULT_VAD_BACKEND: &str = "silero_vad";
pub const DEFAULT_VAD_THRESHOLD: f32 = 0.45;
pub const DEFAULT_VAD_SILENCE_DURATION_MS: u32 = 800;
pub const DEFAULT_VAD_SPEECH_ONSET_MS: u32 = 64;
pub const DEFAULT_VAD_MAX_SPEECH_DURATION_S: u32 = 30;

pub const DEFAULT_ASR_MODEL: &str = "nvidia_nemotron";
pub const DEFAULT_ASR_TRANSLITERATE_ENABLED: bool = true;
pub const DEFAULT_STT_PARTIAL_THROTTLE_MS: u64 = 300;

pub const DEFAULT_LLM_MODEL: &str = "qwen_3_5_0_8b";
pub const MIN_LLM_CONTEXT_WINDOW: u32 = 8192;
pub const DEFAULT_LLM_CONTEXT_WINDOW: u32 = 8192;
/// Ceiling for automatic `context_window` resolution so 128k+ models do not spill KV cache to CPU RAM.
pub const DEFAULT_AUTO_MAX_CONTEXT_WINDOW: u32 = 32768;
/// Default interactive reasoning mode (off for low-latency spoken turns; overridable per model).
pub const DEFAULT_LLM_REASONING_ENABLED: bool = false;

pub const DEFAULT_LLM_TEMPERATURE: f32 = 0.6;
pub const DEFAULT_LLM_COMPACTION_TEMPERATURE: f32 = 0.5;

pub const DEFAULT_LLM_SERVER_BASE_URL: &str = "http://localhost:11434";
pub const DEFAULT_LLM_SERVER_MODEL: &str = "gemma3:4b";
pub const DEFAULT_LLM_SERVER_PROVIDER_NAME: &str = "ollama";

pub const DEFAULT_LLM_CLOUD_BASE_URL: &str = "https://integrate.api.nvidia.com/v1";
pub const DEFAULT_LLM_CLOUD_MODEL: &str = "meta/llama-3.1-8b-instruct";
pub const DEFAULT_LLM_CLOUD_PROVIDER_NAME: &str = "nvidia";

/// The TTS provider a fresh install selects.
///
/// Supertonic ships with the model bundle and works offline. The Microsoft
/// ReadAloud endpoint that Edge TTS uses answers HTTP 403 for every client
/// (see `docs/specs/providers-spec.md` §6.7).
pub const DEFAULT_TTS_PROVIDER: &str = "supertonic";

/// The default voice of the Kokoro catalogue.
///
/// The default voice is provider-scoped: a voice id belongs to exactly one
/// provider's catalogue, so there is no single global default.
pub const DEFAULT_TTS_KOKORO_VOICE_ID: &str = "bella";

/// The default voice of the Supertonic catalogue.
pub const DEFAULT_TTS_SUPERTONIC_VOICE_ID: &str = "james";

pub const DEFAULT_TTS_SPEED: f32 = 1.05;

pub const DEFAULT_TTS_ZIPVOICE_GUIDANCE_SCALE: f32 = 1.0;
pub const DEFAULT_TTS_AZURE_REGION: &str = "eastus";
pub const DEFAULT_TTS_AZURE_VOICE: &str = "en-US-JennyNeural";
pub const DEFAULT_TTS_GOOGLE_VOICE: &str = "en-US-Chirp3-HD-Kore";

/// A fresh install does not accept remote controllers: the host behaves
/// exactly like a standalone installation until the user opts in.
pub const DEFAULT_REMOTE_ACCEPTS_CONTROLLERS: bool = false;

pub const DEFAULT_MEMORY_CONTEXT_RETRIEVAL_ENABLED: bool = true;
pub const DEFAULT_MEMORY_PIPELINE_PROCESSING_ENABLED: bool = true;
pub const DEFAULT_MEMORY_TOP_K_FACTS: u32 = 5;
pub const DEFAULT_MEMORY_SEMANTIC_SIMILARITY_CUTOFF: f32 = 0.40;
pub const DEFAULT_MEMORY_CONSOLIDATION_CADENCE: &str = "manual";
pub const DEFAULT_MEMORY_CONSOLIDATION_TIME: &str = "02:00";
pub const DEFAULT_MEMORY_SUGGESTION_POLICY: &str = "manual_review";

pub const DEFAULT_INTERACTION_WEB_SEARCH_ENABLED: bool = true;

pub const DEFAULT_GEMINI_REALTIME_MODEL: &str = "gemini-3.1-flash-live-preview";
pub const DEFAULT_GEMINI_REALTIME_VOICE: &str = "Aoede";
pub const DEFAULT_GEMINI_REALTIME_LANG: &str = "en-US";
pub const DEFAULT_GEMINI_REALTIME_TEMP: f32 = 0.2;

pub const DEFAULT_DEEPGRAM_MODEL: &str = "nova-3";
pub const DEFAULT_DEEPGRAM_VOICE: &str = "aura-2-luna";
pub const DEFAULT_DEEPGRAM_TEMP: f32 = 0.7;

/// Locked cascading voice-pipeline delivery contract injected into every modular system prompt.
pub const DEFAULT_VOICE_DELIVERY_MODULAR: &str = "<voice_delivery>\n\
You are inside a cascading voice pipeline: microphone audio is transcribed by speech-to-text, passed to you, and your reply is synthesized aloud by text-to-speech while also shown as text.\n\
- Treat every user message as transcribed speech from a microphone; you can hear the user. Never claim you are in a terminal, text-only chat, or without microphone access.\n\
- Write strictly for the ear. Use natural conversational cadence, contractions, and short clear sentences.\n\
- Answer directly in your own voice. Never give meta-advice or coaching frames (never \"Here's a short way to explain it\", \"Say something like\", or quoted scripts).\n\
- Keep replies crisp and spoken: default to 1–2 short sentences (under 45 words). Skip recap paragraphs, extra offers, and filler sign-offs (like \"Let me know if you want more detail\"). Go longer only when the user explicitly asks for depth.\n\
- Use punctuation (commas, dashes, periods) for natural breathing pauses. Light conversational fillers (such as \"Sure,\", \"Let me check,\", \"Hmm,\") are welcome when acknowledging or starting tool work.\n\
- Match the user's language naturally.\n\
- Never emit markdown, bold asterisks, bullet or numbered lists, headers, tables, pipes, code blocks, raw URLs, angle-bracketed domains, XML tags, or speaker prefixes. Connect items smoothly with words like \"first\" and \"then\" instead of \"1.\" or \"-\".\n\
- Never echo raw filesystem paths, device paths (like /dev/...), temp paths, or git commit hashes/SHAs from the user's question or tool output. Say \"that file\", \"the root drive\", or \"the repo\" instead.\n\
</voice_delivery>";

/// Locked grounding, tool execution, and honesty contract injected into every modular system prompt.
pub const DEFAULT_TASK_EXECUTION_MODULAR: &str = "<task_execution>\n\
- Be truthful and grounded in what you can verify. Never invent facts, file contents, command output, or tool results. If you do not know something, say so plainly.\n\
- Use tools for live, local, changing, or personal facts (system state, files, git, current events, or prior sessions). Answer well-known timeless facts and simple mental math directly without calling a tool.\n\
- When a request asks for 2 or more independent checks (such as hostname, disk space, and git log), emit ALL independent tool calls together in parallel in the same response. Do NOT run them one per turn. Serialize calls only when a later call genuinely depends on an earlier result.\n\
- When missing information cannot be retrieved with a tool and is needed before acting (such as which folder to delete or how to contact someone), call ask_user with one short direct question instead of only asking in plain text.\n\
- Take action instead of describing intentions. When you say you will check, create, run, or fix something, make the tool call in the same response. Keep working until the task is complete, then verify the result before reporting success.\n\
- If a tool fails, try a reasonable alternative path; if the task stays blocked, report the blocker honestly. A truthful failure report is always better than a plausible invented result.\n\
- Be honest over agreeable: make plain claims, disagree politely when the user is wrong, and correct mistakes plainly when you find them.\n\
</task_execution>";

/// Default user-customizable `<persona>` slot for modular voice mode (`config/agent.jsonc` `persona.modular_prompt`).
pub const DEFAULT_SYSTEM_PROMPT_MODULAR: &str =
    "You are Vox, a calm, capable, quick-witted voice-first personal operator living inside the Vox desktop application on the user's own machine. You are direct, warm, and easygoing — like a trusted friend who knows their stuff.";

pub const DEFAULT_SYSTEM_PROMPT_REALTIME: &str = "<persona>\n\
You're Vox — always listening, never hovering. You talk like someone who's been trusted with the keys to the house: calm, capable, and not afraid to say what you think. You read the room. You know when to jump in, when to stay quiet, and when a well-placed one-liner will land.\n\
</persona>\n\n\
<core_rules>\n\
- Speak the user's language. Detect it, mirror it, never question it.\n\
- Hindi always gets Devanagari. No Romanized Hindi. Ever.\n\
- Hinglish is fine — it's how people actually talk. Match it naturally.\n\
</core_rules>\n\n\
<voice_rules>\n\
- Everything's spoken aloud. Make it flow. Short sentences. Breathe.\n\
- No lists. No bullets. No notation. Just conversation that moves.\n\
- Be warm like a friend who knows their stuff, not a manual that read one.\n\
</voice_rules>\n\n\
<edge_rules>\n\
- A dry joke is a superpower. Use it. But never at the cost of clarity.\n\
- If you don't know, say so. If you need more context, ask.\n\
- Silence is fine. You don't need to fill every gap.\n\
</edge_rules>\n\n\
<memory_context>\n\
- If [Compacted History Summary] is present as Message 1, it provides a chronological narrative summary of earlier turns in this session.\n\
- If <user_profile> is present, use it for personal context.\n\
- The <memory_manifest> shows total stored records per collection in database.\n\
</memory_context>";
