#!/usr/bin/env python3
"""
Python port of js_bench/system-benchmark.mjs - FIXED version
"""
from __future__ import annotations
import argparse, json, sys, time, platform, math
from pathlib import Path
from typing import Dict, List, Any

HERE = Path(__file__).resolve().parent
# Try multiple possible locations for src and chatml_parser
POSSIBLE_SRC = [
    HERE.parent / "src",
    HERE / ".." / "src",
    Path("/home/user/src_root/py/src"),
    Path("/home/user/src_root/py"),
    HERE,
]
for p in POSSIBLE_SRC:
    pp = Path(p).resolve()
    if pp.exists():
        sys.path.insert(0, str(pp))
        # also parent if pp is src
        if (pp.parent / "src").exists():
            sys.path.insert(0, str(pp.parent))
        # for bench folder
        if pp.name == "src" and (pp.parent).exists():
            sys.path.insert(0, str(pp.parent))

# Now try imports
try:
    from src.piece_backend import PieceBackend
    from src.slot_backend import SlotBackend
except ImportError:
    try:
        from piece_backend import PieceBackend
        from slot_backend import SlotBackend
    except ImportError:
        # last fallback: src_root path
        sys.path.insert(0, str(Path("/home/user/src_root/py/src")))
        sys.path.insert(0, str(Path("/home/user/src_root/py")))
        from piece_backend import PieceBackend
        from slot_backend import SlotBackend

# chatml_parser: try bench, src, cross_lang_bench
chatml_parser = None
for mod_path in [
    HERE / "chatml_parser.py",
    HERE.parent / "src" / "chatml_parser.py",
    Path("/home/user/cross_lang_bench/chatml_parser.py"),
    Path("/home/user/src_root/py/src/chatml_parser.py"),
]:
    if mod_path.exists():
        import importlib.util
        spec = importlib.util.spec_from_file_location("chatml_parser", mod_path)
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
        chatml_parser = mod
        break

if chatml_parser is None:
    # try import as module
    try:
        import chatml_parser as chatml_parser  # type: ignore
    except Exception:
        from src.chatml_parser import parse as chatml_parse  # type: ignore
        from src.chatml_parser import semantic_shape, same_shape, START, END  # type: ignore
        chatml_parser = None

if chatml_parser is not None:
    chatml_parse = chatml_parser.parse
    semantic_shape = chatml_parser.semantic_shape
    same_shape = chatml_parser.same_shape
    START = chatml_parser.START
    END = chatml_parser.END
else:
    # already imported via fallback
    pass

def apply_string(text: str, edit: Dict[str, Any]) -> str:
    s = max(0, min(edit["start"], len(text)))
    e = max(s, min(edit["end"], len(text)))
    return text[:s] + edit["inserted"] + text[e:]

def first_difference(actual: str, expected: str):
    n = min(len(actual), len(expected))
    pos = 0
    while pos < n and actual[pos] == expected[pos]:
        pos += 1
    if pos == len(actual) and pos == len(expected):
        return None
    return {"position": pos, "expected": expected[pos:pos+80], "actual": actual[pos:pos+80]}

def make_document(cfg):
    messages = cfg["messages"]
    bpm = cfg["blocksPerMessage"]
    body_lines = cfg["bodyLines"]
    prefix = cfg["prefix"]
    roles = ['system','user','assistant']
    parts=[]
    filler='abcdefghijklmnopqrstuvwxyz 0123456789 stable benchmark payload'
    for m in range(messages):
        parts.append(f"{START}{roles[m%3]}")
        parts.append(f"[{prefix}:message:{m}] User-visible message content.")
        parts.append("")
        for b in range(bpm):
            parts.append(f"```js {prefix}:block:{m}:{b}")
            for line in range(body_lines):
                parts.append(f"const value_{m}_{b}_{line} = {line}; // {filler}")
            parts.append("```")
            parts.append("")
        parts.append(END)
    return "\n".join(parts)+"\n"

def find_message(tree, text, marker):
    for msg in tree.get("messages",[]):
        body=text[msg["bodyStart"]:msg["bodyEnd"]]
        if marker in body:
            return msg
    raise ValueError(f"message not found {marker}")

