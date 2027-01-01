# SingleText / ChatML — JS 88

Browser implementation of the SingleText editor: one ChatML document, three
runtime-swappable synchronization backends, and four editable projections of
the same text (source, messages, blocks, explorer). This tree is the JS 88
message-first port of the Rust 88 synchronization architecture; `js_78` is the
string-backed comparison baseline.

This is `js_60` brought up to **v70**, using `py_70` as the reference and
`rust_70` as a cross-check.

---

## What changed from v60

### 1. The parse tree now carries reference arrays

`ChatMLSyntax.parse()` returns `images`, `audios`, and `files` alongside
`messages` and `blocks`, matching `py_70/src/chatml_parser.py`. Three new
syntax-only parsers back them:

| File | Reference |
|------|-----------|
| `src/image-reference-parser.js` | `py_70/src/image_reference_parser.py` |
| `src/audio-reference-parser.js` | `py_70/src/audio_reference_parser.py` |
| `src/path-reference-parser.js`  | `py_70/src/path_reference_parser.py` |
| `src/reference-utils.js`        | shared helpers (line splitting, ID assignment) |

They perform no I/O — only source spans — so a card can appear while a value is
still being typed or streamed. Every reference gets an ID that is kept stable
across edits via the previous tree, so cards, previews, and audio players
survive typing elsewhere in the document.

The JS and Python parsers were verified to produce **byte-identical**
offsets, sources, and kinds over a shared corpus.

Previously the blocks panel re-scanned each message body with `MediaParser` on
every render, which produced index-based IDs that churned on any edit. Video
references still come from `MediaParser` (they are not a distinct array in the
shared tree) but are now deduplicated against the tree arrays.

### 2. Projections

Ported from `py_70/src/projections.py` and `projection_manager.py`:

- `src/projections.js` — `full`, `stats`, `signatures`, `preview`, `base64`
- `src/originals-store.js` — recoverable full text of every folded block
- `src/file-registry.js` — digest-based block ↔ file bindings
- `src/projection-manager.js` — coordinates all three

Each block card now has a projection dropdown plus `LINK` / `SYNC` buttons. The
active document never gains hidden markers: the full form lives in the
originals store, keyed by block ID with a digest and source anchor so a
projection is recovered even after the parser reallocates that ID.

Merges are loss-aware. Editing derived data (statistics) or dropping a folded
definition is **refused** with a `ProjectionMergeConflict` rather than silently
discarding the original.

Two deliberate deviations from the Python reference, both forced by the browser:

- **Signature folding** uses the existing regex `SignatureExtractor` instead of
  Python's `ast`, so it covers every language the explorer supports rather than
  Python only. Merging is correspondingly conservative — a header may be edited
  in place, but definitions may not be added, removed, or reordered.
- **Image projections are async.** `crypto.subtle`, `fetch`, and the filesystem
  adapters are all promise-based, so the projection interface is uniformly
  `async` and the manager awaits every projection.

### 3. File bindings

`FileRegistry` detects external changes by **content digest**, not timestamps,
so rapid edits and coarse timestamp resolution never suppress a conflict
warning. `poll()` never overwrites either side — the new `FILES` toolbar button
surfaces changes and asks before importing.

### 4. LLM provider

`src/llm-provider.js` ports `py_70/src/llm_provider.py`: discovery of LM Studio,
Ollama, and llama.cpp server on localhost plus the Kilo gateway, and streaming
`/v1/chat/completions`. `MODELS` selects a provider (persisted in
localStorage, the browser equivalent of `_models/*.provider.json`); `SEND LLM`
streams a reply into a new assistant message and doubles as a stop button.

Streaming goes through the normal backend edit path, so every backend sees
exactly the workload real typing produces.

### 5. KV-cache highlighting

The ChatML source panel shows how much of the prompt a server could reuse from
its KV cache: **green** up to the first divergence from the text as it stood at
the last inference, **pink** from there on — the point where reuse stops and
recomputation begins.

