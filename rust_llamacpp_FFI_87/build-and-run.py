#!/usr/bin/env python3
"""build-and-run.py - Build and run the project in GUI mode (default)."""

import sys
from pathlib import Path

PROJECT_DIR = Path(__file__).resolve().parent
BUILD_PY = PROJECT_DIR / "build.py"

sys.argv = [str(BUILD_PY), "run"]
exec(BUILD_PY.read_text())
