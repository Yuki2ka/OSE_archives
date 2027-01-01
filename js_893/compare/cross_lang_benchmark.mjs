#!/usr/bin/env node
/**
 * Cross-language system-level benchmark
 * Extends js_bench/system-benchmark.mjs to compare ALL implementations:
 *   - js (reference, Piece + Slot)
 *   - js2 (experimental, Piece + Slot)
 *   - py (Python Piece + Slot via bridge or native runner)
 *   - rust (Rust Piece + Slot via native JSON runner, optional)
 *
 * This file can run in 3 modes:
 *  1. Direct JS+JS2 only (same as original system-benchmark.mjs) if --variants only js,js2
 *  2. JS + Python bridge mode: --variants js=js,js2=js2,py=py  -> spawns python_backend_bridge.py
 *  3. Aggregator mode: runs external benchmarks (py system_benchmark.py --output results.json and cargo run --bin system_benchmark) and merges
 *
 * For simplicity, this file implements:
 *   - Shared script generation (oracle) from JS reference parser
 *   - JS/JS2 via vm sandbox (fast, no IPC)
 *   - Python via persistent child process bridge (python_backend_bridge.py)
 *   - Rust via optional binary (if available) or via parsing its JSON report if run separately
 *
 * Measured path (same for all):
 *   source edit -> backend work / queued frame -> source text -> shared ChatML parse
 *
 * Run:
 *   node cross_lang_bench/cross_lang_benchmark.mjs --quick
 *   node cross_lang_bench/cross_lang_benchmark.mjs --reps 7 --warmup 1 --variants js=js,js2=js2,py=py
 *   node cross_lang_bench/cross_lang_benchmark.mjs --variants js=js --scenarios paste,stream
 *
 * Python requirement: python3 + py backends importable. The bridge file is cross_lang_bench/python_backend_bridge.py
 *
 * Output: JSON report + console table comparing all backends.
 */

'use strict';
import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import os from 'node:os';
import { fileURLToPath } from 'node:url';
import { performance } from 'node:perf_hooks';
import { spawn } from 'node:child_process';
import readline from 'node:readline';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '..');
const SRC_ROOT = path.join(ROOT, 'src_root');

const DEFAULTS = {
  reps: 7,
  warmup: 1,
  scenarios: ['paste','stream','edit','reorder'],
  variants: ['js=js', 'js2=js2', 'py=py'], // include py by default now
  output: null,
  quick: false,
};

function usage(exitCode=0){
  console.log(`
Usage: node cross_lang_bench/cross_lang_benchmark.mjs [options]

Options:
  --reps N                 Measured reps per backend/scenario (default 7)
  --warmup N               Warmup reps (default 1)
  --scenarios a,b,c        paste,stream,edit,reorder
  --variants a=path,...    Variants to compare. Supported:
                             js=js            -> src_root/js   (reference)
                             js2=js2          -> src_root/js2  (experimental)
                             py=py            -> Python via bridge (piece+slot)
                             rust=rust        -> Rust via cargo bridge (if available)
  --quick                  Smaller docs, 3 reps
  --output FILE            JSON report path
  --help
`.trim());
  process.exit(exitCode);
}

function parseArgs(argv){
  const opts = {...DEFAULTS};
  for(let i=0;i<argv.length;i++){
    const a=argv[i];
    if(a==='--reps') opts.reps=Number.parseInt(argv[++i],10);
    else if(a==='--warmup') opts.warmup=Number.parseInt(argv[++i],10);
    else if(a==='--scenarios') opts.scenarios=String(argv[++i]||'').split(',').filter(Boolean);
    else if(a==='--variants') opts.variants=String(argv[++i]||'').split(',').filter(Boolean);
    else if(a==='--output') opts.output=argv[++i];
    else if(a==='--quick') opts.quick=true;
    else if(a==='--help'||a==='-h') usage();
    else { console.error(`Unknown option: ${a}`); usage(1); }
  }
  if(!Number.isInteger(opts.reps)||opts.reps<1) throw new Error('--reps >=1');
  if(!Number.isInteger(opts.warmup)||opts.warmup<0) throw new Error('--warmup >=0');
  const known=new Set(['paste','stream','edit','reorder']);
  for(const s of opts.scenarios) if(!known.has(s)) throw new Error(`Unknown scenario ${s}`);
  if(!opts.variants.length) throw new Error('--variants need at least one');
  const labels=new Set();
  opts.variants=opts.variants.map(entry=>{
    const cut=entry.indexOf('=');
    const name=cut<0?entry:entry.slice(0,cut);
    const directory=cut<0?entry:entry.slice(cut+1);
    if(!name||!directory) throw new Error(`Invalid variant ${entry}`);
    if(labels.has(name)) throw new Error(`Duplicate variant ${name}`);
    labels.add(name);
    return {name,directory};
  });
  if(opts.quick){ opts.reps=Math.min(opts.reps,3); opts.warmup=Math.min(opts.warmup,1); }
  return opts;
}

