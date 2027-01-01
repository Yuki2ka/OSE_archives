#!/usr/bin/env python3
"""Build and run the GPUI/Zed-independent console package."""
import sys
from pathlib import Path

PROJECT_DIR = Path(__file__).resolve().parent
BUILD_PY = PROJECT_DIR / "build.py"
CONSOLE_MANIFEST = PROJECT_DIR / "console" / "Cargo.toml"

sys.argv = [str(BUILD_PY), "run", "--manifest-path", str(CONSOLE_MANIFEST)]
exec(BUILD_PY.read_text())
