#!/usr/bin/env python3
"""Run FFI console: llama.cpp enabled; pass --features http-api manually if needed."""
import sys
from pathlib import Path
root = Path(__file__).resolve().parent
sys.argv = [str(root / "build.py"), "run", "-p", "singletext-console", "--features", "llama-cpp", *sys.argv[1:]]
exec((root / "build.py").read_text())
