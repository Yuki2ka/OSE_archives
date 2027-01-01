from __future__ import annotations

import queue
import threading
import time
from pathlib import Path
from typing import Any

from src.chatml_parser import START, END
from src.llm_provider import LlmMessage, LlmProviderManager, ProviderInfo


class LlmController:
    def __init__(self, app):
        self.app = app
        self._llm_queue: queue.Queue[tuple[str, str]] = queue.Queue()
        self._llm_poll_after = None

    def _init_llm(self) -> None:
        models_root = self.app.working_root / "_models"
        notes_root = self.app.working_root / "_notes"
        models_root.mkdir(parents=True, exist_ok=True)
        notes_root.mkdir(parents=True, exist_ok=True)
        self.app.models_root = models_root
        self.app.notes_root = notes_root
        self.app.llm = LlmProviderManager(models_root)
        self.app.llm_busy = False
        self.app.llm_stream = ""
        self.app.llm_status_var = getattr(self.app, "llm_status_var", None)

    def _llm_discover_models(self) -> None:
        self.app.save_var.set("LLM: discovering providers…")
        self.app.llm_busy = True
        def work():
            try:
                providers = self.app.llm.discover(include_online=True)
                # discover() refreshes model_sources/model_count (no gguf in
                # this build); report both so the status matches the menu.
                sources = self.app.llm.model_count
                self._llm_queue.put(("discover", f"{len(providers)} provider(s) / {sources} model source(s) found"))
            except Exception as exc:
                self._llm_queue.put(("error", f"provider discovery failed: {exc}"))
        threading.Thread(target=work, daemon=True).start()
        self._schedule_llm_poll()

    def _llm_current_messages(self) -> list[LlmMessage]:
        self.app._refresh_tree_from_backend()
        text = self.app.backend.text()
        messages: list[LlmMessage] = []
        for msg in self.app.tree.get("messages", []):
            role = str(msg.get("role") or "user")
            body = text[int(msg.get("bodyStart", 0)):int(msg.get("bodyEnd", 0))]
            if role == "assistant" and not body.strip():
                continue
            messages.append(LlmMessage(role, body))
        return messages

    def _llm_send_current_chat(self) -> None:
        if getattr(self.app, "llm_busy", False):
            self.app.save_var.set("LLM already running")
            return
        if getattr(self.app, "llm", None) is None:
            self._init_llm()
        messages = self._llm_current_messages()
        if not messages:
            self.app.save_var.set("LLM: no messages")
            return
        provider = self.app.llm.active
        if provider is None:
            providers = self.app.llm.discover(include_online=None)
            provider = providers[0] if providers else None
        if provider is None:
            self.app.save_var.set("LLM: no provider. Start LM Studio/Ollama/llama.cpp or save provider settings.")
            return
        self.app.llm_busy = True
        self.app.llm_stream = ""
        self.app.llm_speed_stats = {"chars": 0, "start": time.time(), "rate": 0.0}
        self.app.save_var.set(f"LLM running: {provider.display_label}")

        # Streaming buffer (~2 updates/sec when expanded + active).
        # Speed + total always shown even if the assistant card is collapsed.
        _flush_interval = 0.5
        state = {
            "last_flush": time.time(),
            "pending": ""
        }

        def _flush_pending(force=False):
            if not state["pending"]:
                return
            now = time.time()
            if force or (now - state["last_flush"] >= _flush_interval):
                chunk = state["pending"]
                state["pending"] = ""
                state["last_flush"] = now
                self._llm_queue.put(("token", chunk))

        def on_token(token: str) -> None:
            if not token:
                return
            state["pending"] += token
            stats = self.app.llm_speed_stats
            stats["chars"] += len(token)
            elapsed = max(0.001, time.time() - stats["start"])
            stats["rate"] = stats["chars"] / elapsed
            # Always update status (visible even when collapsed)
            self.app.save_var.set(f"LLM streaming… {stats['chars']} chars {stats['rate']:.0f} ch/s")
            if time.time() - state["last_flush"] >= _flush_interval:
                _flush_pending()

        def work():
            try:
                result = self.app.llm.complete_chat(messages, provider=provider, on_token=on_token)
                if state["pending"]:
                    self._llm_queue.put(("token", state["pending"]))
                    state["pending"] = ""
                self._llm_queue.put(("done", result))
            except Exception as exc:
                if state["pending"]:
                    self._llm_queue.put(("token", state["pending"]))
                    state["pending"] = ""
                self._llm_queue.put(("error", str(exc)))
        threading.Thread(target=work, daemon=True).start()
        self._schedule_llm_poll()

    def _schedule_llm_poll(self) -> None:
        if self._llm_poll_after:
            return
        self._llm_poll_after = self.app.root.after(80, self._poll_llm_queue)

    def _poll_llm_queue(self) -> None:
        self._llm_poll_after = None
        keep_polling = getattr(self.app, "llm_busy", False)
        while True:
            try:
                kind, payload = self._llm_queue.get_nowait()
            except queue.Empty:
                break
            if kind == "token":
                self.app.llm_stream += payload
                stats = getattr(self.app, "llm_speed_stats", None) or {"chars": len(self.app.llm_stream), "rate": 0}
                rate = stats.get("rate", 0) or 0
                # Always show speed + total received (even if card collapsed)
                self.app.save_var.set(f"LLM streaming… {len(self.app.llm_stream)} chars {rate:.0f} ch/s")
                keep_polling = True
            elif kind == "done":
                self.app.llm_busy = False
                final = payload or self.app.llm_stream or "(empty response)"
                self._append_assistant_message(final)
                try:
                    self.app.force_auto_size_text_areas()
                except Exception:
                    pass
                # The server now holds KV state for the whole prompt plus this
                # reply, so snapshot it as fully cached.
                try:
                    self.app._kv_mark_inferred("LLM done")
                except Exception:
                    pass
                stats = getattr(self.app, "llm_speed_stats", {}) or {}
                rate = stats.get("rate", 0) or 0
                self.app.save_var.set(f"LLM done: {len(final)} chars {rate:.0f} ch/s")
                keep_polling = False
            elif kind == "discover":
                self.app.llm_busy = False
                self.app.save_var.set(f"LLM: {payload}")
                try:
                    self.app._explorer_reload()
                except Exception:
                    pass
                keep_polling = False
            elif kind == "local_api_done":
                self.app.llm_busy = False
                for p in payload:
                    if not any(existing.id == p.id for existing in self.app.llm.providers):
                        self.app.llm.providers.append(p)
                self._sort_providers()
                try:
                    self.app._explorer_reload()
                except Exception:
                    pass
                self.app.save_var.set(f"Local API: {len([p for p in self.app.llm.providers if not p.online])} provider(s) available")
                keep_polling = False
            elif kind == "online_api_done":
                self.app.llm_busy = False
                for p in payload:
                    if not any(existing.id == p.id for existing in self.app.llm.providers):
                        self.app.llm.providers.append(p)
                self._sort_providers()
                try:
                    self.app._explorer_reload()
                except Exception:
                    pass
                self.app.save_var.set(f"Online API: {len([p for p in self.app.llm.providers if p.online])} provider(s) fetched")
                keep_polling = False
            elif kind == "error":
                self.app.llm_busy = False
                self.app.save_var.set(f"LLM error: {payload}")
                keep_polling = False
        if keep_polling:
            self._schedule_llm_poll()

    def _append_assistant_message(self, content: str) -> None:
        self._append_chat_message("assistant", content)

    def _append_chat_message(self, role: str, content: str) -> None:
        text = self.app.backend.text()
        prefix = "" if not text or text.endswith("\n") else "\n"
        body = content if content.endswith("\n") else content + "\n"
        addition = f"{prefix}{START}{role}\n{body}{END}\n"
        self.app.backend.apply_edit({"start": len(text), "end": len(text), "inserted": addition})
        self.app.stats_patches += 1
        self.app._schedule_projections(0)
        self.app._schedule_status()
        self.app._schedule_save()

    def _llm_select_provider_file(self, path: str | Path) -> None:
        try:
            provider = self.app.llm.load_provider_file(path)
            self.app.save_var.set(f"LLM provider: {provider.display_label}")
        except Exception as exc:
            self.app.save_var.set(f"LLM provider load failed: {exc}")

    def _llm_select_model_path(self, path: str | Path, create_toml: bool = True) -> None:
        p = Path(path).resolve()
        p_str = str(p)
        if hasattr(self.app, "llm"):
            self.app.llm.active_model_path = p_str

        # Create TOML config in _models folder ONLY if create_toml is True AND target is .gguf (NOT .toml!)
        if create_toml and p.suffix.lower() == ".gguf":
            models_root = getattr(self.app, "models_root", None) or (self.app.working_root / "_models")
            models_root.mkdir(parents=True, exist_ok=True)
            name = p.name
            toml_name = f"{name}.toml"
            toml_path = models_root / toml_name
            if not toml_path.exists():
                body = f"# Model config for {name}\nmodel_path = {repr(p_str)}\nctx_size = 2048\ntemp = 0.7\ntop_k = 40\ntop_p = 0.95\nrepeat_penalty = 1.0\n"
                try:
                    toml_path.write_text(body, encoding="utf-8")
                except Exception:
                    pass

        self.app.save_var.set(f"LLM model active: {p.name}")
        try:
            self.app._explorer_reload()
        except Exception:
            pass

    def _llm_save_virtual_provider(self, provider: ProviderInfo) -> None:
        try:
            saved = self.app.llm.save_provider(provider)
            self.app.save_var.set(f"saved provider {saved.name}")
            self.app._explorer_reload()
        except Exception as exc:
            self.app.save_var.set(f"provider save failed: {exc}")

    def _sort_providers(self) -> None:
        active = self.app.llm.active
        active_id = active.id if active else None
        self.app.llm.providers.sort(key=lambda p: (
            0 if p.id == active_id else 1,
            1 if p.online else 0,
            p.id
        ))

    def _llm_action_local_api(self) -> None:
        self.app.save_var.set("Local API: scanning...")
        self.app.llm_busy = True
        def work():
            try:
                providers = self.app.llm.discover(include_online=False)
                for p in providers:
                    p.virtual = True
                self._llm_queue.put(("local_api_done", providers))
            except Exception as exc:
                self._llm_queue.put(("error", f"local scan failed: {exc}"))
        threading.Thread(target=work, daemon=True).start()
        self._schedule_llm_poll()

    def _llm_action_online_api(self) -> None:
        self.app.save_var.set("Online API: fetching...")
        self.app.llm_busy = True
        def work():
            try:
                providers = self.app.llm.discover(include_online=True)
                online_providers = [p for p in providers if p.online]
                for p in online_providers:
                    p.virtual = True
                self._llm_queue.put(("online_api_done", online_providers))
            except Exception as exc:
                self._llm_queue.put(("error", f"online fetch failed: {exc}"))
        threading.Thread(target=work, daemon=True).start()
        self._schedule_llm_poll()

    def _llm_action_config_api(self) -> None:
        self.app.save_var.set("Config: re-reading _models...")
        saved = self.app.llm.saved_providers()
        for p in saved:
            if not any(existing.id == p.id for existing in self.app.llm.providers):
                self.app.llm.providers.append(p)
        self._sort_providers()
        self.app._explorer_reload()
        self.app.save_var.set(f"Config: re-read saved configs from _models")

    def _llm_action_clear_virtual_providers(self) -> None:
        self.app.llm.providers = [p for p in self.app.llm.providers if not getattr(p, "virtual", True)]
        self._sort_providers()
        self.app._explorer_reload()
        self.app.save_var.set("Cleared virtual providers, kept saved configs")
