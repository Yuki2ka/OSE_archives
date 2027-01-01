# Benchmarking Guide

## How to run benchmarks correctly

### Recommended command (from project root)

```bash
cd /home/user
python3 -m py56.bench.system_benchmark_v2 --quick --reps 3
```

### Common errors & how to avoid them

| Error | Cause | Fix |
|-------|-------|-----|
| `ImportError: attempted relative import` | Running a file directly with `python file.py` | Always run as module: `python -m py56.bench...` or set `PYTHONPATH` |
| `ModuleNotFoundError: src` | Wrong working directory | Run from `/home/user` (project root) |
| Wrong version being tested | Multiple `sys.path` hacks | Use the benchmark script as-is; it has fallback paths |
| Slow / inconsistent results | Not enough warmup or too few reps | Use `--warmup 2 --reps 7` for stable numbers |

### Quick micro-benchmark (GapBuffer / Slot only)

```bash
python3 -c '
import time, importlib.util, sys
def load(p, n):
    spec=importlib.util.spec_from_file_location(n,p)
    m=importlib.util.module_from_spec(spec)
    sys.modules[n]=m; spec.loader.exec_module(m); return m
g55=load("py55_old/src/gap_buffer.py","g55"); s55=load("py55_old/src/slot.py","s55")
g56=load("py56/src/gap_buffer.py","g56"); sys.modules["src.gap_buffer"]=g56
s56=load("py56/src/slot.py","s56")
# ... benchmark code here
'
```

### Notes
- Always compare **v55** (baseline) vs **v56** (current).
- Use the full system benchmark for realistic numbers.
- The new `GapBuffer` is slower on small repeated inserts but correct and will scale better on large documents.