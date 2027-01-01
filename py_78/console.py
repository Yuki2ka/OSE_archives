#!/usr/bin/env python3
"""SingleText console (Python) — interactive `@@` menu with model discovery.

This is the Python analogue of the rust console: typing `@@` opens a numbered
menu; the `model` entry shows the expected models submenu:

    model command:
      [*]  list models (N found)
      [2] add model by path
      [3] enable server

`[*]` is the any-key fallback: Enter or any non-numeric key runs option 1.
While the background discovery is still running the label reads
`list models (0 found {scanning... wait for scan end})`; picking option 1
BLOCKS until the scan finishes (or times out) and then shows a noise-free,
sectioned, selectable list:

    Available models (12 found):

      ------ online - Kilo Gateway ------

      [*] kilo-auto/free
      [2] stepfun/step-3.7-flash:free

Picking an entry activates (and persists) that provider. After that, plain
text typed at the `> ` prompt is sent to the active model as a chat turn and
streams the reply (same OpenAI-compatible call as LLM_chat_hermes.py — Kilo
headers + anonymous bearer, free models only).

Input typed while a blocking fetch is running is drained, never queued into
the next screen.

This build has no llama.cpp FFI, so GGUF files are never listed/advertised —
only saved provider configs, reachable local HTTP servers, and the Kilo
gateway.

Run:
    python console.py               interactive REPL
    python console.py --list        discover + print the models list, exit
    python console.py --add PATH    add a provider config by path, exit
"""

from __future__ import annotations

import os
import sys
import threading
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

from src.llm_provider import LlmMessage, LlmProviderManager  # noqa: E402

DEFAULT_MODELS_ROOT = Path(__file__).resolve().parent / "_models"


# ---------------------------------------------------------------------------
# Menu helpers
# ---------------------------------------------------------------------------
def render_models_menu(count: int, server_enabled: bool, scanning: bool) -> str:
    server_label = "[3] disable server" if server_enabled else "[3] enable server"
    if scanning:
        list_label = f"[*]  list models ({count} found {{scanning... wait for scan end}})"
    else:
        list_label = f"[*]  list models ({count} found)"
    return (
        "model command:\n"
        f"  {list_label}\n"
        "  [2] add model by path\n"
        f"  {server_label}\n"
        "Reply with the option number (1-3) or any key for option 1."
    )


# ---------------------------------------------------------------------------
# Input handling
# ---------------------------------------------------------------------------
def drain_pending_input() -> None:
    """Discard input typed while a blocking fetch was running.

    Interactive terminal only — piped/scripted input is never drained, so
    `printf '1\\n2\\n' | console.py` keeps working. Without this, a user who
    presses Enter a few times while the model list is being fetched would have
    those lines queued and applied to the *next* screen.
    """
    if not sys.stdin.isatty():
        return
    try:
        if os.name == "nt":
            import msvcrt
            while msvcrt.kbhit():
                msvcrt.getwch()
        else:
            import select
            while select.select([sys.stdin], [], [], 0)[0]:
                os.read(sys.stdin.fileno(), 65536)
    except Exception:
        pass


# ---------------------------------------------------------------------------
# Model actions
# ---------------------------------------------------------------------------
def run_list_models(manager: LlmProviderManager) -> str:
    """Models menu item [*]: BLOCK until the background scan finishes (or a
    timeout), then show the noise-free selectable list and activate whatever
    the user picks. The old "N found, too late" notice is gone — the count is
    part of the list header and the wait happens here, up front.

    Any input typed while the fetch was running is drained first, so it is
    never applied to the selection prompt.
    """
    manager.wait_model_scan(timeout=15.0)
    drain_pending_input()  # discard impatient keystrokes from the wait window
    if not manager.providers:
        manager.discover(include_online=True)
    print(manager.selectable_list())
    print("  Select: ", end="", flush=True)
    resp = input().strip()
    try:
        index = 0 if resp in ("", "1") else int(resp) - 1
    except ValueError:
        index = 0  # any-key fallback -> first entry
    provider = manager.activate_by_index(index)
    if provider is None:
        return "selection cancelled"
    return f"active model: {provider.model} ({provider.name})"


def run_add_model(manager: LlmProviderManager) -> str:
    print("model path (.provider.json): ", end="", flush=True)
    path = input().strip().strip("\"'")
    if not path:
        return "add model by path: cancelled"
    try:
        result = manager.add_model_by_path(path)
        return result
    except Exception as exc:
        return f"add model by path failed: {exc}"


def run_toggle_server(manager: LlmProviderManager) -> str:
    if manager.server_enabled:
        return manager.disable_server()
    result = manager.enable_server(include_online=True)
    drain_pending_input()  # enable_server blocks on network discovery
    return result


def run_chat_turn(manager: LlmProviderManager, text: str) -> None:
    """Send one user message to the active provider (free Kilo model or local
    server) and stream the reply — the same OpenAI-compatible call shape as
    LLM_chat_hermes.py (Kilo headers + anonymous bearer for online models)."""
    if manager.active is None:
        manager.discover(include_online=True)
    if manager.active is None:
        print("(no provider selected; type @@ -> 8 -> 1 to pick one)")
        return
    print(f"assistant ({manager.active.model})> ", end="", flush=True)
    streamed: list[str] = []

    def on_token(token: str) -> None:
        streamed.append(token)
        print(token, end="", flush=True)

    try:
        manager.complete_chat(
            [LlmMessage("user", text)],
            on_token=on_token,
            timeout=120.0,
        )
    except Exception as exc:
        print(f"\nerror: {exc}")
        return
    if not streamed:
        print("(empty reply)")
    else:
        print()


