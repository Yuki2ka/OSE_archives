# GUI and backend review

## A. Backend switching and stale block IDs

**Result: the reported implementation is stale, not a current runtime bug.**

The present `gui.py` renders block cards from `self.tree`, which is rebuilt by
`chatml_parse` inside `_switch_backend`. `_render_blocks` uses those fresh tree
entries, and `_process_block_input` also resolves against a freshly parsed
`self.tree`; it does not use the legacy `self.blocks` list described in
`py_gui_pitfalls.md`.

The old note was accurate for a prior implementation where card rendering used
`self.blocks`, but that is no longer the code path. The GUI has nevertheless
been strengthened further:

- `_refresh_tree_from_backend()` makes the fresh-tree boundary explicit.
- `_switch_backend()` restores all active projections before creating a new
  backend, then creates a new `ProjectionManager` for that backend.
- no projection cache or card identity is reused across backend instances.

This is important because PieceTable and Slot backends allocate different live
block IDs. Switching while a summary is shown now restores the full form first;
a non-mergeable edited summary blocks the switch with an error instead of
silently losing recoverability.

## B. `SlotBackend.scan()` body offsets

**Result: the normal non-empty content path was correct; two fallback edge
cases were real.**

`build_layout()` creates a `content` segment after the opening-fence newline.
For ordinary and whitespace-only content, `SlotBackend.scan()` used
`content.start`, so its body range was already correct.

The fallback for an empty body always added one byte after the opening fence.
That is right for a closed empty block (the close fence starts after a newline)
but wrong for an unclosed empty fence at EOF: it produced a body position one
character beyond the document. The old calculation also derived `open_start`
from the body offset and got unnamed blocks wrong.

The implementation now:

- uses `content.start` whenever a content segment exists;
- distinguishes a closed empty fence from an unclosed EOF fence;
- uses the opening-fence layout segment directly for `open_start`.

Tests cover empty closed unnamed blocks, whitespace-only bodies, and unclosed
empty EOF fences.

## GUI wiring delivered

Each code-block card now has:

- a `full` / `stats` / `signatures` / `preview` / `base64` projection picker;
- `LINK` to create a disk binding, with a file-path header rather than a prose
  label used as a filename;
- `SYNC` to write the full form to its bound file;
- `SET FOLDER`, `FILES`, `FOLDER`, and `SAVE ALL` in the top bar. `SET FOLDER`
  changes the project root used by future relative paths; Save All creates
  unlinked code files in that root by default.

The parser also recognizes image data headers, Markdown images, local image
paths, file URLs, and HTTP(S) URLs anywhere in the document. Each reference
spawns an inline image editor card with preview, statistics, Base64, and
`RESTORE` controls. Existing absolute local files outside the project root and
bounded HTTP(S) fetches are supported. Absolute local paths may be linked from
the GUI; creating a new one outside the root asks for explicit confirmation.
Persisted file registries automatically rebase when a project root changes
instead of refusing to load. Windows drive paths are recognized as local paths
rather than mistaken for URL schemes. Web previews fetch asynchronously with
redirect support, browser-like Accept headers, retries, and a session cache.
On Windows, copied text is transferred to a process-independent clipboard
handle before the Tk root closes. Pillow is declared in
`py_ma/requirements.txt`, allowing Tk previews for WebP, JPEG, PNG, GIF, and
other Pillow-supported raster formats.

Base64 restoration is not keyed only by a transient parser ID. Both inline
images and fenced-block projections retain a represented-content SHA-256 plus
a source-range anchor in `.singletext/` project-state JSON files. A current
Base64 representation can therefore recover its original path/URL after an ID
reallocation or manager restart; edited Base64 uses the unique nearby anchor as
a conservative fallback. No-op Tk modified events are ignored so a widget
refresh cannot clear that reversible cache. The GUI uses canonical current
source offsets to map a ChatML card to the backend block before invoking
`ProjectionManager`. 
