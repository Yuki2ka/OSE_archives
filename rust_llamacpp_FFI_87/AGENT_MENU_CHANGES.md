# Change summary — `@@` menu for the agent (inference-driven, structured answers)

## New files
- `src/common/stream_watch.rs` — chunk-wise watcher for any text stream:
  immediate `@@` stop (junk after `@@` discarded), menu-line cut, `<end_of_turn>`
  cut, true line-start tracking (fixes `a@@b` false positives). Unit-tested.
- `src/common/http_gen.rs` — `HttpGenerator`: OpenAI-compatible streaming
  backend for the agent (SSE → StreamWatcher). `response_format` JSON-schema
  enum for menu choices + one silent retry without it on HTTP 400; tool-role
  flattening to `user` for compatibility. Includes a scripted local-server
  end-to-end test: model opens menu mid-chat, junk cut, answers constrained.

## Major edits
- `src/common/agent.rs`
  - Now backend-independent and compiled in **all** flavors (console/GUI ×
    FFI/API); only `LlamaGenerator` stays gated behind `not(api-only)`.
  - `GenOutcome` lives here (re-exported from `llama_wrapper` for compat).
  - New `AnswerConstraint`: `Choice(n)` / `Line` with `gbnf()` (GBNF grammar),
    `json_response_format()` (strict enum), `accepts()` validator, `directive()`.
  - Agent computes the constraint from the pending menu screen each turn and
    passes it to the generator → **structured output: the model can only
    answer with offered options (e.g. `1`)**.
  - Selector screens now carry a plain directive («Reply with just the option
    number (1-N).»).
  - `Done` carrying a line while the menu is open is treated as the menu
    answer (constrained turns end at EOG, not newline).
  - New `MockGenerator` (`MOCK_CHAT_REPLY`): replays a script with true
    stop/discard/resume semantics for demos/tests.
- `src/common/llama_wrapper.rs` (FFI)
  - `generate(chat, menu_active, on_text, grammar: Option<&str>)`: GBNF
    grammar sampler prepended to the sampler chain when constrained.
  - **Immediate `@@` stop**: returns at marker completion (no newline wait);
    marker + post-marker junk dropped from the stream *and rewound out of the
    KV cache* (`clear_kv_cache_seq`) so it can't leak into the next turn.
  - EOG/`@@` interplay simplified; split-`@` keep-back retained.
- `src/console.rs` — `send_chat` now drives the full agent loop for every
  provider kind (FFI session, HTTP endpoint, mock), returns the transcript;
  selector options/results stream live; new end-to-end console test.
- `src/editor_app/api_agent.rs` — API-GUI `run_agent` implemented (was a
  "not supported" stub): `HttpGenerator` + `Agent::run` + channel
  `ToolHost` bridge into editor blocks.
- `src/common/api_llama_stub.rs` — `Chat::tool_result` (agent needs it in
  API-only builds).
- `src/common/mod.rs` — registers `agent` (ungated), `stream_watch`,
  `http_gen`.
- `README_TOOL_MENU.md` — rewritten: protocol, per-backend matrix, failure
  modes, and step-by-step real use cases.

## Verification
- `api-console` package: `cargo test` → **41 passed** (was 19 before the
  work; + protocol, watcher, constraint, HTTP-server E2E, console E2E tests).
- FFI-side files (`llama_wrapper.rs`, `openai_server.rs`, `menu.rs`,
  `api_agent.rs`) parse-checked with rustfmt; llama.cpp/CUDA builds require
  the Windows prebuilt toolchain not present in this sandbox.

## Console startup + provider list polish (follow-up)
- **Console auto-window hidden at startup** (`src/main.rs`, `src/console.rs`):
  the console-subsystem exe's dead black terminal is now hidden immediately;
  `--console-visible` / `--show-console` starts the GUI with the console open
  AND the REPL running (typing works right away). The Console toolbar button
  still toggles show/hide (first show starts the REPL thread).
- **Provider selector labels** (`src/common/menu.rs::local_file_label`):
  `_models/` prefix removed; when the companion TOML carries the model name
  (`Qwen3.5-0.8B-Q4_K_M.gguf.toml` ↔ `Qwen3.5-0.8B-Q4_K_M.gguf`) the name is
  shown once — `— model: …` is appended only when the names really differ
  (`2.toml — model: Qwen3.5-0.8B-Q4_K_M.gguf`). Unit-tested.
