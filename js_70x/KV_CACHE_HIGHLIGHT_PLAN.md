# KV-cache highlighting — architecture plan

> **Status: implemented in all three languages.**
>
> | | Core logic | GUI | Tests |
> |---|---|---|---|
> | **JS** | `src/kv-cache-tracker.js` | `<pre>` underlay + controller in `app.js` | `test-kv-cache.mjs` (69), `test-kv-dom.mjs` (59) |
> | **Python** | `src/kv_cache_tracker.py` | `gui/kv_highlight.py`, Tk text tags | `test_kv_cache_tracker.py` (18), `test_kv_highlight.py` (12) |
> | **Rust** | `core/src/kv_cache.rs` | egui layouter in `eframe-frontend/src/ui.rs` | 13 inline `#[test]`s |
>
> All three produce **identical boundaries** on a shared 10-case corpus.
> Per-message-card highlighting (§4b) was deliberately **not** built: it would
> fight the Markdown and code highlighting in those views.

Show, in the ChatML source panel, how much of the prompt a server could reuse
from its KV cache (**green**) and where reuse stops so everything after must be
recomputed (**pink**).

---

## 1. The core insight

Don't track edits. Track **one immutable snapshot** of the text as it was when
inference last ran, then derive the boundary:

```
breakAt = commonPrefix(cachedText, currentText)
green   = [0, min(breakAt, cachedText.length))
pink    = [min(breakAt, cachedText.length), end)
```

The `min` matters: text typed *past* the end of the cached prompt is new, so it
is pink even though it trivially "matches" (there is nothing to match against).

Deriving the boundary instead of accumulating edit offsets buys four properties
free — I verified each against the real backends:

| Case | Result |
|------|--------|
| **Edit then undo back to identical text** | boundary returns to full green automatically. An edit counter would stay stuck pink. |
| **Structural ops** (`moveMessage`, `deleteMessage`, `setMessageRole`) | correctly detected (broke at 737 / 372 / 227 chars). These bypass `applyEdit` entirely, so an offset-tracking design would miss them. |
| **Append a new turn at the end** | prefix = full snapshot length → **no break**, which is exactly right: appending is the one edit a KV cache survives. |
| **Two edits, later one first** | naturally reports the earliest break; no need to track "closest to begin" separately. |

This is why the recommendation is snapshot-diff rather than edit-tracking.

## 2. Performance

`commonPrefix` measured **0.63 ms over 243 k chars** — fine, but not per
keystroke. Two layers of mitigation, both measured:

**(a) Native-equality fast path** (adopted from the reviewed design — its best
idea). Before scanning char-by-char, try the engine's built-in compare:

```js
if (a.length === b.length && a === b) return null;   // no divergence
```

A hand-written loop runs in the interpreter; `===` on strings drops into
optimised native code (and often hits pointer-equality or a length check
first). The win on the *most common* case — nothing edited since inference —
is large:

| | identical, 200 k chars | diverges at end |
|---|---|---|
| **JS** naive loop | 1.076 ms | 1.045 ms |
| **JS** with fast path | **0.0006 ms** (1800×) | 1.061 ms |
| **Python** naive loop | 10.99 ms | — |
| **Python** with fast path | **0.0002 ms** (55 000×) | — |

It costs one line and only helps, so it goes in both ports. It matters far more
in the Python GUI, where a per-character loop is genuinely slow.

**(b) Revision gate.** Cache the result and recompute only when the document
actually changed:

```js
if (backend.revision !== lastRevision) recomputeBoundary();
```

`revision` already increments on every mutation, so this is a single integer
compare on the hot path. Recompute is O(prefix) and early-exits at the first
differing char, so a break near the top of the document is nearly free.

Also worth keeping from the reviewed design: compute highlights **only for
visible panels**, inside the existing 120 ms-debounced sync rather than on a
new timer.

## 3. Rendering

`<textarea>` cannot colour sub-ranges. Standard fix: a `<pre>` painted behind a
transparent textarea, sharing identical font/padding/`white-space:pre`, with
scroll mirrored on the `scroll` event.

```
.source-wrap  position:relative
  ├── pre.kv-underlay   absolute inset 0, z-index 0, aria-hidden
  │     <span class="kv-green">…</span><span class="kv-pink">…</span>
  └── textarea#source   position:relative, z-index 1, background:transparent
```

Two spans only, so a repaint is one `replaceChildren` — no per-token DOM. Keep
the existing `.source` metrics byte-identical between the two elements or the
text will visibly drift; that is the one fragile part and deserves a test.

Colours: green `#2cab63` at ~14 % alpha, pink `#ff5b35` at ~10 % (both already
in the palette). Background tints, not text colour, so contrast is unaffected.

## 4. State ownership

New `src/kv-cache-tracker.js` — deliberately **not** in `app.js`, and with no
DOM knowledge, so the Python and Rust ports can adopt the same logic:

```js
class KvCacheTracker {
  markInferred(text)        // snapshot after a completed LLM reply
  boundary(currentText)     // -> { breakAt, cachedLength, dirty }
  clear()
}
```

Ownership mirrors the projection manager: the tracker survives backend swaps
(the cached prompt is a property of the *conversation*, not of the storage
engine), and `switchBackend` re-points it rather than rebuilding it.

