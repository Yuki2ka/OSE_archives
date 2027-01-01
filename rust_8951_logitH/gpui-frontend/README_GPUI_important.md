# GPUI frontend — how it works (and how to work with it)

This document explains the architecture of `gpui-frontend/` and the **non-obvious
GPUI-specific rules** that make it work. The engine in `core/` is GUI-agnostic and
shared with the egui frontend; everything here is about wiring that engine to
GPUI + `gpui_component`.

## 1. The One Big Difference From egui

egui is *immediate mode*: every frame it tears down and redraws the whole UI and
reads the engine directly, so any engine mutation is visible next frame for free.

GPUI is *retained / declarative*: the view (`SingleTextView`) only re-renders when
something calls `cx.notify()` on it. The engine is an `Entity<SingleTextApp>`, and
**`Entity::update(...)` does NOT automatically notify observers.** So if the engine
changes but nobody notifies the view, the view (and the editors it owns) goes stale:
block→source projection looks broken, RESET / scans appear not to apply, etc.

**Rule:** every mutation of the engine must call `ecx.notify()` on the engine
entity so the view's `cx.observe(&engine, …)` re-renders. This is done in:
- the source-edit subscription,
- both block-edit subscriptions (`sync_block_inputs` + `build_block_inputs`),
- the toolbar buttons (+NEW BLOCK / RESET / SAVE AS),
- inside `tick()` (so drained scan results / fired timers re-render the view).

## 2. `InputState` is stateful — you must push text back in

egui's `TextEdit` is stateless (`&mut String` each frame). GPUI's `gpui_component`
`InputState` is a persistent entity. After any engine change, call
`state.set_value(text, window, cx)` to reflect it in the widget. If you don't, the
editors never update on external changes (reset, open, scan, cross-editor
projection).

Two hazards with `set_value`:
- **Echo loop:** `set_value` already sets `emit_events = false` during the replace,
  so pushing into an editor does *not* re-fire its `Change` subscription. Good.
- **Caret reset:** `set_value` resets the selection to `0..0`. If you call it on the
  editor the user is actively typing in, it interrupts their typing. So
  `sync_editors_from_engine` skips `set_value` when the editor is focused AND the
  only difference vs the engine is a trailing newline (a common post-scan artefact).
  The `force_sync_editors` engine flag overrides this for Reset/Undo/Open, which must
  clobber the focused editor unconditionally.

## 3. THE bug that bit us: stale `b_start` on invalidated mappings

Each block edit computes a model offset `b_start = block_position(block, BodyStart,
position_shifts)` and applies `fallback_diff` at `b_start + local_offset`.

When you edit a block, the engine marks that block (and following blocks)
`mapping_valid = false` and schedules an async structure scan. **While the mapping is
invalid, `block_position` returns a STALE offset.** If the user types again before
the scan completes, applying at that stale offset lands the edit in the WRONG block
— typically the block *above*. That is exactly the reported "editing a block affects
the block above" symptom.

**Rule (the fix):** the block-edit subscription reads the current block and, if
`!block.mapping_valid`, returns early (shows a toast, schedules an immediate rescan)
instead of applying at a bad offset. It also early-returns when `old == new_text`.

## 4. Preserve editors by stable id — never wholesale-rebuild

`sync_block_inputs` runs from `render` whenever the block *set* changes. It must
**preserve existing `InputState` entities by id** and only create inputs for new ids
(dropping removed ones). A wholesale rebuild destroys the editor the user is typing
in — losing focus/caret and potentially routing the next keystroke into a freshly
created editor bound to the wrong id.

## 5. Entry point & per-frame loop

- Entry: `gpui_platform::application().run(|cx| { … })` (NOT `Application::new()`).
- Create entities with `cx.new(|cx| T::new(…))`.
- `render(&mut self, window, &mut Window, cx: &mut Context<Self>)`.
- `render` calls `engine.update(cx, |e, ecx| { …; ecx.notify(); e.tick(now) })` to
  drive timers and drain the background scan worker. `tick()` returns `true` while
  timers are pending, which triggers `cx.notify()` to keep the frame loop alive
  (egui's `request_repaint` equivalent).
- `InputState` must be wrapped in `Input::new(&entity)` (not `.child(entity)`) or it
  won't size/paint. Set height on the `Input` (e.g. `.h(px(160.))`); multiline
  `Input` defaults to one line otherwise.

## 6. Traits / symbols to have in scope

`AppContext, Context, Element, Entity, IntoElement, ParentElement, Styled,
ButtonVariants, Focusable, Selectable`, plus `gpui_component::input::{Input,
InputState, InputEvent}`. `InputEvent::Change` drives edits.

## 7. Dependency rule (CRITICAL)

`gpui`, `gpui_platform`, and `gpui-component` must all use plain
`git = "https://github.com/zed-industries/zed"` and
`git = "https://github.com/longbridge/gpui-component"` **with NO `rev`**. Cargo must
unify to one `gpui`; pinning a rev causes a "multiple versions of crate gpui" build
failure. `gpui` tracks zed's default branch, so verify symbols against the checked-out
source under `~/.cargo/git/checkouts/` if the API ever mismatches.

## 8. Windows pitfall: `STATUS_STACK_OVERFLOW` at startup

The compiled binary used to abort with `STATUS_STACK_OVERFLOW` on the `main`
thread **before any window rendered** — `SingleTextView::render` was never even
entered. Diagnosis (a file logger showed the last line before the crash was inside
the framework's initial window paint/setup,
not in our `render`, console, or `Root` code.

**Root cause:** on Windows the default main-thread stack is small, and GPUI's
initial paint / framework setup recurses deeper than it fits. It was **finite-but-
deep recursion, not infinite** — a bigger stack resolves it without changing any
paint logic.

**Fix (in `main.rs`):** run the app on a thread with a large stack:

```rust
std::thread::Builder::new()
    .stack_size(256 * 1024 * 1024)
    .spawn(|| {
        application().run(|cx: &mut App| { /* … existing body … */ });
    })
    .unwrap()
    .join()
    .unwrap();
```

Keep this wrapper unless/until gpui's paint path is made shallower. If you ever see
the crash *return* with a much larger `/STACK` link setting, that means the
recursion is genuinely infinite and you must look inside the framework paint path
or re-align the `gpui` / `gpui-component` versions (see §7) instead.

## 9. `Root::new` must be wrapped in `cx.new`

`open_window`'s closure must return `Entity<impl Render>`. `Root::new(view,
window, cx)` returns a bare `Root` struct (not an entity), so for the intended
window root (the one that provides dialogs / sheets) wrap it:

```rust
cx.new(|cx| Root::new(view, window, cx))
```

Returning `view` directly also compiles and launches, but you lose `Root`'s
dialog/sheet plumbing. Do **not** write `Root::new(view, window, cx)` as the
closure's return value — it fails to typecheck (`expected Entity, found Root`).

## Quick checklist when something "doesn't sync"

1. Did the engine mutation call `ecx.notify()`? (view won't refresh otherwise)
2. Is `sync_editors_from_engine` pushing the new text via `set_value`?
3. Is the block edit guarded by `mapping_valid` before applying at `b_start`?
4. Are editors preserved by id (not rebuilt) so focus/caret survive?
5. Are we avoiding `set_value` on a focused editor that only differs by trailing
   whitespace (unless `force_sync_editors`)?
