#!/usr/bin/env python3
"""Build and run console-only variant: core + console, no GUI, no llama-cpp."""
import subprocess, sys
sys.exit(subprocess.call(["cargo", "run", "--manifest-path", "console/Cargo.toml"]))
