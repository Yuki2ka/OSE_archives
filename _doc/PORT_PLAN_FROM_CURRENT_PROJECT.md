# Port plan: current editor project → `rust_75` / SingleText workspace

## Goal

Port the useful product features from the current `gpui_text_editor` project
into `rust_75` without importing its monolithic GUI/inference coupling. The
result must keep SingleText's design: one GUI-agnostic `singletext-core`, with
GPUI and eframe as thin retained frontends.

The new workspace already has the right long-term foundation:

- `core`: document transactions, message/block model, explorer, persistence,
  LLM provider boundary and streaming state;
- `gpui-frontend`: native GPUI projection of the same core entity;
- `eframe-frontend`: independent second projection;
- optional `core/llama-cpp` feature rather than unconditional CUDA/FFI.

The port must not copy `EditorApp` wholesale. Features should be represented in
core state/actions first, then rendered by both frontends.

---

## Feature inventory from the current project

### A. Core editor/chat features — port first

1. **Role-based chat document**
   - system, user, assistant and tool turns;
   - role inferred from filenames such as `name.sys.md`, `name.user.md`,
     `name.assistant.md` and `name.tool.md`;
   - per-turn include/exclude, raw-content mode and sequential-role merge.

2. **Cards and streamed answer lifecycle**
   - create visible user/think/answer cards;
   - append streamed output without replacing unrelated editor content;
   - reasoning/answer split where the provider/model supplies recognizable
     reasoning tags;
   - final status, error card and throughput/usage metadata.

3. **Three coordinated projections**
   - source/role-markdown text;
   - editable block/card projection;
   - ChatML/request preview plus statistics.

4. **Explorer and workspace persistence**
   - `_notes` workspace root;
   - file loading/saving, directories, images and signature view;
   - `_models` as a configuration/provider root, not only a GGUF directory;
   - settings persistence near the executable.

5. **Interactive text command/menu protocol**
   - explicit `@@` menu invocation;
   - safe in-place region replacement;
   - commands for open/new/save/close and provider selection;
   - command output becomes a tool/result turn, not unstructured logging.

6. **Performance features**
   - stable IDs for block inputs;
   - virtualized editor/card lists;
   - coalesced preview rebuilds;
   - no full-buffer replacement while a focused editor is being typed in.

### B. LLM/provider features — port behind a core boundary

1. **OpenAI-compatible HTTP providers**
   - `LLM_BASE_URL`, `LLM_MODEL`, `LLM_API_KEY` defaults;
   - provider TOML/JSON in `_models`;
   - streaming `/v1/chat/completions` responses;
   - discovery for LM Studio, Ollama and llama.cpp servers.

2. **Optional local llama.cpp provider**
   - GGUF selection and companion per-model config;
   - local generation and local OpenAI-compatible server;
   - CUDA/offload/context controls only when `llama-cpp` is compiled;
   - no local dependency in API-only builds.

3. **Provider-neutral request statistics**
   - exact token count only when a tokenizer/provider can report it;
   - otherwise clearly marked estimated count;
   - timing/bytes/chars/estimated token rate, stored as provider-tagged rows.

4. **Console/terminal bridge**
   - optional native console/PTY owned by the application;
   - show/hide control in GUI;
   - one chat event stream fan-outs to terminal and GUI cards;
   - versioned, prefix-gated command protocol for terminal → GUI actions.

### C. Features to defer or redesign

- Hermes launcher integration: keep as an external integration layer, not core.
- GGUF metadata/template parsing: local-provider extension only.
- Current ad-hoc API compatibility stubs: do not port; replace with provider
  traits and capability flags.
- The legacy `ConsoleState`: do not port; it owns separate chat state and breaks
  synchronization.

---

## Proposed target architecture

### 1. Core owns all state and mutations

Add these modules under `core/src`:

- `providers/`
  - provider registry, config persistence and capability model;
  - HTTP/OpenAI-compatible provider implementation;
  - optional llama.cpp provider behind `llama-cpp`;
  - mock provider for tests.
- `chat/`
  - typed turns, request construction, stream events and turn lifecycle;
  - reasoning splitter as a pure transformation;
  - request statistics and token-estimate policy.
- `console_bridge/`
  - protocol definitions and event hub only;
  - platform adapters remain outside core or feature-gated.
- `settings/`
  - versioned workspace/app/provider settings migration.

`SingleTextApp` becomes the only mutation coordinator. It exposes actions such
as `submit_chat`, `select_provider`, `start_generation`, `apply_stream_event`,
`save_provider`, and `execute_command`.

### 2. Use capability flags, not build-specific UI forks

Each provider exposes capabilities, for example:

- streaming;
- exact tokenization;
- local model unload;
- GGUF metadata;
- CUDA/offload configuration;
- local HTTP server.

Frontends ask the active provider capabilities. They hide or disable only the
corresponding controls while keeping the same layout/cards/projections. An
HTTP-only build contains no llama.cpp dependency; a local build adds the local
provider feature.

