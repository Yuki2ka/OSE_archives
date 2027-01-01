# Preview Text Editor State Preservation

## Summary

Added state preservation for the text preview editor (cursor, scroll, folds) when `set_value` is called during document syncs.

## Changes

### 1. gpui-component Patch (Required)

Added two public methods to `InputState` in `crates/ui/src/input/state.rs` (after `set_scroll_offset`):

```rust
/// Returns all currently folded ranges.
pub fn folded_ranges(&self) -> &[FoldRange] {
    self.display_map.folded_ranges()
}

/// Set the fold state for a fold candidate at the given start_line.
pub fn set_folded(
    &mut self,
    start_line: usize,
    folded: bool,
    _window: &mut Window,
    cx: &mut Context<Self>,
) {
    self.display_map.set_folded(start_line, folded);
    cx.notify();
}
```

### 2. sync_preview_editors Update

In `src/editor_app/preview.rs`, `sync_preview_editors` now:
- Saves cursor position, scroll offset, and fold state before `set_value`
- Restores all three after `set_value` resets them
- Enables fold preservation when toggling roles or other non-content changes

## Dependency on Patched gpui-component

The patch is applied to the cached git checkout for the current rev (read from
`Cargo.lock`, e.g. `...\gpui-component-95ce574d8a0da8b8\<rev>\crates\ui\src\input\state.rs`).

### Root cause of the build error

`gpui-component` is a **git-sourced** dependency. Cargo fingerprints such crates
by their commit rev, NOT by file mtime. So editing the cached `state.rs` does
not mark the crate for recompilation — the binary links the **stale** rlib that
lacks `folded_ranges` / `set_folded`, producing:

```
error[E0599]: no method named `folded_ranges` found for reference `&InputState`
error[E0599]: no method named `set_folded` found for mutable reference `&mut InputState`
```

The fix is therefore twofold: patch the source **and** force recompilation with
`cargo clean -p gpui-component`.

### Automated self-heal (applied)

`apply-gpui-fold-patch.ps1` automates this and is invoked from `build.bat`
before every build:

1. Reads the current `gpui-component` rev from `Cargo.lock`.
2. Reconstructs the desired (patched) `state.rs` from cargo's git db (always a
   clean base, so it heals correctly even from a broken/partially-edited file).
3. If the on-disk file differs (normalized for line endings), writes the patch
   and runs `cargo clean -p gpui-component` to force recompilation.
4. Otherwise it is a no-op (idempotent — no forced rebuild on healthy state).

Just run `build.bat` / `build.bat build` / `build.bat run` as usual; it
self-heals. A `.gpui_fold_patch_marker` file records the patched rev.

If gpui-component's rev changes (e.g. `cargo update`), the new checkout will be
unpatched, `build.bat` re-applies automatically on the next build, and considers
submitting a PR upstream to expose these methods publicly.

## Upstream Consideration

Consider submitting a PR to gpui-component to expose these methods publicly, as they enable external state management for the Input component.