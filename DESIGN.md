# lmsudio-rs — Design & Plan

A terminal (TUI) clone of the LM Studio model-management interface, written in Rust with
`ratatui`, for controlling a **remote LM Studio-compatible server** ("llmster" instance).

Target instance used during design: `http://192.168.2.227:1234`.

---

## 1. Goals / Non-goals

Goals
- Browse models exposed by a remote server (state, quantization, architecture, context lengths).
- Chat with a loaded model using the OpenAI-compatible completions API, with live SSE streaming,
  including `reasoning_content` (chain-of-thought) rendering.
- Edit generation/performance parameters (temperature, top_p, top_k, min_p, repeat/presence/
  frequency penalty, max tokens, seed) and persist them as defaults.
- Load / unload models where the server supports it; degrade gracefully where it does not.
- Work fully offline via a built-in demo backend (`--demo`).

Non-goals (v1)
- Model file download/management on the host filesystem.
- MCP tooling, embeddings playground UI, prompt presets management.
- TLS client certificates / mTLS (plain HTTP + optional bearer token only).

## 2. Surveyed API surface (probed against the live instance)

| Endpoint | Method | Result on target | Notes |
|---|---|---|---|
| `/api/v0/models` | GET | ✅ | LM Studio-style list: `id`, `type` (`vlm`/`embeddings`), `publisher`, `arch`, `compatibility_type`, `quantization`, `state` (`loaded`/`not-loaded`), `max_context_length`, `loaded_context_length`, `capabilities[]` |
| `/api/v0/models/{id}` | GET | ✅ | Single model detail, same shape |
| `/v1/models` | GET | ✅ | OpenAI-style list (ids only) — used as fallback |
| `/v1/chat/completions` | POST | ✅ | OpenAI-compatible; **SSE streaming works**; deltas carry `content` and/or `reasoning_content`; non-stream responses include `usage` (+`completion_tokens_details.reasoning_tokens`) |
| `/api/v0/chat/completions` | POST | ✅ | Same shape as `/v1/...` (kept as fallback) |
| `/v1/completions`, `/v1/embeddings` | POST | ✅ | Not used in v1 UI beyond existence check |
| Sampling params (`temperature`, `top_p`, `top_k`, `min_p`, `repeat_penalty`, `presence_penalty`, `frequency_penalty`, `seed`, `max_tokens`) | per-request body | ✅ accepted (HTTP 200) | This is how the Parameters view applies settings: **per request**, exactly like LM Studio's default config |
| `/api/v0/models/load`, `/api/v0/models/unload` | POST | ❌ not exposed by this build | Client still implements them per the official LM Studio API; UI surfaces a clear "not supported by this server" notice instead of failing silently |
| `/health`, `/props`, presets, log stream | — | ❌ | Not present on this build |

Server quirks handled by the client:
- Unknown endpoints answer **HTTP 200** with body `{"error": "Unexpected endpoint or method. (...)"}`.
  → every response is scanned for an `error` field, not just non-2xx statuses.
- Streaming deltas may contain *only* `reasoning_content` (thinking phase) before real content.

## 3. Architecture

```
┌─────────────────────────────── process ───────────────────────────────┐
│                                                                        │
│  main thread                        worker thread ("api")              │
│  ─────────────                      ───────────────────────            │
│  crossterm event loop               owns reqwest::blocking client      │
│   ├─ poll keys (50 ms)               ├─ polls GET /api/v0/models       │
│   ├─ drain Event channel ◄──────────┤   every 2 s                      │
│   ├─ App::apply_event               ├─ executes Command queue:         │
│   └─ ratatui draw (App state)       │   Chat(req) → SSE stream,        │
│          ▲                          │   Load/Unload(id), Cancel,       │
│          │ Vec<Command>             │   Refresh, Shutdown              │
│          └──────── mpsc ───────────►└─ emits: Models, Chunk,           │
│                                        ChatDone(usage, elapsed),       │
│                                        ConnErr, Notice, GenStarted     │
│                                                                        │
│  Backend behind trait `LmsApi`:                                        │
│    • LmStudioClient — real HTTP (lmstudio.rs)                          │
│    • MockServer     — in-memory demo backend (mock.rs), --demo         │
└────────────────────────────────────────────────────────────────────────┘
```

Threading model: one dedicated blocking-HTTP thread, no async runtime. The UI never blocks on
network I/O; all server interaction is asynchronous through two `mpsc` channels
(`Command` → worker, `Event` → UI). Chat cancellation uses a per-generation
`Arc<AtomicBool>` checked between SSE lines.

### Module layout

```
src/
  main.rs          CLI args, terminal setup/teardown (panic-safe), event loop
  config.rs        JSON config (~/.config/lmsudio/config.json): url, api key, defaults
  params.rs        ParamField metadata (range/step/format) + clamping — pure & tested
  app.rs           App state machine: views, modals, input editing, key → Command
  worker.rs        Command/Event enums + background API thread
  api/
    mod.rs         shared types (ModelInfo, ChatMessage, GenerationSettings, ApiError), LmsApi trait
    lmstudio.rs    HTTP client for the surveyed endpoints (+ error-body detection, SSE parsing)
    mock.rs        demo backend: fake models, simulated streamed reasoning+answer
  ui/
    mod.rs         layout, header tabs, status bar, toasts, help overlay, centered-rect helper
    models_view.rs model table + load/unload modals
    chat_view.rs   transcript (wrapped, scrollable), streaming buffer, input line w/ cursor
    params_view.rs parameter editor list + numeric-edit modal
tests/
  fake_server.rs   std::net TcpListener fixture: verifies client parsing/SSE/error handling
  live.rs          gated by LMSTER_URL env var; smoke-tests the real instance
```

