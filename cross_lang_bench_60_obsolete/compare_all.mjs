#!/usr/bin/env node
/**
 * compare_all.mjs - Node version of compare_results.py
 * Finds latest benchmark JSONs from js_bench, py, rust, cross_lang and prints unified table.
 */

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '..');
const SRC_ROOT = path.join(ROOT, 'src_root');

function findLatest(dir, pattern=/\.json$/){
  if(!fs.existsSync(dir)) return null;
  const files = [];
  function walk(d){
    for(const ent of fs.readdirSync(d, {withFileTypes:true})){
      const p = path.join(d, ent.name);
      if(ent.isDirectory()) walk(p);
      else if(pattern.test(ent.name)) files.push(p);
    }
  }
  try{ walk(dir); } catch{}
  if(!files.length) return null;
  files.sort((a,b)=>fs.statSync(b).mtimeMs - fs.statSync(a).mtimeMs);
  return files[0];
}

function loadJson(p){
  try{ return JSON.parse(fs.readFileSync(p,'utf8')); } catch(e){ console.error(`Failed load ${p}: ${e.message}`); return null; }
}

function extractRows(data){
  const rows=[];
  if(!data) return rows;
  if(data.rows){
    for(const r of data.rows){
      const summary=r.summary||{};
      rows.push({
        scenario:r.scenario,
        backend:r.backend,
        pass: summary.pass!==false,
        total_median: summary.totalMs?.median||0,
        total_p95: summary.totalMs?.p95||0,
        input_median: summary.inputMs?.median||0,
        inter_median: summary.interactionMs?.median||0,
        max_step_p95: summary.maxStepMs?.p95||0,
        final_chars: summary.final?.chars||0,
        final_messages: summary.final?.messages||0,
        final_blocks: summary.final?.blocks||0,
      });
    }
  } else if(data.backend_results){
    for(const r of data.backend_results){
      rows.push({
        scenario:r.scenario,
        backend:r.backend,
        pass:true,
        total_median:r.wall_ms||0,
        total_p95:r.wall_ms||0,
        input_median:0,
        inter_median:0,
        max_step_p95:0,
        final_chars:r.final_len||0,
        final_messages:0,
        final_blocks:0,
      });
    }
  }
  return rows;
}

function main(){
  const search = [
    {lang:'js', dirs:[
      path.join(SRC_ROOT,'js_bench','benchmark_results'),
      path.join(SRC_ROOT,'js_bench','results'),
      path.join(HERE,'benchmark_results'),
      path.join(ROOT,'js_bench','results'),
      path.join(HERE,'..','js_bench','4','results'),
    ]},
    {lang:'cross', dirs:[path.join(HERE,'benchmark_results')]},
    {lang:'py', dirs:[path.join(HERE,'benchmark_results'), path.join(SRC_ROOT,'py','benchmark_results'), path.join(ROOT,'py','benchmark_results')]},
    {lang:'rust', dirs:[path.join(SRC_ROOT,'rust','benchmark_results'), path.join(ROOT,'rust','benchmark_results')]},
  ];

  const allRows=[];
  const found=[];

  for(const {lang,dirs} of search){
    for(const d of dirs){
      const latest = findLatest(d, /system-benchmark|benchmark_.*\.json|cross-lang.*\.json/);
      if(!latest) continue;
      const data = loadJson(latest);
      const rows = extractRows(data);
      if(rows.length){
        console.log(`Found ${lang}: ${latest} (${rows.length} rows)`);
        found.push({lang, path:latest});
        allRows.push(...rows);
        break;
      }
    }
  }

  if(!allRows.length){
    console.log('No benchmark JSONs found. Run:');
    console.log('  node src_root/js_bench/system-benchmark.mjs');
    console.log('  python cross_lang_bench/system_benchmark.py --quick');
    console.log('  node cross_lang_bench/cross_lang_benchmark.mjs --quick');
    return;
  }

  console.log('\n'+'='.repeat(140));
  console.log('UNIFIED CROSS-LANGUAGE BENCHMARK COMPARISON');
  found.forEach(f=>console.log(`  ${f.lang}: ${f.path}`));
  console.log('='.repeat(140));

  const scenarios = [...new Set(allRows.map(r=>r.scenario))].sort();
  console.log('\nGrouped by scenario:');
  console.log('-'.repeat(140));
  console.log(`${'scenario'.padEnd(10)} ${'backend'.padEnd(32)} ${'check'.padEnd(6)} ${'total median'.padStart(14)} ${'p95'.padStart(10)} ${'input med'.padStart(12)} ${'action med'.padStart(12)} ${'max step p95'.padStart(14)} ${'result'.padStart(18)}`);
  console.log('-'.repeat(140));
  for(const sc of scenarios){
    const scRows = allRows.filter(r=>r.scenario===sc).sort((a,b)=>a.backend.localeCompare(b.backend));
    for(const r of scRows){
      const result = `${r.final_chars}ch ${r.final_messages}m/${r.final_blocks}b`;
      console.log(`${r.scenario.padEnd(10)} ${r.backend.padEnd(32)} ${(r.pass?'PASS':'FAIL').padEnd(6)} ${r.total_median.toFixed(2).padStart(10)}ms ${r.total_p95.toFixed(2).padStart(6)}ms ${r.input_median.toFixed(2).padStart(8)}ms ${r.inter_median.toFixed(2).padStart(8)}ms ${r.max_step_p95.toFixed(2).padStart(10)}ms ${result.padStart(18)}`);
    }
    console.log('');
  }

  // averages
  console.log('Averages per backend (total median across scenarios):');
  const backendTotals={};
  for(const r of allRows){
    if(!backendTotals[r.backend]) backendTotals[r.backend]=[];
    backendTotals[r.backend].push(r.total_median);
  }
  for(const [backend, vals] of Object.entries(backendTotals).sort()){
    const avg = vals.reduce((a,b)=>a+b,0)/vals.length;
    console.log(`  ${backend.padEnd(32)} avg=${avg.toFixed(2)}ms median=${vals.sort((a,b)=>a-b)[Math.floor(vals.length/2)].toFixed(2)}ms n=${vals.length}`);
  }

  // relative vs js/piece
  let refKey = Object.keys(backendTotals).find(k=>k.toLowerCase().includes('js/piece')) || Object.keys(backendTotals).find(k=>k.toLowerCase().includes('js')&&k.toLowerCase().includes('piece')) || Object.keys(backendTotals)[0];
  if(refKey){
    const refVals = backendTotals[refKey];
    const refMed = refVals.sort((a,b)=>a-b)[Math.floor(refVals.length/2)];
    console.log(`\nRelative vs reference ${refKey} (median ${refMed.toFixed(2)}ms):`);
    for(const [backend, vals] of Object.entries(backendTotals).sort()){
      if(backend===refKey) continue;
      const med = vals.sort((a,b)=>a-b)[Math.floor(vals.length/2)];
      const ratio = med / refMed;
      console.log(`  ${backend.padEnd(32)} ${med.toFixed(2)}ms ${ratio.toFixed(2)}x ${med<refMed?'faster':'slower'}`);
    }
  }

  const fails = allRows.filter(r=>!r.pass);
  if(fails.length){
    console.log(`\n⚠️  ${fails.length} FAILURES:`);
    fails.forEach(r=>console.log(`  - ${r.scenario}/${r.backend}`));
  } else {
    console.log('\n✅ All PASS');
  }
}

main();
