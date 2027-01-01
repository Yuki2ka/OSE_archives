#!/usr/bin/env python3
"""Run GPUI API variant: Zed/GPUI only here; no llama.cpp/CUDA."""
import sys
from pathlib import Path
root = Path(__file__).resolve().parent
sys.argv = [str(root / "build.py"), "run", "--manifest-path", str(root / "gpui-frontend" / "Cargo.toml"), "--features", "http-api", *sys.argv[1:]]
exec((root / "build.py").read_text())
