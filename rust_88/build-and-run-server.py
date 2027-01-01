#!/usr/bin/env python3
"""Run local server variant: local-server feature implies llama.cpp."""
import sys
from pathlib import Path
root = Path(__file__).resolve().parent
sys.argv = [str(root / "build.py"), "run", "-p", "singletext-console", "--features", "local-server,http-api", "--", "--server", *sys.argv[1:]]
exec((root / "build.py").read_text())
