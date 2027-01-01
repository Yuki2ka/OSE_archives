# Explorer View for js_m2w — Implementation Plan

Target: the no-build, `file:///`-served ChatML editor (`index.html` +
`src/*.js` window-global IIFE scripts). Port the explorer exactly as done in
py_m2w (see `/home/user/PORTING_NOTES.md` for the distilled experience and
pitfalls — every numbered pitfall there applies here; this plan only adds the
JS/browser-specific deltas).

Per repository rules: never write literal ChatML delimiters in source or
docs; reuse `window.ChatMLSyntax.START/END` (built from char codes).

---

## 0. Current state of the JS project (verified)

- 3 panes (TEXT / MESSAGES / BLOCKS) as CSS grid, toggle buttons, shared
  parser `chatml-parser.js`, two backends (`PieceTextBackend`,
  `SlotBackend`) with `text() / applyEdit() / reset() / flush()`.
- **No** projection manager, **no** file registry, **no** persistence layer —
  leaner than py_m2w was. The explorer port therefore brings its own minimal
  disk layer instead of adapting an existing one.
- No modules: scripts attach to `window`. Tests are Node `.mjs` files that
  re-read the same sources — keep that dual-use pattern for the new engine.

## 1. Browser/file:/// constraints — the architecture deltas

These replace Python's `os.listdir`/`open()` and are the only genuinely new
design work; everything else is a transliteration of `explorer_engine.py`.

### 1.1 Folder access without CORS
`fetch('file:///…')` is blocked cross-file even on a file:// page — never
use fetch for local files. Two access paths, both CORS-free:

1. **Primary: File System Access API** (Chromium; file:// pages are secure
   contexts): `showDirectoryPicker({mode:'readwrite'})` → a
   `FileSystemDirectoryHandle` is the working root. Reading:
   `for await (const [name, handle] of dir.entries())`; file text via
   `(await handle.getFile()).text()`. Writing (SYNC/save-all):
   `handle.createWritable()`. Change detection: `getFile().lastModified` +
   content digest on demand (FILES button — same poll-not-watch model as py).
2. **Fallback (Firefox / denied permission): read-only snapshot** via
   `<input type="file" webkitdirectory>` or drag-and-drop of a folder
   (`DataTransferItem.webkitGetAsEntry()`). Full tree + contents arrive as
   `File` objects; explorer works in read-only mode (attach/cycle fine, no
   sync-to-disk, refresh = re-pick). Feature-detect and label the UI.

Handle persistence: `FileSystemDirectoryHandle` is structured-cloneable →
store in IndexedDB; on reload call `queryPermission()`/`requestPermission()`
(needs one user gesture — show a "reconnect folder" button instead of
failing silently).

### 1.2 Images without CORS
Never point `img.src` at a `file:///` path (works only same-drive in some
browsers and leaks absolute paths into the document). Instead:
`URL.createObjectURL(await fileHandle.getFile())` → blob: URL for `<img>`.
Zero CORS involvement, works in both access paths, and the document itself
still stores only the relative path line. Revoke URLs on card removal
(pitfall: leaked object URLs grow memory in long sessions). Image files get
a `preview` pseudo-mode in the tree (img card, no text chunk) — cycle for
images: `preview → full-as-path-reference → none`.

### 1.3 Persistence of explorer state
No dotfiles on disk. `AttachmentStore` serializes to IndexedDB (one record
per working-root handle, keyed by a stable id derived from the handle name +
`isSameEntry` check on reconnect). localStorage is acceptable for v1 (state
is small JSON) but IndexedDB is required anyway for the handle, so use one DB
`explorer-state` with stores `roots` and `attachments`.

## 2. File map

| File | Role |
|---|---|
| `src/fs-adapter.js` | new — one interface over both access paths: `listDir(path)`, `readText(path)`, `writeText(path)`, `stat(path)`, `pickRoot()`, `capabilities()` |
| `src/file-blocks.js` | new — straight port of `file_blocks.py`: `fenceFor`, `buildChunk`, `chunkSpan`, `insertionFor` (returns `{position, inserted, padded}`), `snapOutsideBlocks`, `extFor`, `langForExt`, binary sniff (NUL in first 8 KiB of an ArrayBuffer) |
| `src/signature-extractor.js` | new — port of `signature_extractor.py` (regex/state-machine; JS mode 'A' logic transfers 1:1) |
| `src/explorer-engine.js` | new — port of `explorer_engine.py`: `ExplorerEngine`, `AttachmentStore` (async, IndexedDB), same cycle/reconcile/anchor semantics. DOM-free; attaches to `window.ExplorerEngine` and exports via `globalThis` for Node tests |
| `src/explorer-ui.js` | new — the pane: DOM tree (`<ul>`/`<li>` with virtualized batches), mode cell click cycling, active-message highlight, LINKED FILES section |
| `index.html` | + EXPLORER toggle button, + pane markup, grid columns generalized (pitfall 2.6: replace the `count===1/2/3` switch with `repeat(count, …)` + a wider first column via `grid-template-columns` built in JS) |
| `src/app.js` | wiring: active message tracking on card focus/click, reconcile call inside `scheduleRender`, engine hookup on backend switch / reset |
| `src/test-explorer.mjs` | Node tests for engine + file-blocks with an **in-memory fs-adapter mock** — this is why fs-adapter must be an interface |