`src/kv-cache-tracker.js` holds one immutable snapshot and derives the
boundary; it has no DOM access, so the Python and Rust ports can adopt it
as-is. Deriving from a snapshot rather than accumulating edit offsets is what
makes it correct in the awkward cases:

- **undo** back to identical text restores full green on its own;
- **`moveMessage` / `deleteMessage` / `setMessageRole`** bypass `applyEdit`
  entirely, so an offset-tracking design would miss them;
- **appending** a new turn is *not* a break — the one edit a prefix cache fully
  survives, and the common case in chat.

`IMAGINE KV CACHED` marks the current text as fully cached. It calls exactly
the same `markInferred()` the real LLM completion path calls, so the button
exercises production code rather than a mock.

Rendering is a `<pre>` underlay behind the transparent textarea (a textarea
cannot colour sub-ranges), with mirrored scroll and only two spans, so a
repaint is one `replaceChildren`. `test-kv-dom.mjs` asserts the two elements
agree on all thirteen metrics that affect glyph position — that alignment is
the one fragile part of the approach.

Two performance layers: a native-equality fast path (`a === b` before the
char loop) and a revision gate. Measured over 111 k chars: **0.0003 ms** when
nothing was edited, **0.55 ms** worst case.

Known limits, all erring toward predicting *more* recomputation than really
happens: we match characters rather than tokens (the boundary snaps back to the
line start, which can only under-report reuse), we assume prefix-reuse caching,
and we do not model a server evicting our cache.

### 6. Bug fixes

**`ChatDocument.editBlockBody` corrupted text on consecutive edits** (js only —
`py_70` and `rust_70` already had the fix). `editMessageContent` shifts every
range in the message including the edited block's own start, so a second edit
landed at the wrong offset:

```
edit 1 at 0: "// console.log(1)"      ✓
edit 2 at 3: "// conedited\nsole.log(1)"   ✗  (expected "// edited\nconsole.log(1)")
```

The block's body start is an anchor and must stay put; only its end absorbs the
delta. This was caught by the repo's own `test-chat-document.mjs`, which was
failing before this change.

**Signed-int digest formatting.** A bare `^` yields a signed 32-bit int in JS,
so a high bit set rendered as `-1a2b3c4d` and broke the fixed digest width.

**Dead code in `py_70`** (`image_reference_parser.py`): an unreachable defensive
branch after the `splitlines(keepends=True)` loop — the offset it recomputed
was already correct. Removed.

**Text outside message spans was silently destroyed** (all three languages).
`ChatDocument` parsed messages and re-serialized only those, so any prologue,
blank line between turns, or trailing text was dropped on the next serialize:

```
"<|im_start|>user\na\n<|im_end|>\nBETWEEN\n<|im_start|>user\nb\n<|im_end|>\n"
                    -> "<|im_start|>user\na\n<|im_end|>\n<|im_start|>user\nb\n<|im_end|>\n"
```

This also made the backends disagree — `PieceBackend` and `SlotBackend`
preserved that text, `MessageBackend` did not — so switching backends could
change the document. `MessageRecord` now carries the gap that followed it and
`ChatDocument` carries a prologue, making the round trip lossless. Fixed in
JS, Python, and Rust, with regression tests in the first two.

Found by the `append-is-not-a-break` KV test: appending past the last message
reported no text change, because the appended text was being thrown away.

---

## Digest choice

Digests here identify content **within one session** — matching a projected
block to its stored original, or detecting that a linked file changed. They are
never a security boundary and are never compared across implementations, so
each language uses its fastest local option:

| | Function | Why |
|---|---|---|
| **JS** | FNV-1a (`src/digest.js`) | `crypto.subtle` is async and cannot be called from the synchronous parse/projection paths that need a digest. `digest64` runs two FNV-1a lanes for ~64 bits of output — collision-free in practice for one document, a few ns per string. |
| **Python** | `blake2b` | Already in the stdlib and implemented in C, so it is faster than a hand-written Python loop despite being cryptographic. |
| **Rust** | `DefaultHasher` (SipHash-1-3) | In the standard library, no dependency, and far faster than a crypto hash. |