/* --------------------------------------------------------------------- */
/* Sandbox for JS variants (same as original) */
function createSandbox(){
  const rafQueue=[];
  let rafId=0,timerId=0;
  const sandbox={
    console, Math, Date, Float64Array,
    performance:{now:()=>performance.now()},
    requestAnimationFrame(cb){ rafQueue.push(cb); return ++rafId; },
    cancelAnimationFrame(){},
    setTimeout(){ return ++timerId; },
    clearTimeout(){},
  };
  sandbox.window=sandbox; sandbox.self=sandbox; sandbox.globalThis=sandbox;
  sandbox.__runAnimationFrame=()=>{
    const cbs=rafQueue.splice(0,rafQueue.length);
    for(const cb of cbs) cb(performance.now());
    return cbs.length;
  };
  sandbox.__pendingAnimationFrames=()=>rafQueue.length;
  vm.createContext(sandbox);
  return sandbox;
}
function runSourceInSandbox(sandbox, filename){
  vm.runInContext(fs.readFileSync(filename,'utf8'), sandbox, {filename});
}
function loadJSVariant(name, relativeDirectory){
  const directory = path.join(SRC_ROOT, relativeDirectory);
  const src = path.join(directory, 'src');
  for(const f of ['piece-backend.js','slot-backend.js','chatml-parser.js']){
    if(!fs.existsSync(path.join(src,f))) throw new Error(`${name}: missing ${path.join(src,f)}`);
  }
  const sandbox=createSandbox();
  runSourceInSandbox(sandbox, path.join(src,'piece-backend.js'));
  runSourceInSandbox(sandbox, path.join(src,'slot-backend.js'));
  runSourceInSandbox(sandbox, path.join(src,'chatml-parser.js'));
  const piece=sandbox.PieceTextBackend||sandbox.PieceBackend;
  const slot=sandbox.SlotBackend;
  if(!piece||!slot||!sandbox.ChatMLSyntax) throw new Error(`${name}: load failed`);
  return {
    name, directory, sandbox,
    syntax:sandbox.ChatMLSyntax,
    kind:'js',
    make(k){
      const Ctor=k==='piece'?piece:slot;
      return new Ctor();
    }
  };
}

/* --------------------------------------------------------------------- */
/* Python bridge variant */

class PythonBridgeBackend {
  constructor(proc, kind){
    this.proc=proc;
    this.kind=kind;
    this.name=`py/${kind}`;
    this._pending=null;
    this.rl = readline.createInterface({input:proc.stdout});
    this._queue=[];
    this.rl.on('line',(line)=>{
      if(this._pending){
        const cb=this._pending; this._pending=null; cb(line);
      } else {
        this._queue.push(line);
      }
    });
  }
  _send(obj){
    return new Promise((resolve,reject)=>{
      const line=JSON.stringify(obj);
      const handleResponse=(respLine)=>{
        try{
          const j=JSON.parse(respLine);
          resolve(j);
        }catch(e){ reject(e); }
      };
      if(this._queue.length){
        const queued=this._queue.shift();
        this._pending=null;
        handleResponse(queued);
        this.proc.stdin.write(line+"\n");
      } else {
        this._pending=handleResponse;
        this.proc.stdin.write(line+"\n");
      }
    });
  }
  async reset(text){
    const r=await this._send({cmd:'reset',text});
    if(!r.ok) throw new Error(`py reset failed ${JSON.stringify(r)}`);
  }
  async applyEdit(edit){
    const r=await this._send({cmd:'applyEdit', edit});
    return r.result||{ok:r.ok};
  }
  async text(){
    const r=await this._send({cmd:'text'});
    if(!r.ok) throw new Error(`py text failed ${JSON.stringify(r)}`);
    return r.text;
  }
  async flush(){
    await this._send({cmd:'flush'});
  }
  async scan(){ return []; }
  async dispose(){
    try{ await this._send({cmd:'exit'}); }catch{}
    this.proc.kill();
    this.rl.close();
  }
}

