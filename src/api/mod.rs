//! Shared API types and the backend trait.
//!
//! Two implementations exist: [`lmstudio::LmStudioClient`] (real HTTP against an
//! LM Studio-compatible server) and [`mock::MockServer`] (in-memory demo backend).

use serde::{Deserialize, Serialize};
use std::error;
use std::fmt;

pub mod lmstudio;
pub mod mock;

pub use lmstudio::LmStudioClient;
pub use mock::MockServer;

/// Errors surfaced by any backend. The worker converts these into UI events;
/// they must never panic the API thread.
#[derive(Debug)]
pub enum ApiError {
    /// Transport-level failure (connect refused, timeout, TLS, ...).
    Io(String),
    /// The server answered with an application-level error payload or status.
    Server(String),
    /// A response could not be parsed as expected.
    Parse(String),
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApiError::Io(m) => write!(f, "network error: {m}"),
            ApiError::Server(m) => write!(f, "server error: {m}"),
            ApiError::Parse(m) => write!(f, "parse error: {m}"),
        }
    }
}

impl error::Error for ApiError {}

impl From<reqwest::Error> for ApiError {
    fn from(e: reqwest::Error) -> Self {
        ApiError::Io(e.to_string())
    }
}

/// One model as reported by `GET /api/v0/models` (LM Studio flavor).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    /// "vlm", "llm", "embeddings", ... (field is `type` on the wire)
    #[serde(rename = "type", default)]
    pub model_type: String,
    #[serde(default)]
    pub publisher: String,
    #[serde(default)]
    pub arch: String,
    #[serde(default)]
    pub compatibility_type: String,
    #[serde(default)]
    pub quantization: String,
    /// "loaded" | "not-loaded" (server-defined; kept as raw string on purpose)
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub max_context_length: Option<u64>,
    #[serde(default)]
    pub loaded_context_length: Option<u64>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Human-friendly name from `GET /api/v1/models` (`display_name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// On-disk size in bytes from the v1 listing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
}

/// Optional load-time configuration for `POST /api/v*/models/load`.
/// All fields optional; `None` means "server default". Mirrors the LM Studio
/// v1 API (`context_length`, `eval_batch_size`, `flash_attention`, ...).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LoadOptions {
    pub context_length: Option<u64>,
}

impl LoadOptions {
    /// Build the JSON request body for a load call.
    pub fn to_body(&self, model: &str) -> serde_json::Value {
        let mut map = serde_json::Map::new();
        map.insert("model".into(), serde_json::json!(model));
        if let Some(ctx) = self.context_length {
            map.insert("context_length".into(), serde_json::json!(ctx));
        }
        serde_json::Value::Object(map)
    }
}

impl ModelInfo {
    pub fn is_loaded(&self) -> bool {
        self.state.eq_ignore_ascii_case("loaded")
    }

    /// Embedding models cannot serve chat.
    pub fn is_chat_capable(&self) -> bool {
        !self.model_type.eq_ignore_ascii_case("embeddings")
            && !self.id.to_ascii_lowercase().contains("embedding")
    }

    /// Best-effort fallback when only the OpenAI-style `/v1/models` list is available.
    pub fn from_openai_json(value: serde_json::Value) -> Option<Self> {
        serde_json::from_value(value).ok()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    System,
    User,
    Assistant,
}

impl Role {
    #[allow(dead_code)] // part of the public chat API surface
    pub fn system() -> Role {
        Role::System
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
        }
    }
}

impl serde::Serialize for Role {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

#[derive(Clone, Debug)]
pub struct ChatMessage {
    pub role: Role,
    pub content: String,
    /// Chain-of-thought text (`reasoning_content`), assistant messages only.
    pub reasoning: String,
}

impl ChatMessage {
    pub fn new(role: Role, content: impl Into<String>) -> Self {
        ChatMessage {
            role,
            content: content.into(),
            reasoning: String::new(),
        }
    }
}

/// Generation parameters sent with every chat request (LM Studio applies its
/// default config per-request as well). `max_tokens`/`seed`: -1 = unlimited/random.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct GenerationSettings {
    pub temperature: f64,
    pub top_p: f64,
    pub top_k: u32,
    pub min_p: f64,
    pub repeat_penalty: f64,
    pub presence_penalty: f64,
    pub frequency_penalty: f64,
    pub max_tokens: i64,
    pub seed: i64,
}

impl Default for GenerationSettings {
    fn default() -> Self {
        GenerationSettings {
            temperature: 0.8,
            top_p: 0.95,
            top_k: 40,
            min_p: 0.05,
            repeat_penalty: 1.1,
            presence_penalty: 0.0,
            frequency_penalty: 0.0,
            max_tokens: -1,
            seed: -1,
        }
    }
}

/// Token accounting returned by the server (best effort; may be absent while streaming).
#[derive(Clone, Copy, Debug, Default)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub reasoning_tokens: u64,
}

impl Usage {
    pub fn total(&self) -> u64 {
        self.prompt_tokens + self.completion_tokens
    }
}

/// A complete chat request handed to a backend.
#[derive(Clone, Debug)]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    pub settings: GenerationSettings,
    pub stream: bool,
}

/// Incremental event produced by [`LmsApi::chat_stream`].
#[derive(Clone, Debug)]
pub enum ChatEvent {
    /// A streaming delta. Either field may be empty (thinking vs. answer phase).
    Chunk { content: String, reasoning: String },
    /// Stream finished; usage is best effort.
    Done(Option<Usage>),
}

/// Backend abstraction shared by the real client and the demo mock.
pub trait LmsApi: Send + Sync {
    fn list_models(&self) -> Result<Vec<ModelInfo>, ApiError>;

    /// Load a model by id/path with optional load-time config (context length, ...).
    /// Servers without these routes yield `ApiError::Server` with an actionable message.
    fn load_model(&self, id: &str, opts: &LoadOptions) -> Result<(), ApiError>;

    /// Unload a loaded model instance by its id.
    fn unload_model(&self, id: &str) -> Result<(), ApiError>;

    /// Run a chat completion, invoking `on_event` per chunk. Blocks until the
    /// stream ends or `cancel` is flipped (checked between SSE lines).
    /// Returns Ok(false) when cancelled before completion.
    fn chat_stream(
        &self,
        req: &ChatRequest,
        cancel: &std::sync::atomic::AtomicBool,
        on_event: &dyn Fn(ChatEvent),
    ) -> Result<bool, ApiError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_state_helpers() {
        let m = ModelInfo {
            id: "qwen4".into(),
            model_type: "vlm".into(),
            publisher: String::new(),
            arch: String::new(),
            compatibility_type: String::new(),
            quantization: "Q4_K_XL".into(),
            state: "loaded".into(),
            max_context_length: Some(1048576),
            loaded_context_length: Some(262144),
            capabilities: vec!["tool_use".into()],
            display_name: None,
            size_bytes: None,
        };
        assert!(m.is_loaded());
        assert!(m.is_chat_capable());

        let emb = ModelInfo::from_openai_json(serde_json::json!({"id": "text-embedding-nomic"})).unwrap();
        assert_eq!(emb.state, "");
        assert!(!emb.is_loaded());
        assert!(!emb.is_chat_capable());
    }

    #[test]
    fn load_options_body() {
        let opts = LoadOptions { context_length: Some(4096) };
        let body = opts.to_body("qwen3.8");
        assert_eq!(body["model"], "qwen3.8");
        assert_eq!(body["context_length"], 4096);

        let plain = LoadOptions::default().to_body("m");
        assert!(plain.get("context_length").is_none());
    }

    #[test]
    fn settings_defaults_roundtrip_json() {
        let s = GenerationSettings::default();
        let json = serde_json::to_string(&s).unwrap();
        let back: GenerationSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(s, back);
    }
}