# Architecture note — Message model vs. PieceTable/Slot sync backends

**Context.** rust_56 had `md blocks ↔ chatML` 3-way sync over two swappable backends:
`PieceBackend` (single piece-table treap + Fenwick position shifts) and `SlotBackend`
(SyncPump bounded queue + per-slot `GapBuffer`). rust_83 added a third backend,
`MessageStore`, where a `Vec<MessageRecord>` is the source of truth and ChatML is
treated as a *serializer/view*. Benchmarks showed it faster. You now doubt whether the
message architecture is implemented right, or whether the message list should only be a
storage source of truth while the *sync* continues to be done by piece/slot.

Short answer: **your instinct is essentially correct — and the "message is faster" result
is at least partly a benchmark artifact.** Below is the diagnosis and a concrete target
architecture.

---

## 1. What `MessageBackend` actually does today (complexity per op)

The good part is genuinely good: `MessageBackend` owns discrete `MessageRecord`s (id,
role, content, blocks, metadata, trailing whitespace) with stable IDs, and it offers
**message-relative** edit primitives (`edit_message_content`, `edit_block_body`,
`set_message_role`, `move_message`, `delete_message`) that are scoped to one message and
don't re-parse the document (`chatml_parser` parses are lazy/cached).

The problems are in how it satisfies the shared `SyncBackend` contract:

| Path | What it does | Complexity |
|---|---|---|
| `edit_message_content` (message-native) | `content.replace_range(s..e, inserted)` on one flat `String` | O(message len) memmove, fine for small msg |
| `apply_edit(start,end,ins)` (trait method) | calls `to_chatml()` → **serializes the whole document** to a `String`, then maps the absolute range into a message, else does a full splice + `reset_chatml()` **re-parse** | **O(N) per keystroke** when driven through the generic path |
| structural edit (add/remove message, edit around fences/names) | rebuilds the whole tree + message list | O(N) |
| `shift_block_ranges_for_message_edit` | iterates **every** entry in `block_ranges` HashMap to shift offsets | O(B) per edit |

So the message model has **re-implemented the piece table's offset bookkeeping** (the
`message_ranges` / `block_ranges` HashMaps that must be shifted on every edit) but with a
worse per-edit complexity than the piece table's Fenwick tree (O(log N)). And its generic
`apply_edit` path — which is the *trait's core method* and the exact thing the benchmark
measures — is O(N) per call.

## 2. Why the tests/benchmark show "message is faster" (and why that's fragile)

The benchmark (`run_bench_scenario`) does essentially:

```
body_end = scan()[0].body_end          // fixed once
for each token: backend.apply_edit(body_end, body_end, ch)
```

Three reasons this is not a fair or robust "message wins" signal:

1. **It drives the generic `apply_edit` path, not the message-native path.** That is the
   *worst* path for `MessageBackend` (full serialize + possible reparse). If anything it
   should be *slower* than piece/slot here — and it sometimes is.
2. **At small N, constant factors beat asymptotics.** The doc is a few KB. A flat
   `Vec<String>` + `String` `replace_range`/serialize is straight SIMD-optimized memcpy,
   while the piece table pays per-op treap allocation/indirection. So `MessageBackend`
   can win wall-clock at small doc sizes purely from cache-friendly flat strings, and
   lose badly at large sizes. That win is not an architectural property; it's a
   "fast at toy size" property.
3. **The fixed `body_end` is stale after the first insert** for all backends, which
   further muddies what's actually being measured.

So "tests show better performance" should not, on its own, justify keeping the message
model as the *text-sync engine*.

## 3. Answering your question directly

> Should the message list just be a storage source of truth, with sync done by
> piece_table or slot?

**Yes — split the two concerns.** You have two genuinely different kinds of state, and
forcing them into one structure is what creates the awkwardness:

