# KV-cache highlighting — architecture plan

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
keystroke. Cache it:

```js
if (backend.revision !== lastRevision) recomputeBoundary();
```

`revision` already increments on every mutation, so this is a single integer
compare on the hot path. Recompute is O(prefix), and it early-exits at the
first differing char — a break near the top of the document is nearly free.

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
   structural ops, append-no-break, past-cache-end
2. Underlay markup/CSS + scroll sync, with a metrics-alignment test
3. Wire `markInferred` into the LLM completion path
4. Add `IMAGINE KV CACHED` button
5. Status-bar readout: `kv: 12,431 / 18,902 chars (66% reusable)`
