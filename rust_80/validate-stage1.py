#!/usr/bin/env python3
"""Quick Stage 1 sanity checks (no cargo required)."""
from pathlib import Path
import sys

ok = True
base = Path(__file__).resolve().parent

# 1. Zip deleted
if (base.parent / "uploads" / "rust_llamacpp.zip.txt").exists():
    print("FAIL: zip not deleted")
    ok = False
else:
    print("OK: rust_llamacpp.zip.txt removed")

# 2. Source present
for d in ["rust_75", "rust_80", "rust_llamacpp_FFI"]:
    if (base.parent / d).exists():
        print(f"OK: {d} extracted")
    else:
        print(f"FAIL: {d} missing")
        ok = False

# 3. Console package exists with no llama-cpp default
console_toml = base / "console" / "Cargo.toml"
if console_toml.exists():
    text = console_toml.read_text()
    if "llama-cpp" in text and "default = [\"llama-cpp\"]" in text:
        print("FAIL: console default includes llama-cpp")
        ok = False
    else:
        print("OK: console does not default to llama-cpp")
else:
    print("FAIL: console/Cargo.toml missing")
    ok = False

# 4. Scripts exist
scripts = [
    "build-and-run-console.py",
    "build-and-run-api-console.py",
    "build-and-run-ffi-console.py",
    "build-and-run-server.py",
]
for s in scripts:
    p = base / s
    if p.exists():
        print(f"OK: {s}")
    else:
        print(f"FAIL: {s} missing")
        ok = False

# 5. Workspace includes new members
ws = base / "Cargo.toml"
if ws.exists():
    text = ws.read_text()
    if "console" in text and "api-console" in text:
        print("OK: workspace includes console and api-console")
    else:
        print("FAIL: workspace missing new members")
        ok = False
else:
    print("FAIL: workspace Cargo.toml missing")
    ok = False

sys.exit(0 if ok else 1)
