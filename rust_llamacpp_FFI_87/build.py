#!/usr/bin/env python3
"""Cross-platform build runner for gpui_text_editor.

Usage:
    python build.py [cargo args...]

Examples:
    python build.py build
    python build.py run
    python build.py build --release
    python build.py run -- --console
"""

import os
import platform
import subprocess
import sys
import tempfile
import time
from pathlib import Path

PROJECT_DIR = Path(__file__).resolve().parent


def windows_build(args: list[str], use_llama: bool = True) -> None:
    """Run cargo on Windows inside an MSVC-bootstrapped cmd context."""
    candidates = [
        r"C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat",
        r"C:\Program Files\Microsoft Visual Studio\17\Community\VC\Auxiliary\Build\vcvars64.bat",
        r"C:\Program Files\Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat",
        r"C:\Program Files (x86)\Microsoft Visual Studio\2019\Community\VC\Auxiliary\Build\vcvars64.bat",
        r"C:\Program Files\Microsoft Visual Studio\18\Professional\VC\Auxiliary\Build\vcvars64.bat",
        r"C:\Program Files\Microsoft Visual Studio\18\Enterprise\VC\Auxiliary\Build\vcvars64.bat",
    ]
    vcvars = None
    for p in candidates:
        if os.path.exists(p):
            vcvars = p
            break
    if not vcvars:
        print(
            "ERROR: could not find vcvars64.bat\n"
            "Install the 'Desktop development with C++' workload, VS 2022 or 2026.",
            file=sys.stderr,
        )
        sys.exit(1)

    cargo_args = " ".join(f'"{a}"' if " " in a else a for a in args)
    manifest = manifest_from_args(args)
    vendor_dir = str(PROJECT_DIR / "vendor" / "llama_cuda")

    llama_env = f'set "LLAMA_PREBUILT_DIR={vendor_dir}"\r\n' if use_llama else ''
    bat = (
        f'@echo off\r\n'
        + llama_env
        + f'set "CARGO_TARGET_DIR={PROJECT_DIR / "target"}"\r\n'
        + f'call "{vcvars}"\r\n'
        + f'cargo {cargo_args}'
        + ('' if "--manifest-path" in args else f' --manifest-path "{manifest}"')
        + '\r\n'
    )

    with tempfile.NamedTemporaryFile(
        mode="w", suffix=".bat", delete=False, encoding="utf-8"
    ) as f:
        f.write(bat)
        bat_path = f.name

    try:
        subprocess.run(["cmd", "/c", bat_path], check=True)
    finally:
        os.unlink(bat_path)


def touch_rs_files() -> None:
    """Touch .rs files to invalidate stale cargo fingerprints."""
    now = time.time()
    for f in PROJECT_DIR.rglob("*.rs"):
        if f.is_file():
            os.utime(f, (now, now))


def run_fold_patch() -> None:
    """Run the gpui fold-patch self-heal script if present."""
    ps1 = PROJECT_DIR / "apply-gpui-fold-patch.ps1"
    if not ps1.exists():
        return
    try:
        subprocess.run(
            [
                "powershell",
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                str(ps1),
            ],
            cwd=PROJECT_DIR,
        )
    except FileNotFoundError:
        pass


def manifest_from_args(args: list[str]) -> str:
    """Return an explicitly selected manifest, or the GUI manifest by default."""
    try:
        index = args.index("--manifest-path")
        return str(Path(args[index + 1]).resolve())
    except (ValueError, IndexError):
        return str(PROJECT_DIR / "Cargo.toml")


def main() -> None:
    if len(sys.argv) < 2:
        print("Usage: build.py [cargo args...]", file=sys.stderr)
        sys.exit(1)

    args = sys.argv[1:]

    manifest = manifest_from_args(args)
    # The separate console manifest is GPUI/Zed-free. Do not run the GUI patch
    # for it, and keep its lockfile/cache behavior independent of the GUI build.
    manifest_kind = Path(manifest).parent.name
    is_console_only = manifest_kind in {"console", "api-console"} or "--no-default-features" in args
    is_api_only = manifest_kind in {"api-console", "api-gui"}
    if not is_console_only and not is_api_only:
        run_fold_patch()
    if is_console_only and "--offline" not in args and Path(manifest).with_name("Cargo.lock").exists():
        args.append("--offline")

    if platform.system() == "Windows":
        windows_build(args, use_llama=not is_api_only)
    else:
        if is_api_only:
            os.environ.pop("LLAMA_PREBUILT_DIR", None)
        else:
            os.environ["LLAMA_PREBUILT_DIR"] = str(PROJECT_DIR / "vendor" / "llama_cuda")
        # A manifest normally writes target/ beside itself. Keep both variants in
        # the repository-level target/ directory instead of console/target/.
        os.environ["CARGO_TARGET_DIR"] = str(PROJECT_DIR / "target")
        touch_rs_files()
        # Do not append another --manifest-path: callers may select console/Cargo.toml.
        subprocess.run(["cargo", *args], check=True)


if __name__ == "__main__":
    main()