Cross-language ID parity is *not* a goal — IDs are per-session. The
cross-language benchmarks compare `semanticShape()`, which deliberately
excludes IDs and digests.

---

## Layout

```
js_70/
├── index.html                      # shell, styles, script load order
└── src/
    ├── digest.js                   # fast non-cryptographic digests
    ├── reference-utils.js          # shared reference-parser helpers
    ├── image-reference-parser.js   # ┐
    ├── audio-reference-parser.js   # ├ syntax-only, no I/O
    ├── path-reference-parser.js    # ┘
    ├── chatml-parser.js            # ChatML + fences + reference arrays
    ├── chat-document.js            # Message[] authority, ChatML as a view
    ├── piece-backend.js            # PieceTable, direct sync
    ├── slot-backend.js             # SyncPump, bounded queue + backpressure
    ├── originals-store.js          # ┐
    ├── projections.js              # ├ projection subsystem
    ├── file-registry.js            # │
    ├── projection-manager.js       # ┘
    ├── llm-provider.js             # provider discovery + streaming chat
    ├── kv-cache-tracker.js         # KV reuse boundary (DOM-free, portable)
    ├── file-blocks.js              # markdown file chunks
    ├── signature-extractor.js      # multi-language signature folding
    ├── fs-adapter.js               # File System Access / snapshot / memory
    ├── explorer-engine.js          # attachment modes, reconcile
    ├── explorer-ui.js              # explorer tree
    ├── media-parser.js             # video reference discovery
    ├── media-renderer.js           # inline players and previews
    ├── app.js                      # panels, cards, benchmarks, controllers
    └── test-*.mjs                  # suites (see below)
```

## Backends

| Button | Class | Model |
|--------|-------|-------|
| `MessageStore` | `MessageBackend` | `Message[]` is the authority; ChatML is a cached serializer view. Per-message and per-block edits skip document reparsing. |
| `PieceTable` | `PieceBackend` | Single piece-table treap plus a suffix-delta Fenwick tree for offset shifts. Synchronous direct sync. |
| `SyncPump` | `SlotBackend` | Ordered gap-buffer slots behind a bounded, coalescing queue with real backpressure. |

All three satisfy the same protocol (`text`, `scan`, `applyEdit`, `reset`), so
projections, the explorer, and the benchmark harness are backend-agnostic.

## Running

Any static server; the File System Access API needs a secure context
(`localhost` counts):

```sh
cd js_70 && python3 -m http.server 8000
# http://localhost:8000
```

## Tests

```sh
node src/run-tests.mjs           # everything
node src/test-projections.mjs    # one suite
```

| Suite | Checks | Covers |
|-------|--------|--------|
| `test-chat-document.mjs` | — | `Message[]` authority, lazy parse, block-edit offsets |
| `test-backends.mjs` | — | all three backends agree |
| `test-unicode-backends.mjs` | 58 | astral planes, RTL, surrogate-pair edit boundaries |
| `test-explorer.mjs` | 87 | attachment modes, reconcile, signatures |
| `test-references.mjs` | 34 | reference parsers + tree integration *(new)* |
| `test-projections.mjs` | 51 | projections, originals, file registry *(new)* |
| `test-kv-cache.mjs` | 69 | KV boundary, undo, structural ops, streaming *(new)* |
| `test-app-boot.mjs` | 58 | full DOM boot, editing, switching, pickers *(new)* |
| `test-kv-dom.mjs` | 59 | underlay, metrics alignment, IMAGINE button *(new)* |

The DOM suite needs jsdom:

```sh
npm install jsdom --no-save
```

It loads the real `index.html` with every script and drives the app as a user
would — catching wiring regressions (missing globals, bad selectors, load-order
mistakes) that the unit suites cannot.
