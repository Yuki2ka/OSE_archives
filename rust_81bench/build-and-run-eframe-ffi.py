#!/usr/bin/env python3
"""Run eframe FFI variant: eframe plus llama.cpp; optional HTTP also enabled."""
import sys
from pathlib import Path
root = Path(__file__).resolve().parent
sys.argv = [str(root / "build.py"), "run", "-p", "singletext-eframe", "--features", "llama-cpp,http-api", *sys.argv[1:]]
exec((root / "build.py").read_text())
