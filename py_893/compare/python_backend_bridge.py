#!/usr/bin/env python3
"""
Bridge for Node.js cross-lang benchmark to talk to Python backends via stdin/stdout JSON lines.

Protocol:
- Node spawns: python3 python_backend_bridge.py --backend piece|slot
- Node sends JSON lines, each is {"cmd": "...", ...}
  Commands:
    {"cmd":"reset","text": "..."}
    {"cmd":"applyEdit","edit":{"start":N,"end":N,"inserted":"..."}}  or {"cmd":"applyEdit","start":N,"end":N,"inserted":"..."}
    {"cmd":"text"}
    {"cmd":"scan"}
    {"cmd":"flush"}
    {"cmd":"drain"}
    {"cmd":"stats"}
    {"cmd":"exit"}

- Bridge responds with JSON line per request: {"ok":true, ...}

All messages are newline-delimited JSON.

Timing: For performance measurement, bridge can optionally measure internal time for apply+flush+text.
We include in response "elapsedMs" for applyEdit path if requested.
"""
import argparse
import sys
import json
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PY_SRC = ROOT / "src_root" / "py"
sys.path.insert(0, str(PY_SRC.parent))
sys.path.insert(0, str(PY_SRC))

try:
    from src.piece_backend import PieceBackend
    from src.slot_backend import SlotBackend
except ImportError:
    sys.path.insert(0, str(ROOT / "src_root" / "py" / "src"))
    from piece_backend import PieceBackend
    from slot_backend import SlotBackend

def make_backend(kind: str):
    if kind == "piece":
        return PieceBackend()
    else:
        return SlotBackend()

def settle(backend):
    if hasattr(backend, 'pump') and backend.pump is not None:
        try:
            while backend.pump.depth:
                backend.pump.drain()
        except Exception:
            pass

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--backend", type=str, default="piece", choices=["piece","slot"])
    args = parser.parse_args()

    backend = make_backend(args.backend)

    # Use unbuffered stdout
    out = sys.stdout
    inp = sys.stdin

    for line in inp:
        line=line.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
        except Exception as e:
            out.write(json.dumps({"ok": False, "error": f"json parse error {e}"})+"\n")
            out.flush()
            continue

        cmd = req.get("cmd")
        try:
            if cmd == "reset":
                backend.reset(req.get("text",""))
                out.write(json.dumps({"ok": True})+"\n")
            elif cmd == "applyEdit":
                edit = req.get("edit")
                if edit is None:
                    edit = {"start": req.get("start",0), "end": req.get("end",0), "inserted": req.get("inserted","")}
                t0 = time.perf_counter()
                res = backend.apply_edit(edit)
                settle(backend)
                t1 = time.perf_counter()
                # normalize result
                ok = True
                if isinstance(res, dict):
                    ok = res.get("ok", True)
                else:
                    ok = getattr(res, "ok", True)
                out.write(json.dumps({"ok": bool(ok), "elapsedMs": (t1-t0)*1000.0, "result": {"ok": bool(ok)}})+"\n")
            elif cmd == "text":
                txt = backend.text()
                out.write(json.dumps({"ok": True, "text": txt})+"\n")
            elif cmd == "scan":
                blocks = backend.scan()
                # serialize minimal
                ser = []
                for b in blocks:
                    ser.append({
                        "id": getattr(b, 'id', ''),
                        "name": getattr(b, 'name', ''),
                        "bodyStart": getattr(b, 'body_start', 0),
                        "bodyEnd": getattr(b, 'body_end', 0),
                    })
                out.write(json.dumps({"ok": True, "blocks": ser})+"\n")
            elif cmd == "flush" or cmd == "drain":
                settle(backend)
                depth = backend.pump.depth if hasattr(backend, 'pump') else 0
                out.write(json.dumps({"ok": True, "depth": depth})+"\n")
            elif cmd == "stats":
                stats = backend.stats if hasattr(backend, 'stats') else {}
                if isinstance(stats, dict):
                    out.write(json.dumps({"ok": True, "stats": stats})+"\n")
                else:
                    out.write(json.dumps({"ok": True, "stats": {}})+"\n")
            elif cmd == "exit":
                out.write(json.dumps({"ok": True})+"\n")
                out.flush()
                break
            else:
                out.write(json.dumps({"ok": False, "error": f"unknown cmd {cmd}"})+"\n")
        except Exception as e:
            import traceback
            out.write(json.dumps({"ok": False, "error": str(e), "trace": traceback.format_exc()})+"\n")
        out.flush()

if __name__ == "__main__":
    main()
