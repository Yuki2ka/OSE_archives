#!/usr/bin/env python3
"""Build and run GPUI + HTTP API variant (no llama-cpp by default)."""
import subprocess, sys
sys.exit(subprocess.call(["cargo", "run", "--manifest-path", "gpui-frontend/Cargo.toml"]))
