#!/usr/bin/env python3
"""Build and run FFI console: core + llama-cpp feature enabled, no GUI."""
import subprocess, sys
sys.exit(subprocess.call([
    "cargo", "run", "--manifest-path", "console/Cargo.toml",
    "--features", "llama-cpp"
]))