- Docs: `README_CONSOLE.md` documents the new startup flag.

## Console ↔ GUI sync + debug toggle (round 3)

Four reported problems fixed:

1. **Debug on/off flag + button.**
   - CLI: `--verbose` / `--debug` (`src/main.rs`) enables diagnostics at
     startup (`LLAMA_VERBOSE` env still works in FFI builds).
   - GUI: new **🐞 Debug:on/off** toolbar button
     (`src/ui/toolbar.rs` → `explorer.rs::toggle_verbose`) flips
     `llama_wrapper::set_verbose` at runtime and persists the choice in
     settings TOML (`types.rs::AppSettings.verbose`,
     `settings.rs::save_settings`, `editor_app/mod.rs`). The button state is
     reconciled with the effective value (CLI flag forces ON, never OFF).
   - All hot debug output is now gated: per-token
     `Debug: agent generating token i/N` and run banners in
     `llama_wrapper.rs` use `dbg_log!`; `[resolve …]` traces in
     `commands.rs` and all 13 `[menu] …` traces in `llama_agent.rs` check
     `verbose_enabled()`. The API-only stub grew the same gate
     (`api_llama_stub.rs::{VERBOSE, configure_logging, verbose_enabled,
     set_verbose}`).
   - Console is quiet by default now: only real chat traffic prints.

2. **Console-typed chat spawns GUI cards.**
   (`src/console.rs::handle_command`, `src/console_bridge/hub.rs`)
   - New `ConsoleHub::has_command_subscribers()`. When the GUI bridge is
     subscribed, plain text typed into the terminal is forwarded as a
     `chat_submit` envelope (`tty-N` request ids) instead of running the
     legacy local REPL; the GUI spawns a **💬 Terminal user** card
     (`submit_console_chat`), folds the whole canonical doc into chatML and
     sends it — exactly the proposed "console prompt → user block → chatML
     → whole doc to LLM" flow. `@@` menu, menu answers and `exit` stay
     local. Without a GUI (console-only builds) behavior is unchanged.
   - Unit tests: subscriber liveness gate + forwarded-envelope shape.

3. **GUI answers print readably in the console.**
   (`src/console.rs::run_console`, `src/editor_app/llama_agent.rs`)
   - The hub output pump detects a human terminal
     (`std::io::stdout().is_terminal()`): deltas stream as
     `assistant> …text…`, finish closes the line, failures print `[-] …`,
     no raw `@gpui {json}` spam. The versioned JSON-lines protocol is kept
     automatically when stdout is a pipe (PTY/machine bridges).
   - FFI stream mirror bugs fixed: previously only the **first token of
     each coalesced batch** was published (sparse/corrupted transcript) and
     `ChatFinished` was never emitted for GUI sends (dangling
     `assistant> ` line). Batches are now published whole and completion is
     signaled.
   - `exit` in the GUI-flavor console now hides the allocated console
     window instead of leaving a dead terminal behind.

4. **Block → chatML sync (Send saw an empty prompt).**
   (`src/editor_app/files.rs`, `src/editor_app/api_agent.rs`)
   - Root cause: after the one-time startup mirror, `slot_mirror_dirty`
     stays false and keystrokes only bumped `doc_revision`; `build_doc`
     reads slot content as canonical whenever a slot exists, so typed block
     text never reached `build_chat` — Send transmitted the stale (empty)
     slot content.
   - Fix: `setup_dirty_subscription` now writes the live editor text
     straight through to the backing slot on every accepted edit
     (`content_eq`-guarded, silent — the card repaints itself; the per-frame
     deferred preview sync is unchanged). Menu transient text remains
     excluded. This is the missing editor-side counterpart of the existing
     preview-side slot write path (`live_sync_slots_from_preview`).
   - API-GUI parity: `api_agent.rs::submit_console_chat` now also
     `invalidate_doc()` + `refresh_active_preview(...)` before sending, so
     the first console-forwarded turn is guaranteed to be in the doc.

## Verification (round 3)
- `api-console` package: `cargo test` → **44 passed** (+2 console-bridge
  hub tests; all pre-existing suites still green).
- All touched files (incl. `editor_app/*`, `ui/toolbar.rs`, `main.rs`,
  `console.rs`, `console_bridge/hub.rs`, `common/*`) parse-checked with
  `rustfmt --edition 2021`. FFI/GUI crates still require the Windows
  toolchain for a full `cargo build`.