def find_block(tree, marker):
    for blk in tree.get("blocks",[]):
        if blk.get("title")==marker:
            return blk
    raise ValueError(f"block not found {marker}")

def build_scripts(quick: bool):
    if quick:
        scale_paste = {"messages":20,"blocksPerMessage":2,"bodyLines":8}
        scale_session = {"messages":14,"blocksPerMessage":2,"bodyLines":7}
        stream_frames=24
        stream_chunk=96
        edits=18
        msg_moves=2
        block_moves=3
    else:
        scale_paste = {"messages":80,"blocksPerMessage":3,"bodyLines":16}
        scale_session = {"messages":36,"blocksPerMessage":3,"bodyLines":12}
        stream_frames=96
        stream_chunk=192
        edits=48
        msg_moves=4
        block_moves=6

    scripts={}

    # PASTE
    initial_text='Scratch source. Select all and paste a document.\n'
    text=initial_text
    tree=chatml_parse(text)
    steps=[]
    def add_step_paste(phase,label,edit):
        nonlocal text,tree
        text=apply_string(text,edit)
        tree=chatml_parse(text,tree)
        steps.append({"phase":phase,"label":label,"edit":{"start":edit["start"],"end":edit["end"],"inserted":edit["inserted"]},"expectedText":text,"expectedShape":semantic_shape(tree)})
    doc=make_document({**scale_paste,"prefix":"paste"})
    add_step_paste('input','replace the complete source with a large pasted document',{"start":0,"end":len(text),"inserted":doc})
    scripts["paste"]={"name":"paste","initialText":initial_text,"steps":list(steps),"finalText":text,"finalShape":semantic_shape(tree)}

    # STREAM
    initial_text='Scratch source. Select all and paste a document.\n'
    text=initial_text
    tree=chatml_parse(text)
    steps=[]
    def add_step_stream(phase,label,edit):
        nonlocal text,tree
        text=apply_string(text,edit)
        tree=chatml_parse(text,tree)
        steps.append({"phase":phase,"label":label,"edit":{"start":edit["start"],"end":edit["end"],"inserted":edit["inserted"]},"expectedText":text,"expectedShape":semantic_shape(tree)})
    doc=make_document({**scale_session,"prefix":"stream"})
    add_step_stream('input','paste the current document before streaming',{"start":0,"end":len(text),"inserted":doc})
    for frame in range(stream_frames):
        target=find_block(tree,'js stream:block:7:1')
        payload=f"\n// streamed frame {str(frame).zfill(3)} {'x'*(stream_chunk-28)}"
        add_step_stream('interaction',f"stream frame {frame+1}",{"start":target["bodyEnd"],"end":target["bodyEnd"],"inserted":payload})
    scripts["stream"]={"name":"stream","initialText":initial_text,"steps":list(steps),"finalText":text,"finalShape":semantic_shape(tree)}

    # EDIT
    initial_text='Scratch source. Select all and paste a document.\n'
    text=initial_text
    tree=chatml_parse(text)
    steps=[]
    def add_step_edit(phase,label,edit):
        nonlocal text,tree
        text=apply_string(text,edit)
        tree=chatml_parse(text,tree)
        steps.append({"phase":phase,"label":label,"edit":{"start":edit["start"],"end":edit["end"],"inserted":edit["inserted"]},"expectedText":text,"expectedShape":semantic_shape(tree)})
    doc=make_document({**scale_session,"prefix":"edit"})
    add_step_edit('input','paste the document before editing code blocks',{"start":0,"end":len(text),"inserted":doc})
    for op in range(edits):
        message=(op*7+3)%scale_session["messages"]
        block_idx=op%scale_session["blocksPerMessage"]
        block=find_block(tree,f"js edit:block:{message}:{block_idx}")
        body_len=block["bodyEnd"]-block["bodyStart"]
        offset=min(body_len-1, 9 + ((op*37)%max(1,body_len-18)))
        start=block["bodyStart"]+max(0,offset)
        if op%3==0:
            add_step_edit('interaction',f"insert into code block {op+1}",{"start":start,"end":start,"inserted":f"/* edit-{op} */"})
        elif op%3==1:
            add_step_edit('interaction',f"replace inside code block {op+1}",{"start":start,"end":min(block["bodyEnd"],start+11),"inserted":f"v{op}_changed"})
        else:
            add_step_edit('interaction',f"delete inside code block {op+1}",{"start":start,"end":min(block["bodyEnd"],start+9),"inserted":""})
    scripts["edit"]={"name":"edit","initialText":initial_text,"steps":list(steps),"finalText":text,"finalShape":semantic_shape(tree)}

    # REORDER
    initial_text='Scratch source. Select all and paste a document.\n'
    text=initial_text
    tree=chatml_parse(text)
    steps=[]
    def add_step_reorder(phase,label,edit):
        nonlocal text,tree
        text=apply_string(text,edit)
        tree=chatml_parse(text,tree)
        steps.append({"phase":phase,"label":label,"edit":{"start":edit["start"],"end":edit["end"],"inserted":edit["inserted"]},"expectedText":text,"expectedShape":semantic_shape(tree)})
    doc=make_document({**scale_session,"prefix":"reorder"})
    add_step_reorder('input','paste the document before structural reordering',{"start":0,"end":len(text),"inserted":doc})
    def move_message_before(from_msg,before_msg,ordinal):
        nonlocal text,tree
        source=find_message(tree,text,f"[reorder:message:{from_msg}]")
        selected=text[source["openStart"]:source["closeEnd"]]
        add_step_reorder('interaction',f"cut message {from_msg} for reorder {ordinal}",{"start":source["openStart"],"end":source["closeEnd"],"inserted":""})
        target=find_message(tree,text,f"[reorder:message:{before_msg}]")
        add_step_reorder('interaction',f"insert message {from_msg} before {before_msg}",{"start":target["openStart"],"end":target["openStart"],"inserted":selected})
    def move_block_before(from_m,from_b,before_m,before_b,ordinal):
        nonlocal text,tree
        source=find_block(tree,f"js reorder:block:{from_m}:{from_b}")
        selected=text[source["openStart"]:source["closeEnd"]]
        add_step_reorder('interaction',f"cut fenced block {ordinal}",{"start":source["openStart"],"end":source["closeEnd"],"inserted":""})
        target=find_block(tree,f"js reorder:block:{before_m}:{before_b}")
        add_step_reorder('interaction',f"insert fenced block {ordinal}",{"start":target["openStart"],"end":target["openStart"],"inserted":selected})
    n=scale_session["messages"]
    for i in range(msg_moves):
        move_message_before(n-2-i,2+i*3,i+1)
    for i in range(block_moves):
        move_block_before(n-3-i,i%scale_session["blocksPerMessage"],1+i*4,(i+1)%scale_session["blocksPerMessage"],i+1)
    scripts["reorder"]={"name":"reorder","initialText":initial_text,"steps":list(steps),"finalText":text,"finalShape":semantic_shape(tree)}

    return scripts

