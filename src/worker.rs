//! Background API thread: owns the backend, polls server state and executes
//! commands. The UI thread never touches the network.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::api::{ChatRequest, LmsApi, LoadOptions, ModelInfo, Usage};

/// UI → worker.
#[derive(Debug)]
pub enum Command {
    /// Fetch the model list now (in addition to periodic polling).
    Refresh,
    Chat(ChatRequest),
    /// Abort the in-flight generation (if any).
    Cancel,
    LoadModel { id: String, opts: LoadOptions },
    UnloadModel(String),
    Shutdown,
}

/// Worker → UI.
#[derive(Debug)]
pub enum Event {
    Models(Vec<ModelInfo>),
    /// Server reachable again (cleared error state).
    ConnOk,
    ConnErr(String),
    /// Transient toast text.
    Notice(String),
    /// A generation started; UI should open the streaming buffer.
    GenStarted,
    Chunk { content: String, reasoning: String },
    /// Generation finished (completed or cancelled). `elapsed` covers the stream.
    ChatDone {
        usage: Option<Usage>,
        elapsed: Duration,
        cancelled: bool,
    },
    ChatFail(String),
}

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const RECV_TICK: Duration = Duration::from_millis(100);

/// Spawn the worker thread. Returns handles for sending commands, receiving events
/// and joining the thread on shutdown.
pub fn spawn(backend: Arc<dyn LmsApi>) -> (Sender<Command>, Receiver<Event>, std::thread::JoinHandle<()>) {
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let (ev_tx, ev_rx) = mpsc::channel();
    let handle = std::thread::Builder::new()
        .name("lmstudio-ratatui-api".into())
        .spawn(move || run(backend, cmd_rx, ev_tx))
        .expect("spawn api thread");
    (cmd_tx, ev_rx, handle)
}

fn run(backend: Arc<dyn LmsApi>, cmd_rx: Receiver<Command>, ev_tx: Sender<Event>) {
    let cancel: Arc<AtomicBool> = Arc::new(AtomicBool::new(false));
    let mut last_poll = Instant::now() - POLL_INTERVAL; // poll immediately on start

    loop {
        // Drain all pending commands first (non-blocking), then wait a tick.
        match cmd_rx.recv_timeout(RECV_TICK) {
            Ok(Command::Shutdown) => return,
            Ok(cmd) => {
                if handle_command(&cmd, &backend, &ev_tx, &cancel) {
                    return; // Shutdown handled
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
        if last_poll.elapsed() >= POLL_INTERVAL {
            refresh(&backend, &ev_tx);
            last_poll = Instant::now();
        }
    }
}

/// Returns true when the worker should exit.
fn handle_command(
    cmd: &Command,
    backend: &Arc<dyn LmsApi>,
    ev_tx: &Sender<Event>,
    cancel: &Arc<AtomicBool>,
) -> bool {
    match cmd {
        Command::Shutdown => return true,
        Command::Refresh => refresh(backend, ev_tx),
        Command::Cancel => {
            if cancel.swap(true, Ordering::Relaxed) {
                let _ = ev_tx.send(Event::Notice("cancellation already in progress…".into()));
            } else {
                let _ = ev_tx.send(Event::Notice("cancelling generation…".into()));
            }
        }
        Command::LoadModel { id, opts } => {
            let result = backend.load_model(id, opts);
            match result {
                Ok(()) => {
                    let _ = ev_tx.send(Event::Notice(format!("loaded {id}")));
                    refresh(backend, ev_tx);
                }
                Err(e) => {
                    let _ = ev_tx.send(Event::ChatFail(format!("load {id}: {e}")));
                }
            }
        }
        Command::UnloadModel(id) => {
            let result = backend.unload_model(id);
            match result {
                Ok(()) => {
                    let _ = ev_tx.send(Event::Notice(format!("unloaded {id}")));
                    refresh(backend, ev_tx);
                }
                Err(e) => {
                    let _ = ev_tx.send(Event::ChatFail(format!("unload {id}: {e}")));
                }
            }
        }
        Command::Chat(req) => {
            cancel.store(false, Ordering::Relaxed);
            let _ = ev_tx.send(Event::GenStarted);
            let started = Instant::now();
            let tx = ev_tx.clone();
            // Backend callbacks are `Fn` (shared), so capture usage via Cell.
            let usage_slot: std::cell::Cell<Option<Usage>> = std::cell::Cell::new(None);
            let slot_for_cb = &usage_slot;
            let result = backend.chat_stream(req, cancel, &|event| {
                use crate::api::ChatEvent;
                match event {
                    ChatEvent::Chunk { content, reasoning } => {
                        let _ = tx.send(Event::Chunk { content, reasoning });
                    }
                    ChatEvent::Done(u) => slot_for_cb.set(u),
                }
            });
            match result {
                Ok(completed) => {
                    let _ = ev_tx.send(Event::ChatDone {
                        usage: usage_slot.get(),
                        elapsed: started.elapsed(),
                        cancelled: !completed,
                    });
                    refresh(backend, ev_tx);
                }
                Err(e) => {
                    let _ = ev_tx.send(Event::ChatFail(e.to_string()));
                }
            }
        }
    }
    false
}

fn refresh(backend: &Arc<dyn LmsApi>, ev_tx: &Sender<Event>) {
    match backend.list_models() {
        Ok(models) => {
            let _ = ev_tx.send(Event::ConnOk);
            let _ = ev_tx.send(Event::Models(models));
        }
        Err(e) => {
            let _ = ev_tx.send(Event::ConnErr(e.to_string()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{ChatMessage, MockServer, Role};

    fn collect(rx: &Receiver<Event>, timeout: Duration) -> Vec<Event> {
        let mut events = Vec::new();
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(e) => {
                    let done = matches!(e, Event::ChatDone { .. } | Event::ChatFail(_));
                    events.push(e);
                    if done {
                        break;
                    }
                }
                Err(_) => continue,
            }
        }
        events
    }

    #[test]
    fn worker_streams_chat_and_reports_done() {
        let (tx, rx, _join) = spawn(Arc::new(MockServer::new()));
        tx.send(Command::Chat(ChatRequest {
            model: "qwen4".into(),
            messages: vec![ChatMessage::new(Role::User, "hi")],
            settings: Default::default(),
            stream: true,
        }))
        .unwrap();
        let events = collect(&rx, Duration::from_secs(10));
        assert!(events.iter().any(|e| matches!(e, Event::GenStarted)));
        assert!(events.iter().any(|e| matches!(e, Event::Chunk { .. })));
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::ChatDone { cancelled: false, .. })));
        tx.send(Command::Shutdown).unwrap();
    }

    #[test]
    fn worker_reports_models_and_notices_for_load() {
        let (tx, rx, _join) = spawn(Arc::new(MockServer::new()));
        tx.send(Command::Refresh).unwrap();
        tx.send(Command::LoadModel { id: "qwen3.8".into(), opts: Default::default() }).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_models = false;
        let mut saw_notice = false;
        while Instant::now() < deadline && !(saw_models && saw_notice) {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(ev) => {
                    if let Event::Models(m) = &ev { saw_models = !m.is_empty(); }
                    if let Event::Notice(n) = &ev { saw_notice = n.contains("qwen3.8"); }
                }
                Err(_) => continue,
            }
        }
        assert!(saw_models && saw_notice);
        tx.send(Command::Shutdown).unwrap();
    }
}