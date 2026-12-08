//! Integration tests for [`LmStudioClient`] against a hand-rolled HTTP fixture.
//!
//! The fake server reproduces the quirks observed on the real target:
//! - unknown endpoints answer **HTTP 200** with `{"error": "..."}` bodies,
//! - SSE deltas may carry only `reasoning_content` before real content,
//! - a final usage-only chunk precedes `[DONE]`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use lmstudio_ratatui::api::{ChatEvent, ChatMessage, ChatRequest, LmStudioClient, LmsApi, Role};

/// A minimal single-threaded HTTP/1.1 server for tests.
struct FakeServer {
    addr: String,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl FakeServer {
    fn start(routes: Routes) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_flag = std::sync::Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !stop_flag.load(std::sync::atomic::Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        // Blocking again for the duration of one request.
                        stream.set_nonblocking(false).ok();
                        handle_connection(stream, &routes);
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        FakeServer {
            addr,
            stop,
            handle: Some(handle),
        }
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.stop
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[derive(Clone, Default)]
struct Routes {
    /// path -> (status, content-type, body)
    responses: Vec<(&'static str, u16, &'static str, String)>,
    /// Captured request lines ("METHOD PATH"), shared with the test.
    seen: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

fn handle_connection(mut stream: TcpStream, routes: &Routes) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim().to_ascii_lowercase();
        if trimmed.is_empty() {
            break; // end of headers
        }
        if let Some(rest) = trimmed.strip_prefix("content-length:") {
            content_length = rest.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        let _ = reader.read_exact(&mut body);
    }

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("/").to_string();
    routes
        .seen
        .lock()
        .unwrap()
        .push(format!("{method} {path}"));

    let (status, ctype, body) = match routes.responses.iter().find(|(p, ..)| *p == path.as_str()) {
        Some((_, status, ctype, body)) => (*status, *ctype, body.clone()),
        None => (
            200,
            "application/json",
            format!(r#"{{"error":"Unexpected endpoint or method. ({method} {path})"}}"#),
        ),
    };

    let reason = if status == 200 { "OK" } else { "Error" };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn rich_models_body() -> String {
    r#"{"data":[
      {"id":"qwen4","object":"model","type":"vlm","publisher":"Qwen","arch":"qwen3",
       "compatibility_type":"gguf","quantization":"Q4_K_XL","state":"loaded",
       "max_context_length":1048576,"loaded_context_length":262144,
       "capabilities":["tool_use","vision"]},
      {"id":"text-embedding-nomic","object":"model","type":"embeddings",
       "publisher":"nomic","arch":"nomic-bert","compatibility_type":"gguf",
       "quantization":"F16","state":"not-loaded","max_context_length":2048,
       "loaded_context_length":null,"capabilities":[]}
    ],"object":"list"}"#
        .to_string()
}

fn sse_chat_body() -> String {
    // Reasoning-only deltas, then content deltas, then a usage chunk, then DONE.
    [
        r#"data: {"choices":[{"index":0,"delta":{"reasoning_content":"Let me"},"finish_reason":null}]}"#,
        "",
        r#"data: {"choices":[{"index":0,"delta":{"reasoning_content":" think…"},"finish_reason":null}]}"#,
        "",
        r#"data: {"choices":[{"index":0,"delta":{"content":"Hello"},"finish_reason":null}]}"#,
        "",
        r#"data: {"choices":[{"index":0,"delta":{"content":" world!"},"finish_reason":"stop"}]}"#,
        "",
        r#"data: {"usage":{"prompt_tokens":12,"completion_tokens":34,"completion_tokens_details":{"reasoning_tokens":9}}}"#,
        "",
        "data: [DONE]",
        "",
    ]
    .join("\n")
}

#[test]
fn lists_rich_models_and_falls_back_correctly() {
    let routes = Routes {
        responses: vec![("/api/v0/models", 200, "application/json", rich_models_body())],
        ..Default::default()
    };
    let server = FakeServer::start(routes.clone());
    let client = LmStudioClient::new(&server.url(), None).unwrap();

    let models = client.list_models().unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].id, "qwen4");
    assert!(models[0].is_loaded());
    assert!(models[0].is_chat_capable());
    assert!(!models[1].is_chat_capable()); // embeddings
    assert_eq!(models[0].loaded_context_length, Some(262144));

    assert!(routes
        .seen
        .lock()
        .unwrap()
        .contains(&"GET /api/v0/models".to_string()));
}

#[test]
fn falls_back_to_v1_models_when_api_v0_missing() {
    let routes = Routes {
        responses: vec![(
            "/v1/models",
            200,
            "application/json",
            r#"{"data":[{"id":"qwen4","object":"model"}],"object":"list"}"#.to_string(),
        )],
        ..Default::default()
    };
    let server = FakeServer::start(routes);
    let client = LmStudioClient::new(&server.url(), None).unwrap();

    let models = client.list_models().unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].state, "unknown"); // fallback marks state unknown
}

