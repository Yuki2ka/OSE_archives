#!/usr/bin/env python3
"""Build and run the GPUI/Zed-independent console HTTP bridge.

Starts the Rust OpenAI-compatible server on port 1232:
    GET  /v1/models
    POST /v1/chat/completions

Usage:
    python build-and-run-console-only-server.py
    python build-and-run-console-only-server.py --model _models/model.gguf
    python build-and-run-console-only-server.py --model _models/model.gguf --port 1232
"""
import sys
from pathlib import Path

PROJECT_DIR = Path(__file__).resolve().parent
BUILD_PY = PROJECT_DIR / "build.py"
CONSOLE_MANIFEST = PROJECT_DIR / "console" / "Cargo.toml"

extra = sys.argv[1:]
# Use --features server as the build flag and --server as the runtime start arg.
sys.argv = [
    str(BUILD_PY),
    "run",
    "--features",
    "server",
    "--manifest-path",
    str(CONSOLE_MANIFEST),
    "--",
    "--server",
    *extra,
]
exec(BUILD_PY.read_text())