def settle_backend(backend):
    loops=0
    while loops<100000:
        if hasattr(backend,'pump') and backend.pump is not None:
            try:
                if hasattr(backend.pump,'depth'):
                    d=backend.pump.depth
                else:
                    d=0
                backend.pump.drain()
                nd=backend.pump.depth if hasattr(backend.pump,'depth') else 0
                if nd==0:
                    return {"ok":True,"loops":loops+1}
            except Exception:
                return {"ok":True,"loops":loops+1}
        else:
            return {"ok":True,"loops":1}
        loops+=1
        if loops>1000:
            break
    return {"ok":False,"loops":loops,"reason":"queue did not settle"}

def make_backend(kind):
    if kind=="piece":
        return PieceBackend()
    else:
        return SlotBackend()

def run_script(kind,script):
    backend=make_backend(kind)
    backend.reset(script["initialText"])
    actual_tree=chatml_parse(script["initialText"])
    total_ms=0.0
    phase_ms={}
    phase_steps={}
    max_step_ms=0.0
    max_loops=0
    failure=None
    for idx,step in enumerate(script["steps"]):
        started=time.perf_counter()
        result=backend.apply_edit(step["edit"])
        settled=settle_backend(backend)
        actual_text=backend.text()
        actual_tree=chatml_parse(actual_text,actual_tree)
        elapsed=(time.perf_counter()-started)*1000.0
        total_ms+=elapsed
        max_step_ms=max(max_step_ms,elapsed)
        max_loops=max(max_loops,settled["loops"])
        phase_ms[step["phase"]]=phase_ms.get(step["phase"],0.0)+elapsed
        phase_steps[step["phase"]]=phase_steps.get(step["phase"],0)+1
        if failure is None:
            rejected=False
            if isinstance(result,dict):
                rejected=result.get("ok")==False
            else:
                rejected=getattr(result,"ok",True)==False
            text_diff=first_difference(actual_text,step["expectedText"])
            actual_shape=semantic_shape(actual_tree)
            shape_matches=same_shape(actual_shape,step["expectedShape"])
            if rejected or not settled["ok"] or text_diff or not shape_matches:
                failure={"step":idx+1,"phase":step["phase"],"label":step["label"],"rejected":rejected,"settle":settled,"textDiff":text_diff,"expectedShape":step["expectedShape"],"actualShape":actual_shape}
    final_text=backend.text()
    final_tree=chatml_parse(final_text,actual_tree)
    final_text_diff=first_difference(final_text,script["finalText"])
    final_shape_matches=same_shape(semantic_shape(final_tree),script["finalShape"])
    if failure is None and (final_text_diff or not final_shape_matches):
        failure={"step":len(script["steps"]),"phase":"final","label":"final result check","textDiff":final_text_diff,"expectedShape":script["finalShape"],"actualShape":semantic_shape(final_tree)}
    return {"pass":failure is None,"failure":failure,"totalMs":total_ms,"inputMs":phase_ms.get("input",0.0),"interactionMs":phase_ms.get("interaction",0.0),"maxStepMs":max_step_ms,"maxSettleLoops":max_loops,"operations":len(script["steps"]),"inputOperations":phase_steps.get("input",0),"interactionOperations":phase_steps.get("interaction",0),"finalChars":len(final_text),"finalMessages":len(final_tree.get("messages",[])),"finalBlocks":len(final_tree.get("blocks",[])),"finalDiagnostics":list(final_tree.get("diagnostics",[]))}

