# Models discover menu — update/fix summary

## Round 9 — Sync fix: include-link edits now reach the message panel

### The bug
After clicking "include" and then editing, the ChatML/source updated but the
**message panel stayed stale**. Root cause per project:
- **rust_87**: `app.source_text` (the text the messages pane renders from) was
  only refreshed on *source-pane* edits. Block/settings/include edits mutated
  the backend but never synced `source_text` → messages pane showed old text.
- **py_76**: the "light" include path refreshed the source widget + explorer but
  never re-synced the **message cards** (`_sync_message_cards`).
- **js_76**: `onSettingsInclude`/`toggleBlockInclude` called `appSyncTree` +
  explorer `refreshModes` but never scheduled a **full render**, so the
  messages pane wasn't repainted.

### Fixes
- **rust_87 core**: `after_backend_mutation()` (the single choke point for every
  non-source edit) now sets `self.source_text = self.backend.text()`. All block
  edits, settings-card edits, and explorer attach/detach flows now keep the
  canonical text in lockstep, so `sync_chatml_cache()` reparses and the
  messages pane renders the fresh body. (eframe reads `source_text`; gpui
  reads `backend.text()` — both now consistent.)
- **eframe**: block-edit handler passes the card's own edited buffer to
  `sync_settings_from_block` instead of slicing the backend with stale block
  offsets (would read wrong text / could panic after a length-changing edit).
- **py_76**: `_apply_settings_include` and `_toggle_block_include` now call
  `_refresh_visible_views(text=..., force_messages=True, force_blocks=False,
  force_explorer=True)` — the message cards re-sync without rebuilding the
  blocks panel (settings card stays stable).
- **js_76**: `onSettingsInclude` and `toggleBlockInclude` call
  `window.appScheduleRender(true)` after the engine mutation, so the messages
  pane (and source/blocks/explorer) re-render from the new text.

### Verification
- rust_87: 14 suites green, eframe builds; py_76: 140 tests pass; js_76: all
  suites pass. Edit-after-include now shows the chunk body in the message
  panel in all three projects.

## Round 8 — Stable settings card: link without rebuild (no card swap/glitch)

### The bug fixed
Toggling the include checkbox caused card rebuild/respawn/glitches. Root cause:
the settings card was being hidden when the chunk got attached and a *parsed*
block card spawned in its place — a structural swap of the card list (full
rebuild in tkinter, widget-id shift / focus loss in egui, async removal +
respawn in the browser).

### The model now (stable, no rebuild)
- The **settings editor card is stable and always visible** while the editor is
  open — it is never hidden, removed, or swapped based on attach state.
- Toggling **include** only **links/unlinks**: it mutates the document
  (attach/detach the chunk) and updates the checkbox; it never rebuilds the
  blocks panel.
- The blocks pane **skips the parsed duplicate** of the open settings file
  (matched by display path), so the settings card is the *single* editor — a
  second card can never spawn, and no card needs to disappear.
- The include checkbox's source of truth is the store (chunk attached or not).

### Changes per project
- **rust_87 core**: `settings_card_visible()` is now simply "editor open"
  (always stable); new `settings_display_path()` (display path of the open
  settings file) used to skip the parsed duplicate. Test updated to assert the
  card stays visible across include on/off.
- **eframe**: settings card always rendered while open; the parsed-blocks loop
  skips `block.name == settings_display_path()`; checkbox reads the store.
- **gpui**: same skip in the blocks loop (parse-checked).
- **py_76**:
  - `_apply_settings_include` is now the **light path**: set_mode +
    refresh tree/source + explorer modes + schedule save — **no `_render_blocks()`**.
  - `_toggle_block_include` (general file chunks) captures the card id before
    detach and removes **just that card** in place (`_remove_block_card`) —
    no full rebuild.
  - `_render_blocks` renders the settings card whenever the editor is open and
    skips the parsed duplicate; the settings-card checkbox no longer rebuilds.
- **js_76**: settings card is always attached (no async removal); `renderList`
  skips parsed blocks whose name matches the open settings file
  (`isSettingsBlock`); the settings checkbox inits from the store; general
  chunk toggles stay incremental (renderList diffs by card id).

### Verification
- rust_87: 14 suites green (incl. `settings_card_visible_is_stable_while_open`);
  eframe builds; gpui parse-checks.