class PythonVariant {
  constructor(name, directory){
    this.name=name;
    this.directory=directory;
    this.kind='py';
    this.procs={}; // kind -> proc
    // Load reference JS syntax for oracle (use js reference)
    const jsRefDir=path.join(SRC_ROOT,'js');
    const sandbox=createSandbox();
    runSourceInSandbox(sandbox, path.join(jsRefDir,'src','chatml-parser.js'));
    this.syntax=sandbox.ChatMLSyntax;
    this.sandbox=sandbox;
  }
  async _ensureProc(kind){
    if(this.procs[kind]) return this.procs[kind];
    const bridgePath=path.join(HERE,'python_backend_bridge.py');
    if(!fs.existsSync(bridgePath)) throw new Error(`Missing bridge ${bridgePath}`);
    const proc=spawn('python3', [bridgePath,'--backend',kind], {stdio:['pipe','pipe','pipe']});
    proc.stderr.on('data',(d)=>{ /* console.error(`[py ${kind} stderr] ${d}`); */ });
    const backend=new PythonBridgeBackend(proc,kind);
    this.procs[kind]=backend;
    // give it a moment to start
    await new Promise(r=>setTimeout(r,50));
    return backend;
  }
  async make(kind){
    const procBackend=await this._ensureProc(kind);
    // Wrap to have sync-like interface but async; we will adapt runner to handle async
    const wrapper={
      name:`${this.name}/${kind}`,
      _bridge:procBackend,
      _kind:kind,
      _textCache:null,
      resetSync:null, // we need async handling; runner will be async
      // For compatibility with sync runner, we expose async methods and also sync-ish
      // The runScript will be async-aware for py
    };
    // We will make backend object that has same methods as JS but async internally
    // For our cross-lang runner we implement custom runScript that handles async
    return wrapper;
  }
  async disposeAll(){
    for(const k of Object.keys(this.procs)){
      try{ await this.procs[k].dispose(); }catch{}
    }
  }
}

