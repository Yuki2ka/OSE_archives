# `@@` tool menu — interactive command tree that the *model* can drive

One menu protocol, implemented once in `src/common/agent.rs`, used identically by
every build flavor: **console / GUI** × **FFI (local GGUF) / API (OpenAI-compatible HTTP)**.

```text
model/user prints "@@" on its own line
        │
        ▼  generation stops IMMEDIATELY
selector options appear inline ("menu opened: ... 1 open  2 close ...")
        │
        ▼  generation continues, CONSTRAINED
model answers with one of the offered options (e.g. "1")
        │
        ▼  repeat until the menu closes
menu collapses into a single result; the model continues its answer with it
```

## What changed / how it works now

1. **Chat output (inference) invokes `@@`.** The agent watches the token/delta
   stream itself. When the model prints `@@` at a line start, the menu opens —
   the model is using the menu as a tool, mid-answer, by its own decision.
   The user can also type `@@` into an assistant block / the console menu REPL
   (same `MenuSession` either way).

2. **Inference stops immediately at `@@`; everything after it is removed.**
   - FFI: the decode loop returns the moment the marker is complete — it no
     longer waits for a newline. The marker *and any tokens the model had
     already sampled after it* are discarded from the visible stream **and
     rewound out of the KV cache** (`clear_kv_cache_seq`), so they cannot leak
     into the next turn's prefix even when the model ignores the protocol and
     "streams faster than we can stop it".
   - API: SSE deltas go through a shared `StreamWatcher`
     (`src/common/stream_watch.rs`); at `@@` the connection is dropped, the
     junk in the rest of the chunk (and all later chunks) never reaches the
     transcript.
   - Line-start tracking was fixed: `a@@b` mid-word no longer misfires just
     because earlier characters were already flushed.

3. **Selector options are placed, then inference continues.** The rendered
   screen (`render_current`) plus a plain directive
   («Reply with just the option number (1-N).») is injected as a tool message
   and streamed to the UI; generation resumes on the same agent loop.

4. **Structured output: the model can only answer with the provided options.**
   The agent derives an `AnswerConstraint` from the pending screen each turn:
   - FFI: a GBNF grammar sampler is prepended to the sampler chain
     (`LlamaSampler::grammar`), e.g. for a 3-option selector:
     ```text
     root ::= choice
     choice ::= "1" | "2" | "3"
     ```
     llama.cpp masks every non-matching token — sampling anything but `1`/`2`/`3`
     is impossible. Free-text `Ask` steps are constrained to a single line
     (`root ::= [^\r\n]*`).
   - API: the segment is sent with
     `response_format = {"type":"json_schema","json_schema":{"name":"menu_choice","strict":true,"schema":{"type":"string","enum":["1","2","3"]}}}`
     (works on llama.cpp server, LM Studio, vLLM, OpenAI). If the server
     answers 400 about `response_format`, the request is retried once without
     it and the menu's own *validate and re-ask* loop
     («please type a number 1..N») keeps the protocol correct.
   - Constrained turns end at EOG right after the digits; the agent treats a
     `Done` carrying a line *while the menu is open* as that menu answer
     instead of the final answer.

5. **Same code everywhere.** `Agent` + `Generator` + `GenOutcome` +
   `AnswerConstraint` live in `src/common/agent.rs` (compiled in all four
   packages). Backends: `LlamaGenerator` (FFI), `HttpGenerator`
   (`src/common/http_gen.rs`, API), `MockGenerator` (`MOCK_CHAT_REPLY`, tests &
   demos). Mode differences are zero by construction.

## Real use cases (step by step)

The default tree (12 root items): `open, close, save, ping, search, generate,
rand, read functions, model, speed status, speed flush, speed discard`.

### 1. Console chat — the model picks a tool mid-answer (FFI *or* API build)

