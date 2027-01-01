#!/usr/bin/env python3
"""Build and run eframe + FFI variant (llama-cpp). Note: edit eframe-frontend/Cargo.toml to enable core/llama-cpp if needed."""
import subprocess, sys
sys.exit(subprocess.call(["cargo", "run", "--manifest-path", "eframe-frontend/Cargo.toml"]))
