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
    /// Two-line text input: model id/path + optional context length.
    LoadModel {
        input: String,
        ctx_input: String,
        /// true while editing the context-length line.
        edit_ctx: bool,
    },
    UnloadConfirm { target: String },
    /// Numeric edit of one parameter field.
    ParamEdit { field: ParamField, input: String },
}

impl Modal {
    fn edit_ctx(&self) -> bool {
        matches!(self, Modal::LoadModel { edit_ctx: true, .. })
    }
    /// (id, ctx) buffers of the load modal; empty otherwise.
    fn submit_parts(&self) -> (&str, &str) {
        match self {
            Modal::LoadModel { input, ctx_input, .. } => (input, ctx_input),
            _ => ("", ""),
        }
    }
    fn set_edit_ctx(&mut self, v: bool) {
        if let Modal::LoadModel { edit_ctx, .. } = self {
            *edit_ctx = v;
        }
    }
    fn push_active(&mut self, c: char) {
        if let Modal::LoadModel { input, ctx_input, edit_ctx } = self {
            if *edit_ctx {
                ctx_input.push(c);
            } else {
                input.push(c);
            }
        }
    }
    fn pop_active(&mut self) {
        if let Modal::LoadModel { input, ctx_input, edit_ctx } = self {
            if *edit_ctx {
                ctx_input.pop();
            } else {
                input.pop();
            }
        }
    }
}

