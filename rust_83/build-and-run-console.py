#!/usr/bin/env python3
"""Run minimal console: core only, no HTTP, no llama.cpp, no GUI."""
import sys
from pathlib import Path
root = Path(__file__).resolve().parent
sys.argv = [str(root / "build.py"), "run", "-p", "singletext-console", *sys.argv[1:]]
exec((root / "build.py").read_text())
