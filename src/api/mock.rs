//! In-memory demo backend (`--demo`): lets the whole TUI be exercised without
//! a server. Simulates a thinking phase, token-by-token streaming and
//! load/unload state transitions.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use super::{ApiError, ChatEvent, ChatRequest, LmsApi, LoadOptions, ModelInfo};

pub struct MockServer {
    models: Mutex<Vec<ModelInfo>>,
}

impl Default for MockServer {
    fn default() -> Self {
        Self::new()
    }
}

impl MockServer {
    pub fn new() -> Self {
        MockServer {
            models: Mutex::new(vec![
                ModelInfo {
                    id: "qwen4".into(),
                    model_type: "vlm".into(),
                    publisher: "demo".into(),
                    arch: "qwen4exp".into(),
                    compatibility_type: "gguf".into(),
                    quantization: "Q4_K_XL".into(),
                    state: "loaded".into(),
                    max_context_length: Some(1_048_576),
                    loaded_context_length: Some(262_144),
                    capabilities: vec!["tool_use".into()],
                    display_name: Some("Qwen4 35B A3B UD".into()),
                    size_bytes: Some(37_138_647_584),
                },
                ModelInfo {
                    id: "qwen3.8".into(),
                    model_type: "vlm".into(),
                    publisher: "demo".into(),
                    arch: "qwen35".into(),
                    compatibility_type: "gguf".into(),
                    quantization: "Q4_K_XL".into(),
                    state: "not-loaded".into(),
                    max_context_length: Some(262_144),
                    loaded_context_length: None,
                    capabilities: vec!["tool_use".into()],
                    display_name: Some("Qwen3.8 27B UD".into()),
                    size_bytes: Some(18_587_014_752),
                },
                ModelInfo {
                    id: "text-embedding-nomic-embed-text-v1.5".into(),
                    model_type: "embeddings".into(),
                    publisher: "nomic-ai".into(),
                    arch: "nomic-bert".into(),
                    compatibility_type: "gguf".into(),
                    quantization: "Q4_K_M".into(),
                    state: "not-loaded".into(),
                    max_context_length: Some(2048),
                    loaded_context_length: None,
                    capabilities: vec![],
                    display_name: Some("Nomic Embed Text v1.5".into()),
                    size_bytes: Some(137_000_000),
                },
            ]),
        }
    }
}

impl LmsApi for MockServer {
    fn list_models(&self) -> Result<Vec<ModelInfo>, ApiError> {
        Ok(self.models.lock().unwrap().clone())
    }

    fn load_model(&self, id: &str, opts: &LoadOptions) -> Result<(), ApiError> {
        let mut models = self.models.lock().unwrap();
        match models.iter_mut().find(|m| m.id == id) {
            Some(m) => {
                m.state = "loaded".into();
                if let Some(ctx) = opts.context_length {
                    // Clamp to what the model supports, like the real server.
                    let ctx = m.max_context_length.map(|max| ctx.min(max)).unwrap_or(ctx);
                    m.loaded_context_length = Some(ctx);
                } else if m.loaded_context_length.is_none() {
                    m.loaded_context_length = m.max_context_length;
                }
                Ok(())
            }
            None => Err(ApiError::Server(format!("unknown model: {id}"))),
        }
    }

    fn unload_model(&self, id: &str) -> Result<(), ApiError> {
        let mut models = self.models.lock().unwrap();
        match models.iter_mut().find(|m| m.id == id) {
            Some(m) => {
                m.state = "not-loaded".into();
                m.loaded_context_length = None;
                Ok(())
            }
            None => Err(ApiError::Server(format!("unknown model: {id}"))),
        }
    }

    fn chat_stream(
        &self,
        req: &ChatRequest,
        cancel: &AtomicBool,
        on_event: &dyn Fn(ChatEvent),
    ) -> Result<bool, ApiError> {
        if !req.messages.iter().any(|m| m.role == super::Role::User) {
            return Err(ApiError::Server("'messages' field is required".into()));
        }
        let prompt = req
            .messages
            .iter()
            .rev()
            .find(|m| m.role == super::Role::User)
            .map(|m| m.content.clone())
            .unwrap_or_default();

        // Thinking phase, then an answer that echoes the prompt.
        let thought = format!("The user asks: {}. Let me answer briefly.", clip(&prompt, 60));
        for word in thought.split_inclusive(' ') {
            if cancel.load(Ordering::Relaxed) {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(15));
            on_event(ChatEvent::Chunk {
                content: String::new(),
                reasoning: word.to_string(),
            });
        }

        let answer = format!(
            "This is a simulated reply from the demo backend (model `{}`). \
             You asked: \"{prompt}\". Run without --demo to talk to a real server.",
            req.model
        );
        for word in answer.split_inclusive(' ') {
            if cancel.load(Ordering::Relaxed) {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(20));
            on_event(ChatEvent::Chunk {
                content: word.to_string(),
                reasoning: String::new(),
            });
        }

        let prompt_tokens = (prompt.len() as u64) / 4 + 1;
        let completion_tokens = (answer.len() as u64) / 4 + 1;
        on_event(ChatEvent::Done(Some(super::Usage {
            prompt_tokens,
            completion_tokens,
            reasoning_tokens: (thought.len() as u64) / 4,
        })));
        Ok(true)
    }
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max).collect();
        format!("{cut}…")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{ChatMessage, Role};

    fn request() -> ChatRequest {
        ChatRequest {
            model: "qwen4".into(),
            messages: vec![ChatMessage::new(Role::User, "hello")],
            settings: Default::default(),
            stream: true,
        }
    }

    #[test]
    fn lists_and_toggles_models() {
        let mock = MockServer::new();
        assert!(mock.list_models().unwrap()[1].is_chat_capable());
        mock.unload_model("qwen4").unwrap();
        assert!(!mock.list_models().unwrap()[0].is_loaded());
        mock.load_model("qwen4", &LoadOptions::default()).unwrap();
        assert!(mock.list_models().unwrap()[0].loaded_context_length.is_some());
        assert!(mock.load_model("nope", &LoadOptions::default()).is_err());
    }

    #[test]
    fn load_honors_requested_context_length() {
        let mock = MockServer::new();
        // Within the model's max: applied as-is.
        mock.load_model("qwen3.8", &LoadOptions { context_length: Some(4096) })
            .unwrap();
        assert_eq!(mock.list_models().unwrap()[1].loaded_context_length, Some(4096));
        // Beyond the model's max: clamped down.
        mock.load_model("text-embedding-nomic-embed-text-v1.5", &LoadOptions { context_length: Some(999_999) })
            .unwrap();
        assert_eq!(mock.list_models().unwrap()[2].loaded_context_length, Some(2048));
    }

    #[test]
    fn streams_reasoning_then_content() {
        let mock = MockServer::new();
        let cancel = AtomicBool::new(false);
        let collected = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = std::sync::Arc::clone(&collected);
        let ok = mock
            .chat_stream(&request(), &cancel, &|e| {
                if let ChatEvent::Chunk { content, reasoning } = e {
                    sink.lock().unwrap().push((content, reasoning));
                }
            })
            .unwrap();
        assert!(ok);
        let chunks = collected.lock().unwrap();
        assert!(chunks.iter().any(|(_, r)| !r.is_empty()));
        assert!(chunks.iter().any(|(c, _)| !c.is_empty()));
    }

    #[test]
    fn cancel_stops_stream() {
        let mock = MockServer::new();
        let cancel = AtomicBool::new(true);
        let ok = mock.chat_stream(&request(), &cancel, &|_| {}).unwrap();
        assert!(!ok);
    }
}