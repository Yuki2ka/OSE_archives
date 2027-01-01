# Next work plan — rust_8961 (logit experiment line)

Written 2027-01-01 after a full stage survey. Companion tool created with this
plan: `rust_8961/update_gpui.py` (section 3).

## 1. Where the project actually stands

### 1.1 The logit experiment is live in rust_8961

`rust_8961` is the current development line and the logit experiment is well
past "started" — the full stack already exists:

| layer | what is there |
|---|---|
| core types | `LogitEntry` (token, logprob, prob), `MAX_LOGITS = 8`, `LlmConfig.logit_mode`, `ProviderEvent::LogitDelta`, `LogitFrame` (byte_offset, token_len, selected, count, logits[8]) in `core/src/app.rs` and `core/src/llm/mod.rs` |
| llama.cpp FFI | `run_llama_cpp_with_logprobs` extracts the top-k logits BEFORE sampling each token (`core/src/llm/llama_cpp.rs`), softmax-normalized |
| HTTP providers | requests `logprobs: true, top_logprobs: 8` and parses both SSE chunks and JSON responses (`core/src/llm/http_provider.rs`, `parse_top_logprobs`) |
| engine | `complete_blocking_with_logprobs`, `logit_frames` accumulation, `select_alternative_logit` (replace token, truncate everything after it) |
| eframe GUI | "logit mode" checkbox, probability-coloured assistant text (`build_logit_layout_job`), per-token alternatives panel (`eframe-frontend/src/ui.rs`) |
| GPUI GUI | logit mode toggle + per-token alternatives row (`gpui-frontend/src/main.rs`) |

### 1.2 Variant map (grep + diff evidence)

| variant | verdict |
|---|---|
| `rust_8961` | CURRENT. Superset of every sibling; adds the llama.cpp logprobs wiring and the debug `eprintln!` lines |
| `rust_896l` | frontend-only fork of 8961: `setup_fonts` (Hack / NotoEmoji / emoji-icon-font) plus one glyph swap; `core/` and `gpui-frontend/` byte-identical to 8961 |
| `rust_896_logit` | direct predecessor of 8961; lacks `complete_llama_cpp_with_logprobs` and the debug lines |
| `rust_8951_logitH` | misleading name — zero "logit" strings anywhere; older provider-config variant |
| `rust_895_draft` | zero "logit" strings; older |
| `rust_893` | older |
| `py_895_draft` | OUTDATED as suspected — zero logit content; the README still describes the "Python 88" message-first port (v70-era tree) |
| `js_895` | OUTDATED as suspected — zero logit content; the README describes the v60-to-v70 JS port |

Version ordering could not use mtimes (all checkout timestamps are equal), so
it was established by content diffs.

### 1.3 Known gaps

- No logit tests: `core/tests/` has none (grep over that directory is clean).
- GPUI parity: eframe colours the assistant text by token probability; the
  GPUI frontend only shows the alternatives row.
- `logit_frames` are in-memory only — they do not survive a document reload.
- The `[logit-start]` / `[logit-store]` / `[logit-http]` / `[logit-sse]` /
  `[logit-ffi]` `eprintln!` debug lines are unconditional.

## 2. GPUI frontend: patch status

**No source patch is needed for rust_8961 today.**

- `gpui-frontend/src/main.rs` never calls `folded_ranges` / `set_folded` /
  `offset_y` — the patched-API methods the old `rust_llamacpp_FFI_87` preview
  needed. The fold patch therefore stays confined to `rust_llamacpp_FFI_87`
  (its `src/editor_app/preview.rs` really calls those methods).
- `README_GPUI_important.md` sections 8 and 9 are satisfied in `main.rs`:
  the 256 MB stack wrapper (line 2574) and `Root::new` wrapped in `cx.new`
  (line 2653) are both present.
- Dependencies follow README section 7: plain git sources, no `rev`.

**But "no patch" is fragile, not permanent.** Upstream facts checked today:

- `github.com/longbridge/gpui-component` now redirects to
  `longbridge/gpui-kit` (repository renamed; the old URL still resolves).
- gpui-kit main pins `gpui = 0.3.0` published from the standalone
  `zed-industries/gpui` repository, and reorganized its input-state sources:
  `crates/component/src/input/state.rs` is now a thin dispatch layer over
  input-state types that moved, so old single-type `InputState` assumptions
  can break after an unpinned `cargo update`.

Policy (encoded in `update_gpui.py`):

1. Cargo.lock is the working pin: never `cargo update` casually; the default
   flow is `cargo fetch` + `cargo check` with the lock preserved.