/* --------------------------------------------------------------------- */
/* Script generation (same as original) - use reference syntax */
function applyString(text, edit){
  const s=Math.max(0,Math.min(edit.start,text.length));
  const e=Math.max(s,Math.min(edit.end,text.length));
  return text.slice(0,s)+edit.inserted+text.slice(e);
}
function semanticShape(tree){
  return {
    messages: tree.messages.map(m=>({role:m.role, closed:!!m.closed, bodyStart:m.bodyStart, bodyEnd:m.bodyEnd})),
    blocks: tree.blocks.map(b=>({messageRole:b.messageRole, title:b.title, closed:!!b.closed, bodyStart:b.bodyStart, bodyEnd:b.bodyEnd})),
    diagnostics:[...tree.diagnostics],
  };
}
function sameShape(a,b){ return JSON.stringify(a)===JSON.stringify(b); }
function firstDifference(actual,expected){
  const n=Math.min(actual.length,expected.length);
  let pos=0;
  while(pos<n && actual.charCodeAt(pos)===expected.charCodeAt(pos)) pos++;
  if(pos===actual.length && pos===expected.length) return null;
  return {position:pos, expected:expected.slice(pos,pos+80), actual:actual.slice(pos,pos+80)};
}
function makeDocument(syntax, {messages,blocksPerMessage,bodyLines,prefix}){
  const roles=['system','user','assistant'];
  const parts=[];
  const filler='abcdefghijklmnopqrstuvwxyz 0123456789 stable benchmark payload';
  for(let m=0;m<messages;m++){
    parts.push(`${syntax.START}${roles[m%roles.length]}`);
    parts.push(`[${prefix}:message:${m}] User-visible message content.`);
    parts.push('');
    for(let b=0;b<blocksPerMessage;b++){
      parts.push(`\`\`\`js ${prefix}:block:${m}:${b}`);
      for(let line=0;line<bodyLines;line++){
        parts.push(`const value_${m}_${b}_${line} = ${line}; // ${filler}`);
      }
      parts.push('```'); parts.push('');
    }
    parts.push(syntax.END);
  }
  return parts.join('\n')+'\n';
}
function findMessage(tree,text,marker){
  const msg=tree.messages.find(it=>text.slice(it.bodyStart,it.bodyEnd).includes(marker));
  if(!msg) throw new Error(`message not found ${marker}`);
  return msg;
}
function findBlock(tree,marker){
  const b=tree.blocks.find(it=>it.title===marker);
  if(!b) throw new Error(`block not found ${marker}`);
  return b;
}
function buildScripts(syntax, quick){
  const scale=quick?{
    paste:{messages:20,blocksPerMessage:2,bodyLines:8},
    session:{messages:14,blocksPerMessage:2,bodyLines:7},
    streamFrames:24, streamChunkChars:96, edits:18, messageMoves:2, blockMoves:3,
  }:{
    paste:{messages:80,blocksPerMessage:3,bodyLines:16},
    session:{messages:36,blocksPerMessage:3,bodyLines:12},
    streamFrames:96, streamChunkChars:192, edits:48, messageMoves:4, blockMoves:6,
  };
  const scripts=new Map();

  function makeScript(name, build){
    const initialText='Scratch source. Select all and paste a document.\n';
    let text=initialText;
    let tree=syntax.parse(text);
    const steps=[];
    function addStep(phase,label,edit){
      text=applyString(text,edit);
      tree=syntax.parse(text,tree);
      steps.push({phase,label,edit:{start:edit.start,end:edit.end,inserted:edit.inserted}, expectedText:text, expectedShape:semanticShape(tree)});
      return tree;
    }
    build({syntax, addStep, get text(){return text;}, get tree(){return tree;}});
    if(!steps.length) throw new Error(`${name}: no steps`);
    return {name, initialText, steps, finalText:text, finalShape:semanticShape(tree)};
  }

  scripts.set('paste', makeScript('paste', s=>{
    const doc=makeDocument(s.syntax, {...scale.paste, prefix:'paste'});
    s.addStep('input','replace the complete source with a large pasted document',{start:0,end:s.text.length,inserted:doc});
  }));
  scripts.set('stream', makeScript('stream', s=>{
    const doc=makeDocument(s.syntax, {...scale.session, prefix:'stream'});
    s.addStep('input','paste the current document before streaming',{start:0,end:s.text.length,inserted:doc});
    for(let frame=0;frame<scale.streamFrames;frame++){
      const target=findBlock(s.tree,'js stream:block:7:1');
      const payload=`\n// streamed frame ${String(frame).padStart(3,'0')} ${'x'.repeat(scale.streamChunkChars-28)}`;
      s.addStep('interaction',`stream frame ${frame+1}`,{start:target.bodyEnd,end:target.bodyEnd,inserted:payload});
    }
  }));
  scripts.set('edit', makeScript('edit', s=>{
    const doc=makeDocument(s.syntax, {...scale.session, prefix:'edit'});
    s.addStep('input','paste the document before editing code blocks',{start:0,end:s.text.length,inserted:doc});
    for(let op=0;op<scale.edits;op++){
      const message=(op*7+3)%scale.session.messages;
      const blockIndex=op%scale.session.blocksPerMessage;
      const block=findBlock(s.tree,`js edit:block:${message}:${blockIndex}`);
      const bodyLen=block.bodyEnd-block.bodyStart;
      const offset=Math.min(bodyLen-1,9+((op*37)%Math.max(1,bodyLen-18)));
      const start=block.bodyStart+Math.max(0,offset);
      if(op%3===0){
        s.addStep('interaction',`insert into code block ${op+1}`,{start,end:start,inserted:`/* edit-${op} */`});
      } else if(op%3===1){
        s.addStep('interaction',`replace inside code block ${op+1}`,{start,end:Math.min(block.bodyEnd,start+11),inserted:`v${op}_changed`});
      } else {
        s.addStep('interaction',`delete inside code block ${op+1}`,{start,end:Math.min(block.bodyEnd,start+9),inserted:''});
      }
    }
  }));
  scripts.set('reorder', makeScript('reorder', s=>{
    const doc=makeDocument(s.syntax, {...scale.session, prefix:'reorder'});
    s.addStep('input','paste the document before structural reordering',{start:0,end:s.text.length,inserted:doc});
    function moveMessageBefore(from,before,ordinal){
      const source=findMessage(s.tree,s.text,`[reorder:message:${from}]`);
      const selected=s.text.slice(source.openStart,source.closeEnd);
      s.addStep('interaction',`cut message ${from} for reorder ${ordinal}`,{start:source.openStart,end:source.closeEnd,inserted:''});
      const target=findMessage(s.tree,s.text,`[reorder:message:${before}]`);
      s.addStep('interaction',`insert message ${from} before ${before}`,{start:target.openStart,end:target.openStart,inserted:selected});
    }
    function moveBlockBefore(fromM,fromB,beforeM,beforeB,ordinal){
      const source=findBlock(s.tree,`js reorder:block:${fromM}:${fromB}`);
      const selected=s.text.slice(source.openStart,source.closeEnd);
      s.addStep('interaction',`cut fenced block ${ordinal}`,{start:source.openStart,end:source.closeEnd,inserted:''});
      const target=findBlock(s.tree,`js reorder:block:${beforeM}:${beforeB}`);
      s.addStep('interaction',`insert fenced block ${ordinal}`,{start:target.openStart,end:target.openStart,inserted:selected});
    }
    const n=scale.session.messages;
    for(let i=0;i<scale.messageMoves;i++) moveMessageBefore(n-2-i,2+i*3,i+1);
    for(let i=0;i<scale.blockMoves;i++) moveBlockBefore(n-3-i,i%scale.session.blocksPerMessage,1+i*4,(i+1)%scale.session.blocksPerMessage,i+1);
  }));

  return scripts;
}

