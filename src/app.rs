//! Application state machine: views, modals, chat transcript, input editing and
//! key/event handling. All mutating behavior lives here so it can be unit-tested
//! without a terminal; rendering is a pure function of `&App` in `ui/`.

use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyModifiers};

use crate::api::{ChatMessage, ChatRequest, GenerationSettings, ModelInfo, Role, Usage};
use crate::config::Config;
use crate::params::{ParamField, FIELDS};
use crate::worker::{Command, Event};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Models,
    Chat,
    Params,
}

impl View {
    pub fn title(self) -> &'static str {
        match self {
            View::Models => "Models",
            View::Chat => "Chat",
            View::Params => "Parameters",
        }
    }

    fn next(self) -> View {
        match self {
            View::Models => View::Chat,
            View::Chat => View::Params,
            View::Params => View::Models,
        }
    }

    fn prev(self) -> View {
        match self {
            View::Models => View::Params,
            View::Chat => View::Models,
            View::Params => View::Chat,
        }
    }
}

#[derive(Clone, Debug)]
pub enum Modal {
    None,
    Help,
    /// Text input for a model id/path to load.
    LoadModel { input: String },
    UnloadConfirm { target: String },
    /// Numeric edit of one parameter field.
    ParamEdit { field: ParamField, input: String },
}

#[derive(Default)]
pub struct ChatState {
    pub messages: Vec<ChatMessage>,
    /// Live buffers for the assistant response being streamed.
    pub stream_content: String,
    pub stream_reasoning: String,
    /// Lines scrolled up from the bottom; 0 = follow the newest output.
    pub scroll_up: usize,
    pub input: String,
    /// Byte offset into `input`, always on a char boundary.
    pub cursor: usize,
    pub history: Vec<String>,
    pub hist_idx: Option<usize>,
}

pub struct App {
    pub view: View,
    pub modal: Modal,
    pub models: Vec<ModelInfo>,
    pub selected_model: usize,
    /// Model used for chat; falls back to the first loaded chat-capable model.
    pub active_model: Option<String>,
    pub conn_error: Option<String>,
    pub notice: Option<(String, Instant)>,
    /// Live parameter values (Params view edits these; sent with each request).
    pub settings: GenerationSettings,
    /// Baseline loaded from / saved to the config file (for dirty markers).
    pub saved_settings: GenerationSettings,
    pub chat: ChatState,
    pub last_usage: Option<Usage>,
    /// Tokens/second of the most recent completed generation (completion tokens).
    pub last_rate: Option<f64>,
    pub param_selected: usize,
    /// True between GenStarted and ChatDone/ChatFail.
    pub generating: bool,
    pub should_quit: bool,
    pub base_url: String,
    pub demo_mode: bool,
    pub config_path: PathBuf,
    cmd_tx: Sender<Command>,
}

/// How long a toast stays visible.
const NOTICE_TTL: Duration = Duration::from_secs(4);

impl App {
    pub fn new(cmd_tx: Sender<Command>, config: &Config, base_url_display: String, demo_mode: bool, config_path: PathBuf) -> Self {
        App {
            view: View::Models,
            modal: Modal::None,
            models: Vec::new(),
            selected_model: 0,
            active_model: None,
            conn_error: None,
            notice: None,
            settings: config.settings,
            saved_settings: config.settings,
            chat: ChatState::default(),
            last_usage: None,
            last_rate: None,
            param_selected: 0,
            generating: false,
            should_quit: false,
            base_url: base_url_display,
            demo_mode,
            config_path,
            cmd_tx,
        }
    }

    // ---- model helpers -------------------------------------------------

    pub fn selected_model_info(&self) -> Option<&ModelInfo> {
        self.models.get(self.selected_model)
    }

    /// Models that can serve chat right now (loaded or of unknown state).
    pub fn chat_capable_models(&self) -> Vec<&ModelInfo> {
        self.models
            .iter()
            .filter(|m| m.is_chat_capable() && m.state != "not-loaded")
            .collect()
    }

    /// Resolve the model to use for chat: explicit choice if still valid,
    /// otherwise the first available chat-capable model.
    pub fn resolve_active_model(&self) -> Option<String> {
        let candidates = self.chat_capable_models();
        if let Some(active) = &self.active_model {
            if candidates.iter().any(|m| m.id == *active) {
                return Some(active.clone());
            }
        }
        candidates.first().map(|m| m.id.clone())
    }

    pub fn settings_dirty(&self) -> bool {
        self.settings != self.saved_settings
    }

    pub fn push_notice(&mut self, msg: impl Into<String>) {
        self.notice = Some((msg.into(), Instant::now()));
    }

    // ---- chat input editing (unicode-safe byte cursor) ------------------

