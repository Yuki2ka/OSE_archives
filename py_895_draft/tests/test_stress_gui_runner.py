from __future__ import annotations

from bench.stress_gui_runner import StressGuiRunner
from gui.runtime import BACKENDS
from src.chat_document import MessageBackend
from src.piece_backend import PieceBackend
from src.slot_backend import SlotBackend
from src.chatml_parser import parse


class _Var:
    def set(self, *_args):
        pass


class _Root:
    def after(self, *_args):
        # The single-backend test drives the synchronous runner explicitly.
        return None

    def update(self):
        pass

    def update_idletasks(self):
        pass


class _QueuedRoot(_Root):
    """Tiny Tk ``after`` queue for exercising the real visual runner flow."""

    def __init__(self):
        self.callbacks = []

    def after(self, _delay, callback):
        self.callbacks.append(callback)
        return len(self.callbacks)

    def drain(self, *, limit: int = 10_000):
        steps = 0
        while self.callbacks:
            self.callbacks.pop(0)()
            steps += 1
            if steps > limit:
                raise AssertionError("stress GUI runner did not settle")


class _App:
    def __init__(self, backend, *, queued: bool = False):
        self.root = _QueuedRoot() if queued else _Root()
        self.backend = backend
        self.visible_panels = {"source", "messages", "blocks"}
        self.source_text = object()
        self.tree = parse("")
        self.backend_name_var = _Var()
        self.bench_status_var = _Var()
        self._backend_buttons = []

    def _set_text_without_scroll(self, *_args):
        pass

    def _render_messages(self):
        pass

    def _render_blocks(self):
        pass

    def _schedule_status(self):
        pass

    def _show_bench_output(self, text):
        self.output = text

    def _new_projection_manager(self):
        return None


def test_full_gui_scenario_is_identical_across_python_backends():
    outputs = []
    for backend_type in (MessageBackend, PieceBackend, SlotBackend):
        app = _App(backend_type())
        runner = StressGuiRunner(app, 1, lambda _kind, cls=backend_type: cls())
        runner._run_next_backend()
        runner._stress_tick_sync()
        result = runner.results[-1]
        assert result["correctness"] is True
        assert result["edits"] == runner.scenario.total_edits()
        assert len(app.backend.scan()) == 8
        outputs.append(app.backend.text())
    assert outputs[0] == outputs[1] == outputs[2]


def test_visual_runner_resets_parser_state_between_backend_runs():
    """Regression for stale IDs corrupting PieceTable/SyncPump move + delete.

    The GUI button runs all backends in one runner, unlike the direct test
    above.  Its parser state must be reset when moving to the next backend so
    duplicate recovered IDs cannot delete a large markdown message.
    """
    app = _App(MessageBackend(), queued=True)
    runner = StressGuiRunner(app, 1, lambda kind: BACKENDS[kind]())

    runner.start()
    app.root.drain()

    assert len(runner.results) == 3
    assert all(result["correctness"] for result in runner.results)
    assert len(app.backend.scan()) == 8
    assert len(app.tree["blocks"]) == 8  # scanner-backed GUI card projection
    assert len(parse(app.backend.text())["messages"]) == 6
    assert "FAIL" not in app.output
