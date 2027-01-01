# Performance-first port plan: build matrix → core integration → frontend detail

## Current state

rust_75 - project with good message - code blocks sync, very fast.

rust_80 - your working folder. initially the copy of rust_75

rust_llamacpp_FFI - experimental project with FFI, improved API, server, improved interactive @@ menu, good build system that produce separate builds without deps.

## Task

port/implement new features from rust_llamacpp_FFI to rust_80

do not breake alredy good things

## Governing decision

`rust_75` already has substantial, valuable architecture and performance work:

- GUI-agnostic `singletext-core`;
- `MessageBackend`, `PieceBackend`, and `SlotBackend`;
- stable block/message identity;
- asynchronous structural scans;
- bounded/coalescing `SyncPump`;
- explicit transaction/history behavior;
- GPUI focus/caret safety rules;
- a provider boundary with optional `llama-cpp`.

Do **not** bury this under generic application layers, repositories, dependency
injection containers, event-bus frameworks, observer chains, futures runtimes,
or duplicate document models. The port must add only direct data structures and
hot-path operations that are measurable and needed.

**Rule:** `SingleTextApp` remains the single owner of document state and mutation.
Providers produce events; frontends render core state. No wrapper may become a
second source of truth for messages, stream text, settings, or explorer state.

If you found plan flaws or rust_75 already has better - keep it. Feel free to improve. This is suggested plan but not directive.
---

## Global order of work

1. Establish deterministic build/run variants first.
2. Repair integration boundaries while preserving existing core hot paths.
3. Add API streaming through the existing message/backend transaction path.
4. Add model/provider configuration and explorer persistence.
5. Port the `@@` protocol into core, then expose it in console and editors.
6. Add statistics last, using provider data where available and cheap estimates
   otherwise.

Each stage must leave at least one usable minimal executable. Do not wait for
full GPUI/eframe feature parity before validating core/provider behavior.

---

# Stage 1 — build and run matrix

## Purpose

Before feature work, introduce small explicit build/run scripts so every
combination is reproducible and no variant silently pulls CUDA, GPUI, or a
local model provider.

The scripts should be thin wrappers around Cargo package/features, not a second
build system. They set environment variables and select exactly one frontend /
provider configuration.

## Required variants

| Script family | Core | FFI llama.cpp | HTTP API | Local OpenAI server | GUI |
|---|---|---:|---:|---:|---|
| `build-and-run-console.py` | yes | no | no | no | none |
| `build-and-run-api-console.py` | yes | no | yes | no | none |
| `build-and-run-ffi-console.py` | yes | yes | optional | no | none |
| `build-and-run-server.py` | yes | yes | optional | yes | none by default |
| `build-and-run-gpui-api.py` | yes | no | yes | no | GPUI |
| `build-and-run-gpui-ffi.py` | yes | yes | optional | optional | GPUI |
| `build-and-run-eframe-api.py` | yes | no | yes | no | eframe |
| `build-and-run-eframe-ffi.py` | yes | yes | optional | optional | eframe |

## Cargo feature model

Keep features low-level and additive:

```text
core features:
  http-api       -> reqwest HTTP provider
  llama-cpp      -> optional llama-cpp-4 / llama-cpp-sys-4
  local-server   -> requires llama-cpp; exposes local OpenAI-compatible server

frontend packages:
  singletext-gpui
  singletext-eframe
  singletext-console
```

Do not create separate copies of core for API/local builds. The same core crate
compiles with different registered provider implementations.

llama-cpp, gpui, eframe, cuda - are heavy, do not build in sandbox. if needd - read existing code to see how GUI works.

## Minimal console first

Add `singletext-console` before adding GUI integrations. It links only `core`
and a small line-oriented stdio adapter.

It must support:

- loading default settings;
- selecting a mock provider or printing provider-unavailable status;
- opening a document/text source;
- submitting one chat request;
- receiving streamed events;
- `@@` command invocation once Stage 5 lands.

**Validation gates**

1. `console` builds with no GUI and no `llama-cpp` dependency.
2. `api-console` builds with HTTP support and no `llama-cpp` dependency.
3. `cargo tree` is checked in CI for minimal console/API console.

