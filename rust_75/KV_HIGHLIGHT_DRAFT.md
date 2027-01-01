# GPUI KV-cache highlight — draft notes

Draft implementation of the KV-cache highlight for the GPUI frontend, matching
the eframe frontend and the web build. Requested as unverified draft, but the
sandbox turned out to be able to build GPUI, so:

> **`cargo check -p singletext-gpui` passes clean** — no errors, no warnings
> from `main.rs`. Types, borrows, and the `gpui-component` API are verified.
> **Not** runtime-tested: there is no display in the sandbox, so nothing has
> actually been painted on screen.

## What changed in `src/main.rs`

| Area | Change |
|---|---|
| imports | `HighlightStyle` from `gpui`; `TextDecoration`, `TextDecorationCollection` from `gpui_component::input` |
| consts | `KV_GREEN` / `KV_PINK`, same tints as the other two frontends |
| `SingleTextView` | `kv_decorations: Option<TextDecorationCollection>`, `kv_prev: Option<(usize, usize)>` |
| new method | `sync_kv_highlight(&mut self, cx)` |
| `render` | calls `sync_kv_highlight` right after `sync_editors_from_engine` |
| toolbar | `IMAGINE KV` button before `RESET` |
| statusbar | `kv 123/456 (27%)`, green when clean, salmon when dirty |

No changes to `core/` — it already exposes everything needed
(`app.kv_mark_inferred()`, `app.kv_boundary()`, `app.kv_cache.cached_text()`,
and the free functions `common_prefix_len` / `snap_to_line_start`). All of
these were compile-verified against the real crate.

## Why decoration collections

`gpui_component` ships a Monaco-style decorations API
(`crates/ui/src/input/decorations.rs`), which is a better fit than anything I
would have hand-rolled:

- **ranges are UTF-8 byte offsets** — exactly what `KvBoundary` reports, and it
  already guarantees a char boundary, so no conversion and no panic risk;
- **ranges follow subsequent edits automatically**, so the highlight does not
  smear while the user types between repaints;
- **`normalize()` clips out-of-range decorations and drops empty ones**, so a
  boundary computed one frame before the document shrinks is still safe, and
  an all-green or all-pink document needs no special case;
- **collections are independent and layered**, so this cannot disturb
  tree-sitter syntax highlighting or LSP diagnostics on the same input.

I checked the upstream source rather than guessing: `set_highlighter()` is
tree-sitter *language* selection, not arbitrary ranges, and the `bg_segments`
path in `element.rs` is fed from LSP document colours. `create_decorations_collection`
is the intended public entry point.

## Implementation notes

**Lazy creation.** `create_decorations_collection` needs `&mut Context<InputState>`,
which `SingleTextView::new` does not have. The collection is therefore created
on first paint and reused after that.

**Repaint gating.** `sync_kv_highlight` early-returns when
`(green_end, current_length)` is unchanged. Without this, every frame would
call `collection.set(...)` → `cx.notify()` on the input entity, which in a
retained-mode UI is a self-sustaining repaint loop. This is the GPUI analogue of
the revision gate in the other two ports.

**Ordering.** Called *after* `sync_editors_from_engine` so decoration ranges
apply to the text the user is actually looking at this frame, not the previous
value.

**Status label borrow.** The statusbar readout recomputes the boundary from
`engine.kv_cache.cached_text()` instead of calling `kv_boundary()`, because at
that point `engine` is an immutable borrow and `kv_boundary()` takes `&mut self`
for its memo. Slightly redundant work, but it avoids restructuring the existing
status-destructuring block.

## What to check when you run it

1. **Does anything paint at all?** Click `IMAGINE KV` — the whole source pane
   should tint green. If nothing happens, the likely cause is that the
   decoration never got created: check that `sync_kv_highlight` is reached in
   `render` and that `self.source_input` is the pane you are looking at.
2. **Text colour.** `split_runs_by_bg_segments` in gpui-component forces text to
   black or white based on background lightness *for LSP bg segments*. The
   decoration path uses `HighlightStyle` instead, which should leave the
   foreground alone — but if the text turns white on these pale tints, that is
   why, and the fix is to set `color` explicitly in the `HighlightStyle`.
3. **Repaint loop.** If the CPU spins, the `kv_prev` gate is not holding —
   verify `kv_boundary()` returns a stable `green_end` for unchanged text.
4. **Contrast with the theme.** `KV_GREEN`/`KV_PINK` were picked for the light
   theme. On a dark theme they will likely need inverting.
5. **`.into()` on the colour.** `gpui::rgb()` returns `Rgba`;
   `background_color` wants `Hsla`. The `.into()` is doing that conversion and
   it compiled, but if you refactor, keep it.

## Not done

- **The GPUI binary was never linked** — `cargo check` completes, but a full
  `cargo build`/`cargo test --workspace` exceeds the sandbox time limit. Linker
  errors, if any, would surface on your machine.
- **No runtime verification.** No display in the sandbox.
- **Per-message-card highlighting** is intentionally absent in all three
  frontends: it would fight the Markdown and code highlighting in those views.
