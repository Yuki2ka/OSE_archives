#!/usr/bin/env python3
"""Run eframe API variant: no GPUI/Zed, no llama.cpp/CUDA."""
import sys
from pathlib import Path
root = Path(__file__).resolve().parent
sys.argv = [str(root / "build.py"), "run", "-p", "singletext-eframe", "--features", "http-api", *sys.argv[1:]]
exec((root / "build.py").read_text())
