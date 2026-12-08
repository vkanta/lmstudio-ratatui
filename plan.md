# plan.md — implementation status

Last updated: after v0.1.0 commit (see `git log`). Update this file in the same commit as any code change.

## Current state

- Build: OK (`cargo build --release`)
- Tests: 35 passing (28 unit, 5 fixture integration, 2 live gated by `LMSTER_URL`)
- Clippy: clean
- Verified against live server http://192.168.2.227:1234 (models list + streaming chat incl. reasoning)

## Milestones

- [x] M1 — Survey target API surface against the live instance (see DESIGN.md §2)
- [x] M2 — Design doc (`DESIGN.md`)
- [x] M3 — API layer: types, `LmsApi` trait, `LmStudioClient`, `MockServer`
- [x] M4 — Worker thread: command/event plumbing, polling, streaming, cancellation
- [x] M5 — App state machine + keybindings (unit-tested)
- [x] M6 — UI: Models / Chat / Params views, modals, toasts, help overlay
- [x] M7 — Hardening: panic-safe terminal restore, config persistence, live smoke test, README
- [x] M8 — Integration tests (`tests/fake_server.rs`, `tests/live.rs`), clippy cleanup, git init
- [x] M9 — AGENTS.md + plan.md workflow

## Next steps (pick the first unchecked item when told to "continue")

- [ ] Embed a TUI screenshot/GIF in README.md
- [ ] `--profile <name>` multi-server profiles in config
- [ ] Embeddings quick-test panel (server exposes `/v1/embeddings`)
- [ ] Token throughput sparkline in the status bar during streaming
- [ ] Image attachments for VLM models (`qwen4` is type=vlm)

## Rules for agents

See `AGENTS.md`: write plan here first, tick boxes as you go, verify with
`cargo test && cargo clippy --all-targets`, commit in working increments.