- py_76: 140 tests pass; js_76: all suites pass.

## Round 7 — No special settings card: uniform block cards with include checkbox

### The bug fixed
Ticking "include" on the settings editor attached the config into the document,
which the parse turned into a **regular** block card — so the blocks pane showed
**two editors** (the special settings card + the parsed chunk card).

### The model now (identical to rust_llamacpp_FFI)
- **No special settings card.** A model/config file opened from the explorer
  appears as a **regular block card** in the blocks list, styled exactly like
  every other block.
- **Every file-chunk block card** (blocks whose name is a file path) now has an
  **include checkbox** in its header:
  - checked → the file's content is linked into the message (a real chunk);
  - unchecked → the chunk is removed from the message (unlinked/detached).
- While the settings chunk is **attached**, the settings card is **hidden** —
  the parsed block card (which has the include checkbox) IS the editor, so
  there is never a duplicate. Unchecking on the parsed card detaches the chunk
  and the editor-only card reappears.
- Include state's **source of truth is the store** (chunk attached or not), not
  a UI flag — so whichever card toggles it, the other stays consistent.

### Changes per project
- **rust_87 core** (`app.rs`): `settings_chunk_attached()`, `settings_card_visible()`,
  `toggle_file_chunk(path)` (attach full / detach none + rescan),
  `block_is_linked(name)` (empty mode == not linked), `sync_settings_from_block()`
  (doc edits on the included settings chunk keep the file on disk in sync);
  `settings_editor_edited`/`set_settings_include` now consult the store.
- **eframe** (`ui.rs`): file-chunk block cards get an include checkbox in the
  header (toggles `toggle_file_chunk`); the settings card renders only when
  `settings_card_visible()` and is styled like a normal block; block TextEdit
  edits call `sync_settings_from_block`.
- **gpui** (`main.rs`): same — settings card gated on `settings_card_visible()`,
  `block_card` gains an include ☑/☐ button for file chunks (parse-checked).
- **py_76**: `_settings_chunk_attached()`, `_toggle_block_include(path, message_id)`,
  `_settings_sync_from_block()`; block cards get an "in" checkbox; the settings
  card renders only when not attached and looks like a normal block; `document_sync`
  syncs the included settings block to disk on edit.
- **js_76**: `settingsChunkAttached()`, `toggleBlockInclude()`; block cards get an
  include checkbox (state refreshed each render); the settings card is hidden
  while attached (the parsed card takes over).
- **rust_llamacpp_FFI**: unchanged (already the reference).

### Tests
- rust: `settings_card_visible_tracks_attachment` (card hides while attached,
  reappears after detach — no duplicate) and `block_include_toggle_links_and_unlinks`
  (toggle attaches full chunk into the message / removes it).
- py: full suite 140 passed; js: all suites pass.

## Round 6 — Settings editor moved into the blocks list (FFI-style)

### What changed
The model/config settings editor no longer opens in a separate window/panel.
Instead it is a **normal block in the blocks list** — exactly like
`rust_llamacpp_FFI` — with a caption `⚙ <name>` + **include in chat checkbox**
+ Save/✕ and an editable TOML body.

- **rust_87 eframe**: removed the top `draw_settings_editor` strip; new
  `draw_settings_block` renders the card at the top of the blocks pane (skips
  the "No blocks yet" placeholder while it is open). Live edits →
  `settings_editor_edited` (persist + sync the linked chunk when included).
- **rust_87 gpui**: removed the root settings strip; the settings card is
  prepended into `blocks_list_children` (include checkbox + Save/✕ + content
  view). Block cards were refactored into a proper `block_card` fn (parse-
  checked; full compile needs the zed toolchain).
- **py_76**: removed the Toplevel dialog; `_open_model_settings`/`_close_model_settings`
  now just set the `settings_editor` state and re-render the blocks panel;
  `_render_settings_block` builds the card (caption + include checkbox + Save +
  ✕ + auto-sized TOML textarea). New engine `update_attached_body` (same link-
  sync semantics as rust); `_settings_edited` persists + syncs; `_settings_save`.
- **js_76**: the settings editor card now mounts into the **blocks pane**
  (`#blocks`) instead of the explorer; `attachSettingsBlock()` is called from
  `renderBlocksPanel` so the card survives block re-renders. New engine
  `updateAttachedBody`; the textarea's `input` event persists + syncs the
  linked chunk when included.