```text
you> use the menu to generate a random color in hex, then report only that hex value
assistant> I will use the command menu for that.
menu opened:                                   ← segment stopped at "@@"; junk after it discarded
type a number to select command:
  1 open
  ...
  7 rand
  ...
Reply with just the option number (1-12).
7                                              ← constrained answer (grammar / response_format)
what random?
  1 float
  2 color
Reply with just the option number (1-2).
2
format?
  1 str
  2 hex
Reply with just the option number (1-2).
2
#aabbcc                                        ← menu collapses to its result
The hex color is #aabbcc.                      ← model continues with the fact
```
Why it matters: the model *decided itself* to use the tool, was **forced** to
give a valid selection at each step (it literally cannot sample `banana`),
and got a deterministic result to reason about — no JSON to parse, no invalid
tool calls.

### 2. GUI agent on a local model — open a big file safely

User clicks **Agent** with the task «inspect `_notes/internet.tool.txt` and
summarize it». Behind the scenes:

1. model streams `To inspect that file I'll open it.` then `@@` → menus opens;
2. answer constrained to `1..12` → `1` (open);
3. the `open` step is a free-text `Ask`: model is constrained to **one line**
   and answers `_notes/internet.tool.txt`;
4. the file is >10 KB, so the menu's dynamic branch asks
   `this file is big ... how to open it?` with `1 include only signatures`,
   `2 full text` — the model picks `1`;
5. the signatures view is the collapsed result; the model writes the summary
   using it.

The FFI run keeps one `GenContext` for the whole session: the KV prefix is
reused between menu turns, so each step only prefills the injected screen.

### 3. GUI/API mode with LM Studio (or llama.cpp server)

Same flow as (2), over HTTP: `HttpGenerator` streams SSE, cuts at `@@`
immediately, and menu answers carry the JSON-schema enum. On a backend that
doesn't understand `response_format` (e.g. a bare OpenAI proxy), the enum is
dropped after one 400-retry and the «please type a number 1..N» re-ask loop
guarantees progress anyway.

### 4. Model self-interrogation / decision points

A menu can be a *contract* for model decisions, not just tool plumbing:

```text
menu:
prefer 1 or 2 or none?
  1 keep the current draft
  2 regenerate a shorter version
  3 none
```
The answer is guaranteed to be exactly one of the options — parseable without
any NLP, and cheap (one sampled token per decision).

### 5. User-drivable same menu (unchanged)

- Console: type `@@` then numbers in the REPL.
- GUI (FFI build): type `@@` on its own line inside an assistant block and
  press Enter — the block drives the same `MenuSession` and the result
  replaces the region.
- Mock/demo/tests: set `MOCK_CHAT_REPLY` to a script like
  `Let me open the menu.\n@@\n7\n2\n2\nDone.` — `MockGenerator` replays it with
  the exact stop/resume semantics of a real model (see
  `agent::tests::mock_generator_replays_a_full_menu_session`).

## Failure modes, all covered

| situation | behavior |
|---|---|
| model keeps streaming after `@@` | junk discarded (stream cut / KV rewind) |
| model answers `banana` to a selector | menu re-asks «please type a number 1..N»; with structured output this can't be sampled in the first place |
| server rejects `response_format` | one silent retry without it; menu re-ask loop as the safety net |
| `@@` split across tokens/deltas | the watcher/holding buffer waits for the second `@` before emitting |
| `@` inside a word (`a@@b`) | not a menu open (true line-start tracking) |
| model never stops opening menus | `max_turns` budget turns off the loop |

## Where the code lives

- `src/common/agent.rs` — agent loop, `GenOutcome`, `AnswerConstraint` (GBNF /
  JSON-schema / validator / directive), `MockGenerator`, scripted tests.
- `src/common/stream_watch.rs` — chunk-wise watcher (immediate `@@` stop,
  menu-line cut, `<end_of_turn>` cut), shared by HTTP + mock paths.
- `src/common/http_gen.rs` — OpenAI-compatible streaming `Generator`
  (`response_format` + retry, tool-role flattening).
- `src/common/llama_wrapper.rs` — FFI decode loop (immediate stop, KV rewind,
  grammar sampler chain).
- `src/console.rs` — REPL chat now runs the full agent loop (FFI & API builds).
- `src/editor_app/llama_agent.rs` (FFI GUI) and `src/editor_app/api_agent.rs`
  (API GUI) — the same `Agent::run` driving editor blocks via a `ToolHost`
  channel bridge.