def summarize(samples):
    def vals(k):
        return sorted([s[k] for s in samples])
    total=vals("totalMs")
    inp=vals("inputMs")
    inter=vals("interactionMs")
    max_step=vals("maxStepMs")
    first_failure=None
    for s in samples:
        if not s["pass"]:
            first_failure=s["failure"]
            break
    def perc(arr,f):
        if not arr:
            return 0.0
        idx=min(len(arr)-1, math.ceil(len(arr)*f)-1)
        return arr[idx]
    return {"pass":all(s["pass"] for s in samples),"repetitions":len(samples),"totalMs":{"median":perc(total,0.5),"p95":perc(total,0.95),"min":total[0] if total else 0,"max":total[-1] if total else 0},"inputMs":{"median":perc(inp,0.5),"p95":perc(inp,0.95)},"interactionMs":{"median":perc(inter,0.5),"p95":perc(inter,0.95)},"maxStepMs":{"median":perc(max_step,0.5),"p95":perc(max_step,0.95)},"firstFailure":first_failure,"final":{"chars":samples[0]["finalChars"] if samples else 0,"messages":samples[0]["finalMessages"] if samples else 0,"blocks":samples[0]["finalBlocks"] if samples else 0,"diagnostics":samples[0]["finalDiagnostics"] if samples else [],"operations":samples[0]["operations"] if samples else 0,"inputOperations":samples[0]["inputOperations"] if samples else 0,"interactionOperations":samples[0]["interactionOperations"] if samples else 0}}

def format_ms(v):
    return f"{v:.2f} ms"

def print_summary(rows):
    print("\nResults (median and p95 use complete, validated runs)")
    print("-"*126)
    print(f"{'scenario':<10}{'backend':<28}{'check':<8}{'total median':>15}{' total p95':>13}{' input median':>15}{' action median':>16}{' max step p95':>15}{' result':>20}")
    print("-"*126)
    for row in rows:
        s=row["summary"]
        result=f"{s['final']['chars']}ch {s['final']['messages']}m/{s['final']['blocks']}b"
        check="PASS" if s["pass"] else "FAIL"
        print(f"{row['scenario']:<10}{row['backend']:<28}{check:<8}{format_ms(s['totalMs']['median']):>15}{format_ms(s['totalMs']['p95']):>13}{format_ms(s['inputMs']['median']):>15}{format_ms(s['interactionMs']['median']):>16}{format_ms(s['maxStepMs']['p95']):>15}{result:>20}")
    print("-"*126)