- **rust_llamacpp_FFI**: unchanged — the reference already renders the settings
  as a block in the blocks list with a ☑/☐ include checkbox in the caption.

### Include-link semantics (all projects, same behavior)
- include **off** (default) → the block is editor-only; its content is not in
  the chat document, not sent to the LLM, not in history.
- include **on** → the config is attached to the active message as a full chunk
  (a real link); every subsequent editor keystroke updates the chunk body in
  place (persisted + synced). Unticking severs the link (chunk removed).
- Closing the editor (✕) only hides the card; an established link stays until
  the checkbox is unticked.

## Round 5 — Explorer model selection: click-to-select + include link fixed

### What was broken (reported via build-and-run-eframe-api.py)
- After model-discover, the virtual `◇` provider rows in `_models` had a
  **non-clickable name** (plain label) and **no blue highlight** when active.
- The **include checkbox** in the settings editor was declarative only: editing
  the config never synced the attached chunk, and closing/reopening the editor
  reset the checkbox (it forgot the existing link).

### rust_87 (core + eframe + gpui)
- `core/src/explorer/engine.rs`: new `update_attached_body()` — updates an
  attached (full) chunk's body in place + refreshes the stored `full_text`
  (the old `_swap_body` kept the old body, so naive resyncs were no-ops).
- `core/src/app.rs`:
  - `settings_editor_edited(content)` — every editor edit persists to disk and,
    when included, keeps the linked message chunk in sync (live).
  - `open_settings_for_model` now **detects the existing link** from the
    document (reopen keeps the include checkbox in sync).
  - `attach_or_sync_settings_chunk` — attach when not linked, update body when
    already linked; `set_settings_include` toasts when no message exists.
  - `settings_toml_for` treats `.provider.json` as its own settings file
    (was creating a wrong `.gguf.toml` companion).
  - `config_row_is_active(path)` — `.provider.json` rows turn blue when their
    base_url+model match the active provider (was model_path-only).
- `eframe-frontend/src/ui.rs`:
  - ◇ provider rows: **clickable name → select** (blue background when active),
    mode column **EDIT/HIDE** → config editor (⚙ alias), SAVE for unsaved.
  - File-based `.provider.json` rows: mode column is now EDIT/HIDE (was a
    destructive OPEN into the chat doc).
  - Settings strip: textarea edits → `settings_editor_edited` (live sync);
    include checkbox → `set_settings_include`.
- `gpui-frontend/src/main.rs`: ◇ rows clickable name (Button, selected=active),
  EDIT/HIDE + ⚙ + SAVE; `config_row_is_active` for file rows (parse-checked).
- Tests: `settings_include_link_syncs_edits_and_reopens` — include=true
  attaches, edits sync the chunk body, close/reopen restores include, include=
  false severs the link.

### py_76
- Provider `◇` rows: name click → select (blue `provider_active`); mode cell →
  config editor (EDIT/HIDE), auto-saving the provider file first so the editor
  opens with the JSON. `_apply_row_mode` shows EDIT/HIDE and blues provider
  json rows when active; `_settings_toml_for` handles `.json`; `_open_model_settings`
  starts empty when the file is missing.

### js_76
- Provider `◇` rows: name click → select (blue); mode cell + ⚙ → the same
  inline config editor (with include checkbox) as config files, auto-persisting
  the provider file first; `toggleSettingsEditor(path, initialText)` accepts
  generated JSON for unsaved providers. File-based `.provider.json` rows turn
  blue when active.

### rust_llamacpp_FFI
- Unchanged (the reference): per-block ☑/☐ include checkbox + preview filtering
  already implement the link semantics.

## Round 4 — Explorer model selection: include/editor semantics fixed

### Behavior spec (implemented everywhere)
- **Non-model files**: mode cell (right column) cycles `not included (no
  editor) → include text (full) → include signature (if parser available)` —
  unchanged, kept working.
- **Model config files** (`.gguf`, companion `.toml`, `.provider.json`):
  - **mode cell** toggles the **editor show/hide** (EDIT/HIDE) — never cycles
    the include mode;
  - **include defaults to false**: opening the config in the editor does NOT
    put it into messages/chat history (previously it replaced/dirtied the
    chat doc);
  - the **block editor caption** has an **"include in chat" checkbox** the
    user must explicitly tick to attach the config to the active message
    (full-mode chunk → chat history → sent to the LLM); unticking detaches.