### 3. One stream event model

Define a single event lifecycle:

- `Started { request_id }`
- `Delta { request_id, channel, text }`
- `Usage { request_id, ... }`
- `Finished { request_id }`
- `Failed { request_id, message }`

`SingleTextApp::tick()` drains provider events, appends them through the active
backend transaction, and publishes the same events through a hub. GPUI and
efame then render core state; terminals consume the hub. No frontend or console
may invoke a provider independently.

### 4. GPUI-specific rules

Follow `gpui-frontend/README_GPUI_important.md`:

- every core mutation through `Entity::update` must call `ecx.notify()`;
- update `InputState` with `set_value` after external core changes;
- preserve inputs by stable ID;
- do not push a replacement into the focused typing editor unless a forced
  synchronization is required;
- reject block edits while scanner mappings are invalid;
- use the existing `tick()` loop to drain provider/console/background events.

---

## Implementation sequence

### Phase 0 — baseline and contracts

1. Run existing core tests and record baseline behavior.
2. Add provider/chat/console event types with unit tests only.
3. Add a versioned provider-config schema and migration tests.
4. Do not change either frontend behavior yet.

**Exit criterion:** core builds without `llama-cpp`; all existing tests pass.

### Phase 1 — provider registry and HTTP API

1. Move the existing `llm/http_provider.rs` implementation behind a provider
   registry.
2. Add persisted provider descriptors in `_models`:
   - endpoint;
   - model;
   - environment-variable key reference, never the secret;
   - provider kind and display label.
3. Add provider discovery and selection actions to `SingleTextApp`.
4. Add mock HTTP/SSE tests, including malformed events and cancellation.

**Exit criterion:** core can perform an HTTP chat completion with no local
llama dependency.

### Phase 2 — turn lifecycle and synchronized streaming

1. Replace `llm_stream_preview` as the source of truth with typed request/turn
   records in the chat document.
2. Create assistant/think cards before generation begins.
3. Apply every stream delta as a core transaction with request correlation.
4. Record finish/error/usage and provider-tagged statistics.
5. Add core tests for simultaneous UI/terminal observers receiving identical
   ordered events.

**Exit criterion:** a streamed reply appears once in the core document and can
be projected identically by both frontends.

### Phase 3 — GPUI product parity

1. Port current toolbar concepts to GPUI as capability-aware controls:
   provider settings, models/config browser, Send, preview mode, console toggle.
2. Port cards, role controls, include/raw controls, answer/reasoning cards and
   virtualized lists using stable IDs.
3. Port source/blocks/ChatML/stat projections using the existing core scanner
   and `MessageBackend` first.
4. Add focused-input regression tests/manual checklist based on the GPUI README.

**Exit criterion:** GPUI has the desired editor/card workflow entirely through
core actions; no frontend calls provider code directly.

### Phase 4 — eframe parity

1. Add the same provider selector/settings, streaming cards, preview/stat and
   explorer interactions to eframe.
2. Compare serialized core state after scripted operations from both frontends.

**Exit criterion:** GPUI and eframe expose equivalent features and produce the
same core document/provider state.

### Phase 5 — optional local llama.cpp extension

1. Move local llama implementation into `providers/llama_cpp.rs` behind
   `core/llama-cpp`.
2. Port GGUF companions, model metadata, offload/context controls and local
   server as local-provider capabilities.
3. Add local-only integration tests separately from HTTP-only tests.
4. Verify `cargo tree` for HTTP-only frontend contains no llama.cpp/CUDA crates.

**Exit criterion:** local and API builds use the same GUI/core actions, differing
only by registered provider capabilities.

### Phase 6 — console/PTY bridge

1. Implement the event hub in core.
2. Implement Windows native console show/hide adapter.
3. Implement Unix PTY adapter outside core, connected only through the hub.
4. Add explicit terminal command protocol tests and malformed-command tests.
5. Ensure terminal chat invokes `SingleTextApp::submit_chat`, never a separate
   console history.

**Exit criterion:** a single submitted chat has synchronized terminal text and
GUI cards, with one request id and one provider call.

### Phase 7 — performance, migration and release

1. Re-run piece/slot stress tests with streaming updates.
2. Add benchmark rows for HTTP delta throughput and block/card projection cost.
3. Add settings/config migration from the current project where worthwhile.
4. Produce two documented build commands:
   - HTTP-only GUI;
   - local llama/CUDA GUI.

---

## Acceptance criteria

1. GPUI HTTP-only and GPUI local builds have the same main editor/card GUI.
2. HTTP-only dependency tree has no llama.cpp/CUDA/GGUF library dependency.
3. A provider TOML/JSON file selected in `_models` configures the next request.
4. One request streams to GUI cards and terminal bridge in request order.
5. Exact tokens are shown only when available; estimates are labelled.
6. No focused GPUI editor loses its caret during cross-projection updates.
7. PieceTable, SlotBackend and MessageBackend pass their existing tests after
   chat streaming is added.
