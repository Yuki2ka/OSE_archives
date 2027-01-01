"""Composition helper: binds component methods to the app instance for legacy access."""

from __future__ import annotations

from typing import Any, List


class AppComponent:
    """Wraps one component instance and registers it for legacy access."""

    def __init__(self, app: Any, impl: Any):
        self._app = app
        self._impl = impl
        app._registry.register(impl)


class ComponentRegistry:
    """Holds component instances for dynamic legacy method lookup."""

    def __init__(self):
        self._components: List[Any] = []

    def register(self, component: Any) -> None:
        self._components.append(component)

    def lookup(self, name: str):
        for component in self._components:
            method = getattr(component, name, None)
            if method is not None and callable(method):
                return method
        return None
