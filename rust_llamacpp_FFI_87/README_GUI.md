# README_GUI.md — Writing GUI with gpui + gpui-component

This project is a 2-way file explorer/editor built on **gpui** (zed's UI framework)
and **gpui-component** (the `gpui_component` crate). This note collects the layout
pitfalls that are easy to hit and the patterns that keep them away.

## Layout model (the #1 source of bugs)

gpui uses a flexbox-like layout. The single most common bug is an element that
renders with **zero width** (or zero height) because its size was left *indefinite*
and then a `Fraction` size was applied against that indefinite parent.

### Rule 1 — give text/input areas definite sizes
`Input` (and `Div` you want to fill) needs a resolved width **and** height from
its parent. The safe pattern:

```rust
div()
    .w_full()          // width = 100% of a parent that already has a definite width
    .h(px(320.))       // definite height
    .child(Input::new(&editor).w_full().h_full())
```

Do **not** do this (caused zero-width bug):

```rust
// BAD: auto_grow + fraction max_size against an indefinite scroll parent
inner.style().max_size.height = Some(Length::Definite(DefiniteLength::Fraction(0.7)));
inner.style().overflow.y = Some(gpui::Overflow::Scroll);
```

A `Fraction(0.7)` against a scroll container whose height is not yet definite
resolves to **0**, collapsing the whole block.

### Rule 2 — `flex_1()` vs `w_full()`
- `flex_1()` = `flex-grow: 1; flex-basis: 0`. Use it on **siblings** that should
  share the space of a row/column (e.g. the `editors` and `preview` panes).
- `w_full()` = width 100% of the parent. Use it on content that should fill its
  container (e.g. an editor card inside the list).
- Don't mix `flex_1()` on a child **and** a fraction `max_size` on it — that's the
  classic collapse.

### Rule 3 — always add `min_w_0()` / `min_h_0()` to scroll panes
A `flex_1()` + `overflow_y_scrollbar()` pane can overflow its container if children
have intrinsic size. Add `.min_w_0()` / `.min_h_0()` so the flex algorithm can
shrink them:

```rust
v_flex().flex_1().min_w_0().h_full().overflow_y_scrollbar().children(blocks)
```

### Rule 4 — fixed-width side panes keep the math simple
Give the explorer a definite width (`.w(px(300.))`) so the remaining `flex_1()`
panes get a guaranteed definite width to fill.

## GPUI-component API gotchas

- **`Button` vs `Div` click handlers.** `Button` has `.on_click(...)`. A plain
  `Div` does **not** have `.on_click()` in this version — wrap clickable regions
  in a `Button`, or drop the handler. Don't call `.cursor_pointer().on_click(...)` on a `Div`.
- **Closures capture by move — clone the view per button.** `Entity<T>` is not
  `Copy`. If you build several `on_click` closures, each must capture its own
  clone, otherwise you get "use of moved value: `view`":

  ```rust
  fn act<F>(view: Entity<EditorApp>, f: F) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static
  where F: Fn(&mut EditorApp, &mut Window, &mut Context<EditorApp>) + 'static {
      move |_, window, cx| {
          let v = view.clone();
          v.update(cx, |this, cx| f(this, window, cx));
      }
  }
  // usage: act(view.clone(), |this, window, cx| this.do_thing(window, cx))
  ```
- **`on_click` wants `Fn`, not `FnMut`.** Declare handler bounds as
  `F: Fn(&ClickEvent, &mut Window, &mut App) + 'static`.
- **`whitespace` helpers.** On a scrolling `Div` the type becomes `Scrollable<E>`,
  which lacks `whitespace_pre_wrap()`. Apply whitespace *before* `.overflow_y_scrollbar()`,
  or just rely on gpui's default text (it preserves newlines) — don't chain
  `whitespace_pre_wrap()` after `overflow_y_scrollbar()`.
- **Centering text in an empty state:** use a flex container, not `flex_center()`
  (that method doesn't exist on `Div` here). Use `.flex().w_full().h_full().items_center().justify_center()`.
- **Constructor helpers are associated functions.** `EditorApp::new_input(...)`
  is *not* a method — call it as `EditorApp::new_input(window, cx, "…")`, not `self.new_input(...)`.
- **Move-before-borrow in loops.** `ExplorerNode::new(p, p.is_dir())` moves `p`
  before `p.is_dir()` borrows it. Compute `let is_dir = p.is_dir();` first.

## Good structure for growth

- Keep the **model** (`EditorApp`, `FileBlock`, `ExplorerNode`) separate from
  **rendering** (`render_*` helpers). Group `impl` blocks by concern
  (file I/O, explorer, llama, preview) so the file stays navigable.
- Prefer small free/helper functions (`toolbar_button`, `act`, `lang_for_ext`,
  tree builders) over one giant `render`.
- Wrap the root in a `TextStyleScope` that sets `window.text_style().color` to
  `theme.foreground`; without it, `Input` text defaults to black and is invisible
  on a dark theme.
- Use theme tokens (`cx.theme().background/foreground/muted/border/accent`) so the
  UI adapts to light/dark automatically — never hard-code colors.

## Build / run

The `llama-cpp-sys-4` build script needs MSVC headers (`vcruntime.h`), so always
build through `build.bat` (it locates and runs `vcvars64.bat` first):

```bat
build.bat run              # cargo run
build.bat build --release  # release build
build.bat check            # type-check only
```

## Stack-safety pitfalls (these crash with "thread 'main' has overflowed its stack", not just misrender)

These are easy to hit once the app grows past a couple of elements/files.

- **Don't put many buttons in one `.children([…])` array.** Passing an *array* of
  buttons to `.children([b1, b2, …])` overflows the stack for more than a few
  buttons in this GPUI/gpui-component build. Build button rows with **chained
  `.child(Button::new(…))` calls** instead. (The editor toolbar already does this;
  `render_file_block`'s header was the crash site until it was converted.)
- **Never recurse over a directory tree.** A recursive `walk(dir)` that dives into
  every subfolder overflows the stack on deep or symlinked trees. Use an explicit
  stack/queue (`collect_files_under` is iterative and de-dupes by canonical path).
  Likewise `load_children` must skip symlinks that point to an ancestor, or the
  explorer tree forms a cycle and recurses forever when rendered.
- **Cap how many files one action loads.** "Select all" on a folder can pull in
  thousands of files; loading them all as `Input` editors builds an element tree
  big enough to overflow layout. `toggle_select_all` / paste are capped at
  `MAX_AUTOLOAD_FILES = 500` and just load the first N.
- **`set_value(text.into(), …)` is ambiguous.** `InputState::set_value` takes a
  generic `Into<…>`; the compiler can't infer the target and errors with `E0283`.
  Pass the `String` directly (`e.set_value(text, window, cx)`) — no `.into()`.
- **Watch `(`/`)` balance in long builder chains.** Missing a closing `)` on
  `.w(px(320.0)` / `.min_h(px(80.0))` produces a confusing "mismatched closing
  delimiter" far from the real mistake.

