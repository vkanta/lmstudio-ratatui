//! Live smoke test against a real server. Skipped unless `LMSTER_URL` is set,
//! e.g.:  LMSTER_URL=http://192.168.2.227:1234 cargo test --test live -- --ignored

use std::sync::atomic::AtomicBool;
use std::time::Duration;

use lmstudio_ratatui::api::{ChatEvent, ChatMessage, ChatRequest, LmStudioClient, LmsApi, Role};

fn client() -> Option<LmStudioClient> {
    let url = std::env::var("LMSTER_URL").ok()?;
    Some(LmStudioClient::new(&url, None).expect("valid URL"))
}

#[test]
#[ignore] // run explicitly with --ignored when LMSTER_URL is set
fn lists_models_from_live_server() {
    let Some(client) = client() else {
        eprintln!("LMSTER_URL not set — skipping");
        return;
    };
    let models = client.list_models().expect("list models");
    assert!(!models.is_empty(), "live server exposed no models");
    for m in &models {
        println!("model: {} (type={}, state={})", m.id, m.model_type, m.state);
    }
}

#[test]
#[ignore] // run explicitly with --ignored when LMSTER_URL is set
fn runs_one_token_completion() {
    let Some(client) = client() else {
        eprintln!("LMSTER_URL not set — skipping");
        return;
    };
    let models = client.list_models().expect("list models");
    let model = models
        .iter()
        .find(|m| m.is_chat_capable())
        .or_else(|| models.first())
        .expect("server has at least one model")
        .id
        .clone();

    let req = ChatRequest {
        model,
        messages: vec![ChatMessage::new(Role::User, "Say OK.")],
        settings: lmstudio_ratatui::api::GenerationSettings {
            max_tokens: 8,
            ..Default::default()
        },
        stream: true,
    };
    let output = std::sync::Arc::new(std::sync::Mutex::new((String::new(), String::new())));
    let sink = std::sync::Arc::clone(&output);
    let completed = with_timeout(Duration::from_secs(120), move || {
        client
            .chat_stream(&req, &AtomicBool::new(false), &|event| {
                if let ChatEvent::Chunk { content, reasoning } = event {
                    let mut slot = sink.lock().unwrap();
                    slot.0.push_str(&content);
                    slot.1.push_str(&reasoning);
                }
            })
            .expect("chat completion")
    });
    assert!(completed, "completion did not finish in time");
    let (content, reasoning) = output.lock().unwrap().clone();
    // Thinking models may spend the whole budget on reasoning; either is fine.
    assert!(
        !content.is_empty() || !reasoning.is_empty(),
        "server produced neither content nor reasoning"
    );
    println!("completion content: {content:?}");
    println!("completion reasoning ({} chars): …", reasoning.len());
}

/// Run `f` on a thread; Ok(false) if it outlives the deadline.
fn with_timeout<F: FnOnce() -> bool + Send + 'static>(deadline: Duration, f: F) -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(deadline).unwrap_or(false)
}