2. On a real upstream break, `pin` all three zed-family deps to compatible
   revs (or only `gpui-component` when its API alone moved) and `unpin` when
   upstream is compatible again — README section 7 explains why mixed pins
   cause a "multiple versions of crate gpui" failure.
3. The fold patch is applied automatically ONLY if the frontend sources
   actually call the patched methods.

### 2.1 update_gpui.py (cross-platform: Windows + Linux)

Lives in `rust_8961/`, derives every path from its own location, and can be
copied unchanged into older variants that have a `gpui-frontend/` directory.

| command | effect |
|---|---|
| `python update_gpui.py doctor` | read-only diagnostics (default mode): toolchain, git state, git-dep audit, Cargo.lock revs, fold-patch necessity, README 8/9 wiring |
| `python update_gpui.py update --build` | toolchain check (optional rustup install), `git pull --ff-only` (refuses a dirty tree), `cargo fetch`, fold patch if needed, `cargo check`, `cargo build` |
| `python update_gpui.py update --update-deps` | additionally `cargo update`, with automatic Cargo.lock restore when check fails |
| `python update_gpui.py patch` | apply the legacy fold patch only (idempotent Python port of `apply-gpui-fold-patch.ps1`: pristine rebuild from cargo's git db, then `cargo clean -p gpui-component`) |
| `python update_gpui.py pin CRATE REV` / `unpin` | emergency rev pin / restore |

Windows: routes cargo through the variant's `build.py`, so the vcvars64
wrapper and the shared `CARGO_TARGET_DIR` are inherited. Linux: same wrapper,
direct cargo invocation.

## 3. Next work (ordered)

1. **Logit hardening (rust_8961 core)**
   - Add `core/tests/test_logit_frames.rs`: frame byte offsets during
     streaming, `select_alternative_logit` truncation semantics, `MAX_LOGITS`
     ordering, fixture-driven tests for `parse_top_logprobs` (SSE + JSON).
   - Gate the `[logit-*]` debug lines behind an env flag once behaviour is
     stable.
2. **GPUI logit parity**
   - Probability-coloured assistant text in the GPUI frontend (eframe already
     has `build_logit_layout_job`; GPUI needs the styled-text-run equivalent).
   - Decide persistence for `logit_frames` (serialize with the document vs
     explicitly ephemeral) and record the decision in
     `README_GPUI_important.md`.
3. **Variant hygiene**
   - Merge `rust_896l`'s `setup_fonts` + glyph fix into `rust_8961` eframe,
     then retire `rust_896l`.
   - Keep `rust_896_logit` frozen as the pre-llama.cpp-logprobs reference, or
     delete it once 8961 stabilizes.
   - Leave a rename note for `rust_8951_logitH` (its name promises nothing it
     contains).
4. **py_895_draft / js_895 decision**
   - Recommended: freeze both (v70/v88-era ports) and treat the Rust line as
     the reference implementation; port logit mode only on demand (the HTTP
     `logprobs` path ports easily; llama.cpp FFI does not apply to Python/JS).
5. **GPUI dependency watch**
   - Run `python update_gpui.py doctor` before any feature work that touches
     `gpui-frontend/`; re-pin only on a verified upstream break.
   - Revisit once gpui-kit's API settles: consider switching the `gpui` /
     `gpui_platform` sources to the standalone `zed-industries/gpui` repo if
     the zed monorepo becomes noisy for standalone consumers.

## 4. Validation checklist (repo rules)

- No literal ChatML directive text anywhere; docs that must show protocol
  syntax use the escaped entity form (`&lt;|im_start|&gt;`-style). Keep the
  repo-wide scan at zero matches (binaries excluded).
- `node --check` on JS entry files whenever `js_895` is touched.
- End of message = build: console build via `build.py` on a toolchain machine.
  The authoring sandbox has no cargo, so the script was validated with
  `python3 -m py_compile` plus a `doctor` run; GPUI/CUDA builds stay on the
  Windows/Linux PCs.
- Known follow-up: the repository baseline (everything already committed at
  `dc1e6e8`) contains 405 raw protocol-marker occurrences across 126 files
  (84 rust / 30 js / 11 py / 1 _doc — mostly test fixtures with real ChatML
  sample documents and older READMEs). Everything added by this session scans
  clean. A dedicated cleanup pass (runtime-built delimiters + escaped docs,
  variant by variant, with test re-runs) should be scheduled separately;
  do not mix it into feature work.