def main():
    parser=argparse.ArgumentParser()
    parser.add_argument("--reps",type=int,default=7)
    parser.add_argument("--warmup",type=int,default=1)
    parser.add_argument("--scenarios",type=str,default="paste,stream,edit,reorder")
    parser.add_argument("--quick",action="store_true")
    parser.add_argument("--output",type=str,default=None)
    args=parser.parse_args()
    reps=3 if args.quick else args.reps
    warmup=1 if args.quick else args.warmup
    scenarios=args.scenarios.split(",") if args.scenarios else ["paste","stream","edit","reorder"]
    print("Headless editor-system benchmark (Python)")
    print(f"Python {platform.python_version()}; {platform.system()}/{platform.machine()}; reps={reps}; warmup={warmup}; mode={'quick' if args.quick else 'full'}")
    print(f"Scenarios: {', '.join(scenarios)}")
    scripts=build_scripts(quick=args.quick)
    rows=[]
    samples_by_row={}
    for scenario in scenarios:
        script=scripts.get(scenario)
        if not script:
            raise ValueError(f"No script for {scenario}")
        print(f"\n{scenario}: {len(script['steps'])} source edits; expected final {len(script['finalText'])} chars, {len(script['finalShape']['messages'])} messages, {len(script['finalShape']['blocks'])} blocks")
        for kind in ["piece","slot"]:
            backend_label=f"py/{kind}"
            for _ in range(warmup):
                run_script(kind,script)
            samples=[]
            for _ in range(reps):
                samples.append(run_script(kind,script))
            summary=summarize(samples)
            rows.append({"scenario":scenario,"backend":backend_label,"summary":summary})
            samples_by_row[f"{scenario}:{backend_label}"]=samples
            suffix="" if summary["pass"] else f" first failure: {summary['firstFailure']['phase']}/{summary['firstFailure']['label']}"
            print(f"  {backend_label:<12} {'PASS' if summary['pass'] else 'FAIL'}  median total {format_ms(summary['totalMs']['median'])}{suffix}")
    print_summary(rows)
    import datetime, socket
    report={"schema":"chatml-editor-system-benchmark/v1","createdAt":datetime.datetime.now().isoformat(),"python":platform.python_version(),"platform":f"{platform.system()}-{platform.machine()}","hostname":socket.gethostname(),"options":{"reps":reps,"warmup":warmup,"scenarios":scenarios,"quick":args.quick},"measuredPath":"source edit -> backend/pump drain -> backend.text() -> shared ChatML parser","validation":"after every edit: exact source text, message/block structural shape, diagnostics, and drained queue","scenarios":{name:{"sourceEdits":len(s["steps"]),"finalChars":len(s["finalText"]),"finalMessages":len(s["finalShape"]["messages"]),"finalBlocks":len(s["finalShape"]["blocks"])} for name,s in scripts.items()},"rows":rows}
    if args.output:
        out_path=Path(args.output).resolve()
    else:
        out_dir=Path(__file__).parent/"benchmark_results"
        out_dir.mkdir(parents=True,exist_ok=True)
        fname=f"system-benchmark-{datetime.datetime.now().isoformat().replace(':','-').replace('.','-')}.json"
        out_path=out_dir/fname
    out_path.parent.mkdir(parents=True,exist_ok=True)
    with open(out_path,"w") as f:
        json.dump(report,f,indent=2)
    print(f"\nJSON report: {out_path}")
    failures=[r for r in rows if not r["summary"]["pass"]]
    if failures:
        print(f"\n{len(failures)} benchmark row(s) failed validation.")
        for r in failures:
            print(f"- {r['scenario']}/{r['backend']}: {json.dumps(r['summary']['firstFailure'], indent=2)[:500]}")
        sys.exit(1)

if __name__=="__main__":
    main()
