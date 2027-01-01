#!/usr/bin/env python3
"""Build and run API console: core + HTTP provider, no llama-cpp, no GUI."""
import subprocess, sys
sys.exit(subprocess.call(["cargo", "run", "--manifest-path", "api-console/Cargo.toml"]))
