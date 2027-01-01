"""Tests for the models discover/select menu logic in src/llm_provider.py.

The Python build has no llama.cpp FFI: GGUF must never be listed or accepted.
These tests pin that behavior plus the menu-facing API
(discover_model_sources / add_model_by_path / server toggle / saved merge /
background scan + blocking wait / selectable list).
"""

from __future__ import annotations

import json
import sys
import threading
from pathlib import Path

import pytest

from src.llm_provider import LlmProviderManager, ModelSource, ProviderInfo, features


@pytest.fixture
def manager(tmp_path: Path) -> LlmProviderManager:
    m = LlmProviderManager(tmp_path / "_models", include_online=True)
    m._probe_local = lambda *a, **k: []  # no live servers in tests
    m._online_models = lambda: []
    return m


def test_features_no_ffi_no_gguf():
    f = features()
    assert f["ffi"] is False
    assert f["gguf"] is False
    assert f["http"] is True


def test_models_menu_render_shape():
    from console import render_models_menu

    screen = render_models_menu(3, server_enabled=False, scanning=False)
    assert "model command:" in screen
    assert "[*]  list models (3 found)" in screen
    assert "[2] add model by path" in screen
    assert "[3] enable server" in screen

    screen2 = render_models_menu(5, server_enabled=True, scanning=False)
    assert "[*]  list models (5 found)" in screen2
    assert "[3] disable server" in screen2
    assert "[3] enable server" not in screen2

    screen3 = render_models_menu(0, server_enabled=False, scanning=True)
    assert "list models (0 found {scanning... wait for scan end})" in screen3


def test_discover_merges_saved_providers(manager: LlmProviderManager):
    saved = manager.save_provider(ProviderInfo(
        id="lmstudio:qwen", provider_type="lmstudio", name="LM Studio",
        base_url="http://127.0.0.1:1234", model="qwen", api_key="lm-studio",
    ))
    assert saved.exists()
    manager._probe_local = lambda *a, **k: []
    found = manager.discover(include_online=False)
    assert any(p.id == "lmstudio:qwen" for p in found)
    assert any(not p.virtual for p in found if p.id == "lmstudio:qwen")


def test_discover_model_sources_never_lists_gguf(tmp_path: Path):
    models_root = tmp_path / "_models"
    models_root.mkdir()
    (models_root / "fake.gguf").write_text("nope")
    (models_root / "fake.gguf.toml").write_text("model_path = \"x.gguf\"\n")
    (models_root / "saved.provider.json").write_text(json.dumps({
        "id": "lmstudio:m", "provider_type": "lmstudio", "name": "LM Studio",
        "base_url": "http://127.0.0.1:1234", "model": "m", "virtual": False,
    }))
    m = LlmProviderManager(models_root, include_online=True)
    m._probe_local = lambda *a, **k: []
    m._online_models = lambda: []
    sources = m.discover_model_sources(include_online=False)
    names = [s.name for s in sources]
    assert "fake.gguf" not in names, "gguf must never be advertised without FFI"
    assert "fake.gguf.toml" not in names
    assert any(s.source == "saved" for s in sources)


def test_add_model_by_path_refuses_gguf(manager: LlmProviderManager):
    gguf = manager.models_root / "model.gguf"
    gguf.write_text("fake")
    with pytest.raises(ValueError, match="FFI"):
        manager.add_model_by_path(gguf)
    toml = manager.models_root / "model.gguf.toml"
    toml.write_text("model_path = \"x\"\n")
    with pytest.raises(ValueError, match="FFI"):
        manager.add_model_by_path(toml)


def test_add_model_by_path_accepts_provider_json(manager: LlmProviderManager):
    cfg = manager.models_root / "custom.provider.json"
    cfg.write_text(json.dumps({
        "id": "custom:server", "provider_type": "openai", "name": "Custom",
        "base_url": "http://127.0.0.1:9999", "model": "m", "virtual": False,
    }))
    result = manager.add_model_by_path(cfg)
    assert "added model by path" in result
    assert manager.active is not None and manager.active.id == "custom:server"
    # persisted copy exists in the models dir
    assert (manager.models_root / "custom.provider.json").exists()


def test_server_toggle(manager: LlmProviderManager):
    assert manager.server_enabled is False
    msg = manager.enable_server(include_online=False)
    assert "server enabled" in msg
    assert manager.server_enabled is True
    msg = manager.disable_server()
    assert "server disabled" in msg
    assert manager.server_enabled is False
    assert manager.active is None


def test_background_scan_flag_and_wait(manager: LlmProviderManager):
    gate = threading.Event()

    def slow_discover(*_a, **_k):
        gate.wait(timeout=5.0)  # hold the scan open so we can observe the flag
        manager.model_sources = []
        return manager.model_sources

    manager.discover_model_sources = slow_discover
    manager.start_background_scan(include_online=False)
    assert manager.model_scanning is True, "scanning flag must be set while running"
    gate.set()
    done = manager.wait_model_scan(timeout=5.0)
    assert done is True
    assert manager.model_scanning is False


