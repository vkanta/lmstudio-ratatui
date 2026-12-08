# AGENTS.md

Guidance for AI agents (and humans) working on this repository.

## Workflow rules

1. Before starting any work, write your planned implementation in a file called `plan.md`.
2. In `plan.md`, create todo list(s) covering **all** planned steps.
3. As you progress, mark each step as done (`[ ]` -> `[x]`) one by one, immediately after completing it.

This is a recovery mechanism: if the agent loses its connection to the local llmster server (or its own context), the user can say "continue" and the next agent picks up exactly where the previous one stopped by reading `plan.md` (plus `git log` for what was actually committed).

## Project orientation

- `DESIGN.md` — architecture, surveyed remote-server API surface, UI spec, testing plan.
- `README.md` — usage, CLI flags, keybindings.
- `src/` — library crate (`lmstudio-ratatui`, binary stays `lmsudio`): `api/` (backends), `worker.rs` (API thread), `app.rs` (state machine), `ui/` (ratatui views), `config.rs`, `params.rs`.
- `tests/` — `fake_server.rs` (TCP fixture integration tests), `live.rs` (gated by `LMSTER_URL`).

## Verification before declaring done

```sh
cargo test                              # must pass
cargo clippy --all-targets              # must be warning-free
LMSTER_URL=http://192.168.2.227:1234 cargo test --test live -- --ignored   # when server reachable
```

Commit working increments to git; keep `plan.md` updated in the same commit.