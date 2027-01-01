#!/usr/bin/env python3
"""Build and run local server: core + llama-cpp + optional HTTP, no GUI."""
import subprocess, sys
sys.exit(subprocess.call([
    "cargo", "run", "--manifest-path", "server/Cargo.toml"
]))