---

# Stage 2 — make the existing architecture the integration boundary

## Keep these ownership rules

### `SingleTextApp`

Owns:

- document/backend state;
- messages and block projection state;
- explorer roots and selected configuration;
- provider selection/configuration;
- current request/generation state;
- status and statistics snapshots;
- command execution.

### `SyncBackend`

Continues to own text mutation, range mapping, scanning and synchronization.
Do not bypass it by giving a provider or frontend a mutable text buffer.

### LLM provider

Owns only provider-specific request execution. It receives an immutable request
and emits small stream events. It must not mutate the document or GUI.

### Frontend

Owns only widgets, focus/caret policy, rendering, and conversion of user input
into `SingleTextApp` actions. It must not own a second message history.

## Direct data flow

```text
Input/editor/console
  -> SingleTextApp action
  -> SyncBackend transaction
  -> core document/message state
  -> frontend projection + optional console renderer

Provider worker
  -> bounded stream-event queue
  -> SingleTextApp::tick()
  -> SyncBackend append transaction
  -> same projections
```

No callback should mutate GPUI state from a provider thread. No unbounded
per-token frontend task queue. No per-token full document serialization.

## Required core additions

Add only these concrete structures:

- `ActiveGeneration { request_id, assistant_message_id, think_message_id?, ... }`
- `ProviderEvent::{Started, Delta, Usage, Finished, Failed}`
- a bounded `std::sync::mpsc` or existing lightweight channel receiver stored in
  `SingleTextApp`;
- provider capability flags;
- provider configuration record.

Use the current `tick()` to drain at most a byte/event budget per frame. This is
consistent with the existing bounded `SyncPump` design.

**Validation gates**

- no stream event mutates source text outside a backend transaction;
- one provider event causes at most one core mutation and one frontend notify;
- APIs can be tested with mock events without GPUI/eframe.

---

# Stage 3 — API streaming through messages and synchronization backends

## Goal

Use the good `MessageBackend`/chat document model for API streaming rather than
creating a parallel `llm_stream_preview` as the durable answer source.

## Sequence

1. On send, parse current ChatML/message document into `LlmRequest`.
2. Append empty assistant message(s) using normal `SingleTextApp` transactions.
3. Start HTTP worker and store receiver + request/message IDs in
   `ActiveGeneration`.
4. In `tick()`, drain a bounded batch of token deltas.
5. Append each coalesced batch to the assistant message body through
   `backend.edit_message_content` or equivalent backend transaction.
6. For models/providers with reasoning channels, route deltas to a separate
   think message; otherwise emit one assistant message.
7. On final event, write usage/statistics and clear active generation.
8. On error, append a visible structured failure/result turn; do not lose the
   existing user message.

## Performance requirements

- Coalesce adjacent deltas for the same message before a transaction.
- Drain a configurable maximum bytes/events each `tick()`; request another GPUI
  frame only while events remain pending.
- Do not run a complete structure scan for ordinary assistant-body appends if
  message boundaries cannot change.
- Keep stable message/block IDs so GPUI preserves existing `InputState`s.
- Never call `set_value` on the focused editor solely because remote streaming
  changed another message.

## Token count policy

- Use provider-reported usage when returned.
- Use exact local tokenizer count only behind `llama-cpp` where it is already
  available/cheap.
- Otherwise use an explicit estimate, cached by document revision and provider
  configuration. Do not re-tokenize the whole document every rendered frame.

**Validation gates**

- mock SSE test proves exact ordered output in document;
- PieceTable, SlotBackend, and MessageBackend all pass streaming append tests;
- high-rate test has bounded queue memory and no full document clone per token.

---

# Stage 4 — models, TOML/provider config, explorer and workspace

## 4a. Model/provider selection and config files

Make `_models` a configuration root with distinct file kinds:

- local model companion TOML: `*.gguf.toml`;
- API provider config: `*.provider.toml` or `*.provider.json`;
- optional profile/preset config.

Provider config must contain:

```text
provider kind
base URL
model ID
optional environment-variable name for secret
non-secret sampling/request preferences
human display label
```

Never persist raw API keys. Resolve the named environment variable only at
request time.

