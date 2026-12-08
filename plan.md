# plan.md — implementation status

Update this file in the same commit as any code change.

## Current task: LM Studio v1 API support + per-model profiles — COMPLETE (this commit)

Verified against official docs (lmstudio.ai/docs/developer/rest/*) and live server
http://192.168.2.227:1234 (load with context_length=4096, unload by instance_id both work).

### A. API layer (v1 support)
- [x] A1 — Research docs + verify endpoints live
- [x] A2 — `ModelInfo`: added `display_name`, `size_bytes` (optional); v0 list stays primary
- [x] A3 — `load_model(id, &LoadOptions)`; client tries `/api/v1/models/load` then falls back to v0; real errors not retried on fallback
- [x] A4 — `unload_model`: `/api/v1/models/unload` `{instance_id}` with v0 fallback; structured v1 error objects parsed (`extract_error_message`)
- [x] A5 — Tests: load body, v1-preferred, v0-fallback ordering, no-retry-on-real-error, mock ctx clamping

### B. Load modal with context length
- [x] B1 — Design (two-line modal, Tab switches fields)
- [x] B2 — `Modal::LoadModel { input, ctx_input, edit_ctx }` + key handling (digits-only on ctx line; fixed modal-vanish bug on swallowed keys)
- [x] B3 — Two-field render with per-line cursor + hints
- [x] B4 — `Command::LoadModel { id, opts }` plumbed through worker → backend
- [x] B5 — Unit tests: two-field editing, command payload, ctx prefill

### C. Per-model parameter profiles
- [x] C1 — Design (config maps keyed by model id)
- [x] C2 — `Config.model_profiles` + `Config.load_configs` (BTreeMap, serde-default)
- [x] C3 — Enter applies saved profile (notice); Params view shows profile ownership; Ctrl+S/`s` saves under active model + global
- [x] C4 — Load ctx remembered per model (`load_configs`), pre-fills modal, persisted on save
- [x] C5 — Unit tests: profile apply/save lifecycle, parse_ctx rules

### D. Docs & verification
- [x] D1 — DESIGN.md §2 rewritten with v0/v1 endpoint tables + quirks (structured errors)
- [x] D2 — README features/keys updated
- [x] D3 — 45 tests pass; clippy clean; live TUI smoke OK; live ignored-tests pass
- [x] D4 — Commit + push

## Next steps (pick the first unchecked item when told to "continue")

- [ ] Show `display_name`/size in the Models table (data already parsed, not yet rendered)
- [ ] Embed a TUI screenshot/GIF in README.md
- [ ] `--profile <name>` multi-server profiles in config
- [ ] Embeddings quick-test panel (server exposes `/v1/embeddings`)
- [ ] Token throughput sparkline in the status bar during streaming
- [ ] Image attachments for VLM models (`qwen4` is type=vlm)

## Previous milestones (all done)

- [x] M1–M9 — see git log (API survey, design, API layer, worker, app, UI, hardening, tests, AGENTS/plan workflow, rename to lmstudio-ratatui incl. binary/NOTICE)