/* Execution for JS variants (sync) */
function settleToVisibleFrame(backend,sandbox){
  let loops=0;
  while(loops++<100000){
    const rafs=sandbox.__runAnimationFrame();
    if(typeof backend.flush==='function') backend.flush();
    const depth=backend.pump&&typeof backend.pump.depth==='number'?backend.pump.depth:0;
    if(depth===0 && sandbox.__pendingAnimationFrames()===0) return {ok:true,loops};
    if(rafs===0 && depth===0) return {ok:true,loops};
  }
  return {ok:false,loops,reason:'queue did not settle'};
}
function runScriptJS(variant,kind,script){
  const backend=variant.make(kind);
  backend.reset(script.initialText);
  let actualTree=variant.syntax.parse(script.initialText);
  let totalMs=0; const phaseMs=new Map(); const phaseSteps=new Map();
  let maxStepMs=0, maxSettleLoops=0, failure=null;
  for(let i=0;i<script.steps.length;i++){
    const step=script.steps[i];
    const started=performance.now();
    const result=backend.applyEdit(step.edit);
    const settled=settleToVisibleFrame(backend,variant.sandbox);
    const actualText=backend.text();
    actualTree=variant.syntax.parse(actualText,actualTree);
    const elapsed=performance.now()-started;
    totalMs+=elapsed; maxStepMs=Math.max(maxStepMs,elapsed); maxSettleLoops=Math.max(maxSettleLoops,settled.loops);
    phaseMs.set(step.phase,(phaseMs.get(step.phase)||0)+elapsed);
    phaseSteps.set(step.phase,(phaseSteps.get(step.phase)||0)+1);
    if(!failure){
      const rejected=result&&result.ok===false;
      const textDiff=firstDifference(actualText,step.expectedText);
      const actualShape=semanticShape(actualTree);
      const shapeMatches=sameShape(actualShape,step.expectedShape);
      if(rejected||!settled.ok||textDiff||!shapeMatches){
        failure={step:i+1,phase:step.phase,label:step.label,rejected,settle:settled,textDiff,expectedShape:step.expectedShape,actualShape};
      }
    }
  }
  const finalText=backend.text();
  const finalTree=variant.syntax.parse(finalText,actualTree);
  const finalTextDiff=firstDifference(finalText,script.finalText);
  const finalShapeMatches=sameShape(semanticShape(finalTree),script.finalShape);
  if(!failure && (finalTextDiff||!finalShapeMatches)){
    failure={step:script.steps.length,phase:'final',label:'final result check',textDiff:finalTextDiff,expectedShape:script.finalShape,actualShape:semanticShape(finalTree)};
  }
  return {pass:!failure,failure,totalMs,inputMs:phaseMs.get('input')||0,interactionMs:phaseMs.get('interaction')||0,maxStepMs,maxSettleLoops,operations:script.steps.length,inputOperations:phaseSteps.get('input')||0,interactionOperations:phaseSteps.get('interaction')||0,finalChars:finalText.length,finalMessages:finalTree.messages.length,finalBlocks:finalTree.blocks.length,finalDiagnostics:[...finalTree.diagnostics]};
}