## 4b. Two traps to avoid

Both were found by testing a reviewed alternative design that got the core
algorithm right but tripped on integration. They are easy to repeat.

### Coordinate spaces: whole-document snapshot vs per-message body

The snapshot is the **whole document**; a message card's editor holds only
**one body**. Comparing them directly is meaningless — I measured a real
3-message doc where the assistant card reported a break at char 0 with
*nothing edited*, because `"It is 4.\n"` diverges from the document at its very
first character. Every card except the first was wrong.

Whatever range a highlighter receives must be rebased into the coordinate space
of the widget it paints:

```
cardBreak = clamp(globalBreak - bodyStart, 0, bodyLength)
```

The source panel needs no rebasing (it *is* the whole document), which is why
shipping the source panel first — as in the build order below — sidesteps this
entirely. It becomes real work only when highlighting message cards.

### Tk indices are `LINE.COLUMN`, not flat offsets

For the Python port: `area.tag_add("kv_valid", "1.0", f"1.{break}")` looks like
a flat offset but is not. Given `"line one\nline two\nline three"` and a break
at 20, Tk resolves `"1.20"` against line 1 — which has 8 characters — and
clamps, so the highlight stops at char 8 instead of 20. Any multi-line body
silently mis-paints.

Use `area.index(f"1.0 + {break} chars")` to convert a flat offset into a real
index. The JS underlay is immune (it slices strings directly), but the Python
and Rust ports need this.

## 5. Wiring

| Trigger | Action |
|---------|--------|
| LLM stream completes | `markInferred(backend.text())` — the whole prompt **plus** the reply is now in the server's cache |
| `IMAGINE KV CACHED` button | `markInferred(backend.text())` — identical call, which is what makes the button a faithful simulation rather than a separate code path |
| `RESET` / document load | `clear()` → no highlighting |
| Backend switch | keep the snapshot; re-point the tracker |

The test button being *the same call* as the real path is the main design
choice here: it means the button exercises production code, not a mock.

## 6. Honest limitations

- **Characters, not tokens.** A real KV cache breaks at a *token* boundary, so
  the true break is at or slightly before ours. Snapping backward to the last
  newline is a cheap, always-conservative approximation and worth doing;
  exactness needs the server's tokenizer.
- **Assumes prefix-reuse caching.** Correct for llama.cpp / LM Studio / Ollama.
  Servers doing block-level or paged reuse would recover sooner than we show.
- **Single conversation.** No modelling of a server evicting our cache because
  another client took the slot — we would show green while the server has
  discarded it.

All three fail in the same direction: we predict *more* recomputation than
actually happens. For a "is my next turn going to be slow?" indicator, that is
the right way to be wrong.

## 7. Build order

1. `kv-cache-tracker.js` + unit tests (pure logic, no DOM) — covers undo-restore,
   structural ops, append-no-break, past-cache-end, and the fast path
2. Underlay markup/CSS + scroll sync, with a metrics-alignment test
3. Wire `markInferred` into the LLM completion path
4. Add `IMAGINE KV CACHED` button
5. Status-bar readout: `kv: 12,431 / 18,902 chars (66% reusable)`
6. *(optional, later)* per-message-card highlighting — needs the rebasing from
   §4b; the source panel does not

**Build outcome.** Steps 1–5 are done and all measurements held: the fast path
gives 0.0003 ms on the unedited path vs 0.55 ms worst case over 111 k chars.
One surprise — the append-is-not-a-break test failed on first run, and the
cause was not the tracker but a pre-existing data-loss bug in
`ChatDocument`: `MessageBackend` silently discarded any text outside a message
span (prologue, blank lines between turns, trailing text), while
`PieceBackend` and `SlotBackend` preserved it. Fixed in all three languages;
see README.

## 8. Comparison with the reviewed design

Independent convergence on the core: snapshot after inference, first divergence
is the break, green before / pink after, no edit-tracking. I verified both
range functions against seven edge cases (identical, insert, append, delete,
edit-at-0, cleared, no-snapshot) — **identical output on all seven**. That
agreement is good evidence the approach is right.

**Adopted from it:**

- the native-equality fast path (§2) — the strongest single idea in either
  document, and one I had missed; 1800× in JS, 55 000× in Python on the
  no-edits case
- reuse the existing 120 ms debounce and skip hidden panels rather than adding
  a new timer

**Kept from this plan:**

- deriving from a snapshot rather than accumulating edit offsets, *specifically*
  because it survives undo-to-identical and catches `moveMessage` /
  `deleteMessage` / `setMessageRole`, which bypass `applyEdit` — measured
  breaks at 737 / 372 / 227 chars
- treating **append-at-end as no break**. The reviewed design's table states
  "any edit shifts token positions downstream", which is not true of appending
  — the one edit a prefix KV cache fully survives, and the common case in chat.
  Both implementations happen to compute this correctly (`min(i, len(snapshot))`
  falls out of the length check), but the stated rationale would justify
  flagging it pink; worth being explicit so it is not "fixed" later
- the tracker as a DOM-free module, so py/rust can share the logic
- token-vs-character honesty (§6), which the reviewed design does not mention

**Corrected in it:** the two integration bugs in §4b, both reproduced.