#[test]
fn streams_chat_with_reasoning_and_usage() {
    let routes = Routes {
        responses: vec![(
            "/v1/chat/completions",
            200,
            "text/event-stream",
            sse_chat_body(),
        )],
        ..Default::default()
    };
    let server = FakeServer::start(routes);
    let client = LmStudioClient::new(&server.url(), None).unwrap();

    let req = ChatRequest {
        model: "qwen4".into(),
        messages: vec![ChatMessage::new(Role::User, "hi")],
        settings: Default::default(),
        stream: true,
    };
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let reasoning = std::cell::RefCell::new(String::new());
    let content = std::cell::RefCell::new(String::new());
    let completed = client
        .chat_stream(&req, &cancel, &|event| match event {
            ChatEvent::Chunk { content: c, reasoning: r } => {
                content.borrow_mut().push_str(&c);
                reasoning.borrow_mut().push_str(&r);
            }
            ChatEvent::Done(_) => {}
        })
        .unwrap();

    assert!(completed);
    assert_eq!(*content.borrow(), "Hello world!");
    assert_eq!(*reasoning.borrow(), "Let me think…");
}

#[test]
fn detects_http_200_error_body_quirk() {
    // No routes registered: everything answers the error-body quirk.
    let server = FakeServer::start(Routes::default());
    let client = LmStudioClient::new(&server.url(), None).unwrap();

    let err = client.load_model("qwen4", &Default::default()).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("does not expose"), "unexpected message: {msg}");
}

#[test]
fn load_prefers_v1_route_with_context_length() {
    let routes = Routes {
        responses: vec![(
            "/api/v1/models/load",
            200,
            "application/json",
            r#"{"type":"llm","instance_id":"qwen3.8","load_time_seconds":1.2,"status":"loaded"}"#.to_string(),
        )],
        ..Default::default()
    };
    let server = FakeServer::start(routes.clone());
    let client = LmStudioClient::new(&server.url(), None).unwrap();

    client
        .load_model("qwen3.8", &lmstudio_ratatui::api::LoadOptions { context_length: Some(4096) })
        .unwrap();
    assert!(routes.seen.lock().unwrap().contains(&"POST /api/v1/models/load".to_string()));
    // v0 must NOT be tried once v1 succeeds.
    assert!(!routes.seen.lock().unwrap().iter().any(|r| r.contains("/api/v0/")));
}

#[test]
fn unload_falls_back_to_v0_when_v1_missing() {
    let routes = Routes {
        responses: vec![(
            "/api/v0/models/unload",
            200,
            "application/json",
            "{}".to_string(),
        )],
        ..Default::default()
    };
    let server = FakeServer::start(routes.clone());
    let client = LmStudioClient::new(&server.url(), None).unwrap();

    client.unload_model("qwen4").unwrap();
    let seen = routes.seen.lock().unwrap().clone();
    assert!(seen.contains(&"POST /api/v1/models/unload".to_string()));
    assert!(seen.contains(&"POST /api/v0/models/unload".to_string()));
}

#[test]
fn real_server_error_is_not_retried_on_fallback() {
    // v1 exists but rejects the request (e.g. missing field): that error must
    // surface directly instead of being masked by a v0 attempt.
    let routes = Routes {
        responses: vec![(
            "/api/v1/models/unload",
            200,
            "application/json",
            r#"{"error":{"message":"Missing required field 'instance_id'","type":"invalid_request"}}"#
                .to_string(),
        )],
        ..Default::default()
    };
    let server = FakeServer::start(routes.clone());
    let client = LmStudioClient::new(&server.url(), None).unwrap();

    let err = client.unload_model("qwen4").unwrap_err();
    assert!(err.to_string().contains("Missing required field"), "{err}");
    // Only the v1 route was tried.
    assert!(!routes.seen.lock().unwrap().iter().any(|r| r.contains("/api/v0/")));
}

#[test]
fn cancellation_stops_stream_early() {
    // Server sends an endless stream; the client must stop when cancel flips.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let handle = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            // Drain request headers/body quickly, then stream forever.
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                    break;
                }
            }
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
            );
            for i in 0.. {
                let chunk = format!(
                    "data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"tok{i} \"}},\"finish_reason\":null}}]}}\n\n"
                );
                if stream
                    .write_all(format!("{:x}\r\n{}\r\n", chunk.len(), chunk).as_bytes())
                    .is_err()
                {
                    break;
                }
                let _ = stream.flush();
                thread::sleep(Duration::from_millis(20));
            }
        }
    });

    let client = LmStudioClient::new(&format!("http://{addr}"), None).unwrap();
    let req = ChatRequest {
        model: "qwen4".into(),
        messages: vec![ChatMessage::new(Role::User, "go")],
        settings: Default::default(),
        stream: true,
    };
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let count = std::cell::Cell::new(0u32);
    // Flip the flag from another thread shortly after streaming starts.
    let cancel_ref = std::sync::Arc::clone(&cancel);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        cancel_ref.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    let completed = client
        .chat_stream(&req, &cancel, &|_| {
            count.set(count.get() + 1);
        })
        .unwrap();

    assert!(!completed, "cancelled stream must report not-completed");
    assert!(count.get() > 0, "should have received some chunks");
    let _ = handle.join();
}

/// Helper used by live tests: wait for a channel message with timeout.
#[allow(dead_code)]
fn recv_timeout<T>(rx: &Receiver<T>, timeout: Duration) -> Result<T, RecvTimeoutError> {
    rx.recv_timeout(timeout)
}