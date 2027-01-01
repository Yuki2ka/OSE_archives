#!/usr/bin/env python3
"""Seed vendor/llama_cuda/ with the constant runtime + link binaries.

These are the files that DO NOT change between normal app builds (only when
you rebuild llama.cpp or switch the CUDA version). They are committed to the
repo via Git LFS so the CI build and the packaging script can read them
directly -- no external download step.

Copied:
  - llama/ggml/mtmd DLLs + their .lib import libs  -> from the local prebuilt
    llama.cpp install (LLAMA_PREBUILT_DIR, default z:\\llama_cuda\\install)
  - CUDA runtime DLLs (cublas64_13.dll, cublasLt64_13.dll) -> from the CUDA toolkit
  - MSVC CRT DLLs (VCRUNTIME140*, MSVCP140) -> from C:\\Windows\\System32

Run ONCE, then commit (the files are Git-LFS tracked via .gitattributes):

    python tools/seed_vendor.py
    git lfs install
    git add .gitattributes vendor/llama_cuda
    git commit -m "Add prebuilt llama.cpp + CUDA runtime (LFS)"

Usage:
    python tools/seed_vendor.py
    python tools/seed_vendor.py --prebuilt Z:\\llama_cuda\\install
    python tools/seed_vendor.py --cuda "C:\\Program Files\\NVIDIA GPU Computing Toolkit\\CUDA\\v13.3"
"""
from __future__ import annotations

import argparse
import os
import shutil
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
VENDOR = REPO_ROOT / "vendor" / "llama_cuda"


def detect_cuda_bin() -> Path | None:
    for env in ("CUDA_PATH", "CUDA_PATH_V13_3"):
        if p := os.environ.get(env):
            base = Path(p)
            for sub in ("", "bin", "bin/x64"):
                c = base if not sub else base / sub
                if (c / "cublas64_13.dll").is_file():
                    return c
    for c in (
        r"C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v13.3\bin\x64",
        r"C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v13.3\bin",
        r"C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v13\bin\x64",
    ):
        if (Path(c) / "cublas64_13.dll").is_file():
            return Path(c)
    return None


def copy_from(src_dir: Path, names: list[str], dst_dir: Path) -> list[str]:
    dst_dir.mkdir(parents=True, exist_ok=True)
    copied: list[str] = []
    for n in names:
        s = src_dir / n
        if s.is_file():
            shutil.copy2(s, dst_dir / n)
            copied.append(n)
        else:
            print(f"  ! missing {s}", file=sys.stderr)
    return copied


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--prebuilt", default=str(REPO_ROOT / "vendor" / "llama_cuda"),
                    help="local prebuilt llama.cpp install dir (defaults to the "
                         "in-repo vendor/llama_cuda; a bare run re-adds the CUDA "
                         "runtime + MSVC CRT DLLs without touching the llama files)")
    ap.add_argument("--cuda", default=None, help="CUDA toolkit dir (auto-detected)")
    args = ap.parse_args()

    prebuilt = Path(args.prebuilt)
    if not (prebuilt / "bin").is_dir():
        print(f"error: prebuilt llama.cpp not found at {prebuilt}", file=sys.stderr)
        return 1

    cuda_bin = Path(args.cuda) if args.cuda else detect_cuda_bin()
    if not cuda_bin or not (cuda_bin / "cublas64_13.dll").is_file():
        print("warning: CUDA runtime DLLs not found; base will miss cublas*.dll "
              "(GPU offload won't work on target)", file=sys.stderr)
        cuda_bin = None
    sys32 = Path(r"C:\Windows\System32")

    bin_dir = VENDOR / "bin"
    lib_dir = VENDOR / "lib"
    print(f"Seeding {VENDOR} ...")

    pre_dlls = [p.name for p in (prebuilt / "bin").glob("*.dll")]
    pre_libs = [p.name for p in (prebuilt / "lib").glob("*.lib")]
    got = copy_from(prebuilt / "bin", pre_dlls, bin_dir)
    got += copy_from(prebuilt / "lib", pre_libs, lib_dir)
    if cuda_bin:
        got += copy_from(cuda_bin, ["cublas64_13.dll", "cublasLt64_13.dll"], bin_dir)
    got += copy_from(sys32, ["VCRUNTIME140.dll", "VCRUNTIME140_1.dll", "MSVCP140.dll"], bin_dir)

    print(f"\nSeeded {len(got)} files into {VENDOR}")
    print("Commit them with Git LFS:")
    print('  git lfs install')
    print('  git add .gitattributes vendor/llama_cuda')
    print('  git commit -m "Add prebuilt llama.cpp + CUDA runtime (LFS)"')
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
