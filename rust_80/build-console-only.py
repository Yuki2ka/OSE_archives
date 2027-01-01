#!/usr/bin/env python3
import subprocess, sys
sys.exit(subprocess.call(["cargo", "build", "--manifest-path", "console/Cargo.toml"]))
