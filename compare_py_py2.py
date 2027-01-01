import json
from pathlib import Path

py2_files = sorted(Path('Z:/eds/benchmark_results').glob('benchmark_*.json'), key=lambda p: p.stat().st_mtime)
py_file = py2_files[-1]
py2_file = py2_files[-2]

py = json.load(open(py_file, 'r', encoding='utf-8'))
py2 = json.load(open(py2_file, 'r', encoding='utf-8'))

scenarios = ['typing', 'llm1', 'llm5', 'firehose', 'swap']
print('Backend micro-benchmark (4000 tokens, lower=better)')
print(f'py:  {py_file.name}')
print(f'py2: {py2_file.name}')
print()
hdr = 'scenario        py piece    py2 piece   py slot      py2 slot'
print(hdr)
print('-' * len(hdr))
py_pt = 0
py2_pt = 0
py_sp = 0
py2_sp = 0
for sc in scenarios:
    py_pt_v = next((r['wall_ms'] for r in py['backend_results'] if r['backend'] == 'PieceTable (direct)' and r['scenario'] == sc), 0)
    py2_pt_v = next((r['wall_ms'] for r in py2['backend_results'] if r['backend'] == 'PieceTable (direct)' and r['scenario'] == sc), 0)
    py_sp_v = next((r['wall_ms'] for r in py['backend_results'] if r['backend'] == 'SyncPump (slot)' and r['scenario'] == sc), 0)
    py2_sp_v = next((r['wall_ms'] for r in py2['backend_results'] if r['backend'] == 'SyncPump (pumped)' and r['scenario'] == sc), 0)
    py_pt += py_pt_v
    py2_pt += py2_pt_v
    py_sp += py_sp_v
    py2_sp += py2_sp_v
    print(f'{sc:10s} {py_pt_v:8.2f}ms   {py2_pt_v:8.2f}ms   {py_sp_v:8.2f}ms   {py2_sp_v:8.2f}ms')

print()
print(f'avg PieceTable: py={py_pt/5:.2f}ms  py2={py2_pt/5:.2f}ms  speedup={py_pt/py2_pt:.2f}x')
print(f'avg SyncPump:   py={py_sp/5:.2f}ms  py2={py2_sp/5:.2f}ms  speedup={py_sp/py2_sp:.2f}x')
