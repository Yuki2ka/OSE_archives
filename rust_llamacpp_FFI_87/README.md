# gpui_text_editor

A GPUI-based text editor GUI that runs local LLMs via `llama-cpp-4`.

## What this is

- The GUI is built on **GPUI** (the zed editor's framework) plus `gpui-component`.
- Local inference uses the safe high-level **`llama-cpp-4`** crate, which depends on
  **`llama-cpp-sys-4`** — the FFI/bindgen layer that vendors the **llama.cpp** C++
  source and compiles/links it.
- `llama-cpp-4` is the only crate you declare; `llama-cpp-sys-4` and the vendored
  `llama.cpp` come in transitively. The actual `llama.cpp` source lives inside the
  `llama-cpp-sys-4` crate in the cargo registry — **not** in `llama-cpp-4`.

src/
├── main.rs               entry point only
├── editor_app.rs         EditorApp struct + ALL action/logic methods
├── types.rs              enums, constants, ExplorerNode, FileBlock, AppSettings, PreviewDoc/DocBlock
├── ui/
│   ├── render.rs         impl Render + TextStyleScope
│   ├── toolbar.rs        render_toolbar + toolbar_button/act helpers
│   ├── explorer.rs       render_explorer / render_tree_node
│   ├── editors.rs        render_editors / render_block
│   └── preview.rs        render_preview / render_preview_block
├── services/
│   ├── tree.rs           find_common_parent, TreeNode, build/render_tree
│   ├── paths.rs          create_file_symlink, extract_paths_from_text
│   └── preview.rs        doc_to_combined_text, doc_to_chat, lang_for_ext, parse_filename_role
├── _models/              gguf or companion settings (model paths stored in settings TOML)

at model select: companion JSON only (do not load GGUF)
at send (inference): companion JSON → GGUF metadata → fuzzy table → llama-internal default


### `llama-cpp-4` wrapper fixes (formerly `README_FIXED.md`)

`src/common/llama_wrapper.rs` holds the inference glue:

- `LlamaParams::default()` reads the `LLAMA_MODEL_PATH` env var if set, so the
  launcher `.bat` files can choose the default model (otherwise it falls back to the
  built-in Gemma path).
- `run_llama_ffi(params, prompt, on_token)` matches the `main.rs` call site.
- Gemma prompts are auto-wrapped with the Gemma chat template
  (`<start_of_turn>user … <end_of_turn> <start_of_turn>model`).
- Qwen prompts are auto-wrapped with ChatML when not already templated.
- The first `llama-cpp-4` sample uses `(n_tokens - 1)` (the prompt batch item with
  logits enabled); subsequent one-token decode samples use `0`.

## Prerequisites (Windows)

These are required to build the C++/CUDA code and to run `cargo build`:

- **Visual Studio 2026 (v18) build tools** — the MSVC `cl.exe` toolchain must be on
  `PATH` (use a VS developer command prompt, e.g. `vcvars64.bat`). A plain terminal
  fails with `fatal error: 'vcruntime.h' file not found`.
- **CUDA Toolkit 13.3** — `nvcc` on `PATH`, `CUDA_PATH` set.
- **CMake** and **Ninja** (the prebuilt build uses the Ninja generator).
- **LLVM/clang** — used by `llama-cpp-sys-4`'s bindgen to generate the Rust bindings.
- **Git** (for a few steps).

> Note: CUDA 13.3 has no Visual Studio 2026 integration, so the prebuilt build uses
> the **Ninja** generator (which calls `nvcc` directly) rather than a VS generator.
> Keep it that way unless a future CUDA toolkit adds VS2026 support.

## One-time: build the prebuilt CUDA llama.cpp libraries

`cargo build` can compile llama.cpp from source, but that recompiles all of CUDA
every time the sys crate rebuilds (slow, ~10 min). Instead we compile llama.cpp **once**
with CUDA into a stable folder and let the Rust build link those prebuilt libraries:

- `build-llama-cuda.bat` locates the vendored `llama.cpp` inside the
  `llama-cpp-sys-4` crate in the cargo registry, compiles it with
  `-DGGML_CUDA=ON -DBUILD_SHARED_LIBS=ON -DLLAMA_BUILD_MTMD=ON -DLLAMA_CURL=OFF`
  (tests/examples/tools/server/app/pocs are disabled because the vendored source
  omits those git submodules), and installs to a **temporary** folder. It then runs
  `tools/seed_vendor.py`, which copies the `lib\*.lib` import libs + `bin\*.dll`
  shared libs (plus the CUDA runtime and MSVC CRT DLLs) into the in-repo
  `vendor/llama_cuda` directory.
- `.cargo/config.toml` sets `LLAMA_PREBUILT_DIR = "z:\\ed\\vendor\\llama_cuda"`, so
  `llama-cpp-sys-4` skips the CUDA compile and links the prebuilt libs. This is the
  **single** shared prebuilt: both `cargo build` (link + runtime load) and the
  packaging/CI scripts read from `vendor/llama_cuda`, so there is no separate
  external `z:\llama_cuda` copy to keep in sync.

Run it once (from a VS developer prompt, or just double-click it):

```powershell
build-llama-cuda.bat
```

It picks the **highest** `llama-cpp-sys-4-*` version in the registry, which matches
the crate `cargo` resolves. If the crate has not been extracted yet, run `cargo build`
once first so cargo unpacks `llama-cpp-sys-4` into the registry.

### Critical: re-run `cargo clean` after changing the prebuilt libs

`llama-cpp-sys-4`'s build script emits its link directives **once** and caches them;
it has no `rerun-if-changed` on the prebuilt directory. If you add/remove a prebuilt
library (e.g. enabling `mtmd`) without cleaning, the final link will fail with
unresolved symbols because the cached directives never reference the new lib.

Always do this after rebuilding the prebuilt libs:

```powershell
cargo clean -p llama-cpp-sys-4
cargo build
```

## Building and running

From a **Visual Studio developer command prompt** (`vcvars64.bat`):

```powershell
cd Z:\rust_2way_editor
cargo build          # or: cargo run
```

Ready-made launchers are provided (they set `LLAMA_MODEL_PATH` via `vcvars64.bat`):

- `build-and-run-qwen.bat [model]` — `model` is a known alias (`qwen`, `gemma`, …)
  or an explicit path to a `.gguf` file. Defaults to `qwen`.
- `build-and-run-gemma.bat` — same idea, defaults to the Gemma model.

Or set the model yourself:

```powershell
$env:LLAMA_MODEL_PATH = "A:\Qwen3.5-0.8B-gguf\Qwen3.5-0.8B-Q4_K_M.gguf"
cargo run
```

At runtime the shared DLLs (`llama.dll`, `ggml.dll`, `ggml-cuda.dll`, `ggml-cpu.dll`,
`mtmd.dll`, …) are copied next to the executable by `llama-cpp-sys-4`'s build script,
so they are found automatically.

## Dependency strategy (READ BEFORE UPDATING)

The hardest part of this project is keeping a **single `gpui` crate** in the
dependency graph. Everything below explains why, and how to update deps without
breaking the build.

### Why a naive setup fails

`gpui-component` depends on two *different* zed sources internally:

- `gpui` → the zed **default branch** (no `rev`)
- `gpui_platform` → a **pinned** zed commit

Because `gpui_platform` itself depends on `gpui`, this already pulls `gpui` from two
distinct zed commits. If our crate referenced `gpui` from yet another source (for
example a different `rev`), the compiler would report:

```
error[E0277]: the trait bound `gpui_component::Root: gpui::Render` is not satisfied
note: there are multiple different versions of crate `gpui` in the dependency graph
```

…or type mismatches such as `gpui::WindowOptions` vs `gpui::platform::WindowOptions`.

### The rule that works

Declare `gpui` and `gpui_platform` with the **same git source strings that
`gpui-component` uses** — i.e. plain `{ git = "..." }` with **no `rev`** on our side
(see `Cargo.toml`). Cargo then unifies every `gpui` to the single zed default-branch
commit and the whole graph shares one `gpui` instance.

### `[patch]` is a trap here — avoid it

It is tempting to "just pin" everything to one commit with `[patch]`. Do not, unless
you understand cargo's constraints. Every attempt here failed with one of:

- `patch for 'gpui' points to the same source, but patches must point to different sources`
  — the replacement source equals a normal dependency's source (cargo treats
  `https://github.com/zed-industries/zed` and `…/zed.git` as the **same**
  source, so adding `.git` does not help).