- **Structure / semantics:** which messages exist, their order, roles, stable IDs,
  blocks, metadata, trailing whitespace. This is a *list* — piece/slot don't model it well.
  → Owned by the `MessageRecord` list. **This part of your message architecture is right
  and should stay.**
- **Text / editing:** contiguous character edits within a message body or block body —
  which is exactly what per-keystroke typing and **LLM streaming appends** produce. This
  is a *sequence* — a piece table or a gap buffer does this best.
  → Owned by a piece-table / slot backend.

The current `MessageBackend` blurs these: it stores content as a flat `String` and does
`replace_range`, so the *text* engine is re-invented inside the message record.

### Recommended shape

```
MessageStore (Vec<MessageRecord>)        ← structural source of truth
   │  owns order / role / id / metadata / trailing / block membership
   ▼
Per-message text engines                 ← the sync workhorses
   one PieceTable OR one GapBuffer/Slot per message body
   (the existing SlotBackend is already "one slot = one prose/block,
    each with its own GapBuffer" — it maps almost 1:1 to a message)
   ▼
Derived, never authored                  ← computed on demand, cached by revision
   ChatML serialization, block scan, absolute offsets
```

Two rules that make it clean:

- **The message list is the only thing you author directly** (structural ops). All text
  edits are routed into a message's text engine by stable `message_id`, **not** by an
  absolute document offset.
- **Never keep overlapping caches as co-truths.** Today `ChatDocument` juggles
  `messages`, `chatml_cache`, `tree_cache`, `message_ranges`, `block_ranges`,
  `prologue`, `trailing`, `raw_text` with two different invalidation rules
  (`invalidate` vs `invalidate_views_only`) that can silently disagree. Under the split
  architecture, the *only* authoritative state is `messages` + per-message text engines;
  everything else is recomputed from a single revision counter.

## 4. The two ways to get there (pick one — don't do both fully)

**Option A — Commit to message-native (recommended).** Drop the idea that the message
backend must satisfy the absolute-offset `apply_edit` contract at all. Make
`edit_message_content` / `edit_block_body` (message/block-relative) the *primary and
only* edit path the app uses, keep absolute offsets purely as derived output for display,
and give each message a gap buffer (the slot backend's `GapBuffer` is directly reusable)
so LLM streaming appends are O(1)-ish. Rewrite the benchmark to measure the *real*
workload: end-appends to one message (streaming), block-body typing, structural moves.

**Option B — Message list as a thin index over piece/slot.** Keep the message list as the
structural truth but have all text edits go through a piece table / slot backend; the
message list just maps `message_id → (slot/range)` and is reconciled explicitly when the
structure changes. This is closer to your stated hypothesis and to how the code already
falls back (`apply_message_body_edit` maps a stable id to a body range and calls
`apply_transaction`, i.e. it already bridges message-relative → absolute).

The trap to avoid: **keeping all three backends as swappable peers that must each
implement the full absolute-offset `apply_edit`.** That forces `MessageBackend` to carry
its O(N) serialize/reparse path, which is both the source of the misleading benchmark and
the reason the message model can't cleanly beat piece/slot on the generic path.

## 5. Priorities if you refactor

1. Make message/block-relative edits the only edit entry point (remove reliance on
   absolute `apply_edit` for the message path).
2. Back each message body with a gap buffer (reuse `SlotBackend`'s `GapBuffer`) so
   streaming appends don't do O(message) memmove.
3. Replace the hand-rolled `block_ranges`/`message_ranges` shifting (O(B)/O(M) per edit)
   with either the piece table's Fenwick `PositionShiftIndex` or a single derived offset
   map rebuilt on structure changes.
4. Fix the benchmark: measure message-native edits + realistic LLM-streaming appends, on
   both a small and a large (e.g. 100KB+ single message) document, so the asymptotic
   difference shows up instead of being hidden by constant factors.
5. Make sure whatever layer does this still preserves the non-edit invariants the other
   backends already handle: trailing whitespace between messages, prologue text, and
   `revision`-keyed cache invalidation.
