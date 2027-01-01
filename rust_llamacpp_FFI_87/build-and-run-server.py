#!/usr/bin/env python3
"""Build and run the main package with the HTTP bridge enabled.

This uses the new Cargo build flag `--features server` and starts the app with
`--server`. The server listens on port 1232 by default and exposes an
OpenAI-compatible `/v1/chat/completions` API.

Usage:
    python build-and-run-server.py
    python build-and-run-server.py --model _models/model.gguf
    python build-and-run-server.py --model _models/model.gguf --port 1232
"""
import sys
from pathlib import Path

PROJECT_DIR = Path(__file__).resolve().parent
BUILD_PY = PROJECT_DIR / "build.py"

extra = sys.argv[1:]
sys.argv = [
    str(BUILD_PY),
    "run",
    "--features",
    "server",
    "--",
    "--server",
    *extra,
]
exec(BUILD_PY.read_text())
