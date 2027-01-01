# Unified GUI, API-only inference, and synchronized console

## Current state (verified)

The two requested executables are not variants of the same application today:

- `build-and-run.py` builds `src/main.rs`, the full editor application.
- `build-and-run-api-gui.py` selects `api-gui/Cargo.toml`, whose sole binary is
  `src/api_gui_main.rs`. That file is explicitly a 21-line `ApiOnlyApp` stub;
  it cannot show editor cards, chat, files, or the toolbar.
- The full GUI's `▲/▼ Console` toolbar button already calls
  `console::toggle_console()`, but it is only implemented for Windows.
- The Windows console loop creates its own `ConsoleState` and performs its own
  inference. GUI streaming writes only editor cards. Consequently there is no
  common conversation/session or output event stream to synchronize.

The stub must not be incrementally decorated. The fix is to make one editor UI
compile against two inference backends.

## Required invariant

There is one `EditorApp`, one chat/session model, one command protocol, and one
console bridge. Builds differ only in the selected inference backend:

| Build | UI | console bridge | local llama.cpp/CUDA | external OpenAI-compatible API |
|---|---:|---:|---:|---:|
| `build-and-run.py` | yes | yes | yes | yes |
| `build-and-run-api-gui.py` | yes | yes | no | yes |
| console-only local/API builds | no | native terminal/stdio | selected backend only | selected backend only |
| server build | same optional UI/console | yes | yes, only for server/local backend | yes |

Starting the local OpenAI server is a runtime choice (`--server`), not a GUI
variant. API-only builds do not compile, link, or load `llama-cpp-*`, CUDA, or
GGUF code.

## Refactor design

### 1. Replace direct llama calls with an inference boundary

Create `src/inference/mod.rs` with a backend-neutral API:

```rust
pub trait ChatBackend: Send + Sync {
    fn available_models(&self) -> Result<Vec<ModelDescriptor>, ChatError>;
    fn stream_chat(&self, request: ChatRequest, sink: Box<dyn ChatSink>)
        -> Result<GenerationHandle, ChatError>;
    fn cancel(&self, generation: GenerationHandle);
}

pub trait ChatSink: Send + Sync {
    fn event(&self, event: ChatEvent);
}

pub enum ChatEvent {
    Started { request_id: RequestId },
    Delta { request_id: RequestId, text: String },
    Finished { request_id: RequestId, usage: Option<Usage> },
    Failed { request_id: RequestId, message: String },
}
```

Implement `LocalLlamaBackend` behind `local-llama` and move every
`llama-cpp-4`/`llama-cpp-sys-4` use into it. Implement `OpenAiBackend` using
`reqwest` and SSE/non-streaming OpenAI-compatible `/v1/chat/completions`.
`EditorApp::send_to_llama` is renamed `send_chat` and consumes `ChatEvent`; it
must not import `llama_wrapper`.

The local-only GGUF presets, CUDA/offload controls, template rendering,
benchmarking and local server are all `#[cfg(feature = "local-llama")]` UI
controls. API mode shows endpoint/model/key settings in the same cards rather
than a separate shell.

### 2. One feature matrix and one binary

At the root manifest:

```toml
[features]
default = ["gui", "local-llama"]
gui = ["dep:gpui", "dep:gpui_platform", "dep:gpui-component", "dep:rfd",
       "dep:clipboard-win", "dep:async-channel", "dep:ropey"]
local-llama = ["dep:llama-cpp-4", "dep:llama-cpp-sys-4"]
api = []
server = ["local-llama"]
```

`llama-cpp-4` and `llama-cpp-sys-4` become optional dependencies.  The API
launcher must run this same root binary:

```python
# build-and-run-api-gui.py
sys.argv = [str(root / "build.py"), "run", "--no-default-features",
           "--features", "gui,api"]
```

Delete the separate `api-gui` binary after the root `gui,api` build succeeds.
It is the source of the blank window. Keep a separate API-console manifest only
if a dependency-minimal console artifact is needed; it must use the same
`inference` and `console_bridge` crates/modules, not a copied REPL.

### 3. Shared console bridge and protocol

Create `src/console_bridge/` independent of GPUI and of the local backend:

- `protocol.rs`: line-delimited JSON messages, versioned as `gpui-console/1`.
- `hub.rs`: one `ConsoleHub` broadcast fan-out and command dispatcher.
- `native_windows.rs`: allocation/show/hide of a Win32 console.
- `pty_unix.rs`: PTY child spawning/read/write for Linux and macOS.

Protocol examples:

```json
{"v":1,"type":"chat.delta","request":"r42","text":"hello"}
{"v":1,"type":"gui.command","id":"c7","command":"open","args":{"path":"README.md"}}
{"v":1,"type":"gui.result","id":"c7","ok":true,"result":"opened README.md"}
```

All GUI chat events are emitted to `ConsoleHub` **before** being rendered in
cards; all console-submitted chat requests enter the same `ChatCoordinator` as
GUI requests. Thus the same token stream is printed in the terminal and
rendered in GUI think/answer cards. Do not run a second `ConsoleState` with a
separate active model.

For Unix, use a PTY library such as `portable-pty`: spawn the selected native
terminal (`xterm`/`gnome-terminal`/`Terminal.app` policy should be configurable)
or a shell attached to the PTY. The application owns the master side, parses
only protocol-prefixed lines (for example `@gpui {json}`), and forwards normal
text as chat input/output. The PTY reader must run on a background task; GUI
updates are scheduled onto the GPUI executor.

On Windows retain native `AllocConsole`/`ShowWindow`, but rebind CRT/Rust stdio
handles after `AllocConsole` (using `freopen("CONOUT$", ...)` / `CONIN$` or an
explicit handle writer). `SetStdHandle` alone does not reliably redirect
already-created Rust stdio handles. The button must change state only after the
bridge reports success.

### 4. UI behavior

- The existing toolbar button is retained and renamed `Console: Show` /
  `Console: Hide`; it invokes `ConsoleHub::toggle()`.
- API mode displays the identical editor/card layout. Only local-model picker,
  CUDA/offload, GGUF metadata, and local-server actions are absent/disabled.
- API configuration is persisted (`base_url`, `model`, key reference; never
  print a key in terminal events).
- Each user turn and every streamed assistant delta reaches both sinks in
  request order. A console command that edits GUI state receives a structured
  result/error event.

## Acceptance tests

1. `cargo build --no-default-features --features gui,api` resolves no
   `llama-cpp-4`, `llama-cpp-sys-4`, CUDA, or GGUF code (`cargo tree` check).
2. The API executable and local GUI have matching editor/toolbars/cards.
3. Toggle opens/hides a Windows console and attaches/detaches a Unix PTY
   terminal without blocking the GPUI event thread.
4. Submit once in GUI: terminal gets user text plus the exact streamed answer;
   GUI receives the same deltas in cards. Submit once in terminal: GUI receives
   the same user turn and answer.
5. `@gpui` command protocol can open a file and returns a correlated result;
   malformed JSON cannot execute a command.
6. API mode sends OpenAI-compatible requests using `LLM_BASE_URL`, `LLM_MODEL`,
   and `LLM_API_KEY` and supports streamed responses.
7. `--server` is rejected in API-only builds and available only with
   `local-llama`.