- `patch … resolved to more than one candidate (found versions: 0.0.0, 0.2.2)`
  — the target commit publishes `gpui` at an unexpected version.

In short: **a `[patch]` replacement must not equal any source already present as a
normal dependency.** Since `gpui-component` already forces the sources we need,
patching only creates collisions. Tracking the default branch is simpler and robust.

### `clipboard-win` is generic

`get_clipboard` takes two generic parameters (value type and format type). Always call
it as `get_clipboard::<String, _>(formats::Unicode)`. A bare
`get_clipboard(formats::Unicode)` fails to compile with "type annotations needed" /
"function takes 2 generic arguments".

## Updating when a new CUDA toolkit is released

You do **not** need to touch `Cargo.toml`. The prebuilt libs just need rebuilding
against the new toolkit:

1. Install the new CUDA toolkit; make sure `nvcc` is on `PATH` and `CUDA_PATH` is set.
2. Re-run `build-llama-cuda.bat` (it finds `nvcc` via `CUDA_PATH` / `CUDAToolkit`).
   - If the new CUDA still lacks Visual Studio integration for your VS version, keep
     the **Ninja** generator in the bat.
   - If you change GPUs, adjust `-DCMAKE_CUDA_ARCHITECTURES` (the bat currently
     auto-detects the native architecture, e.g. `86-real` on this machine).
