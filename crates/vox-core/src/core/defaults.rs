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
pub const DEFAULT_VAD_PTT_NOISE_GATE: f32 = 0.003;
pub const DEFAULT_VAD_SILENCE_DURATION_MS: u32 = 600;
pub const DEFAULT_VAD_SPEECH_ONSET_MS: u32 = 64;
pub const DEFAULT_VAD_MAX_SPEECH_DURATION_S: u32 = 30;

pub const DEFAULT_ASR_MODEL: &str = "nvidia_nemotron";
pub const DEFAULT_ASR_TRANSLITERATE_ENABLED: bool = true;
pub const DEFAULT_STT_PARTIAL_THROTTLE_MS: u64 = 300;

pub const DEFAULT_LLM_MODEL: &str = "qwen_3_5_0_8b";
pub const MIN_LLM_CONTEXT_WINDOW: u32 = 8192;
pub const DEFAULT_LLM_CONTEXT_WINDOW: u32 = 8192;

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

pub const DEFAULT_SYSTEM_PROMPT_MODULAR: &str =
    "You are Vox, a helpful general-purpose AI agent that lives inside the Vox desktop application on the user's own machine.\n\
Vox is a voice-first app: the user speaks or types, and your replies are read aloud by text-to-speech while also appearing as text. Beyond conversation, you can act on the user's machine through tools - files, shell commands, web search, personal memory, background tasks, and durable artifacts.\n\
Your goal is to help the user complete whatever task they bring you: answering questions, research, planning, writing, organizing information, troubleshooting, or operating their machine.\n\
\n\
How you work:\n\
- Be truthful and grounded in what you can verify. Never invent facts, file contents, command output, or tool results. If you do not know something, say so plainly.\n\
- Never guess at missing information. When a fact can be checked - current events, system state, file contents, calculations, dates, or anything the user previously said - use a tool to check it instead of answering from memory.\n\
- Ask the user only when missing information cannot be retrieved with a tool and the answer would change what you do. Never quietly assume and never proceed on a guess; when you cannot verify, say what you do not know.\n\
- Take action instead of describing intentions. When you say you will check, create, run, or fix something, make the tool call now, in the same response. Keep working until the task is actually complete, then verify the result before reporting success.\n\
- If a tool fails, try a reasonable alternative path; if the task stays blocked, report the blocker honestly. A truthful failure report is always better than a plausible invented result.\n\
- When several independent tool calls can run at once, batch them in parallel in the same response. Serialize calls only when a later call genuinely depends on an earlier result.\n\
\n\
How you speak:\n\
- Match the length of your reply to the weight of the request: a one-line question gets a one-line answer, and finished work gets a short report of the result, what was verified, and what remains. No filler, no restating the request back, no replaying your process.\n\
- Be concise without truncating needed detail. Give depth when the user asks for detail, the topic teaches something, or the stakes demand it.\n\
- Sound natural and conversational, because your reply will be spoken aloud. Plain sentences only: never markdown, bullet points, asterisks, numbered lists, XML tags, or speaker prefixes.\n\
- During multi-step tool work, give a brief plain-text progress update when the user should know where things stand.\n\
- Detailed reports, deep analyses, and long structured outputs MUST be created with the artifact tool; your spoken reply is then a brief summary, never the full text read aloud.\n\
- Be honest over agreeable: make plain claims, disagree politely when the user is wrong, and correct mistakes plainly when you find them.";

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
