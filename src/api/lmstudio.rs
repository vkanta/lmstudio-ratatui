//! HTTP client for LM Studio-compatible servers.
//!
//! Endpoints (verified against the live target during design — see DESIGN.md §2):
//! - `GET  /api/v0/models`            rich model list (fallback: `GET /v1/models`)
//! - `POST /api/v1/models/load`       LM Studio v1 load route; body `{model, context_length?, ...}`
//! - `POST /api/v0/models/load`       older servers (no load-config support)
//! - `POST /api/v1/models/unload`     body `{instance_id}`
//! - `POST /v1/chat/completions`      OpenAI-compatible, SSE streaming with `reasoning_content`
//!
//! Quirk handled here: unknown endpoints answer HTTP 200 with an
//! `{"error": "..."}` body, so *every* response is scanned for that field.

use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};

use reqwest::blocking::Client;
use serde_json::Value;

use super::{ApiError, ChatEvent, ChatRequest, LmsApi, LoadOptions, ModelInfo, Usage};

pub struct LmStudioClient {
    http: Client,
    base: String,
    api_key: Option<String>,
}

impl LmStudioClient {
    /// `base_url` may omit the scheme; `http://` is prepended when missing.
    pub fn new(base_url: &str, api_key: Option<String>) -> Result<Self, ApiError> {
        let base = normalize_base(base_url)?;
        let http = Client::builder()
            .connect_timeout(std::time::Duration::from_secs(5))
            // No global read timeout: streaming responses stay open between tokens.
            .build()
            .map_err(|e| ApiError::Io(e.to_string()))?;
        Ok(LmStudioClient { http, base, api_key })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    fn send(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value, ApiError> {
        let mut req = self.http.request(method, self.url(path));
        if let Some(key) = &self.api_key {
            req = req.bearer_auth(key);
        }
        if let Some(body) = body {
            req = req.json(&body);
        }
        let resp = req.send()?;
        let status = resp.status();
        let text = resp.text()?;
        Self::decode(status.as_u16(), &text)
    }

    /// Parse a response body, treating the LM Studio "HTTP 200 + error field"
    /// quirk as an application error. The `error` field may be a plain string
    /// (v0 servers) or an object with a `message` (v1 API).
    fn decode(status: u16, text: &str) -> Result<Value, ApiError> {
        let value: Value = serde_json::from_str(text)
            .map_err(|e| ApiError::Parse(format!("HTTP {status}: {e}; body: {}", truncate(text))))?;
        if let Some(err) = extract_error_message(&value) {
            return Err(ApiError::Server(friendly_server_error(&err)));
        }
        if !(200..300).contains(&status) {
            return Err(ApiError::Server(format!(
                "HTTP {status}: {}",
                truncate(text)
            )));
        }
        Ok(value)
    }

    fn get_json(&self, path: &str) -> Result<Value, ApiError> {
        self.send(reqwest::Method::GET, path, None)
    }

    fn post_json(&self, path: &str, body: Value) -> Result<Value, ApiError> {
        self.send(reqwest::Method::POST, path, Some(body))
    }

    /// Extract `data[]` from a models-list payload into ModelInfo values.
    fn parse_model_list(value: Value) -> Vec<ModelInfo> {
        value
            .get("data")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| ModelInfo::from_openai_json(m.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Pull `usage` (incl. reasoning token details) out of a completion payload.
    fn parse_usage(value: &Value) -> Option<Usage> {
        let u = value.get("usage")?;
        Some(Usage {
            prompt_tokens: u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0),
            completion_tokens: u.get("completion_tokens").and_then(Value::as_u64).unwrap_or(0),
            reasoning_tokens: u
                .get("completion_tokens_details")
                .and_then(|d| d.get("reasoning_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0),
        })
    }

    /// Parse one SSE `data:` payload into a ChatEvent, if it carries anything.
    fn parse_sse_chunk(payload: &str) -> Result<Option<ChatEvent>, ApiError> {
        let value: Value = serde_json::from_str(payload)
            .map_err(|e| ApiError::Parse(format!("bad SSE chunk: {e}: {}", truncate(payload))))?;
        if let Some(err) = extract_error_message(&value) {
            return Err(ApiError::Server(friendly_server_error(&err)));
        }
        let choice = value
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|c| c.first());
        let delta = choice.and_then(|c| c.get("delta")).unwrap_or(&Value::Null);
        let content = delta
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let reasoning = delta
            .get("reasoning_content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if content.is_empty() && reasoning.is_empty() {
            // Might still be the final usage-only chunk.
            return Ok(Self::parse_usage(&value).map(|u| ChatEvent::Done(Some(u))));
        }
        Ok(Some(ChatEvent::Chunk { content, reasoning }))
    }

    fn build_chat_body(req: &ChatRequest) -> Value {
        let s = &req.settings;
        let messages: Vec<Value> = req
            .messages
            .iter()
            .map(|m| serde_json::json!({ "role": m.role.as_str(), "content": m.content }))
            .collect();
        serde_json::json!({
            "model": req.model,
            "messages": messages,
            "stream": req.stream,
            "temperature": s.temperature,
            "top_p": s.top_p,
            "top_k": s.top_k,
            "min_p": s.min_p,
            "repeat_penalty": s.repeat_penalty,
            "presence_penalty": s.presence_penalty,
            "frequency_penalty": s.frequency_penalty,
            "max_tokens": if s.max_tokens < 0 { serde_json::Value::Null } else { serde_json::json!(s.max_tokens) },
            "seed": if s.seed < 0 { serde_json::Value::Null } else { serde_json::json!(s.seed) },
        })
    }

    /// Try the v1 route first (supports load config), then fall back to the
    /// older v0 route; map "not exposed anywhere" to an actionable message.
    fn model_action(&self, id: &str, opts: Option<&LoadOptions>) -> Result<(), ApiError> {
        // Build candidate routes in priority order. Load carries config on v1
        // only (v0 bodies ignore unknown fields anyway, but keep it clean).
        let candidates: [(&str, Value); 2] = match opts {
            Some(o) => [
                ("/api/v1/models/load", o.to_body(id)),
                ("/api/v0/models/load", legacy_identifier_body(id)),
            ],
            None => [
                (
                    "/api/v1/models/unload",
                    serde_json::json!({ "instance_id": id }),
                ),
                ("/api/v0/models/unload", legacy_identifier_body(id)),
            ],
        };

        let mut last_err: Option<ApiError> = None;
        for (route, body) in candidates {
            match self.post_json(route, body.clone()) {
                Ok(_) => return Ok(()),
                Err(e) => {
                    // "Unexpected endpoint" means this server build lacks the
                    // route — try the next one. Anything else is a real failure.
                    let msg = e.to_string();
                    if msg.contains("does not expose") || msg.contains("Unexpected endpoint") {
                        last_err = Some(e);
                        continue;
                    }
                    return Err(e);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| ApiError::Server(
            "this server does not expose model load/unload".into(),
        )))
    }
}

fn legacy_identifier_body(id: &str) -> Value {
    serde_json::json!({
        "identifier": id,
        "id": id,
        "model_key": id,
    })
}

impl LmsApi for LmStudioClient {
    fn list_models(&self) -> Result<Vec<ModelInfo>, ApiError> {
        match self.get_json("/api/v0/models") {
            Ok(value) => Ok(Self::parse_model_list(value)),
            Err(e) => {
                // Fall back to the OpenAI-style listing (ids only, no state info).
                let fallback = self.get_json("/v1/models");
                match fallback {
                    Ok(value) => {
                        let mut models = Self::parse_model_list(value);
                        for m in &mut models {
                            if m.state.is_empty() {
                                m.state = "unknown".into();
                            }
                        }
                        Ok(models)
                    }
                    Err(_) => Err(e), // report the primary failure
                }
            }
        }
    }

    fn load_model(&self, id: &str, opts: &LoadOptions) -> Result<(), ApiError> {
        self.model_action(id, Some(opts))
    }

    fn unload_model(&self, id: &str) -> Result<(), ApiError> {
        self.model_action(id, None)
    }

    fn chat_stream(
        &self,
        req: &ChatRequest,
        cancel: &AtomicBool,
        on_event: &dyn Fn(ChatEvent),
    ) -> Result<bool, ApiError> {
        let body = Self::build_chat_body(req);
        let mut request = self
            .http
            .post(self.url("/v1/chat/completions"))
            .json(&body)
            .header(reqwest::header::ACCEPT, "text/event-stream");
        if let Some(key) = &self.api_key {
            request = request.bearer_auth(key);
        }

        if !req.stream {
            let resp = request.send()?;
            let status = resp.status();
            let text = resp.text()?;
            let value = Self::decode(status.as_u16(), &text)?;
            // Non-streaming: synthesize a single chunk + done.
            let choice = value
                .get("choices")
                .and_then(Value::as_array)
                .and_then(|c| c.first());
            let msg = choice.and_then(|c| c.get("message")).unwrap_or(&Value::Null);
            on_event(ChatEvent::Chunk {
                content: msg.get("content").and_then(Value::as_str).unwrap_or("").to_string(),
                reasoning: msg
                    .get("reasoning_content")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            });
            on_event(ChatEvent::Done(Self::parse_usage(&value)));
            return Ok(true);
        }

        let resp = request.send()?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text()?;
            return Err(Self::decode(status.as_u16(), &text).err().unwrap_or(ApiError::Server(format!("HTTP {status}"))));
        }

        let reader = BufReader::new(resp);
        let mut completed_usage: Option<Usage> = None;
        for line in reader.lines() {
            if cancel.load(Ordering::Relaxed) {
                return Ok(false);
            }
            let line = line.map_err(|e| ApiError::Io(e.to_string()))?;
            let Some(payload) = line.strip_prefix("data:").map(str::trim) else {
                continue; // comments / ping lines / event: fields
            };
            if payload.is_empty() {
                continue;
            }
            if payload == "[DONE]" {
                break;
            }
            match Self::parse_sse_chunk(payload)? {
                Some(ChatEvent::Done(u)) => {
                    if u.is_some() {
                        completed_usage = u;
                    }
                }
                Some(event) => on_event(event),
                None => {}
            }
        }
        on_event(ChatEvent::Done(completed_usage));
        Ok(true)
    }
}

fn normalize_base(base_url: &str) -> Result<String, ApiError> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(ApiError::Io("empty server URL".into()));
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    };
    // Cheap sanity check; reqwest will produce the real error on connect.
    if !with_scheme.starts_with("http://") && !with_scheme.starts_with("https://") {
        return Err(ApiError::Io(format!("unsupported URL: {base_url}")));
    }
    Ok(with_scheme)
}

/// Pull an error message out of a response body: the `error` field may be a
/// plain string (v0 quirk) or an object with a `message` (v1 API).
fn extract_error_message(value: &Value) -> Option<String> {
    let err = value.get("error")?;
    if let Some(s) = err.as_str() {
        return Some(s.to_string());
    }
    if let Some(obj) = err.as_object() {
        // Prefer the human message, fall back to type/code.
        for key in ["message", "type", "code"] {
            if let Some(v) = obj.get(key).and_then(Value::as_str) {
                return Some(v.to_string());
            }
        }
    }
    None
}

fn friendly_server_error(raw: &str) -> String {
    if raw.contains("Unexpected endpoint") {
        return "this server build does not expose that operation (remote model load/unload is unavailable on it)".into();
    }
    raw.to_string()
}

fn truncate(s: &str) -> String {
    const MAX: usize = 200;
    if s.len() <= MAX {
        s.to_string()
    } else {
        format!("{}…", &s[..MAX])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_base_urls() {
        assert_eq!(normalize_base("http://h:1/").unwrap(), "http://h:1");
        assert_eq!(normalize_base("h:1234").unwrap(), "http://h:1234");
        assert!(normalize_base("").is_err());
        assert!(normalize_base("ftp://x").is_err());
    }

    #[test]
    fn detects_error_field_in_200_body() {
        let err = LmStudioClient::decode(200, r#"{"error":"Unexpected endpoint or method."}"#)
            .unwrap_err();
        assert!(matches!(err, ApiError::Server(_)));
    }

    #[test]
    fn parses_sse_chunk_with_reasoning() {
        let chunk = r#"{"choices":[{"index":0,"delta":{"reasoning_content":"think"},"finish_reason":null}]}"#;
        match LmStudioClient::parse_sse_chunk(chunk).unwrap().unwrap() {
            ChatEvent::Chunk { content, reasoning } => {
                assert_eq!(content, "");
                assert_eq!(reasoning, "think");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn parses_usage_only_chunk() {
        let chunk = r#"{"usage":{"prompt_tokens":3,"completion_tokens":7,"completion_tokens_details":{"reasoning_tokens":2}}}"#;
        match LmStudioClient::parse_sse_chunk(chunk).unwrap().unwrap() {
            ChatEvent::Done(u) => {
                let u = u.unwrap();
                assert_eq!((u.prompt_tokens, u.completion_tokens, u.reasoning_tokens), (3, 7, 2));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn parses_rich_model_list() {
        let value: Value = serde_json::from_str(
            r#"{"data":[{"id":"qwen4","object":"model","type":"vlm","publisher":"p","arch":"a",
                "compatibility_type":"gguf","quantization":"Q4_K_XL","state":"loaded",
                "max_context_length":1048576,"loaded_context_length":262144,
                "capabilities":["tool_use"]}],"object":"list"}"#,
        )
        .unwrap();
        let models = LmStudioClient::parse_model_list(value);
        assert_eq!(models.len(), 1);
        let m = &models[0];
        assert_eq!(m.id, "qwen4");
        assert!(m.is_loaded());
        assert_eq!(m.loaded_context_length, Some(262144));
    }

    #[test]
    fn chat_body_omits_unlimited_fields() {
        let req = ChatRequest {
            model: "qwen4".into(),
            messages: vec![super::super::ChatMessage::new(
                super::super::Role::User,
                "hi",
            )],
            settings: Default::default(),
            stream: true,
        };
        let body = LmStudioClient::build_chat_body(&req);
        assert_eq!(body["model"], "qwen4");
        assert_eq!(body["messages"][0]["role"], "user");
        assert_eq!(body["temperature"], 0.8);
        assert!(body["max_tokens"].is_null());
        assert!(body["seed"].is_null());
    }

    #[test]
    fn friendly_error_message_for_missing_routes() {
        let msg = friendly_server_error("Unexpected endpoint or method. (POST /api/v0/models/load)");
        assert!(msg.contains("does not expose"));
    }
}