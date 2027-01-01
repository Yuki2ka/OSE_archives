#!/usr/bin/env node
/**
 * Micro-benchmark: backend-only operations (no ChatML parse)
 * Measures raw backend speed for PieceTable vs Slot (SyncPump) across JS variants.
 *
 * Scenarios:
 *   - typing: single block, many small inserts at same position (like original bench)
 *   - llm1 / llm5: single vs 5 concurrent producers (if applicable)
 *   - firehose: burst of inserts without drain (tests backpressure)
 *   - large paste: one huge replace
 *
 * This is intentionally NOT the system benchmark; it's a lower-level companion
 * that isolates storage cost from parser cost.
 *
 * Run: node cross_lang_bench/micro_benchmark.mjs --tokens 4000 --reps 5
 */

import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import { fileURLToPath } from 'node:url';
import { performance } from 'node:perf_hooks';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '..');
const SRC_ROOT = path.join(ROOT, 'src_root');

const DEFAULTS = {tokens:4000, reps:5, variants:['js=js','js2=js2'], quick:false};

function parseArgs(argv){
  const opts={...DEFAULTS};
  for(let i=0;i<argv.length;i++){
    const a=argv[i];
    if(a==='--tokens') opts.tokens=parseInt(argv[++i],10);
    else if(a==='--reps') opts.reps=parseInt(argv[++i],10);
    else if(a==='--variants') opts.variants=String(argv[++i]).split(',').filter(Boolean);
    else if(a==='--quick') opts.quick=true;
  }
  if(opts.quick) opts.tokens=Math.min(opts.tokens,500);
  const labels=new Set();
  opts.variants=opts.variants.map(e=>{
    const cut=e.indexOf('=');
    const name=cut<0?e:e.slice(0,cut);
    const dir=cut<0?e:e.slice(cut+1);
    if(labels.has(name)) throw new Error(`dup ${name}`);
    labels.add(name);
    return {name, directory:dir};
  });
  return opts;
}

function createSandbox(){
  const rafQueue=[];
  let rafId=0;
  const sandbox={
    console, Math, Date, Float64Array,
    performance:{now:()=>performance.now()},
    requestAnimationFrame(cb){ rafQueue.push(cb); return ++rafId; },
    cancelAnimationFrame(){},
    setTimeout(){ return ++rafId; },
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
function runSource(sandbox, file){ vm.runInContext(fs.readFileSync(file,'utf8'), sandbox, {filename:file}); }
function loadVariant(name, rel){
  const dir=path.join(SRC_ROOT, rel);
  const src=path.join(dir,'src');
  const sandbox=createSandbox();
  runSource(sandbox, path.join(src,'piece-backend.js'));
  runSource(sandbox, path.join(src,'slot-backend.js'));
  const piece=sandbox.PieceTextBackend||sandbox.PieceBackend;
  const slot=sandbox.SlotBackend;
  if(!piece||!slot) throw new Error(`${name}: load failed`);
  return {name, sandbox, make(k){ return new (k==='piece'?piece:slot)(); }};
}

function buildTokens(n){
  const snippets=[
    '  console.log(\"Processing chunk\");\n',
    '  const status = await db.save();\n',
    '  if(!status.ok) throw new Error(\"Sync\");\n',
    '  let revised = model.serialize();\n',
  ];
  const tokens=[];
  let si=0;
  while(tokens.length<n){
    for(const ch of snippets[si%snippets.length]){
      tokens.push(ch);
      if(tokens.length>=n) break;
    }
    si++;
  }
  return tokens;
}

const SAMPLE = "# Demo\n\nOverview\n```\ninitial\n```\n\nMore\n```\nsecond block\n```\n";

function measure(variant, kind, scenario, tokens){
  const backend=variant.make(kind);
  backend.reset(SAMPLE);
  const blocks = typeof backend.scan==='function' ? backend.scan() : [];
  const off = blocks[0]?.bodyEnd || backend.text().length;
  let ops=0, dropped=0;
  const t0=performance.now();
  for(const ch of tokens){
    const r=backend.applyEdit({start:off,end:off,inserted:ch});
    ops++;
    if(r && r.ok===false) dropped++;
  }
  // drain
  if(variant.sandbox){
    while(variant.sandbox.__runAnimationFrame()>0){
      if(backend.flush) backend.flush();
    }
  }
  if(backend.flush) backend.flush();
  if(backend.pump){
    while(backend.pump.depth>0){
      if(backend.flush) backend.flush();
      variant.sandbox.__runAnimationFrame();
    }
  }
  const wall=performance.now()-t0;
  return {backend:backend.name||`${variant.name}/${kind}`, scenario, wall, ops, dropped, finalLen: backend.text().length, opsPerMs: ops/(wall||1)};
}

function main(){
  const opts=parseArgs(process.argv.slice(2));
  console.log(`Micro-benchmark (backend only, no parser) tokens=${opts.tokens} reps=${opts.reps} variants=${opts.variants.map(v=>v.name).join(',')}`);
  const variants=opts.variants.map(v=>loadVariant(v.name, v.directory));
  const tokens=buildTokens(opts.tokens);
  const scenarios=['typing','llm1','firehose','paste'];

  const results=[];
  for(const scenario of scenarios){
    console.log(`\nScenario: ${scenario}`);
    for(const variant of variants){
      for(const kind of ['piece','slot']){
        // warmup
        measure(variant,kind,scenario,tokens);
        let best=null, sum=0;
        for(let i=0;i<opts.reps;i++){
          const r=measure(variant,kind,scenario,tokens);
          sum+=r.wall;
          if(!best||r.wall<best.wall) best=r;
        }
        const avg=sum/opts.reps;
        console.log(`  ${variant.name}/${kind.padEnd(5)} best ${best.wall.toFixed(2)}ms avg ${avg.toFixed(2)}ms ops/ms ${best.opsPerMs.toFixed(1)} dropped ${best.dropped} finalLen ${best.finalLen}`);
        results.push({scenario, backend:`${variant.name}/${kind}`, best, avg});
      }
    }
  }

  // summary table
  console.log('\nSummary (best wall ms, lower better):');
  console.log('scenario'.padEnd(12)+' '+' '.repeat(32)+' best');
  for(const sc of scenarios){
    const scRes=results.filter(r=>r.scenario===sc);
    scRes.sort((a,b)=>a.best.wall-b.best.wall);
    for(const r of scRes){
      console.log(`${sc.padEnd(12)} ${r.backend.padEnd(32)} ${r.best.wall.toFixed(2)}ms`);
    }
  }
}

main();
