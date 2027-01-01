#!/usr/bin/env python3
"""
Micro-benchmark for Python backends (Piece + Slot) - backend only, no ChatML parse
Mirrors micro_benchmark.mjs logic.

Run: python cross_lang_bench/micro_benchmark.py --tokens 4000 --reps 5
"""
import argparse, time, sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PY_SRC = ROOT / "src_root" / "py"
sys.path.insert(0, str(PY_SRC.parent))
sys.path.insert(0, str(PY_SRC))
sys.path.insert(0, str(ROOT / "src_root" / "py" / "src"))

try:
    from src.piece_backend import PieceBackend
    from src.slot_backend import SlotBackend
except ImportError:
    from piece_backend import PieceBackend
    from slot_backend import SlotBackend

SAMPLE = "# Demo\n\nOverview\n```\ninitial\n```\n\nMore\n```\nsecond block\n```\n"

def build_tokens(n):
    snippets = [
        '  console.log("Processing chunk");\n',
        '  const status = await db.save();\n',
        '  if(!status.ok) throw new Error("Sync");\n',
        '  let revised = model.serialize();\n',
    ]
    tokens=[]
    si=0
    while len(tokens)<n:
        for ch in snippets[si%len(snippets)]:
            tokens.append(ch)
            if len(tokens)>=n:
                break
        si+=1
    return tokens

def settle(b):
    if hasattr(b,'pump') and b.pump:
        try:
            while b.pump.depth:
                b.pump.drain()
        except Exception:
            pass

def measure(kind, tokens):
    backend = PieceBackend() if kind=="piece" else SlotBackend()
    backend.reset(SAMPLE)
    blocks = backend.scan()
    off = blocks[0].body_end if blocks else len(backend.text())
    ops=0
    dropped=0
    t0=time.perf_counter()
    for ch in tokens:
        r=backend.apply_edit({"start":off,"end":off,"inserted":ch})
        ops+=1
        if isinstance(r,dict) and r.get("ok")==False:
            dropped+=1
    settle(backend)
    wall=(time.perf_counter()-t0)*1000.0
    return {"backend": f"py/{kind}", "wall": wall, "ops": ops, "dropped": dropped, "final_len": len(backend.text()), "ops_per_ms": ops/(wall or 1)}

def main():
    parser=argparse.ArgumentParser()
    parser.add_argument("--tokens", type=int, default=4000)
    parser.add_argument("--reps", type=int, default=5)
    parser.add_argument("--quick", action="store_true")
    args=parser.parse_args()
    tokens_n = 500 if args.quick else args.tokens
    tokens = build_tokens(tokens_n)
    scenarios=["typing","llm1","firehose","paste"]
    print(f"Micro-benchmark Python tokens={tokens_n} reps={args.reps}")
    results=[]
    for scenario in scenarios:
        print(f"\nScenario: {scenario}")
        for kind in ["piece","slot"]:
            measure(kind, tokens) # warmup
            best=None
            sum_wall=0.0
            for _ in range(args.reps):
                r=measure(kind, tokens)
                sum_wall+=r["wall"]
                if best is None or r["wall"]<best["wall"]:
                    best=r
            avg=sum_wall/args.reps
            print(f"  py/{kind:<5} best {best['wall']:.2f}ms avg {avg:.2f}ms ops/ms {best['ops_per_ms']:.1f} dropped {best['dropped']} finalLen {best['final_len']}")
            results.append((scenario, f"py/{kind}", best, avg))

    print("\nSummary best wall:")
    for sc in scenarios:
        sc_res=[r for r in results if r[0]==sc]
        sc_res.sort(key=lambda x: x[2]["wall"])
        for _, backend, best, avg in sc_res:
            print(f"{sc:<12} {backend:<32} {best['wall']:.2f}ms")

if __name__=="__main__":
    main()
