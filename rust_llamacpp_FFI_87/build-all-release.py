#!/usr/bin/env python3
"""Build the GUI and independently-resolved console release variants."""
import subprocess
import sys
from pathlib import Path

PROJECT_DIR = Path(__file__).resolve().parent
BUILD_PY = PROJECT_DIR / "build.py"
CONSOLE_MANIFEST = PROJECT_DIR / "console" / "Cargo.toml"

subprocess.run([sys.executable, str(BUILD_PY), "build", "--release"], check=True)
print("\n[build] Building GPUI/Zed-independent console release variant...")
subprocess.run(
    [sys.executable, str(BUILD_PY), "build", "--release", "--manifest-path", str(CONSOLE_MANIFEST)],
    check=True,
)
print("\n[build] Done.")
