# 2-Way Explorer — Bug & Optimization Analysis

> **Date:** 2026-07-27  
> **Scope:** `2way_explorer_bundle` (dev_helper, path_args, test_prompt)  
> **Note:** Tests may contain bugs or be obsolete to current version (confirmed — see §C)

---

## A. Bugs (by severity)

### 🔴 Critical

| # | File | Location | Issue |
|---|------|----------|-------|
| 1 | `2way_explorer.py` | `files_to_text()` ~L460 | **`SKIP_DUPLICATE_CONTENT_FILES` deletes ALL copies of duplicated content.** When enabled, the filter `chunks = [(h, c) for h, c in chunks if counts[h] == 1]` removes every chunk whose hash appears more than once — including the one that should be kept. Files with duplicate content vanish entirely from the output instead of being merged. The `_deduplicate_chunks()` call below already does the correct merge, making this filter actively harmful. **Fix:** Remove the filter entirely (let `_deduplicate_chunks` handle merging), or rewrite it to keep the first occurrence and drop only extras. |
| 2 | `2way_explorer.py` | `_rel_path()` ~L437 | **`os.path.relpath()` raises `ValueError` on Windows when root and file are on different drives** (e.g., `C:\` vs `D:\`). No try/except. This crashes `files_to_text()` and every code path that calls it. **Fix:** Wrap in try/except, fall back to the absolute path or `os.path.basename`. |
| 3 | `to_clipboard.py` | `_gitignore_cache` / `_hgignore_cache` | **Ignore caches are never invalidated.** When `USE_GIT_AND_HG_IGNORE` is toggled in the GUI, `_apply_gui_settings()` clears `_chunk_cache` and `_sig_cache` but NOT the git/hg ignore caches. Toggling the setting has no effect until the app is restarted. **Fix:** Clear `_gitignore_cache` and `_hgignore_cache` in `_apply_gui_settings()`. |

### 🟠 High

| # | File | Location | Issue |
|---|------|----------|-------|
| 4 | `2way_explorer.py` | `_run_headless()` ~L1900 | **Prefix-trap in file filtering.** `p.startswith(root_dir)` matches `/root/dir_ext/file` when root is `/root/dir`. Must check for separator: `p.startswith(root_dir + os.sep) or p == root_dir`. Mirrors the same bug already fixed in `snapshot_selected()`. |
| 5 | `2way_explorer.py` | `_on_text_control` / `_on_global_control` | **Keycodes 65/67/88/86 are Windows-specific.** On Linux, `<Control-Key>` events use different keycodes (keysyms). The Ctrl+A/C/X/V shortcuts silently fail on non-Windows platforms. **Fix:** Bind to `<Control-a>`, `<Control-c>`, etc. (Tk keysym names) instead of raw keycodes. |
| 6 | `clipboard.py` | `copy_to_clipboard()` (win32 path) | **No retry on `OpenClipboard()` failure.** When another application holds the clipboard (common during paste operations), `OpenClipboard()` raises `pywintypes.error`. There is no retry loop. **Fix:** Add a short retry loop (e.g., 3 attempts × 50ms sleep). |
| 7 | `new_file_from_clipboard_paste.py` | `_scan_path()` ~L150 | **`re.sub(r'/{2,}', '/', path)` breaks Windows UNC paths** (`\\server\share\...` becomes `\server\share\...`). **Fix:** Only collapse forward-slash runs, and preserve leading double-backslash for UNC. |
| 8 | `to_clipboard.py` | `_find_common_prefix_dir()` | **Uses `Path.resolve()` which follows symlinks.** If input paths include a symlink, the resolved prefix may not match the unresolved paths later used for display. Can cause empty-tree or wrong-tree output. **Fix:** Use `os.path.abspath()` instead of `.resolve()`. |

### 🟡 Medium

| # | File | Location | Issue |
|---|------|----------|-------|
| 9 | `2way_explorer.py` | `ActionManager.flush()` | **Double `perf.start("ActionManager.save")`.** `flush()` calls `perf.start()` but the `_flush_save()` background thread also calls it. If both run (e.g., flush is called while a save is in-flight), the second `perf.start()` silently overwrites the first timer. The join mitigates this, but a race is still possible if the thread hasn't started yet when `flush()` is entered. **Fix:** Guard with a flag or skip the second start. |
| 10 | `signature_extractor.py` | `PythonExtractor.strip_comments()` | **Naive triple-quote stripping.** `re.sub(r'"""[\s\S]*?"""', '', content)` strips triple-quoted *strings* used as data, not just docstrings. A string like `x = '"""not a docstring"""'` or triple-quotes inside a longer expression will be incorrectly removed, causing subsequent function signatures to be missed. **Fix:** Use a proper tokenizer or at minimum anchor to line-start / `def`/`class` context. |
| 11 | `to_clipboard/__init__.py` | imports | **Re-exports `normalize_indentation_to_tabs`** which is only imported into `to_clipboard.py` from `text_utils` (not defined there). Works but fragile — a refactor of `to_clipboard.py` could break the re-export silently. **Fix:** Import directly from `text_utils` in the `__init__.py`. |
| 12 | `new_file_from_clipboard_paste.py` | `get_resolved_ext_prefix()` | **Bare `except: pass` around Magika call.** Any exception (including `KeyboardInterrupt` in Python 2, though not 3) is silently swallowed. More importantly, if Magika throws a non-trivial error (e.g., model corruption), the user gets no feedback. **Fix:** Catch `Exception` specifically and log to stderr. |
| 13 | `2way_explorer.py` | `_refresh_all_folder_modes()` | **Recursive descent + scheduled parent updates can cause update storms.** Each `_update_folder_mode()` call may schedule another for the parent. When called from `_refresh_all_folder_modes()` (which visits every folder), this can generate O(N) pending `after(0)` callbacks, each of which may trigger more. In practice it converges, but for very large trees (10k+ folders) this can cause seconds of UI lag. **Fix:** Use an iterative bottom-up pass instead of recursive + scheduling. |
| 14 | `2way_explorer.py` | `_FileCache` (get/put) | **TOCTOU race on mtime.** `get()` checks mtime, then `put()` re-checks mtime. Between the two, the file could change, making the cached value stale. Unlikely in practice but architecturally unsound. **Fix:** Read mtime once in `get()` and pass to `put()`. |

### 🟢 Low / Cosmetic

| # | File | Location | Issue |
|---|------|----------|-------|
| 15 | `2way_explorer.py` | `ExplorerApp.__init__` | **`self.selected_path` and `self.root_dir` are assigned twice** (once near the top, once at the end of `__init__`). Harmless but redundant. |
| 16 | `text_utils.py` | `normalize_indentation_to_tabs()` | **Mixed-tab detection heuristic is approximate.** When both tabs and spaces exist, the "space unit" is estimated as `avg_s / avg_t`. If the file has inconsistent indentation (e.g., 2-space in one function, 4-space in another), the conversion produces incorrect results. Not a strict bug, but a known limitation. |
| 17 | `new_file_from_clipboard_paste.py` | `_FENCED_BLOCK` regex | **Non-greedy `.*?` with nested fences fails.** If markdown contains nested code fences (a fence inside a fence), the regex matches the first closing `` ``` ```, splitting the block incorrectly. Rare but possible. |
| 18 | `to_clipboard.py` | `is_binary()` | **Only reads first 1KB for null-byte check.** Binary files with a text-like header (e.g., some compressed formats) may be misidentified as text. **Fix:** Also check file extension more aggressively, or read a larger chunk. |
| 19 | `new_HTLM_from_clipboard_paste.py` | `get_clipboard_rich_text_windows()` | **`CloseClipboard()` in `except TypeError` block may fail** if clipboard was already closed by the successful path above. Missing safety net. |
| 20 | `path_args/command_paths.py` | `_create_missing_directories()` | **`create="auto"` for a missing path without suffix creates it as a directory**, which may not match the caller's intent if the path is meant to be a file without extension (e.g., `Makefile`). |

---

## B. Optimizations

### Performance (impact: high → low)

| # | Area | Current | Suggestion |
|---|------|---------|------------|
| 1 | **`files_to_text()` file I/O** | Sequential file reads, one-by-one in the main or background thread. | Use `concurrent.futures.ThreadPoolExecutor` to read files in parallel (I/O-bound). For 1000+ files this can cut time by 3-5×. |
| 2 | **`_update_stats()`** | Copies entire text buffer (`self.text.get("1.0", "end-1c")`) and runs two regex passes on every trigger. For multi-MB text, this is slow even with 200ms debounce. | Track stats incrementally: maintain a running count of block delimiters, update on insert/delete events near the delimiter positions. Or limit regex to the visible viewport. |
| 3 | **`_do_refresh()` regex counting** | Two `re.findall()` passes over the full text on every preview refresh. | Combine into a single pass, or cache the count and only re-scan the diff region. |
| 4 | **`ActionManager._expand()`** | For each directory in the config, calls `os.walk()` independently. Overlapping directories (parent + child) cause redundant walks. | Deduplicate root directories first: if dir A is an ancestor of dir B, skip B's walk and mark all its files with A's mode (unless B has its own mode). |
| 5 | **`_insert_tree_batch()`** | Each `self.tree.insert()` is a separate Tk call. For 200-item batches in large directories, this is ~200 Tk round-trips. | Already batched via `after(1, ...)` continuation, but individual inserts could be sped up by temporarily freezing the tree (`self.tree.update_idletasks()` only at the end). |
| 6 | **`generate_ascii_tree()`** | Sorts all paths, then iterates and builds a dict-of-dicts. For 50k+ paths, sorting dominates. | Use `os.walk()` order (already roughly sorted) and avoid the full sort when input paths are pre-sorted. |
| 7 | **`_get_cached_sig()`** | Reads the entire file content to compute signatures. For large files, this is slow and memory-intensive. | Read only the first N KB (e.g., 64KB) for signature extraction; most signatures are in the first portion of a file. |
| 8 | **`normalize_indentation_to_tabs()`** | Applies a regex per line in a loop. | Pre-compile the regex (already done at module level via `re.match`) and use a list comprehension. Or detect "no indented lines" early and return immediately. |
| 9 | **`_deduplicate_chunks()`** | Builds a hash map, then for duplicates re-parses paths from formatted blocks. | Store paths alongside chunks during initial creation to avoid re-parsing. |
| 10 | **`PerfCollector._write_to_file()`** | Opens/closes the log file on every event. | Keep the file handle open and flush periodically. |

### Memory

| # | Area | Issue | Suggestion |
|---|------|-------|------------|
| 11 | **`_FileCache`** | Stores full file content strings indefinitely (bounded only by mtime changes). For large projects, this can consume significant memory. | Add an LRU eviction policy (e.g., max 500 entries or max 100MB). |
| 12 | **`_refresh_all_folder_modes()`** | The recursive `visit()` function builds no data structures, but the `after(0)` scheduling from `_update_folder_mode()` creates many pending callbacks. | Batch into a single scheduled call that processes all folders in one pass. |

### Code Quality

| # | Area | Issue | Suggestion |
|---|------|-------|------------|
| 13 | **Settings synchronization** | Module-level globals are mutated from the GUI via `_apply_gui_settings()` and pushed to sub-modules via `apply_settings()`. This is fragile — a missing entry in `apply_settings()` silently desynchronizes. | Use a settings dataclass/object and pass it explicitly, or use a pub/sub pattern. |
| 14 | **`to_clipboard.py`** | 789 lines with mixed concerns (file reading, tree rendering, clipboard, ignore rules). | Split into `file_reader.py`, `tree_renderer.py`, `ignore_rules.py`. |
| 15 | **`EXT_CONFIG` duplication** | Defined nearly identically in both `to_clipboard.py` and `new_file_from_clipboard_paste.py`. | Extract to a shared `ext_config.py` in `common/`. |

---

## C. Test Issues (bugs / obsolete)

| # | File | Issue |
|---|------|-------|
| 1 | `2way_explorer_test.py` | **Imports `core` module which doesn't exist.** References `core.MODE_OPEN`, `core.MODE_SIGNATURE`, `core.MODE_NONE`, `core.collect_tree_files`, `core.dir_structure` — none of which exist in the current codebase. The actual module is `2way_explorer.py` with `Action.OPEN`, `Action.SIGNATURE`, etc. **Status: Completely obsolete.** |
| 2 | `2way_explorer_verify.py` | **Same as #1** — imports `core` module. Also imports `pyperclip` which is not a dependency of the current code (clipboard is handled by `dev_helper.common.clipboard`). **Status: Completely obsolete.** |
| 3 | `2way_explorer_roundtrip_test.py` | **References `2way_explorer_AG1.py`** which doesn't exist (actual file: `2way_explorer.py`). Uses `_REPO_ROOT = Path(__file__).resolve().parents[1]` which assumes a specific directory layout. **Status: Obsolete path reference.** |
| 4 | `2way_explorer_api_check.py` | **Hardcodes `/home/user/source`** in `sys.path.insert`. Not portable. Otherwise tests valid functionality (`_should_run_gui`, `_atomic_write_json`, `snapshot_selected`, cancellation, threshold guard). **Status: Path needs updating; logic is mostly valid.** |
| 5 | `2way_explorer_compact_equiv_check.py` | **Hardcodes `/home/user/source`** and references `/home/user/2way_explorer.original.py` (a previous version that doesn't exist in the bundle). **Status: Cannot run without the original file.** |
| 6 | `2way_explorer_roundtrip_check.py` | References `dev_helper.new_file.2way_explorer` via importlib. Uses correct API (`files_to_text`, `text_to_files`, `_expand_to_files`, `Action.OPEN`, etc.). **Status: Mostly valid**, but depends on correct Python path setup. |
| 7 | `2way_explorer_test.py` | `_write_tree()` uses `newline=""` which is correct for cross-platform testing, but the comparison in `test_open_round_trip_is_exact` expects byte-identical content — this will fail if `CONVERT_TO_LF` or `CONVERT_TO_TABS` are enabled (which they are by default). **Status: Logic bug — normalization breaks byte-identity expectation.** |

---

## D. Recommended Fix Order

1. **Fix #1** (SKIP_DUPLICATE_CONTENT_FILES deletes all copies) — data loss bug
2. **Fix #2** (relpath ValueError on cross-drive Windows) — crash bug
3. **Fix #3** (ignore cache invalidation) — silent incorrect behavior
4. **Fix #4** (prefix-trap in headless mode) — incorrect file selection
5. **Fix #5** (keycode portability) — broken shortcuts on Linux/Mac
6. **Fix #6** (clipboard retry) — reliability under load
7. **Fix #7** (UNC path breakage) — data corruption on Windows network paths
8. **Fix #8** (symlink resolve) — incorrect tree output
9. **Update tests** — rewrite `2way_explorer_test.py` and `2way_explorer_verify.py` to use current API
10. **Performance optimizations** — parallel file reads, stats caching, LRU eviction

---

## E. Quick-Win Fixes (can be done in < 15 min each)

- [ ] Remove `SKIP_DUPLICATE_CONTENT_FILES` filter block (let `_deduplicate_chunks` handle it)
- [ ] Wrap `_rel_path()` in try/except for cross-drive ValueError
- [ ] Add `_gitignore_cache.clear()` and `_hgignore_cache.clear()` to `_apply_gui_settings()`
- [ ] Change `p.startswith(root_dir)` to `p.startswith(root_dir + os.sep) or p == root_dir` in `_run_headless`
- [ ] Replace keycode bindings with Tk keysym names (`<Control-a>` etc.)
- [ ] Remove duplicate `self.selected_path = None` / `self.root_dir = ""` assignments
- [ ] Change bare `except:` to `except Exception:` with stderr logging in `new_file_from_clipboard_paste.py`
