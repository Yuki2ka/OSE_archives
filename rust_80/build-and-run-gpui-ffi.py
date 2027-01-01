#!/usr/bin/env python3
"""Build and run GPUI + FFI variant (llama-cpp). Note: edit gpui-frontend/Cargo.toml to enable core/llama-cpp if build fails."""
import subprocess, sys
sys.exit(subprocess.call(["cargo", "run", "--manifest-path", "gpui-frontend/Cargo.toml"]))
