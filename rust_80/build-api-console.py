#!/usr/bin/env python3
import subprocess, sys
sys.exit(subprocess.call(["cargo", "build", "--manifest-path", "api-console/Cargo.toml"]))