- **Model rows**: clicking the **name** (left column) selects the model (and
  load/unload in FFI builds) — it never opens the editor.

### rust_87 (core + eframe + gpui)
- `core/src/app.rs`:
  - New `SettingsEditorState { path, content, include }` + `settings_editor`
    field.
  - `open_settings_for_model` now opens the **editor-only strip** — the ChatML
    document is untouched (was: `open_file` replaced the whole doc → config
    leaked/destroyed chat). `settings_toml_for`, `toggle_settings_editor`,
    `close_settings_editor`, `save_settings_editor`, `set_settings_include`.
  - `set_settings_include(true)` attaches the config as a full-mode chunk of
    the active message via the explorer engine (real chat history);
    `false` detaches it.
- `eframe-frontend/src/ui.rs`: model/config rows — mode cell = **EDIT/HIDE**
  toggle (⚙ alias), name click = `click_model_row` (select + load/unload);
  new `draw_settings_editor` strip below the topbar: caption
  `⚙ name · [✓ include in chat] · Save · ✕` + multiline TOML editor.
- `gpui-frontend/src/main.rs`: same mode-cell toggle + ⚙ alias; settings strip
  with include checkbox / Save / ✕ (parse-checked).
- Tests: settings-open creates the companion, include=false default, doc
  untouched, include toggle attaches/detaches a real chunk.

### py_76 (tkinter)
- Model/config rows: mode cell shows **EDIT/HIDE** and toggles an editor-only
  **Toplevel dialog** (caption `⚙ name · [✓ include in chat] · Save · ✕` +
  Text widget). Name click still selects the model (never opens the editor).
- `_apply_settings_include` attaches/detaches the config to the active message
  via `explorer.set_mode(full/none)`.
- `.provider.json` rows use the same editor-only dialog instead of the old
  destructive "open in source" behavior.
- Tests: companion creation + open-for matching.

### js_76 (browser)
- Config files (`.provider.json`, model `.toml` in `_models`): mode cell
  shows **EDIT/HIDE** and toggles an inline **settings-editor panel** with
  `⚙ name · include in chat · Save · ✕` + textarea; include attaches/detaches
  via `engine.setMode(full/none)`. Non-config files keep the mode cycle.
- Provider `◇` rows keep round-3 behavior (click = select blue, ⚙ settings).

### rust_llamacpp_FFI (reference)
- Model rows already had the ☑/☐ include checkbox in the block caption
  (`ui/block.rs`). Round-3 `open_model_settings` already sets
  `include_in_preview = false` by default. Added:
  - `toggle_model_settings` (EDIT/HIDE: open via `open_model_settings`, close
    via `close_file`) + `model_settings_open` probe;
  - explorer row EDIT/HIDE button for model rows (name click still selects +
    loads).

## Round 3 — Explorer model selection (all projects)

Main task: implement the models discover / provider selector menu consistently
across `rust_87`, `py_76`, `js_76` (with `rust_llamacpp_FFI` and
`LLM_chat_hermes.py` kept as the reference), and make it feature-aware —
**GGUF entries are only ever shown when the build can actually run them
(llama.cpp FFI enabled in Rust; never in Python/JS).**

## Target menu (what you should see now)

```
model command:
  [*]  list models (N found)                 ← while scanning:
  [2] add model by path                        "[*]  list models (0 found {scanning... wait for scan end})"
  [3] enable server        ← flips to "[3] disable server" while enabled
Reply with the option number (1-3) or any key for option 1.
```

- `[*]` is the any-key fallback: Enter or any non-numeric key runs option 1.
- `N found` is refreshed **in the background** after the menu opens. While the
  scan runs, the label shows `{scanning... wait for scan end}`.
- Picking option 1 **blocks** (with a timeout) until the background fetch
  returns, then shows a noise-free, sectioned, *selectable* list:

```
Available models (12 found):

  ------ online - Kilo Gateway ------

  [*] kilo-auto/free
  [2] stepfun/step-3.7-flash:free
  [3] inclusionai/ling-3.0-flash:free
```

  The old "N model source(s) discovered — too late!" notice is gone: the
  count is part of the list header and the wait happens up front. Selecting an
  entry activates (and persists) that provider; the explorer also fills with
  **virtual ◇ provider rows** that can be shown, selected, and saved to real
  files (`_models/*.provider.json`).

