# lmstudio-ratatui

A terminal (TUI) clone of the LM Studio interface, written in Rust with [ratatui],
for managing a **remote LM Studio-compatible server**: browse models, load/unload,
tune generation parameters and chat with streaming (including chain-of-thought
rendering).

[ratatui]: https://ratatui.rs

## Quick start

```sh
cargo build --release

# against your remote instance
./target/release/lmstudio-ratatui --url http://192.168.2.227:1234

# no server? explore the UI with the built-in demo backend
./target/release/lmstudio-ratatui --demo
```

## Features

- **Models view** — live table of models (state, type, quantization, architecture,
  context lengths, capabilities); set the active chat model; load/unload where the
  server exposes those routes; refresh on demand + 2 s background polling.
- **Chat view** — OpenAI-compatible `/v1/chat/completions` with SSE streaming,
  `reasoning_content` ("thinking") rendered dimmed above the answer, per-response
  token usage and throughput in the status bar, cancel mid-stream with `Esc`.
- **Params view** — temperature, top_p, top_k, min_p, repeat/presence/frequency
  penalty, max tokens, seed. Applied per request (like LM Studio default configs);
  persisted as defaults in the config file.
- **Robustness** — no network I/O on the UI thread; panic-safe terminal restore;
  servers that answer unknown routes with HTTP 200 + `{"error": ...}` are handled;
  graceful degradation when load/unload routes are not exposed.

## CLI

```
lmstudio-ratatui [OPTIONS]
    --url, -u <URL>     server base URL (default from config or http://127.0.0.1:1234)
    --api-key <KEY>     bearer token for servers that require auth
    --config <PATH>     config file (default ~/.config/lmstudio-ratatui/config.json)
    --demo              run against the built-in mock backend (no server needed)
```

## Keys

| Scope | Key | Action |
|---|---|---|
| global | `1` / `2` / `3`, `Tab` / `BackTab` | switch Models / Chat / Params |
| global | `?` | help overlay · `Esc` close overlay |
| global | `Ctrl+S` | save config (URL + parameter defaults) |
| global | `Ctrl+C` | cancel generation, else quit · `q` quits from lists |
| models | `↑/↓`, `Enter` | select / use for chat (applies the model's saved parameter profile) |
| models | `l` / `u` / `r` | load (+ optional context length, Tab to its field) / unload (confirm) / refresh |
| chat | type, `Enter` | compose; send on Enter (`Alt+Enter` = newline) |
| chat | `←/→/Home/End`, `Backspace/Del` | edit input (unicode-safe cursor) |
| chat | `↑/↓` with empty buffer | recall prompt history |
| chat | `PgUp/PgDn/Home/End` | scroll transcript (auto-follow resumes on activity) |
| chat | `Esc` | cancel streaming generation / clear input |
| params | `↑/↓`, `←/→` (`Shift` = ×10 step) | select / adjust by step |
| params | `Enter`, `d`, `s` | type exact value / reset field / save defaults + active model's profile |

Parameter changes are saved **per model**: `Ctrl+S` stores the current settings under
the active chat model (and as global defaults) in the config file; switching models
restores that model's profile automatically.

## Server API

Designed and verified against a live LM Studio-compatible instance:

- `GET /api/v0/models` (rich list; falls back to OpenAI-style `GET /v1/models`)
- `POST /api/v1/models/load` with optional load config — **including context length**
  set at load time, exactly like LM Studio's GUI (falls back to the older v0 route)
- `POST /api/v1/models/unload` (`{instance_id}`; falls back to v0)
- `POST /v1/chat/completions` with SSE streaming, `content` + `reasoning_content`
  deltas and usage accounting

**Per-model memory:** selecting a model (Enter) applies its saved parameter profile;
Ctrl+S saves the current parameters under the active model *and* as global defaults.
Context lengths entered in the load modal are remembered per model and pre-fill next time.

See [DESIGN.md](DESIGN.md) for the full architecture, endpoint survey and plan.

## Development

```sh
cargo test                                  # unit + fixture integration tests
LMSTER_URL=http://host:port cargo test --test live -- --ignored   # live smoke test
cargo clippy --all-targets                  # lint (clean)
```

## License

Apache License 2.0 — see [LICENSE](LICENSE) and [NOTICE](NOTICE).