"""Small dependency-free structured console telemetry for the Python host."""

from __future__ import annotations

from datetime import datetime, timezone
import json
import logging
import sys
from typing import Any


LOGGER_NAME = "py_ma"


def configure_console_logging(level: int = logging.INFO) -> logging.Logger:
    """Configure one JSON-lines handler for this package's console events.

    The package owns its logger and does not mutate the application's root
    logger.  Hosts can call this again with a different level without creating
    duplicate handlers.
    """
    logger = logging.getLogger(LOGGER_NAME)
    logger.setLevel(level)
    logger.propagate = False
    if not any(getattr(handler, "_py_ma_console", False) for handler in logger.handlers):
        handler = logging.StreamHandler(sys.stderr)
        handler._py_ma_console = True  # type: ignore[attr-defined]
        handler.setFormatter(logging.Formatter("%(message)s"))
        logger.addHandler(handler)
    return logger


def log_event(event: str, **fields: Any) -> None:
    """Emit a stable JSON object suitable for console collection tools."""
    logger = configure_console_logging()
    payload: dict[str, Any] = {
        "event": event,
        "timestamp": datetime.now(timezone.utc).isoformat(timespec="milliseconds"),
        **fields,
    }
    logger.info(json.dumps(payload, ensure_ascii=False, sort_keys=True, default=str))