    pub fn input_insert(&mut self, c: char) {
        self.chat.input.insert(self.chat.cursor, c);
        self.chat.cursor += c.len_utf8();
        self.chat.hist_idx = None;
    }

    pub fn input_newline(&mut self) {
        self.input_insert('\n');
    }

    pub fn input_backspace(&mut self) {
        if self.chat.cursor == 0 {
            return;
        }
        let prev = self
            .chat
            .input[..self.chat.cursor]
            .char_indices()
            .last()
            .map(|(i, _)| i)
            .unwrap_or(0);
        self.chat.input.drain(prev..self.chat.cursor);
        self.chat.cursor = prev;
    }

    pub fn input_delete(&mut self) {
        if self.chat.cursor >= self.chat.input.len() {
            return;
        }
        let next = self.chat.input[self.chat.cursor..]
            .char_indices()
            .nth(1)
            .map(|(i, _)| self.chat.cursor + i)
            .unwrap_or(self.chat.input.len());
        self.chat.input.drain(self.chat.cursor..next);
    }

    pub fn input_move_left(&mut self) {
        if self.chat.cursor == 0 {
            return;
        }
        self.chat.cursor = self
            .chat
            .input[..self.chat.cursor]
            .char_indices()
            .last()
            .map(|(i, _)| i)
            .unwrap_or(0);
    }

    pub fn input_move_right(&mut self) {
        if self.chat.cursor >= self.chat.input.len() {
            return;
        }
        let c = self.chat.input[self.chat.cursor..].chars().next().unwrap();
        self.chat.cursor += c.len_utf8();
    }

    pub fn input_home(&mut self) {
        self.chat.cursor = 0;
    }

    pub fn input_end(&mut self) {
        self.chat.cursor = self.chat.input.len();
    }

    fn history_prev(&mut self) {
        if self.chat.history.is_empty() {
            return;
        }
        let idx = match self.chat.hist_idx {
            None => self.chat.history.len() - 1,
            Some(0) => return,
            Some(i) => i - 1,
        };
        self.chat.hist_idx = Some(idx);
        self.set_input(self.chat.history[idx].clone());
    }

    fn history_next(&mut self) {
        let Some(idx) = self.chat.hist_idx else { return };
        if idx + 1 < self.chat.history.len() {
            self.chat.hist_idx = Some(idx + 1);
            self.set_input(self.chat.history[idx + 1].clone());
        } else {
            self.chat.hist_idx = None;
            self.set_input(String::new());
        }
    }

    fn set_input(&mut self, text: String) {
        self.chat.input = text;
        self.chat.cursor = self.chat.input.len();
    }

    // ---- actions ---------------------------------------------------------

    pub fn send_chat(&mut self) {
        let text = self.chat.input.trim().to_string();
        if text.is_empty() || self.generating {
            return;
        }
        let Some(model) = self.resolve_active_model() else {
            self.push_notice("no loaded chat model — load one in the Models view (l)");
            return;
        };
        // Persist history.
        if !self.chat.history.last().map(|h| h == &text).unwrap_or(false) {
            self.chat.history.push(text.clone());
        }
        self.chat.hist_idx = None;

        let messages: Vec<ChatMessage> = self
            .chat
            .messages
            .iter()
            .cloned()
            .chain(std::iter::once(ChatMessage::new(Role::User, text.clone())))
            .collect();
        self.chat.messages.push(ChatMessage::new(Role::User, text));

        let req = ChatRequest {
            model,
            messages,
            settings: self.settings,
            stream: true,
        };
        // If the channel is gone (shutdown race) this simply no-ops.
        let _ = self.cmd_tx.send(Command::Chat(req));
        self.set_input(String::new());
        self.chat.scroll_up = 0;
    }

    /// Whether a chat stream is in flight.
    pub fn chat_streaming(&self) -> bool {
        self.generating
    }

    // ---- key handling ----------------------------------------------------

