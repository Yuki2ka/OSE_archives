"""Public compatibility surface for the SingleText GUI."""

from .app import SingleTextApp, main
from .config import EXPLORER_IGNORED_DIRS
from .utils import SAMPLE, im_start, fallback_diff, derive_delta, percentile, build_bench_message, build_bench_document
from .runtime import END, BACKENDS
from src.explorer_engine import MODE_FULL, MODE_MIXED, MODE_NONE, MODE_SIGNATURE, ExplorerEngine

__all__ = [
    "SingleTextApp",
    "main",
    "SAMPLE",
    "im_start",
    "EXPLORER_IGNORED_DIRS",
    "END",
    "BACKENDS",
    "MODE_FULL",
    "MODE_MIXED",
    "MODE_NONE",
    "MODE_SIGNATURE",
    "ExplorerEngine",
    "fallback_diff",
    "derive_delta",
    "percentile",
    "build_bench_message",
    "build_bench_document",
]