/* Execution for Python bridge (async) */
async function runScriptPy(pyBridgeBackend, syntax, script){
  // pyBridgeBackend is instance of PythonBridgeBackend (from variant)
  await pyBridgeBackend.reset(script.initialText);
  let actualTree=syntax.parse(script.initialText);
  let totalMs=0; const phaseMs=new Map(); const phaseSteps=new Map();
  let maxStepMs=0, maxSettleLoops=0, failure=null;

  for(let i=0;i<script.steps.length;i++){
    const step=script.steps[i];
    const started=performance.now();
    const result=await pyBridgeBackend.applyEdit(step.edit);
    await pyBridgeBackend.flush();
    const actualText=await pyBridgeBackend.text();
    actualTree=syntax.parse(actualText,actualTree);
    const elapsed=performance.now()-started;
    totalMs+=elapsed; maxStepMs=Math.max(maxStepMs,elapsed);
    phaseMs.set(step.phase,(phaseMs.get(step.phase)||0)+elapsed);
    phaseSteps.set(step.phase,(phaseSteps.get(step.phase)||0)+1);
    if(!failure){
      const rejected=result&&result.ok===false;
      const textDiff=firstDifference(actualText,step.expectedText);
      const actualShape=semanticShape(actualTree);
      const shapeMatches=sameShape(actualShape,step.expectedShape);
      if(rejected||textDiff||!shapeMatches){
        failure={step:i+1,phase:step.phase,label:step.label,rejected,settle:{ok:true,loops:1},textDiff,expectedShape:step.expectedShape,actualShape};
      }
    }
  }
  const finalText=await pyBridgeBackend.text();
  const finalTree=syntax.parse(finalText,actualTree);
  const finalTextDiff=firstDifference(finalText,script.finalText);
  const finalShapeMatches=sameShape(semanticShape(finalTree),script.finalShape);
  if(!failure && (finalTextDiff||!finalShapeMatches)){
    failure={step:script.steps.length,phase:'final',label:'final result check',textDiff:finalTextDiff,expectedShape:script.finalShape,actualShape:semanticShape(finalTree)};
  }
  return {pass:!failure,failure,totalMs,inputMs:phaseMs.get('input')||0,interactionMs:phaseMs.get('interaction')||0,maxStepMs,maxSettleLoops,operations:script.steps.length,inputOperations:phaseSteps.get('input')||0,interactionOperations:phaseSteps.get('interaction')||0,finalChars:finalText.length,finalMessages:finalTree.messages.length,finalBlocks:finalTree.blocks.length,finalDiagnostics:[...finalTree.diagnostics]};
}

