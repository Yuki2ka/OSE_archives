#!/usr/bin/env python3
"""Run GPUI FFI variant: GPUI plus llama.cpp; optional HTTP also enabled."""
import sys
from pathlib import Path
root = Path(__file__).resolve().parent
sys.argv = [str(root / "build.py"), "run", "--manifest-path", str(root / "gpui-frontend" / "Cargo.toml"), "--features", "llama-cpp,http-api", *sys.argv[1:]]
exec((root / "build.py").read_text())
