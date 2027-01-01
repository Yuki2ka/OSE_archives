# Implementation status — unified console/API refactor

## Implemented in this change

### Shared, safe console protocol

`src/console_bridge/protocol.rs` adds a versioned JSON-lines protocol with a
strict `@gpui ` prefix. Plain terminal text is never parsed as JSON or executed
as a GUI command. It supports correlated GUI commands/results and chat submit,
delta, completed, and failed events.

`src/console_bridge/hub.rs` adds a process-wide, thread-safe fan-out hub. A
console, PTY bridge, and GUI can independently subscribe to output or incoming
commands without sharing a mutable console state.

### GUI → console stream mirroring

The normal GUI `send_to_llama` stream now publishes each received token to the
shared `ConsoleHub` **before** GUI batching/card rendering. `run_console` now
subscribes to the hub and prints those events as protocol lines. This fixes the
previous one-way blind spot for GUI-originated output when the existing Windows
console is toggled on.

### API backend foundation

`src/inference/mod.rs` defines backend-neutral `ChatRequest`, `ChatEvent`, and
`ChatBackend` types. `src/inference/openai.rs` is an independent,
OpenAI-compatible streaming backend selected by the `api` feature. It uses
`LLM_BASE_URL` (default `http://127.0.0.1:1234`) and optional `LLM_API_KEY`,
and consumes SSE `data:` events from `/v1/chat/completions`.

The root manifest now names `api` and `local-llama` explicitly; the server
feature requires `local-llama`.

### Terminal → GUI commands

The existing console REPL now recognizes only protocol-prefixed `@gpui` input,
publishes it to the hub, and each GUI window subscribes on a background reader.
Commands are marshalled onto GPUI's executor and dispatched through the same
editor command handler used by the agent. The terminal receives a correlated
`gui_result` event. For example:

```text
@gpui {"v":1,"type":"gui_command","id":"open-1","command":"open","args":{"path":"README.md"}}
```

### Terminal → GUI chat cards

`chat_submit` is now routed into `EditorApp::submit_console_chat`, which creates
a real user card, assigns it the User role, refreshes the shared document, and
uses the existing GUI send pipeline. It does not call the legacy standalone
`ConsoleState` inference path, so terminal-originated turns appear in the same
GUI card history as GUI-originated turns.

The remaining correlation improvement is to carry a terminal request id through
the local generation completion event (the current local streaming mirror uses
a GUI-generated card id).

## Not yet switched, deliberately

The API GUI launcher still targets `api-gui/Cargo.toml`, so it still starts the
old stub. It must **not** be pointed at the root GUI yet: direct imports of
`common::llama_wrapper` remain throughout `EditorApp`, and marking its llama
crate dependencies optional at this point would make the API build fail.

The next migration must replace each GUI direct call with `ChatBackend` (and
move GGUF/CUDA-only controls behind `local-llama`) before changing
`build-and-run-api-gui.py`. This preserves the important requirement that the
API build must not link llama.cpp/CUDA.

Likewise, terminal → GUI chat/commands and the Unix PTY process are not claimed
complete: the hub/protocol is the common base needed to wire them safely, but
there is no fake implementation that launches a shell without attaching its
PTY or makes terminal chat create GUI cards through a separate `ConsoleState`.

## Validation

Rust stable was installed in the workspace. No GUI or CUDA build was run.

The lightweight API console was verified with:

```text
cargo test --manifest-path api-console/Cargo.toml   # 19 passed
cargo build --manifest-path api-console/Cargo.toml --bin gpui_text_editor_api
```

The built Linux debug binary is `api-console/target/debug/gpui_text_editor_api`.
The API-only tests now correctly exclude GGUF-companion assertions, since an
API build must not create or use local GGUF configurations. The separate
`console/Cargo.toml` also no longer points at the nonexistent `../../build.rs`.

## Refactor completion gate

Only after all of the following are implemented may the API GUI script be
changed to run the root app with `--no-default-features --features gui,api`:

1. `llama-cpp-4` and `llama-cpp-sys-4` are optional and exclusively reachable
   via `local-llama`.
2. `EditorApp` depends on `ChatBackend`, not `llama_wrapper`.
3. API settings/model selector feed `OpenAiBackend` in the existing UI.
4. Hub commands are dispatched onto GPUI's executor and terminal-originated
   chat uses the same `ChatCoordinator` as GUI chat.
5. Windows handle rebinding and Unix PTY bridge are complete.
6. The API-only dependency tree and headless tests are checked without building
   GUI/CUDA.