/// Parse a context-length entry; empty/whitespace means "server default".
fn parse_ctx(s: &str) -> Option<u64> {
    if s.is_empty() {
        None
    } else {
        s.parse::<u64>().ok().filter(|v| *v > 0)
    }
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
    /// Per-model generation parameter profiles (persisted in config).
    pub model_profiles: std::collections::BTreeMap<String, GenerationSettings>,
    /// Per-model load options remembered from the last load request.
    pub load_configs: std::collections::BTreeMap<String, crate::api::LoadOptions>,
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
            model_profiles: config.model_profiles.clone(),
            load_configs: config.load_configs.clone(),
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
        // The load modal edits its buffers in place; other modals are taken out.
        if matches!(self.modal, Modal::LoadModel { .. }) {
            let mut load = std::mem::replace(&mut self.modal, Modal::None);
            // Whether to keep the modal open after handling this key.
            let mut keep = true;
            match key.code {
                KeyCode::Esc => keep = false,
                KeyCode::Tab | KeyCode::Down if !load.edit_ctx() => load.set_edit_ctx(true),
                KeyCode::BackTab | KeyCode::Up if load.edit_ctx() => load.set_edit_ctx(false),
                KeyCode::Enter => {
                    keep = false;
                    let (id, ctx) = load.submit_parts();
                    let id = id.trim().to_string();
                    if !id.is_empty() {
                        let ctx_raw = ctx.trim();
                        let parsed = parse_ctx(ctx_raw);
                        if !ctx_raw.is_empty() && parsed.is_none() {
                            self.push_notice(format!("ignoring invalid context length: {ctx_raw}"));
                        }
                        let opts = crate::api::LoadOptions { context_length: parsed };
                        // Remember for next time; persisted by save_config.
                        if opts.context_length.is_some() {
                            self.load_configs.insert(id.clone(), opts);
                        }
                        let _ = self.cmd_tx.send(Command::LoadModel { id: id.clone(), opts });
                        match parsed {
                            Some(c) => self.push_notice(format!("loading {id} with context length {c}\u{2026}")),
                            None => self.push_notice(format!("loading {id}\u{2026}")),
                        }
                    }
                }
                KeyCode::Backspace => load.pop_active(),
                // Non-digits are swallowed on the context line (modal stays open).
                KeyCode::Char(c) if !load.edit_ctx() || c.is_ascii_digit() => load.push_active(c),
                _ => {}
            }
            if keep {
                self.modal = load;
            }
            return;
        }

        let modal = std::mem::replace(&mut self.modal, Modal::None);
        match modal {
            // Handled above (in-place editing); unreachable here.
            Modal::LoadModel { .. } => {}
            Modal::Help => {
                if matches!(key.code, KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q')) {
                    // closed
                } else {
                    self.modal = Modal::Help; // swallow other keys
                }
            }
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
                        // Apply the model's saved parameter profile, if any.
                        match self.model_profiles.get(&id) {
                            Some(profile) => {
                                self.settings = *profile;
                                self.saved_settings = *profile;
                                self.push_notice(format!("{id} is now the chat model (saved profile applied)"));
                            }
                            None => {
                                self.push_notice(format!("{id} is now the chat model"));
                            }
                        }
                    } else {
                        self.push_notice(format!("{} cannot serve chat", m.id));
                    }
                }
            }
            KeyCode::Char('l') => {
                // Pre-fill the context line with any remembered load config.
                let ctx = self
                    .selected_model_info()
                    .and_then(|m| self.load_configs.get(&m.id))
                    .and_then(|o| o.context_length)
                    .map(|c| c.to_string())
                    .unwrap_or_default();
                self.modal = Modal::LoadModel { input: String::new(), ctx_input: ctx, edit_ctx: false };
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
        // Snapshot the current settings as this model's profile too.
        if let Some(model) = self.resolve_active_model() {
            self.model_profiles.insert(model, self.settings);
        }
        let cfg = Config {
            base_url: self.base_url.clone(),
            settings: self.settings,
            model_profiles: self.model_profiles.clone(),
            load_configs: self.load_configs.clone(),
            ..Default::default()
        };
        match cfg.save_to(&self.config_path) {
            Ok(()) => {
                self.saved_settings = self.settings;
                let extra = if self.resolve_active_model().is_some() {
                    " (incl. per-model profile)"
                } else {
                    ""
                };
                self.push_notice(format!("saved defaults to {}{extra}", self.config_path.display()));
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
#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::empty(),
        }
    }

    fn app_with(config: Config) -> (App, std::sync::mpsc::Receiver<Command>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let app = App::new(tx, &config, "test".into(), false, config_path_tmp());
        (app, rx)
    }

    fn config_path_tmp() -> PathBuf {
        std::env::temp_dir().join(format!("lmsudio-app-test-{}.json", std::process::id()))
    }

    fn sample_models() -> Vec<ModelInfo> {
        vec![ModelInfo {
            id: "qwen4".into(),
            model_type: "llm".into(),
            publisher: String::new(),
            arch: String::new(),
            compatibility_type: String::new(),
            quantization: String::new(),
            state: "loaded".into(),
            max_context_length: Some(262_144),
            loaded_context_length: Some(8192),
            capabilities: vec![],
            display_name: None,
            size_bytes: None,
        }]
    }

    #[test]
    fn load_modal_edits_two_fields_and_emits_command() {
        let (mut app, rx) = app_with(Config::default());
        app.models = sample_models();
        app.handle_key(key(KeyCode::Char('l')));
        assert!(matches!(app.modal, Modal::LoadModel { .. }));

        for c in "qwen3.8".chars() {
            app.handle_key(key(KeyCode::Char(c)));
        }
        app.handle_key(key(KeyCode::Tab)); // -> context line
        app.handle_key(key(KeyCode::Char('a'))); // swallowed (non-digit)
        for c in "4096".chars() {
            app.handle_key(key(KeyCode::Char(c)));
        }
        app.handle_key(key(KeyCode::Enter));

        match rx.try_recv().unwrap() {
            Command::LoadModel { id, opts } => {
                assert_eq!(id, "qwen3.8");
                assert_eq!(opts.context_length, Some(4096));
            }
            other => panic!("unexpected command {other:?}"),
        }
        // Remembered for next time.
        assert_eq!(app.load_configs["qwen3.8"].context_length, Some(4096));
    }

    #[test]
    fn load_modal_prefills_remembered_context() {
        let (mut app, _rx) = app_with(Config::default());
        app.models = sample_models();
        app.load_configs
            .insert("qwen4".into(), crate::api::LoadOptions { context_length: Some(2048) });
        app.handle_key(key(KeyCode::Char('l')));
        match &app.modal {
            Modal::LoadModel { ctx_input, .. } => assert_eq!(ctx_input, "2048"),
            other => panic!("unexpected modal {other:?}"),
        }
    }

    #[test]
    fn selecting_model_applies_its_saved_profile() {
        let mut cfg = Config::default();
        let profile = GenerationSettings {
            temperature: 0.1,
            top_k: 7,
            ..Default::default()
        };
        cfg.model_profiles.insert("qwen4".into(), profile);

        let (mut app, _rx) = app_with(cfg);
        app.models = sample_models();
        // Start from global defaults, then select the model.
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.active_model.as_deref(), Some("qwen4"));
        assert!((app.settings.temperature - 0.1).abs() < f64::EPSILON);
        assert_eq!(app.settings.top_k, 7);
    }

    #[test]
    fn save_config_persists_profile_and_load_configs() {
        let path = config_path_tmp();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut app = App::new(tx, &Config::default(), "test".into(), false, path.clone());
        app.models = sample_models();
        app.handle_key(key(KeyCode::Enter)); // active = qwen4
        app.settings.temperature = 0.3;
        app.load_configs
            .insert("qwen4".into(), crate::api::LoadOptions { context_length: Some(1234) });

        app.save_config();
        let loaded = Config::load_from(&path).unwrap();
        assert_eq!(loaded.model_profiles["qwen4"].temperature, 0.3);
        assert_eq!(loaded.load_configs["qwen4"].context_length, Some(1234));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn parse_ctx_rules() {
        assert_eq!(parse_ctx(""), None);
        assert_eq!(parse_ctx("  "), None);
        assert_eq!(parse_ctx("0"), None); // zero is meaningless
        assert_eq!(parse_ctx("4096"), Some(4096));
        assert_eq!(parse_ctx("abc"), None);
    }
}