## Feature gating (the "don't show gguf" rule)

| Build | GGUF/`.toml` shown? | What is shown |
|---|---|---|
| rust_87 + `llama-cpp` feature | yes | `_models` .gguf + companion .toml + provider .json, local servers, kilo |
| rust_87 without `llama-cpp` | **no** | only `_models/*.provider.json`, local servers (if `http-api`), kilo |
| rust_87 without `http-api` | (gguf only w/ llama-cpp) | folder scan only |
| py_76 (no FFI) | **no** | saved `.provider.json`, local servers, kilo |
| js_76 (no FFI) | **no** | saved `.provider.json` (localStorage/FSA), local servers, kilo |
| rust_llamacpp_FFI (reference) | yes (existing `not(api-only)` gate) | unchanged |

## Changes per project

### rust_87 (core + console) — the "partial/strange" one
- `core/src/command_menu.rs`
  - `Node::Menu` / `Awaiting::Choice` now carry `Vec<MenuOption>` where each
    option has an optional **section** header (rendered as
    `------ section ------`), plus `id` (live rebuild) and `fallback`
    (any-key default); `MenuBuilder` got `.item_in_section()`, `.id()`,
    `.fallback()`.
  - `build_models_menu(count, server_enabled, scanning)` — the exact 3-option
    screen; the label shows `{scanning... wait for scan end}` while the
    background scan runs. `AnswerConstraint::Choice` carries `any_key`; the
    directive reads "…or any key for option 1.".
  - `build_models_list_submenu(sources)` — the noise-free selectable list
    (sections + `[*]`/`[N]` entries) opened by option 1.
  - `MenuSession::refresh_models_menu(count, enabled, scanning)` rebuilds the
    models submenu in place; `replace_current()` swaps in a dynamically-built
    screen (the list submenu) without closing the menu.
  - Renderer: `[*]` for the first entry only when the screen has a fallback;
    section separators deduped across consecutive entries.
- `core/src/llm/mod.rs`
  - `supports_gguf()` / `supports_http()` feature probes.
  - `discover_models_from_folder` is feature-aware: without `llama-cpp` only
    `.json` provider descriptors are listed (gguf/toml hidden).
  - `discover_all_model_sources` keeps grouped order (files → servers →
    online), no global sort that would interleave sections.
- `core/src/llm/http_provider.rs` — local-server sources carry friendly names
  ("LM Studio", "Ollama", …) and a clean base endpoint (no `/v1/models`
  path noise).
- `core/src/app.rs`
  - New `model_count`, `server_enabled`, `model_scan_rx` state.
  - `start_model_scan()` / `poll_model_scan()` — background discovery that
    refreshes the count and the open menu; wired into `tick()`.
  - `wait_for_model_scan(timeout)` — **blocking** wait (with timeout) so
    option 1 shows a complete, fresh list; `cancel_model_scan()` for tests.
  - `open_command_menu()` uses the live tree (scanning=true) + starts the
    background scan; empty lines are fed through on any-key menus; the feed
    wrapper treats a menu as closed only when it is no longer awaiting input.
  - New actions: `list_models` (wait → swap in the selectable submenu),
    `select_source` (activate + persist the picked provider),
    `enable_server`, `disable_server` (fills `virtual_model_providers` so the
    explorer gets ◇ rows); `@@ enable server` / `@@ disable server` route
    through them.
  - `discover_http_providers()` merges saved `*.provider.json` files and no
    longer clobbers the discovered `model_sources`.
- `console/src/main.rs` — polls the scan **before** each menu line and
  re-prints the current screen once the count lands (label updates live, no
  "too late" notice).
- Tests: models-menu rendering (+ scanning hint), any-key fallback (incl.
  blank line) opening the selectable list, sectioned submenu + action
  mapping, pick-activates-entry (persists real file), server toggle,
  root-menu strictness, no-gguf-without-FFI folder scan.