## 3. Phases

### Phase 1 — file-blocks + engine, Node-tested (no browser)
1. Port `file_blocks.py` and `explorer_engine.py` nearly line-for-line.
   JS deltas: async everywhere the adapter is touched (`await
   adapter.readText`), UTF-16 offsets are already the project's native
   coordinate system (parser + backends use them) — **do not** convert to
   codepoints; reuse the existing surrogate-pair guard idea if any span math
   subtracts 1 from an offset.
2. In-memory `MemoryFsAdapter` for tests.
3. Port the Python test suite: byte-exact cycle round-trip, padded-separator
   cases, anchor clamp, hand-delete reconcile, folder aggregate, same file in
   two messages, persistence reload (mock IndexedDB with a Map for Node).
   Target: parity with the 26 Python engine tests.

### Phase 2 — fs-adapter (both access paths)
1. `FsAccessAdapter` over directory handles (recursive resolve by relative
   path segments; cache handles per path; ignore list identical to py:
   `.git`, `node_modules`, …).
2. `SnapshotAdapter` over a `FileList`/entry tree (read-only; `writeText`
   throws → UI hides SYNC affordances via `capabilities()`).
3. IndexedDB handle persistence + reconnect flow.
4. Manual test page checklist (no CI possible for the picker — it needs a
   user gesture): pick root, reload, reconnect, deny-permission path.

### Phase 3 — explorer pane UI
1. 4th pane `data-panel="explorer"`; generalize `updatePanesLayout()`.
2. Tree: lazy children on expand (adapter `listDir` is async — render a
   loading row, then batch-insert 200 nodes per `requestAnimationFrame`,
   same numbers as Tk). Mode cell = right-aligned span; click cycles; row
   background classes `mode-full` / `mode-signature` / `mode-mixed`.
3. Active message: `focusin` on message cards + header click sets
   `activeMessageId`, green outline (reuse `:focus-within` styling pattern),
   target label in the explorer header, fallback to last message.
4. Caret-aware insert: if the target message textarea is focused, translate
   `selectionStart` (UTF-16 — matches document offsets natively) to an
   absolute offset via `bodyStart + selectionStart`, snap outside fences.
5. LINKED FILES section for absolute/external attachments (only meaningful
   under FsAccessAdapter when the user picked additional files via
   `showOpenFilePicker`).

### Phase 4 — disk sync + images
1. FILES button: iterate attachments, `stat()` + digest compare, prompt to
   reload (replaces chunk body through the engine, not the DOM).
2. SYNC per block / SAVE ALL via `createWritable` (FsAccess only).
3. Image files: blob-URL `<img>` cards, objectURL lifecycle management,
   `preview` cycle mode.

### Phase 5 — polish + gates
1. Debounced store writes (500 ms), flush on `beforeunload`.
2. Keyboard: space cycles selected row; double-click = open (FsAccess has no
   "open with OS" — show the blob in a new tab instead).
3. Gates: `node --check` all sources, `node src/test-explorer.mjs`,
   existing backend parity tests still green, and the AGENTS.md two-char
   marker scan over the repo (zero matches).

## 4. JS-specific risks

- **Async engine**: Python's engine was synchronous; file reads make the JS
  cycle async. Guard against double-click races: a per-path in-flight flag,
  ignore cycle requests while one is pending (`cycling.add(path)` /
  `finally { cycling.delete(path) }`).
- **Permission loss mid-session** (user revokes): every adapter call can
  reject — engine ops already return `{ok, message}`; surface in the status
  bar, never throw into the render loop.
- **Firefox**: no FS Access API → snapshot mode only. State that in the pane
  header rather than degrading silently.
- **Large trees**: `entries()` iteration is slow on huge dirs; lazy-per-level
  (never recursive up-front) exactly like the Tk version, and folder-cycle
  walks show a cancellable progress row.
