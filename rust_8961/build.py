#!/usr/bin/env python3
"""Thin Cargo build runner for deterministic SingleText variants.

All wrappers call this file. It intentionally does not implement a second build
system: it sets environment variables, keeps every package in rust_80/target,
and forwards the remaining arguments directly to Cargo.
"""
import os
import platform
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent


def manifest_from_args(args: list[str]) -> Path:
    if "--manifest-path" in args:
        i = args.index("--manifest-path")
        if i + 1 < len(args):
            return Path(args[i + 1]).resolve()
    return ROOT / "Cargo.toml"


def selected_features(args: list[str]) -> set[str]:
    features: set[str] = set()
    for i, arg in enumerate(args):
        if arg in {"--features", "-F"} and i + 1 < len(args):
            for f in args[i + 1].replace(',', ' ').split():
                features.add(f)
    return features


def uses_llama(args: list[str]) -> bool:
    features = selected_features(args)
    return any(f.endswith("llama-cpp") or f.endswith("local-server") or f in {"llama-cpp", "local-server"} for f in features)


def windows_build(args: list[str]) -> None:
    candidates = [
        r"C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat",
        r"C:\Program Files\Microsoft Visual Studio\17\Community\VC\Auxiliary\Build\vcvars64.bat",
        r"C:\Program Files\Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat",
        r"C:\Program Files (x86)\Microsoft Visual Studio\2019\Community\VC\Auxiliary\Build\vcvars64.bat",
    ]
    vcvars = next((Path(p) for p in candidates if Path(p).exists()), None)
    if vcvars is None:
        print("ERROR: could not find vcvars64.bat; install Desktop development with C++.", file=sys.stderr)
        sys.exit(1)
    cargo_args = " ".join(f'"{a}"' if " " in a else a for a in args)
    vendor = ROOT / "vendor" / "llama_cuda"
    lines = ["@echo off", f'set "CARGO_TARGET_DIR={ROOT / "target"}"']
    if uses_llama(args):
        lines.append(f'set "LLAMA_PREBUILT_DIR={vendor}"')
        lines.append(f'set "VENDOR={vendor}"')
    lines.append(f'call "{vcvars}"')
    lines.append(f"cargo {cargo_args}")
    with tempfile.NamedTemporaryFile("w", suffix=".bat", delete=False, encoding="utf-8") as f:
        f.write("\r\n".join(lines) + "\r\n")
        bat = f.name
    try:
        subprocess.run(["cmd", "/c", bat], check=True, cwd=ROOT)
    finally:
        os.unlink(bat)


def touch_rs_files() -> None:
    # Force Cargo to invalidate stale fingerprints. This mirrors the working
    # rust_llamacpp_FFI build runner and avoids confusing API builds that keep
    # an old singletext-core rmeta after large refactors.
    import time
    now = time.time()
    for path in ROOT.rglob("*.rs"):
        if path.is_file():
            os.utime(path, (now, now))


def main() -> None:
    if len(sys.argv) < 2:
        print("Usage: build.py [cargo args...]", file=sys.stderr)
        sys.exit(2)
    args = sys.argv[1:]
    manifest = manifest_from_args(args)
    os.environ["CARGO_TARGET_DIR"] = str(ROOT / "target")
    if uses_llama(args):
        vendor = ROOT / "vendor" / "llama_cuda"
        os.environ["LLAMA_PREBUILT_DIR"] = str(vendor)
        os.environ["VENDOR"] = str(vendor)
    else:
        os.environ.pop("LLAMA_PREBUILT_DIR", None)
    print(f"[build.py] manifest={manifest}")
    print(f"[build.py] target={os.environ['CARGO_TARGET_DIR']}")
    touch_rs_files()
    if platform.system() == "Windows":
        windows_build(args)
    else:
        subprocess.run(["cargo", *args], check=True, cwd=ROOT)


if __name__ == "__main__":
    main()
