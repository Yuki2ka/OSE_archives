"""OpenAI-compatible LLM provider discovery and chat completion.

Port of the provider-selection idea from ``LLM_chat_hermes.py`` without taking a
runtime dependency on Hermes.  The module is intentionally provider-neutral for
future local/online implementations and avoids llama.cpp FFI entirely.
"""

from __future__ import annotations

from dataclasses import asdict, dataclass
import json
import os
import re
import threading
import time
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path
from typing import Any, Callable, Iterable, Optional
from urllib.error import URLError, HTTPError
from urllib.request import Request, urlopen


KILO_GATEWAY_URL = "https://api.kilo.ai/api/gateway"
KILO_HEADERS = {"HTTP-Referer": "https://kilo.ai/", "X-Title": "Kilo Code"}

# ---------------------------------------------------------------------------
# Feature surface. This Python build has NO llama.cpp FFI binding, so native
# GGUF models are not usable: the models menu must never advertise `.gguf` /
# companion `.toml` entries. HTTP/OpenAI-compatible servers (LM Studio, Ollama,
# llama.cpp server) and the Kilo gateway remain available.
# ---------------------------------------------------------------------------
def features() -> dict[str, bool]:
    return {"ffi": False, "gguf": False, "http": True, "online": True}


@dataclass
class LlmMessage:
    role: str
    content: str


@dataclass
class ProviderInfo:
    id: str
    provider_type: str
    name: str
    base_url: str
    model: str
    api_key: str = ""
    online: bool = False
    stream: bool = True
    virtual: bool = True

    @property
    def display_label(self) -> str:
        scope = "online" if self.online else "local"
        return f"{self.name} / {self.model} ({scope})"


@dataclass
class ModelSource:
    """One entry in the models list (mirrors rust_87's ModelSourceItem)."""

    source: str  # "saved" | "local:{port}" | "kilo"
    name: str
    endpoint: str
    detail: str