### py_76
- `src/llm_provider.py`
  - `features()` (no FFI → no gguf), `ModelSource` dataclass.
  - `discover()` merges saved `*.provider.json`; `saved_providers()`.
  - `discover_model_sources()` (saved + local servers + kilo, no gguf).
  - `start_background_scan()` / `wait_model_scan(timeout)` — the menu label
    shows `{scanning... wait for scan end}` while running; option 1 blocks
    until it settles or times out.
  - `selectable_list()` — the noise-free, sectioned list; `activate_by_index()`
    activates + persists the picked provider.
  - `add_model_by_path()` — accepts `.provider.json`, rejects `.gguf`/`.toml`
    with an explanatory message (no FFI).
  - `server_enabled` + `enable_server()` / `disable_server()`.
- `console.py` (new) — interactive `@@` REPL with the exact models submenu,
  any-key fallback, blocking list + selection, `--list` / `--add PATH` CLI.
- `gui/llm_controller.py` — discovery reports providers + model sources; the
  explorer already renders/selects/saves virtual ◇ provider rows.
- `tests/test_llm_provider.py` — menu shape (incl. scanning hint), saved merge,
  no-gguf, add-by-path accept/reject, server toggle, background-scan flag +
  blocking wait, selectable-list sections/markers, activation persistence,
  console flow.

### js_76
- `src/llm-provider.js`
  - `features()` (no FFI), `ModelSource`, saved-provider merge in `discover()`.
  - `startBackgroundScan()` / `scanPromise` / `waitModelScan(timeoutMs)` —
    scanning flag for the menu label; option 1 blocks on the promise.
  - `formatSelectableList()` — sectioned list matching the rust/py format;
    `activateByIndex()` activates + persists (localStorage + FSA).
  - `addModelByPath()` (rejects gguf/toml), `serverEnabled` /
    `enableServer()` / `disableServer()`.
- `src/app.js` — MODELS button shows the 3-option menu (prompt-based) with the
  scanning hint, blocks on option 1, shows the selectable list in a prompt for
  selection; `window.appGetLlm` exposed.
- `src/explorer-ui.js` — `renderVirtualProviders()` pins ◇ provider rows above
  the tree (ACTIVE / SELECT / SAVE on click, saves real `_models/*.provider.json`
  when a folder is picked); `getAdapter()` exposed; called from `refreshTree()`.

### Untouched references
- `rust_llamacpp_FFI` — "probably good", left as the reference (its models
  menu already gates local files behind `not(api-only)`).
- `LLM_chat_hermes.py` — reference for the models list (local + online, no
  FFI / no `_models`).

## How to run

```
# rust_87 console (default: no llama-cpp, no http-api)
cd rust_87 && cargo run -p singletext-console     # type @@, then 8

# py_76 console
cd py_76 && python console.py                     # type @@, then 8
cd py_76 && python console.py --list

# js_76 (browser)
open js_76/index.html                             # MODELS button
```

## Round 3 — Explorer model selection (all projects)

### What you get now
- **Click a model row (`.gguf` / companion `.toml`)** = select the model.
  - Non-FFI builds (py_76, js_76 providers, rust_87 without `llama-cpp`):
    click just selects → row turns **blue**.
  - FFI builds (rust_llamacpp_FFI, rust_87 with `llama-cpp`): the state
    machine is
    `initial → click → blue (selected) + LOADING… → green (loaded)` and
    `green → click → unload → blue (still selected)`.
- **Small ⚙ button** per model row = open the model's settings TOML in the
  editor as an **editor-only file** (`include=false`): it is editable but never
  attached/included into the chat message.
- **Blue = selected**, **green = loaded** (green only for FFI GGUF rows).
- Provider rows (`◇`) also turn blue when active.

### rust_llamacpp_FFI (reference — was "almost good", now complete)
- `common/llama_wrapper.rs`: new `load_model_now(path, n_gpu_layers)` — eager
  load into the weight cache (previously the model only loaded lazily on Send).
- `editor_app/explorer.rs`: new `toggle_model_row(path)` (green → unload;
  else select + background load via async_channel + `cx.spawn_in`, status
  "Loading…" → "Model loaded" / failure) and `open_model_settings(path)`
  (creates the companion TOML if missing, opens it via `load_file`, then sets
  `include_in_preview = false`).
- `ui/explorer.rs`: model rows detected via `is_gguf_path` /
  `resolve_companion_gguf_path`; row-name click → `toggle_model_row`; new ⚙
  button → `open_model_settings`. Blue/green row tints already existed.

