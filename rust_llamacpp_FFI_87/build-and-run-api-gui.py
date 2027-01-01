#!/usr/bin/env python3
"""Run the external-API-only GPUI shell (no llama.cpp/CUDA/GGUF)."""
import sys
from pathlib import Path
root = Path(__file__).resolve().parent
sys.argv = [str(root / "build.py"), "run", "--manifest-path", str(root / "api-gui" / "Cargo.toml")]
exec((root / "build.py").read_text())