    pub fn handle_key(&mut self, key: crossterm::event::KeyEvent) {
        use KeyModifiers as M;
        // Ignore key releases (some terminals emit them).
        if matches!(key.kind, crossterm::event::KeyEventKind::Release) {
            return;
        }
        let ctrl = key.modifiers.contains(M::CONTROL);
        let alt = key.modifiers.contains(M::ALT);

        // Ctrl+C: cancel generation, else quit (works from any modal).
        if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C')) {
            if self.chat_streaming() {
                let _ = self.cmd_tx.send(Command::Cancel);
                self.push_notice("cancelling generation…");
            } else {
                self.should_quit = true;
            }
            return;
        }
        // Ctrl+S: persist config from anywhere.
        if ctrl && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S')) {
            self.save_config();
            return;
        }

        // Modal key routing.
        if !matches!(self.modal, Modal::None) {
            self.handle_modal_key(key);
            return;
        }

        match key.code {
            KeyCode::Esc => {
                if self.chat_streaming() {
                    let _ = self.cmd_tx.send(Command::Cancel);
                    self.push_notice("cancelling generation…");
                } else if !self.chat.input.is_empty() {
                    self.set_input(String::new());
                }
                return;
            }
            KeyCode::Char('?') => {
                self.modal = Modal::Help;
                return;
            }
            KeyCode::Char('1') => { self.view = View::Models; return; }
            KeyCode::Char('2') => { self.view = View::Chat; return; }
            KeyCode::Char('3') => { self.view = View::Params; return; }
            KeyCode::Tab => { let v = self.view.next(); self.view = v; return; }
            KeyCode::BackTab => { let v = self.view.prev(); self.view = v; return; }
            _ => {}
        }

        match self.view {
            View::Models => self.handle_models_key(key),
            View::Chat => self.handle_chat_key(key, ctrl, alt),
            View::Params => self.handle_params_key(key),
        }
    }

    fn handle_modal_key(&mut self, key: crossterm::event::KeyEvent) {
        let modal = std::mem::replace(&mut self.modal, Modal::None);
        match modal {
            Modal::Help => {
                if matches!(key.code, KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q')) {
                    // closed
                } else {
                    self.modal = Modal::Help; // swallow other keys
                }
            }
            Modal::LoadModel { mut input } => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    let id = input.trim().to_string();
                    if !id.is_empty() {
                        let _ = self.cmd_tx.send(Command::LoadModel(id.clone()));
                        self.push_notice(format!("loading {id}…"));
                    }
                }
                KeyCode::Backspace => { input.pop(); }
                KeyCode::Char(c) => input.push(c),
                _ => {}
            },
            Modal::UnloadConfirm { target } => match key.code {
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {}
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                    let _ = self.cmd_tx.send(Command::UnloadModel(target.clone()));
                    self.push_notice(format!("unloading {target}…"));
                }
                _ => {}
            },
            Modal::ParamEdit { field, mut input } => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    if let Some(value) = ParamField::parse(&input) {
                        field.set(&mut self.settings, value);
                    } else if !input.trim().is_empty() {
                        self.push_notice(format!("invalid number: {}", input.trim()));
                    }
                }
                KeyCode::Backspace => { input.pop(); }
                KeyCode::Char(c) if c == '-' || c == '.' || c.is_ascii_digit() => input.push(c),
                _ => {}
            },
            Modal::None => {}
        }
        // LoadModel/ParamEdit keep their buffers only while open; dropping is fine.
    }

    fn handle_models_key(&mut self, key: crossterm::event::KeyEvent) {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                self.selected_model = self.selected_model.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.selected_model + 1 < self.models.len() {
                    self.selected_model += 1;
                }
            }
            KeyCode::Home => self.selected_model = 0,
            KeyCode::End => {
                if !self.models.is_empty() {
                    self.selected_model = self.models.len() - 1;
                }
            }
            KeyCode::Char('r') => {
                let _ = self.cmd_tx.send(Command::Refresh);
                self.push_notice("refreshing…");
            }
            KeyCode::Enter => {
                if let Some(m) = self.selected_model_info() {
                    if m.can_serve_chat() {
                        let id = m.id.clone();
                        self.active_model = Some(id.clone());
                        self.push_notice(format!("{id} is now the chat model"));
                    } else {
                        self.push_notice(format!("{} cannot serve chat", m.id));
                    }
                }
            }
            KeyCode::Char('l') => {
                self.modal = Modal::LoadModel { input: String::new() };
            }
            KeyCode::Char('u') => {
                if let Some(m) = self.selected_model_info().filter(|m| m.is_loaded()) {
                    self.modal = Modal::UnloadConfirm { target: m.id.clone() };
                } else {
                    self.push_notice("selected model is not loaded");
                }
            }
            _ => {}
        }
    }

    fn handle_chat_key(&mut self, key: crossterm::event::KeyEvent, ctrl: bool, alt: bool) {
        match key.code {
            // Send / newline.
            KeyCode::Enter if !alt && !ctrl => self.send_chat(),
            KeyCode::Enter if alt => self.input_newline(),
            KeyCode::Char('j') if ctrl => self.input_newline(),
            KeyCode::Char(c) if !ctrl && !alt => self.input_insert(c),
            KeyCode::Backspace => self.input_backspace(),
            KeyCode::Delete => self.input_delete(),
            KeyCode::Left => self.input_move_left(),
            KeyCode::Right => self.input_move_right(),
            KeyCode::Home => self.input_home(),
            KeyCode::End => self.input_end(),
            KeyCode::Up if alt => self.history_prev(),
            KeyCode::Down if alt => self.history_next(),
            KeyCode::PageUp => self.chat.scroll_up = self.chat.scroll_up.saturating_add(10),
            KeyCode::PageDown => self.chat.scroll_up = self.chat.scroll_up.saturating_sub(10),
            _ => {}
        }
    }

    fn handle_params_key(&mut self, key: crossterm::event::KeyEvent) {
        let shift = key.modifiers.contains(crossterm::event::KeyModifiers::SHIFT);
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                self.param_selected = self.param_selected.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.param_selected + 1 < FIELDS.len() {
                    self.param_selected += 1;
                }
            }
            KeyCode::Left | KeyCode::Char('h') => {
                let f = FIELDS[self.param_selected];
                f.adjust(&mut self.settings, -1.0, shift);
            }
            KeyCode::Right | KeyCode::Char('l') => {
                let f = FIELDS[self.param_selected];
                f.adjust(&mut self.settings, 1.0, shift);
            }
            KeyCode::Enter => {
                let field = FIELDS[self.param_selected];
                self.modal = Modal::ParamEdit {
                    field,
                    input: String::new(),
                };
            }
            KeyCode::Char('d') => {
                let f = FIELDS[self.param_selected];
                let default = f.default_value();
                f.set(&mut self.settings, default);
                self.push_notice(format!("{} reset to {}", f.label(), f.format(default)));
            }
            KeyCode::Char('s') => self.save_config(),
            _ => {}
        }
    }

    fn save_config(&mut self) {
        let cfg = Config {
            base_url: self.base_url.clone(),
            settings: self.settings,
            ..Default::default()
        };
        match cfg.save_to(&self.config_path) {
            Ok(()) => {
                self.saved_settings = self.settings;
                self.push_notice(format!("saved defaults to {}", self.config_path.display()));
            }
            Err(e) => self.push_notice(format!("could not save config: {e}")),
        }
    }

    // ---- event application -----------------------------------------------

    pub fn apply_event(&mut self, ev: Event) {
        match ev {
            Event::Models(models) => {
                let prev_active = self.active_model.clone();
                self.models = models;
                if self.selected_model >= self.models.len() {
                    self.selected_model = self.models.len().saturating_sub(1);
                }
                // Keep an explicit choice only while it remains chat-capable.
                let still_valid = prev_active.as_ref().map(|a| {
                    self.chat_capable_models().iter().any(|m| &m.id == a)
                });
                if still_valid != Some(true) {
                    self.active_model = self.resolve_active_model();
                }
            }
            Event::ConnOk => self.conn_error = None,
            Event::ConnErr(msg) => self.conn_error = Some(msg),
            Event::Notice(msg) => self.push_notice(msg),
            Event::GenStarted => {
                self.chat.stream_content.clear();
                self.chat.stream_reasoning.clear();
                self.generating = true;
                self.chat.scroll_up = 0;
            }
            Event::Chunk { content, reasoning } => {
                self.chat.stream_content.push_str(&content);
                self.chat.stream_reasoning.push_str(&reasoning);
            }
            Event::ChatDone { usage, cancelled, elapsed } => {
                let content = std::mem::take(&mut self.chat.stream_content);
                let reasoning = std::mem::take(&mut self.chat.stream_reasoning);
                self.generating = false;
                if !content.is_empty() || !reasoning.is_empty() || cancelled {
                    let mut msg = ChatMessage::new(Role::Assistant, content);
                    msg.reasoning = reasoning;
                    if cancelled && msg.content.is_empty() {
                        msg.content = "(cancelled)".into();
                    }
                    self.chat.messages.push(msg);
                }
                if let Some(u) = usage {
                    let secs = elapsed.as_secs_f64();
                    if secs > 0.0 && u.completion_tokens > 0 {
                        self.last_rate = Some(u.completion_tokens as f64 / secs);
                    }
                    self.last_usage = Some(u);
                }
                if cancelled {
                    self.push_notice("generation cancelled");
                }
            }
            Event::ChatFail(msg) => {
                self.generating = false;
                // Keep any partial output, marked as failed.
                let content = std::mem::take(&mut self.chat.stream_content);
                let reasoning = std::mem::take(&mut self.chat.stream_reasoning);
                if !content.is_empty() || !reasoning.is_empty() {
                    let mut m = ChatMessage::new(Role::Assistant, content);
                    m.reasoning = reasoning;
                    self.chat.messages.push(m);
                }
                self.push_notice(msg);
            }
        }
    }

    /// Expire stale toasts (called once per frame).
    pub fn tick(&mut self) {
        if let Some((_, at)) = &self.notice {
            if at.elapsed() > NOTICE_TTL {
                self.notice = None;
            }
        }
    }
}

impl ModelInfo {
    /// Chat availability accounting for servers that only expose `/v1/models`
    /// (state "unknown" is treated as usable).
    pub fn can_serve_chat(&self) -> bool {
        self.is_chat_capable() && self.state != "not-loaded"
    }
}