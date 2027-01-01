#!/usr/bin/env python3
"""Run API console: HTTP provider enabled, no llama.cpp/CUDA, no GUI."""
import sys
from pathlib import Path
root = Path(__file__).resolve().parent
sys.argv = [str(root / "build.py"), "run", "-p", "singletext-console", "--features", "http-api", *sys.argv[1:]]
exec((root / "build.py").read_text())