def test_selectable_list_sections_and_markers(manager: LlmProviderManager):
    manager.providers = [
        ProviderInfo(id="lmstudio:qwen", provider_type="lmstudio", name="LM Studio",
                     base_url="http://127.0.0.1:1234", model="qwen", online=False),
        ProviderInfo(id="kilo:hy3", provider_type="online", name="Kilo Gateway",
                     base_url="https://api.kilo.ai/api/gateway", model="hy3", online=True),
        ProviderInfo(id="kilo:llama3", provider_type="online", name="Kilo Gateway",
                     base_url="https://api.kilo.ai/api/gateway", model="llama-3", online=True),
    ]
    text = manager.selectable_list()
    assert "Available models (3 found):" in text
    assert "  ------ local - LM Studio (http://127.0.0.1:1234) ------" in text
    assert "  ------ online - Kilo Gateway ------" in text
    assert "  [*] qwen" in text
    assert "  [2] hy3" in text
    assert "  [3] llama-3" in text
    # no noisy endpoint/name duplication on the entries
    assert "Kilo Gateway / hy3" not in text


def test_activate_by_index_persists(manager: LlmProviderManager):
    manager.providers = [
        ProviderInfo(id="kilo:hy3", provider_type="online", name="Kilo Gateway",
                     base_url="https://api.kilo.ai/api/gateway", model="hy3", online=True),
    ]
    provider = manager.activate_by_index(0)
    assert provider is not None and provider.model == "hy3"
    assert manager.active is not None and manager.active.id == "kilo:hy3"
    assert (manager.models_root / "kilo_hy3.provider.json").exists()


def test_console_menu_flow_without_network(monkeypatch, tmp_path: Path):
    from console import MenuSession

    m = LlmProviderManager(tmp_path / "_models", include_online=True)
    m._probe_local = lambda *a, **k: []
    m._online_models = lambda: []

    menu = MenuSession()
    assert menu.is_open()
    # root -> model (8)
    output, closed = menu.feed("8", m)
    assert closed is False
    assert "model command:" in output
    assert "list models (0 found {scanning... wait for scan end})" in output
    assert "[3] enable server" in output
    assert menu.is_open()


def test_model_row_matches_gguf_and_toml():
    from gui.views.explorer_view import ExplorerView

    assert ExplorerView._model_row_matches("/a/m.gguf", "/a/m.gguf")
    assert ExplorerView._model_row_matches("/a/m.gguf", "/a/m.gguf.toml")
    assert ExplorerView._model_row_matches("/a/m.gguf.toml", "/a/m.gguf")
    assert not ExplorerView._model_row_matches("/a/m.gguf", "/a/other.gguf")
    assert not ExplorerView._model_row_matches("", "/a/m.gguf")


def test_settings_editor_toml_and_open_state(tmp_path: Path):
    """Settings editor helpers: companion TOML creation + open-for matching
    (include=false default is handled by the dialog, not the helpers)."""
    from gui.views.explorer_view import ExplorerView

    class FakeApp:
        working_root = tmp_path
        models_root = tmp_path / "_models"
        settings_editor = None

    app = FakeApp()
    view = ExplorerView.__new__(ExplorerView)
    view.app = app

    gguf = tmp_path / "_models" / "m.gguf"
    gguf.parent.mkdir()
    gguf.write_text("fake")
    toml = view._settings_toml_for(gguf)
    assert toml == tmp_path / "_models" / "m.gguf.toml"
    assert toml.exists() and "model_path" in toml.read_text(encoding="utf-8")

    # toml input returns itself
    assert view._settings_toml_for(toml) == toml

    # open-for matching: gguf row matches the open toml
    assert not view._settings_editor_open_for(gguf)
    app.settings_editor = {"path": str(toml), "content": "", "include": False}
    assert view._settings_editor_open_for(gguf)
    assert view._settings_editor_open_for(toml)
    assert not view._settings_editor_open_for(tmp_path / "_models" / "other.gguf")


def test_online_models_filter_is_strict_free(monkeypatch, tmp_path: Path):
    """Only models tagged isFree are listed (hermes-style) — never paywalled."""
    import src.llm_provider as lp

    def fake_http_json(method, url, **kwargs):
        return {"data": [
            {"id": "free-model", "isFree": True},
            {"id": "paid-model", "isFree": False},
            {"id": "no-tag-model"},
        ]}

    monkeypatch.setattr(lp, "http_json", fake_http_json)
    m = LlmProviderManager(tmp_path / "_models", include_online=True)
    models = m._online_models()
    ids = [p.model for p in models]
    assert "free-model" in ids
    assert "paid-model" not in ids
    assert "no-tag-model" not in ids, "missing isFree must be excluded (strict)"


def test_chat_turn_calls_active_provider(monkeypatch, tmp_path: Path, capsys):
    """Plain text after activation goes to the active model and prints the
    reply (the 'unknown input: test' bug)."""
    import console

    m = LlmProviderManager(tmp_path / "_models", include_online=True)
    m.active = ProviderInfo(id="kilo:hy3", provider_type="online", name="Kilo Gateway",
                            base_url="https://api.kilo.ai/api/gateway", model="hy3",
                            api_key="anonymous", online=True)
    calls: list[list[dict]] = []

    def fake_complete(messages, **kwargs):
        calls.append([{"role": getattr(x, "role", ""), "content": getattr(x, "content", "")} for x in messages])
        kwargs.get("on_token")("h")
        kwargs.get("on_token")("i")
        return "hi"

    monkeypatch.setattr(m, "complete_chat", fake_complete)
    console.run_chat_turn(m, "hello")
    out = capsys.readouterr().out
    assert "assistant (hy3)> hi" in out
    assert calls == [[{"role": "user", "content": "hello"}]]


def test_drain_pending_input_noop_for_pipe(monkeypatch, tmp_path: Path):
    """drain_pending_input must never touch piped/scripted input."""
    import console

    assert sys.stdin.isatty() is False  # pytest runs with piped stdin
    console.drain_pending_input()  # must not raise / must not hang
