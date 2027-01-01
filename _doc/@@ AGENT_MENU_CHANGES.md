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