### rust_87 (core + eframe + gpui) — was partial
- `core/src/llm/llama_cpp.rs`: `loaded_model_path()`, `unload_model()`,
  `load_model(config)` (eager load into the shared weight cache).
- `core/src/llm/mod.rs`: feature-gated wrappers (non-FFI: loaded = None,
  load = explanatory error, unload = no-op).
- `core/src/app.rs`: `llm_loading` flag (cleared by `tick()` when the model
  becomes resident); `click_model_row(path)` (unload if loaded, else select +
  background load); `llm_loaded_path()`; `open_settings_for_model(path)`
  (editor-only TOML); `model_row_matches(config, row)` helper. Unit-tested.
- `eframe-frontend/src/ui.rs` + `gpui-frontend/src/main.rs`: gguf/model-toml
  rows paint green (loaded) > blue (selected); name click → `click_model_row`;
  ⚙ button → `open_settings_for_model`; "LOADING…" indicator while the
  background load runs; non-model tomls still open as plain files.

### py_76 (no FFI)
- `.gguf`/model-`.toml` click → select (blue `active_model` tint, already
  wired); the mode cell on model rows now shows **⚙** and opens the settings
  TOML in the source editor (editor-only → not included in chat), creating the
  companion file when missing.
- New `_model_row_matches()` helper (gguf ↔ toml ↔ realpath) and
  `_open_model_settings()`. Provider rows turn blue (`provider_active` tag)
  when active. Tested.

### js_76 (no FFI)
- Provider `◇` rows: click the name → select (blue highlight via new
  `.provider-active` CSS); mode cell keeps SAVE/SELECT/ACTIVE; new **⚙**
  button opens the provider settings file in a new window (editor-only,
  include=false). GGUF rows stay plain files (browser cannot run them).

## Fixes round 2 — UI input queue + API list/call parity

### 1. Input typed during a blocking fetch is now DISCARDED (never queued)
Problem: while the model-list fetch runs, the console kept accepting lines; a
user who pressed Enter a few times had all those lines queued and applied to
the next screen (e.g. the list selection). Fix:
- **rust console**: stdin now runs on a reader thread feeding a channel; the
  main loop uses `recv_timeout` (so it also keeps ticking the app / printing
  scan updates without input). After a menu action that blocked on a fetch
  (`list_models`, `enable_server` — tracked via a `scan_wait_occurred` flag
  consumed by `take_scan_wait()`), the console drains the channel — but only
  when stdin is an interactive terminal, so piped scripts keep working.
- **py console**: `drain_pending_input()` (msvcrt on Windows / select+os.read
  on POSIX, `isatty()`-guarded) is called after the blocking wait in
  `run_list_models` and `run_toggle_server`.

### 2. API list + call fixed (LLM_chat_hermes.py parity)
Problem: after `activated provider kilo-auto/free (https://api.kilo.ai/api/gateway)`,
typing text gave `unknown input: test` — the console never called the model.
- **py console**: plain text with an active provider is now a chat turn
  (`run_chat_turn`) — streams the reply via `complete_chat` (same shape as
  hermes: `{base}/v1/chat/completions`, Kilo headers, anonymous bearer, free
  model id). Activation message is now `active model: <model> (<provider>)`.
- **rust console**: already had the chat path; verified end-to-end against the
  free Kilo model (asked "5+5" → replied "10"). `complete_http` now sends the
  anonymous bearer for Kilo (hermes parity) instead of no header.
- **Free-model filter (hermes-style, strict `isFree`)**: py `_online_models`,
  rust `kilo_models` + `discover_online_sources`, and js `_onlineModels` now
  only list models tagged `isFree`. Removed the hardcoded paid-model fallback
  lists (hermes returns [] on failure).
- **rust bug**: `discover_all_model_sources` deduped by `endpoint`, collapsing
  all Kilo models (same gateway URL) into one. Now dedups by full identity
  (source|endpoint|detail) — all 11 free models list correctly.

## Verification
- rust_87: `cargo test --workspace` → all 14 suites pass (default + `http-api`
  build); console E2E: menu → blocking list (11 free models) → pick
  `kilo-auto/free` → chat "What is 5+5?" → "10".
- py_76: `python -m pytest` → 137 passed; E2E: pick free model → chat "2+2" → "4".
- js_76: `node src/run-tests.mjs` → all suites pass; syntax checked.