def start_background_count(manager: LlmProviderManager) -> None:
    """Start the background model-source scan (no noisy late print: the count
    is shown by the menu label once the scan lands, and option 1 waits for
    it)."""
    manager.start_background_scan(include_online=True)


# ---------------------------------------------------------------------------
# Menu state machine (small rust-style clone)
# ---------------------------------------------------------------------------
class MenuClosed(Exception):
    pass


class MenuSession:
    """Minimal numbered-menu session with any-key fallback support."""

    def __init__(self) -> None:
        self._screen = "root"
        self._sub = None

    def is_open(self) -> bool:
        return self._screen in ("root", "models")

    def close(self) -> None:
        self._screen = "closed"

    # -- screens ---------------------------------------------------------
    def open_root(self) -> str:
        self._screen = "root"
        self._sub = None
        return (
            "type a number to select command:\n"
            "  [1] open\n"
            "  [2] close\n"
            "  [3] save\n"
            "  [4] ping\n"
            "  [5] search\n"
            "  [6] generate\n"
            "  [7] rand\n"
            "  [8] model\n"
            "  [9] speed status\n"
            "Reply with just the option number (1-9)."
        )

    def open_models(self, manager: LlmProviderManager) -> str:
        self._screen = "models"
        start_background_count(manager)
        return render_models_menu(manager.model_count, manager.server_enabled, manager.model_scanning)

    def render(self, manager: LlmProviderManager) -> str:
        if self._screen == "root":
            return self.open_root()
        if self._screen == "models":
            return render_models_menu(manager.model_count, manager.server_enabled, manager.model_scanning)
        return self._screen

    # -- feed ------------------------------------------------------------
    def feed(self, line: str, manager: LlmProviderManager) -> tuple[str, bool]:
        """Returns (output, closed). A closed menu ends the session."""
        line = line.strip()
        if self._screen == "root":
            try:
                n = int(line)
            except ValueError:
                return "please type a number 1..9", False
            if n == 8:
                return self.open_models(manager), False
            if n == 4:
                return "pong (still on the menu)", False
            if n == 5:
                return "searching for ``", False
            if n == 7:
                return "rand: pick float/color (not implemented in py console)", False
            if n == 9:
                status = "enabled" if manager.server_enabled else "disabled"
                active = manager.active.display_label if manager.active else "none"
                return f"status: llm={status}; provider={active}; models={manager.model_count}", False
            if n == 1:
                return "open: path needed (use direct @@ open PATH)", False
            if n in (2, 3):
                return "closed document" if n == 2 else "saved", False
            if n == 6:
                return run_generate(manager), False
            return "please type a number 1..9", False

        if self._screen == "models":
            if line in ("2", "3"):
                choice = int(line)
            else:
                choice = 1  # any-key fallback -> option 1
            if choice == 1:
                result = run_list_models(manager)
            elif choice == 2:
                result = run_add_model(manager)
            else:
                result = run_toggle_server(manager)
            self.close()
            return result, True
        return "(no menu open — type @@ to open it)", True


def run_generate(manager: LlmProviderManager) -> str:
    if manager.active is None:
        manager.discover(include_online=True)
    if manager.active is None:
        return "generate: no provider selected; use model -> list models and add by path"
    return f"generate: sending current chat to {manager.active.display_label} (console chat loop not wired in py console)"


# ---------------------------------------------------------------------------
# REPL
# ---------------------------------------------------------------------------
def repl(manager: LlmProviderManager) -> None:
    print("SingleText py console ready. Type @@ to open the menu.")
    menu = MenuSession()
    while True:
        try:
            line = input("> ").strip()
        except (EOFError, KeyboardInterrupt):
            break
        if not line:
            continue
        if line in ("/quit", "/exit", "exit", "quit"):
            break
        if line == "/help":
            print("@@ -> numbered menu; @@ list models; @@ enable server; @@ disable server; /quit")
            continue
        if line == "@@":
            menu = MenuSession()
            print(menu.render(manager))
            continue
        if line.startswith("@@ "):
            # one-line direct commands
            verb, _, rest = line[3:].partition(" ")
            if verb == "list":
                print(run_list_models(manager))
            elif verb == "enable":
                print(manager.enable_server(include_online=True))
            elif verb == "disable":
                print(manager.disable_server())
            elif verb == "model":
                try:
                    print(manager.add_model_by_path(rest.strip()))
                except Exception as exc:
                    print(f"error: {exc}")
            else:
                print(f"error: unknown @@ command `{verb}`")
            continue
        if menu.is_open():
            output, closed = menu.feed(line, manager)
            if output:
                print(output)
            continue
        if manager.active is not None:
            # Plain text with an active model = a chat turn (like hermes).
            run_chat_turn(manager, line)
        else:
            print(f"unknown input: {line} (no provider selected; type @@ to open the menu)")


def main() -> int:
    manager = LlmProviderManager(DEFAULT_MODELS_ROOT, include_online=True)
    if "--list" in sys.argv:
        # Non-interactive: block for the scan, then print the selectable list.
        manager.wait_model_scan(timeout=15.0)
        if not manager.providers:
            manager.discover(include_online=True)
        print(manager.selectable_list())
        return 0
    if "--add" in sys.argv:
        idx = sys.argv.index("--add")
        if idx + 1 >= len(sys.argv):
            print("--add needs a .provider.json path", file=sys.stderr)
            return 2
        try:
            print(manager.add_model_by_path(sys.argv[idx + 1]))
            return 0
        except Exception as exc:
            print(f"error: {exc}", file=sys.stderr)
            return 1
    repl(manager)
    return 0


if __name__ == "__main__":
    sys.exit(main())