### Data flow examples

- **Startup**: config load → CLI overrides → backend constructed → worker spawned → first
  `Refresh` enqueued → UI renders immediately with "connecting…" status.
- **Chat send** (Chat view, Enter): App pushes user message locally, builds `ChatRequest`
  (history + active model + current params) → `Command::Chat`. Worker emits `GenStarted`,
  streams `Chunk{content,reasoning}` events; UI appends to a live buffer rendered as the
  assistant message. `ChatDone{usage,elapsed}` finalizes it and updates the status bar.
- **Cancel** (Esc while generating): App sends `Command::Cancel`; worker flips the atomic flag;
  stream loop aborts at next line boundary; partial answer is kept and marked.

## 4. UI specification

```
┌ lmsudio ── [1]Models [2]Chat [3]Params ─────────────── ● http://host:port ┐
│                                                                            │
│   (active view)                                                            │
│                                                                            │
├────────────────────────────────────────────────────────────────────────────┤
│ ▶ status: 3 models · active: qwen4 · last: 128 tok @ 34.2 t/s   ? help     │
└────────────────────────────────────────────────────────────────────────────┘
```

Views (keys):
- Global: `1/2/3` or `Tab`/`BackTab` switch views · `?` help overlay · `Esc` close overlay /
  clear input · `Ctrl+S` save config · `Ctrl+C` cancel generation, else quit.
- **Models**: `↑/↓` select · `Enter` set as active chat model · `l` load (path/id modal) ·
  `u` unload (confirm) · `r` refresh now. Columns: state dot, id, type, quant, arch, max ctx,
  loaded ctx, capabilities.
- **Chat**: free typing; `Enter` send · `Alt+Enter` newline · `←/→/Home/End/Backspace/Del`
  edit · `↑/↓` history when buffer empty or navigating · `PgUp/PgDn/Home/End` scroll transcript
  (auto-follow resumes on new activity) · reasoning text rendered dimmed under a
  "thinking" marker while streaming.
- **Params**: `↑/↓` select field · `←/→` (or `h/l`) adjust by step, `Shift` = ×10 · `Enter`
  type exact value · `d` reset field to default · `s` save all as defaults. Read-only row shows
  the loaded model's context length with a hint that it is fixed at load time on this server.

Toasts (transient notices) appear above the status bar; connection errors are persistent in the
header/status (red dot + message).

## 5. Error handling strategy

- `ApiError::{Io, Server, Parse}`; every HTTP response body is checked for an `error` JSON field
  (this server signals failures with HTTP 200).
- Worker converts all failures into `Event`s — the worker thread never panics on network errors;
  the UI shows them as toasts / status-bar state and keeps running.
- Load/unload against servers without those routes produce the actionable notice:
  "this server does not expose model load/unload".
- Terminal is restored by a panic hook (`set_hook`) so a crash never leaves the shell broken.

## 6. Configuration

`~/.config/lmsudio/config.json` (or `$XDG_CONFIG_HOME/lmsudio/config.json`):

```json
{
  "base_url": "http://192.168.2.227:1234",
  "api_key": null,
  "settings": {
    "temperature": 0.8, "top_p": 0.95, "top_k": 40, "min_p": 0.05,
    "repeat_penalty": 1.1, "presence_penalty": 0.0, "frequency_penalty": 0.0,
    "max_tokens": -1, "seed": -1
  }
}
```

CLI: `lmsudio [--url URL] [--api-key KEY] [--demo] [--config PATH]`. CLI wins over config;
`Ctrl+S` in the app writes back to the resolved config path.

## 7. Testing plan (quality bar)

1. Unit — `params.rs`: stepping, clamping, formatting, int-vs-float fields.
2. Unit — `app.rs`: input editing (unicode-safe cursor), key dispatch → expected `Command`s on a
   test channel, event application (chunk accumulation, done/fail finalization), model filtering.
3. Integration — `tests/fake_server.rs`: real TCP server fixture serving canned `/api/v0/models`
   and SSE chat stream; asserts parsing of models, streaming deltas incl. `reasoning_content`,
   usage extraction, and detection of the HTTP-200 error-body quirk.
4. Live smoke — `tests/live.rs` (skipped unless `LMSTER_URL` set): lists models from the real
   instance and runs a 1-token completion. Executed against `http://192.168.2.227:1234`.
5. Manual — `--demo` mode walkthrough of every view/modal/key binding.

## 8. Plan & milestones

- M1 ✅ Survey target API (endpoint map above) — done against the live instance.
- M2 ✅ Design doc (this file).
- M3 API layer: types, trait, HTTP client, mock backend + fixture tests.
- M4 Worker thread: command/event plumbing, polling, streaming, cancellation.
- M5 App state machine + keybindings (unit-tested).
- M6 UI: three views, modals, toasts, help overlay, status bar.
- M7 Hardening: panic-safe terminal restore, config persistence, live smoke test, README.

## 9. Future work

- SSE log stream view when servers expose it; presets import/export; embeddings quick-test panel;
  multi-server profiles (`--profile`); token-level throughput sparkline; image attachments for VLM.