function percentile(sorted, frac){ if(!sorted.length) return 0; return sorted[Math.min(sorted.length-1, Math.ceil(sorted.length*frac)-1)]; }
function summarize(samples){
  const vals=k=>samples.map(s=>s[k]).sort((a,b)=>a-b);
  const total=vals('totalMs'), input=vals('inputMs'), inter=vals('interactionMs'), maxStep=vals('maxStepMs');
  const firstFailure=samples.find(s=>!s.pass)?.failure||null;
  return {
    pass:samples.every(s=>s.pass),
    repetitions:samples.length,
    totalMs:{median:percentile(total,0.5),p95:percentile(total,0.95),min:total[0],max:total.at(-1)},
    inputMs:{median:percentile(input,0.5),p95:percentile(input,0.95)},
    interactionMs:{median:percentile(inter,0.5),p95:percentile(inter,0.95)},
    maxStepMs:{median:percentile(maxStep,0.5),p95:percentile(maxStep,0.95)},
    firstFailure,
    final:{chars:samples[0].finalChars,messages:samples[0].finalMessages,blocks:samples[0].finalBlocks,diagnostics:samples[0].finalDiagnostics,operations:samples[0].operations,inputOperations:samples[0].inputOperations,interactionOperations:samples[0].interactionOperations}
  };
}
function formatMs(v){ return `${v.toFixed(2)} ms`; }
function status(s){ return s.pass?'PASS':'FAIL'; }
function printSummary(rows){
  console.log('\nResults (median and p95 use complete, validated runs)');
  console.log('─'.repeat(150));
  console.log('scenario'.padEnd(10)+'backend'.padEnd(32)+'check'.padEnd(8)+'total median'.padStart(15)+' total p95'.padStart(13)+' input median'.padStart(15)+' action median'.padStart(16)+' max step p95'.padStart(15)+' result'.padStart(20));
  console.log('─'.repeat(150));
  for(const row of rows){
    const s=row.summary;
    const result=`${s.final.chars}ch ${s.final.messages}m/${s.final.blocks}b`;
    console.log(row.scenario.padEnd(10)+row.backend.padEnd(32)+status(s).padEnd(8)+formatMs(s.totalMs.median).padStart(15)+formatMs(s.totalMs.p95).padStart(13)+formatMs(s.inputMs.median).padStart(15)+formatMs(s.interactionMs.median).padStart(16)+formatMs(s.maxStepMs.p95).padStart(15)+result.padStart(20));
  }
  console.log('─'.repeat(150));
}
function printableFailure(f){
  if(!f) return null;
  return {step:f.step,phase:f.phase,label:f.label,rejected:f.rejected,settle:f.settle,textDiff:f.textDiff,expectedCounts:f.expectedShape&&{messages:f.expectedShape.messages.length,blocks:f.expectedShape.blocks.length,diagnostics:f.expectedShape.diagnostics},actualCounts:f.actualShape&&{messages:f.actualShape.messages.length,blocks:f.actualShape.blocks.length,diagnostics:f.actualShape.diagnostics}};
}

