#!/usr/bin/env python3
"""Build and run eframe + HTTP API variant (no llama-cpp)."""
import subprocess, sys
sys.exit(subprocess.call(["cargo", "run", "--manifest-path", "eframe-frontend/Cargo.toml"]))