Opening a provider file updates `SingleTextApp::llm_config` and provider
capabilities. Opening a GGUF file/config is available only when `llama-cpp` is
compiled.

## 4b. Explorer and workspace persistence

Port/finish these current-project behaviors into `core` explorer actions:

- `_notes` workspace root;
- loading/saving files and directories;
- image/file metadata representation appropriate for each frontend;
- signature extraction view as a derived projection;
- `_models` as provider/configuration root, not only GGUF storage;
- persistent roots, selected provider/model, panel/layout state and safe recent
  paths.

### Filename role inference

When a note/template is opened or added to chat, infer role from filename:

```text
name.sys.md        -> system
name.user.md       -> user
name.assistant.md  -> assistant
name.tool.md       -> tool
```

Store the resolved role in the message record. Filename inference is a creation
hint only: later role editing must not rename files or reparse the entire
workspace.

**Validation gates**

- provider config round-trip tests;
- secret value never appears in saved config/log output;
- role-inference table tests;
- selecting provider TOML changes the next HTTP request.

---

# Stage 5 — port `@@` once, execute everywhere

## Goal

The `@@` menu is a core command state machine, not GPUI text manipulation and
not a separate console menu.

## Core design

Add `CommandSession` owned by `SingleTextApp`:

- current menu node;
- input owner/message ID;
- owned inserted-range identity or stable command result message ID;
- command state and validated arguments.

Actions return typed results, for example:

```text
CommandResult::Opened(PathBuf)
CommandResult::Created(PathBuf)
CommandResult::Saved(PathBuf)
CommandResult::SelectedProvider(ProviderId)
CommandResult::Error(String)
```

The core translates a result into a tool/result message transaction. It must
never use stale byte offsets after a backend mapping invalidation.

## Editor behavior

- `@@` typed on its own logical line opens the command session.
- The frontend forwards only the newly committed line to core.
- Core returns the display/result state; GPUI preserves the focused input and
  applies only the relevant replacement.
- If block mapping is invalid, defer/reject command text editing until the
  structure scanner has a valid mapping, per the GPUI important README.

## Console behavior

- Console sends the same command line to `SingleTextApp::execute_command_line`.
- Console prints the same result message text.
- It must not own a second `ConsoleState` menu/history.

**Validation gates**

- common core tests run the same scripts against editor-style and console-style
  adapters;
- malformed selections cannot execute commands;
- command result is placed at the intended message/caret region;
- stale mapping test proves no edit is applied to the preceding block.

---

# Stage 6 — provider-neutral request statistics

## Data to record

Per completed request, store a compact row:

```text
request/provider/model identifier
start/end timestamps
prompt characters/estimated or exact tokens
completion characters/estimated or exact tokens
first-token latency when known
decode/wall duration
bytes/characters per second
provider-reported usage (optional)
local context/GPU fields (optional, local only)
reasoning flag/channel presence
```

## Design rules

- Statistics collection runs once at request completion, never on each token.
- Store rows in memory and flush in batches to CSV/JSONL from an explicit action
  or shutdown hook.
- Mark fields as `exact`, `provider_reported`, or `estimated`.
- Keep provider-neutral fields in core; attach local llama details in an optional
  extension map or local-only struct.
- Do not make statistics writing block the UI/provider stream path.

## Views

Both frontends display a small live request summary during generation and a
historical table/graph only when requested. The console prints a one-line final
summary.

**Validation gates**

- mocked provider usage is persisted correctly;
- API-only build has useful statistics without local llama types;
- stat flush failure cannot fail/lose an answer.

---

# Final build/release checks

1. Minimal console: no GUI, no HTTP, no FFI.
2. API console: HTTP only, no FFI/CUDA.
3. GPUI API and GPUI FFI use the same core actions/message system.
4. eframe API and eframe FFI use the same core actions/message system.
5. Local server only compiles with `llama-cpp`.
6. `cargo tree` proves API variants do not include llama.cpp/CUDA crates.
7. Stress/benchmark suite runs after stream integration.
8. GPUI manual regression checklist verifies notify, stable input entities,
   focused-caret safety, and mapping validity behavior.