3. `cargo clean -p llama-cpp-sys-4`
4. `cargo build`

## Updating when a new llama.cpp / llama-cpp-4 is released

This is the part that most often breaks the build, because the **prebuilt libs must
match the exact llama.cpp revision the Rust bindings were generated from**.

`llama-cpp-sys-4` generates its Rust bindings (via bindgen) from the vendored
`llama.cpp` headers at build time. If you bump `llama-cpp-4`/`llama-cpp-sys-4` but keep
the **old** prebuilt libs, you get an ABI mismatch: either a link error (unresolved
symbols) or, worse, silent runtime corruption. So whenever the llama.cpp revision
changes, **rebuild the prebuilt libs from the new vendored source**.

1. Bump `llama-cpp-4` in `Cargo.toml` (e.g. `"0.5"`) and/or update:
   ```powershell
   cargo update -p llama-cpp-4 -p llama-cpp-sys-4
   ```
2. Confirm which `llama-cpp-sys-4` version was resolved and that the registry has
   extracted it:
   ```powershell
   cargo tree -p llama-cpp-sys-4
   ```
   `build-llama-cuda.bat` automatically picks the highest `llama-cpp-sys-4-*` version
   in the registry, so it should match. If the new version has not been extracted yet,
   run `cargo build` once to force extraction (it will fail at the link/CUDA step,
   that's fine — the source just needs to land in the registry).
3. **Re-run `build-llama-cuda.bat`** to rebuild the prebuilt libs from the new
   vendored `llama.cpp`.
4. Watch for **new required CMake options / backends**. New llama.cpp versions may
   introduce libraries that the bindings reference but that are off by default. If
   the link fails with unresolved `xxx_*` symbols (we hit this with `mtmd_*`, fixed by
   adding `-DLLAMA_BUILD_MTMD=ON`), check whether a new feature must be enabled in the
   bat. Rebuild the prebuilt libs after adding it.
5. `cargo clean -p llama-cpp-sys-4`
6. `cargo build`

After any dependency change, also verify there is exactly **one** `gpui`:

```powershell
cargo tree -p gpui
```

If you see two `gpui` entries (two different zed commits), the build will fail with the
"multiple different versions" errors above — fix the `gpui`/`gpui_platform` source
strings (keep them plain git, no `rev`) before running `cargo build`.

## Alternative: skip the prebuilt step entirely

If you would rather not maintain `vendor/llama_cuda`, remove or empty
`LLAMA_PREBUILT_DIR` in `.cargo/config.toml`. `cargo build` will then compile
llama.cpp (with CUDA) from the vendored source. This is much slower (and recompiles on
every `cargo clean`), but requires no manual step and always matches the crate version
— useful for a quick test of a new `llama-cpp-4` release before committing to the
prebuilt workflow.
