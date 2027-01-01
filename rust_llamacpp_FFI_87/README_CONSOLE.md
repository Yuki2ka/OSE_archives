# Lightweight Console-Only & GUI-Independent Architecture

This project has been refactored to support **both** a rich GPUI-based graphical editor AND an extremely lightweight, dependency-free console-only build (which does not depend on, pull, or link GPUI).

## Architectural Separations

The project modules have been divided into three distinct layers:
1. **Core Business & Inference Logic (`src/common/*`)**: Completely GPUI-independent. This contains the LLM wrapper code, the CSV logging, the custom model caching, and preset loading.
2. **Console Prompt REPL (`src/console.rs`)**: Completely GPUI-independent. Implements terminal interactions and toggles.
3. **Graphical Interface and Rope Synchronizer (`editor_app`, `ui`, `services`, `types`, `perf`, `sync_doc`)**: Conditionalized with `#[cfg(feature = "gui")]` so they are excluded from compilation when the `gui` feature is disabled.

---

## Build and Run Variants

### 1. Build and Run GUI Mode (Default)
This is the complete experience. It builds both the GUI and the console.

- **To Build**:
  ```powershell
  build.bat build
  ```
- **To Run GUI**:
  ```powershell
  build-and-run.bat
  ```
- **To Run Console from GUI Binary (Startup Argument)**:
  Runs the console prompt directly without starting the GPUI loop.
  ```powershell
  build.bat run -- --console
  ```
- **Console visibility at startup**:
  Because the GUI binary is a console-subsystem executable, Windows attaches a
  dead black terminal at startup — it is now **hidden immediately**. Use the
  startup flag to begin with the console open instead:
  ```powershell
  build.bat run -- --console-visible   # or --show-console
  ```
  Visible-started consoles already run the chat REPL (i.e. typing works right away).
- **Toggle Console from GUI**:
  Inside the GUI, clicking the "▲ Console" / "▼ Console" button toggles the OS console window.
  - **REPL Thread Spawning**: Showing the console window automatically spawns a background thread running the interactive REPL. You can type commands directly into this terminal window while the GUI is running!

- **Build GUI Release**:
  ```powershell
  build.bat build --release
  ```

### 2. Build and Run Console-Only (Lightweight, No GPUI dependencies)
If you want to deploy the application on a server, container, or lightweight environment where you do not want graphical library dependencies or compiling GPUI:

- **To Build**:
  ```powershell
  build-console-only.bat
  # (Under-the-hood: cargo build --manifest-path console/Cargo.toml)
  ```
- **To Run**:
  ```powershell
  build-and-run-console-only.bat
  # (Under-the-hood: cargo run --manifest-path console/Cargo.toml)
  ```

### 3. Build All Release Variants
Builds both GUI release and console-only release in one shot:
```powershell
build-all-release.bat
```

---

## Codebase Modifications

1. **`Cargo.toml`**:
   - Declared `gpui`, `gpui_platform`, `gpui-component`, `rfd`, `clipboard-win`, `async-channel`, and `ropey` as `optional = true` dependencies.
   - Introduced a `gui` feature (enabled by default) that bundles these dependencies together.
2. **`src/main.rs`**:
   - Conditionalized the GUI-only modules (`editor_app`, `ui`, `services`, `types`, `perf`, `sync_doc`) with `#[cfg(feature = "gui")]`.
   - On `#[cfg(not(feature = "gui"))]`, bypassed all GPUI startup and window routines to directly start the lightweight REPL console.
3. **`src/console.rs`**:
   - Added support for running the REPL loop on a background thread (`START_CONSOLE_THREAD`) when toggled from the GUI on Windows, resolving a critical issue where the console was previously a passive log viewer.
   - Used compile-time check `cfg!(feature = "gui")` to correctly report the build mode as `"gui"` or `"console"` in the `status` command.

---

## Console ↔ GUI bridge behavior (current)

When the GUI is running and the console window is open
(**▲ Console** button, or start with `--console-visible` / `--show-console`):

- **Typing chat in the console** forwards it to the GUI
  (`chat_submit` envelope over the in-process hub): a **💬 Terminal user**
  card is spawned, the whole document (chatML) is sent to the LLM, and the
  assistant answer card streams back into the console as readable text
  (`assistant> …`). The `@@` menu, menu answers and `exit` stay local.
- **Answers sent from the GUI** stream into the console as plain text
  (no `@gpui {json}` spam). The JSON-lines protocol is still emitted when
  stdout is a pipe (machine/PTY bridges) — detected via `is_terminal()`.
- **`exit`** hides the console window again (GUI keeps running).
- **`--verbose` / `--debug`** (or the **🐞** toolbar button) turns on
  developer diagnostics (`Debug: …`, `[menu] …`, `[resolve] …` traces);
  they are off by default.

In a console-only build there is no GUI bridge, so the console keeps its
classic local REPL (its own provider selection, history and `@@` menu).