class LlmProviderManager:
    def __init__(self, models_root: str | Path, *, include_online: bool | str = "ask"):
        self.models_root = Path(models_root).expanduser().resolve()
        self.models_root.mkdir(parents=True, exist_ok=True)
        self.include_online = include_online
        self.providers: list[ProviderInfo] = []
        self.active: ProviderInfo | None = self.load_first_saved()
        # "server" = the discovered provider backend. Mirrors the rust models
        # menu's `enable server` / `disable server` toggle.
        self.server_enabled: bool = False
        self.model_count: int = 0
        self.model_sources: list[ModelSource] = []
        # True while a background model-source scan (started by the models
        # menu) is still running; the menu shows a "{scanning... wait for scan
        # end}" hint and option 1 blocks until it finishes or times out.
        self.model_scanning: bool = False

    def discover(self, *, include_online: bool | None = None) -> list[ProviderInfo]:
        include = self._should_include_online(include_online)
        providers: list[ProviderInfo] = []
        # Saved provider files first: they are persisted, not virtual.
        providers.extend(self.saved_providers())
        probes = [
            ("lmstudio", "LM Studio", "http://127.0.0.1:1234", "/v1/models"),
            ("ollama", "Ollama", "http://127.0.0.1:11434", "/api/tags"),
            ("llamacpp", "llama.cpp server", "http://127.0.0.1:8080", "/v1/models"),
        ]
        with ThreadPoolExecutor(max_workers=len(probes)) as pool:
            futs = [pool.submit(self._probe_local, *probe) for probe in probes]
            for fut in as_completed(futs, timeout=3.0):
                try:
                    providers.extend(fut.result())
                except Exception:
                    pass
        if include:
            providers.extend(self._online_models())
        seen: set[str] = set()
        unique: list[ProviderInfo] = []
        for provider in providers:
            if provider.id in seen:
                continue
            seen.add(provider.id)
            unique.append(provider)
        self.providers = unique
        if self.active is None and unique:
            self.active = unique[0]
        self.refresh_model_sources(include_online=include)
        return unique

    # ------------------------------------------------------------------
    # Background scan + blocking wait (models menu item [*])
    # ------------------------------------------------------------------
    def start_background_scan(self, *, include_online: bool = True) -> None:
        """Kick off discovery of model sources in a daemon thread. The menu
        shows "{scanning... wait for scan end}" until it finishes."""
        if self.model_scanning:
            return
        self.model_scanning = True

        def work() -> None:
            try:
                self.discover_model_sources(include_online=include_online)
            except Exception:
                pass
            finally:
                self.model_scanning = False

        threading.Thread(target=work, daemon=True).start()

    def wait_model_scan(self, timeout: float = 15.0) -> bool:
        """Block (with a timeout) until the background model scan finishes, so
        the list shown by option 1 is complete and its count is fresh. Returns
        True if the scan completed (or was never running)."""
        deadline = time.monotonic() + timeout
        while self.model_scanning and time.monotonic() < deadline:
            time.sleep(0.05)
        if self.model_scanning:
            return False
        if not self.model_sources:
            # Never scanned: do a quick synchronous discovery so the list is
            # still populated (bounded by per-probe timeouts).
            try:
                self.discover_model_sources(include_online=True)
            except Exception:
                pass
        return True

    def selectable_list(self) -> str:
        """Noise-free, sectioned, selectable model list (mirrors
        rust_llamacpp_FFI's provider selector):

            Available models (12 found):

              ------ online - Kilo Gateway ------

              [*] kilo-auto/free
              [2] stepfun/step-3.7-flash:free

        Indexes match `self.providers` order (saved -> local -> online).
        """
        providers = self.providers or self.discover(include_online=True)
        lines = [f"Available models ({len(providers)} found):", ""]
        last_section: str | None = None
        for idx, provider in enumerate(providers):
            if provider.online:
                section = "online - Kilo Gateway"
            else:
                section = f"local - {provider.name} ({provider.base_url})"
            if section != last_section:
                lines.append(f"  ------ {section} ------")
                lines.append("")
                last_section = section
            marker = "[*]" if idx == 0 else f"[{idx + 1}]"
            lines.append(f"  {marker} {provider.model}")
        if not providers:
            lines.append("  (no providers found)")
        return "\n".join(lines)

    def activate_by_index(self, index: int) -> ProviderInfo | None:
        """Activate `self.providers[index]` and persist it to a real
        `_models/*.provider.json` file. Returns the activated provider."""
        providers = self.providers or self.discover(include_online=True)
        if not 0 <= index < len(providers):
            return None
        provider = providers[index]
        self.save_provider(provider)
        return provider

    # ------------------------------------------------------------------
    # Models list (menu source data)
    # ------------------------------------------------------------------
    def saved_providers(self) -> list[ProviderInfo]:
        out: list[ProviderInfo] = []
        for path in sorted(self.models_root.glob("*.provider.json")):
            try:
                payload = json.loads(path.read_text(encoding="utf-8"))
                payload.setdefault("virtual", False)
                out.append(ProviderInfo(**payload))
            except Exception:
                continue
        return out

    def discover_model_sources(self, *, include_online: bool | None = None) -> list[ModelSource]:
        """All model sources usable in THIS build (no FFI -> no gguf).

        Groups: saved provider files, reachable local HTTP servers, Kilo
        gateway models. Parallel-probes the local servers with a short
        timeout. `include_online` overrides the constructor setting for a
        single call (the models menu forces it on so the list mirrors the
        rust/hermes reference).
        """
        sources: list[ModelSource] = []
        for provider in self.saved_providers():
            sources.append(ModelSource(
                source="saved",
                name=provider.name,
                endpoint=provider.base_url,
                detail=provider.model,
            ))
        probes = [
            ("lmstudio", "LM Studio", "http://127.0.0.1:1234", "/v1/models"),
            ("ollama", "Ollama", "http://127.0.0.1:11434", "/api/tags"),
            ("llamacpp", "llama.cpp server", "http://127.0.0.1:8080", "/v1/models"),
        ]
        with ThreadPoolExecutor(max_workers=len(probes)) as pool:
            futs = [pool.submit(self._probe_source, *probe) for probe in probes]
            for fut in as_completed(futs, timeout=3.0):
                try:
                    if fut.result():
                        sources.append(fut.result())
                except Exception:
                    pass
        if self._should_include_online(include_online):
            for provider in self._online_models():
                sources.append(ModelSource(
                    source="kilo",
                    name=f"Kilo Gateway / {provider.model}",
                    endpoint=KILO_GATEWAY_URL,
                    detail=provider.model,
                ))
        self.model_sources = sources
        self.model_count = len(sources)
        return sources

    def _probe_source(self, provider_type: str, name: str, base: str, endpoint: str) -> ModelSource | None:
        try:
            data = http_json("GET", base.rstrip("/") + endpoint, timeout=1.0)
        except Exception:
            return None
        if provider_type == "ollama":
            model = next((str(i.get("name") or i.get("model") or "") for i in data.get("models", []) if i.get("name") or i.get("model")), "")
        else:
            model = next((str(i.get("id") or "") for i in data.get("data", []) if i.get("id")), "")
        if not model:
            model = "default"
        return ModelSource(
            source=f"local:{base}",
            name=name,
            endpoint=base,
            detail=model,
        )

    def refresh_model_sources(self, *, include_online: bool | None = None) -> None:
        self.discover_model_sources(include_online=include_online)

    # ------------------------------------------------------------------
    # Server toggle (models menu item 3)
    # ------------------------------------------------------------------
    def enable_server(self, *, include_online: bool = True) -> str:
        providers = self.discover(include_online=include_online)
        self.server_enabled = True
        if providers:
            self.active = providers[0]
        return f"server enabled: {len(providers)} provider(s) found"

    def disable_server(self) -> str:
        self.server_enabled = False
        self.active = None
        return "server disabled (mock provider selected)"

    # ------------------------------------------------------------------
    # Add model by path (models menu item 2)
    # ------------------------------------------------------------------
    def add_model_by_path(self, path: str | Path) -> str:
        """Register a provider/model config from a path.

        This build has no llama.cpp FFI, so only provider configs are usable:
        - `*.provider.json` (or any JSON with `id`/`base_url`/`model`) -> saved
        - `.gguf` / companion `.toml` -> rejected with an explanatory message
        """
        p = Path(path).expanduser()
        suffix = p.suffix.lower()
        if suffix == ".gguf":
            raise ValueError("GGUF models need the llama.cpp FFI, which this build does not include. Add a .provider.json instead.")
        if suffix == ".toml":
            raise ValueError("Companion .toml model configs need the llama.cpp FFI. Add a .provider.json (HTTP provider) instead.")
        if suffix == ".json":
            payload = json.loads(p.read_text(encoding="utf-8"))
            if "id" in payload and "base_url" in payload:
                provider = ProviderInfo(**payload)
            else:
                # Fall back to the rust ProviderDescriptor JSON shape.
                provider = ProviderInfo(
                    id=payload.get("id") or payload.get("name") or p.stem,
                    provider_type=payload.get("provider_type", "openai"),
                    name=payload.get("name", p.stem),
                    base_url=payload.get("base_url") or payload.get("endpoint", ""),
                    model=payload.get("model") or payload.get("model_name", ""),
                    api_key=payload.get("api_key", ""),
                    online=bool(payload.get("online", False)),
                    stream=bool(payload.get("stream", True)),
                )
            if not provider.base_url or not provider.model:
                raise ValueError(f"{p} is not a provider config (missing base_url/model)")
            saved = self.save_provider(provider)
            self.refresh_model_sources()
            return f"added model by path: {provider.name} ({provider.base_url}) saved to {saved}"
        raise ValueError(f"unsupported config type .{suffix}; use .provider.json")

    def settings_path(self, provider: ProviderInfo) -> Path:
        return self.models_root / f"{safe_filename(provider.id)}.provider.json"

    def save_provider(self, provider: ProviderInfo) -> Path:
        self.models_root.mkdir(parents=True, exist_ok=True)
        path = self.settings_path(provider)
        payload = asdict(provider)
        payload["virtual"] = False
        path.write_text(json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8")
        self.active = ProviderInfo(**payload)
        return path

    def load_provider_file(self, path: str | Path) -> ProviderInfo:
        payload = json.loads(Path(path).read_text(encoding="utf-8"))
        payload.setdefault("virtual", False)
        provider = ProviderInfo(**payload)
        self.active = provider
        return provider

    def load_first_saved(self) -> ProviderInfo | None:
        for path in sorted(self.models_root.glob("*.provider.json")):
            try:
                return self.load_provider_file(path)
            except Exception:
                continue
        return None

    def complete_chat(
        self,
        messages: Iterable[LlmMessage | dict[str, str]],
        *,
        provider: ProviderInfo | None = None,
        on_token: Callable[[str], None] | None = None,
        timeout: float = 120.0,
    ) -> str:
        provider = provider or self.active
        if provider is None:
            raise RuntimeError("no LLM provider selected; use MODELS to discover/select one")
        payload_messages = [
            {"role": getattr(m, "role", None) or m["role"], "content": getattr(m, "content", None) or m["content"]}
            for m in messages
        ]
        payload = {
            "model": provider.model,
            "messages": payload_messages,
            "stream": bool(provider.stream),
        }
        url = provider.base_url.rstrip("/") + "/v1/chat/completions"
        headers = {"Content-Type": "application/json"}
        if provider.api_key:
            headers["Authorization"] = f"Bearer {provider.api_key}"
        if provider.online:
            headers.update(KILO_HEADERS)
        if provider.stream:
            return self._stream_completion(url, headers, payload, on_token, timeout)
        data = http_json("POST", url, payload=payload, headers=headers, timeout=timeout)
        content = data.get("choices", [{}])[0].get("message", {}).get("content", "")
        if on_token and content:
            on_token(content)
        return content

    def _stream_completion(self, url: str, headers: dict[str, str], payload: dict[str, Any], on_token, timeout: float) -> str:
        import io
        request = Request(url, data=json.dumps(payload).encode("utf-8"), headers=headers, method="POST")
        output: list[str] = []
        with urlopen(request, timeout=timeout) as response:
            # Use text wrapper to read line-by-line correctly across chunk boundaries.
            text_stream = io.TextIOWrapper(response, encoding="utf-8", errors="ignore")
            for line in text_stream:
                stripped = line.strip()
                if not stripped:
                    continue
                if stripped.startswith("data:"):
                    chunk = stripped[5:].strip()
                    if chunk == "[DONE]":
                        break
                    try:
                        data = json.loads(chunk)
                        delta = data.get("choices", [{}])[0].get("delta", {}).get("content", "")
                    except Exception:
                        delta = ""
                    if delta:
                        output.append(delta)
                        if on_token:
                            on_token(delta)
                else:
                    # Non-SSE response (plain JSON or error); parse the rest as JSON.
                    rest = text_stream.read()
                    full = stripped + rest
                    try:
                        data = json.loads(full)
                        content = data.get("choices", [{}])[0].get("message", {}).get("content", "")
                    except Exception:
                        content = ""
                    if content:
                        output.append(content)
                        if on_token:
                            on_token(content)
                    break
        return "".join(output)

    def _probe_local(self, provider_type: str, name: str, base: str, endpoint: str) -> list[ProviderInfo]:
        try:
            data = http_json("GET", base.rstrip("/") + endpoint, timeout=1.0)
        except Exception:
            return []
        models: list[str] = []
        if provider_type == "ollama":
            models = [str(item.get("name") or item.get("model") or "") for item in data.get("models", [])]
            # Use Ollama's OpenAI-compatible endpoint for chat.
            base = base.rstrip("/")
        else:
            # Local OpenAI-compatible servers (LM Studio / llama.cpp) do not
            # tag models with `isFree`; keep every id they report.
            models = [str(item.get("id") or "") for item in data.get("data", [])]
        out = []
        for model in models:
            if not model:
                continue
            out.append(ProviderInfo(
                id=f"{provider_type}:{model}",
                provider_type=provider_type,
                name=name,
                base_url=base,
                model=model,
                api_key="lm-studio",
                online=False,
            ))
        return out

    def _online_models(self) -> list[ProviderInfo]:
        api_key = os.environ.get("KILO_API_KEY", "anonymous")
        try:
            data = http_json(
                "GET",
                KILO_GATEWAY_URL.rstrip("/") + "/models",
                headers={**KILO_HEADERS, "Authorization": f"Bearer {api_key}"},
                timeout=5.0,
            )
            # Hermes-style strict filter: only models tagged `isFree` are
            # listed/callable (this version tests with free models only).
            models = [str(item.get("id") or "") for item in data.get("data", []) if item.get("isFree")]
        except Exception:
            models = [os.environ.get("KILO_MODEL", "tencent/hy3:free")]
        return [
            ProviderInfo(
                id=f"kilo:{model}",
                provider_type="online",
                name="Kilo Gateway",
                base_url=KILO_GATEWAY_URL,
                model=model,
                api_key=api_key,
                online=True,
            )
            for model in models if model
        ]

    def _should_include_online(self, include_online: bool | None) -> bool:
        if include_online is not None:
            return include_online
        setting = self.include_online
        if isinstance(setting, bool):
            return setting
        env = os.environ.get("KILO_MODEL") or os.environ.get("KILO_API_KEY")
        return bool(env) if str(setting).lower() == "ask" else str(setting).lower() in ("1", "true", "yes", "on", "online")


def safe_filename(value: str) -> str:
    return re.sub(r"[^A-Za-z0-9_.-]+", "_", value).strip("_") or "provider"


def http_json(method: str, url: str, *, payload: Any = None, headers: dict[str, str] | None = None, timeout: float = 5.0) -> dict[str, Any]:
    data = None if payload is None else json.dumps(payload).encode("utf-8")
    request = Request(url, data=data, headers=headers or {}, method=method)
    with urlopen(request, timeout=timeout) as response:
        return json.loads(response.read().decode("utf-8"))
