#!/usr/bin/env python3
"""Run the external-API-only console (no llama.cpp/CUDA/GGUF)."""
import sys
from pathlib import Path
root = Path(__file__).resolve().parent
sys.argv = [str(root / "build.py"), "run", "--bin", "gpui_text_editor_api", "--manifest-path", str(root / "api-console" / "Cargo.toml")]
exec((root / "build.py").read_text())