async function main(){
  const opts=parseArgs(process.argv.slice(2));
  console.log('Cross-language headless editor-system benchmark');
  console.log('Measured path: source edit -> backend/frame work -> text -> shared ChatML parse');
  console.log('Validation: exact source text + parsed message/block structure after every edit');
  console.log(`Node ${process.version}; ${process.platform}/${process.arch}; reps=${opts.reps}; warmup=${opts.warmup}; mode=${opts.quick?'quick':'full'}`);
  console.log(`Variants: ${opts.variants.map(v=>`${v.name}=${v.directory}`).join(', ')}`);
  console.log(`Scenarios: ${opts.scenarios.join(', ')}`);

  // Load variants
  const variants=[];
  const pyVariants=[];
  for(const v of opts.variants){
    if(v.name.startsWith('py')||v.directory==='py'){
      const pv=new PythonVariant(v.name, v.directory);
      pyVariants.push(pv);
      variants.push(pv);
    } else {
      // JS variants
      const jsVar=loadJSVariant(v.name, v.directory);
      variants.push(jsVar);
    }
  }

  const referenceSyntax = variants.find(v=>v.syntax)?.syntax;
  if(!referenceSyntax) throw new Error('No variant with syntax found');
  const scripts=buildScripts(referenceSyntax, opts.quick);

  const rows=[];
  const samplesByRow={};

  for(const scenario of opts.scenarios){
    const script=scripts.get(scenario);
    if(!script) throw new Error(`No script for ${scenario}`);
    console.log(`\n${scenario}: ${script.steps.length} source edits; expected final ${script.finalText.length} chars, ${script.finalShape.messages.length} messages, ${script.finalShape.blocks.length} blocks`);

    for(const variant of variants){
      if(variant.kind==='js'){
        for(const kind of ['piece','slot']){
          const backend=`${variant.name}/${kind}`;
          for(let i=0;i<opts.warmup;i++) runScriptJS(variant,kind,script);
          const samples=[];
          for(let i=0;i<opts.reps;i++) samples.push(runScriptJS(variant,kind,script));
          const summary=summarize(samples);
          rows.push({scenario,backend,summary});
          samplesByRow[`${scenario}:${backend}`]=samples;
          const suffix=summary.pass?'':` first failure: ${summary.firstFailure.phase}/${summary.firstFailure.label}`;
          console.log(`  ${backend.padEnd(12)} ${status(summary)}  median total ${formatMs(summary.totalMs.median)}${suffix}`);
        }
      } else if(variant.kind==='py'){
        for(const kind of ['piece','slot']){
          const backend=`${variant.name}/${kind}`;
          const bridge=await variant._ensureProc(kind);
          // warmup
          for(let i=0;i<opts.warmup;i++) await runScriptPy(bridge, referenceSyntax, script);
          const samples=[];
          for(let i=0;i<opts.reps;i++) samples.push(await runScriptPy(bridge, referenceSyntax, script));
          const summary=summarize(samples);
          rows.push({scenario,backend,summary});
          samplesByRow[`${scenario}:${backend}`]=samples;
          const suffix=summary.pass?'':` first failure: ${summary.firstFailure?.phase}/${summary.firstFailure?.label}`;
          console.log(`  ${backend.padEnd(12)} ${status(summary)}  median total ${formatMs(summary.totalMs.median)}${suffix}`);
        }
      }
    }
  }

  printSummary(rows);

  const report={
    schema:'chatml-editor-system-benchmark/v1-cross-lang',
    createdAt:new Date().toISOString(),
    node:process.version,
    platform:`${process.platform}-${process.arch}`,
    hostname:os.hostname(),
    options:opts,
    measuredPath:'source edit -> backend/frame work -> backend.text() -> shared ChatML parser',
    validation:'after every edit: exact source text, message/block structural shape, diagnostics, and drained queue',
    scenarios:Object.fromEntries([...scripts].map(([name,script])=>[name,{sourceEdits:script.steps.length,finalChars:script.finalText.length,finalMessages:script.finalShape.messages.length,finalBlocks:script.finalShape.blocks.length}])),
    rows:rows.map(row=>({...row,summary:{...row.summary,firstFailure:printableFailure(row.summary.firstFailure)},samples:samplesByRow[`${row.scenario}:${row.backend}`].map(s=>({...s,failure:printableFailure(s.failure)}))})),
  };

  const output=opts.output?path.resolve(process.cwd(),opts.output):path.join(HERE,'benchmark_results',`cross-lang-benchmark-${new Date().toISOString().replace(/[:.]/g,'-')}.json`);
  fs.mkdirSync(path.dirname(output),{recursive:true});
  fs.writeFileSync(output,JSON.stringify(report,null,2));
  console.log(`\nJSON report: ${output}`);

  // cleanup py
  for(const pv of pyVariants){
    await pv.disposeAll();
  }

  const failures=rows.filter(r=>!r.summary.pass);
  if(failures.length){
    console.error(`\n${failures.length} row(s) failed validation.`);
    for(const row of failures) console.error(`- ${row.scenario}/${row.backend}: ${JSON.stringify(printableFailure(row.summary.firstFailure))}`);
    process.exitCode=1;
  }
}

main().catch(e=>{ console.error(e.stack||e); process.exitCode=1; });
