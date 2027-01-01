#!/usr/bin/env node
/**
 * run_all.mjs - orchestrates all benchmarks (js, py, rust) and aggregates results
 *
 * Steps:
 *  1. Run js_bench/system-benchmark.mjs (reference)
 *  2. Run cross_lang_bench/system_benchmark.py (python)
 *  3. Run cross_lang_bench/cross_lang_benchmark.mjs (which includes py bridge for direct comparison)
 *  4. Try cargo run for rust if cargo available
 *  5. Call compare_results.py to show unified table
 *
 * Usage:
 *   node cross_lang_bench/run_all.mjs --quick
 *   node cross_lang_bench/run_all.mjs --reps 5 --warmup 1
 */

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '..');

function run(cmd, args, opts={}){
  return new Promise((resolve,reject)=>{
    console.log(`\n$ ${cmd} ${args.join(' ')}`);
    const proc = spawn(cmd, args, {stdio:'inherit', cwd: opts.cwd || ROOT});
    proc.on('close', code=>{
      if(code!==0 && !opts.allowFailure){
        reject(new Error(`${cmd} exited ${code}`));
      } else {
        resolve(code);
      }
    });
    proc.on('error', reject);
  });
}

async function main(){
  const args = process.argv.slice(2);
  const quick = args.includes('--quick');
  const repsArg = args.includes('--reps') ? args[args.indexOf('--reps')+1] : null;
  const reps = repsArg ? parseInt(repsArg,10) : (quick?3:7);
  const warmup = quick?1:1;

  console.log('=== Cross-lang benchmark orchestrator ===');
  console.log(`Mode: ${quick?'quick':'full'} reps=${reps} warmup=${warmup}`);

  // 1. JS reference benchmark (existing)
  const jsBenchPath = path.join(ROOT, 'src_root', 'js_bench', 'system-benchmark.mjs');
  const jsBenchExists = fs.existsSync(jsBenchPath);
  if(jsBenchExists){
    try{
      await run('node', [jsBenchPath, '--reps', String(reps), '--warmup', String(warmup), ...(quick?['--quick']:[])], {allowFailure:true});
    } catch(e){ console.error('JS benchmark failed', e.message); }
  } else {
    // try alternative path js_bench/system-benchmark.mjs in cross_lang_bench folder? fallback to our own cross_lang_benchmark.mjs js-only
    const alt = path.join(HERE, 'cross_lang_benchmark.mjs');
    if(fs.existsSync(alt)){
      await run('node', [alt, '--reps', String(reps), '--warmup', String(warmup), '--variants', 'js=js,js2=js2', ...(quick?['--quick']:[])], {allowFailure:true});
    }
  }

  // 2. Python standalone system benchmark
  const pyBench = path.join(HERE, 'system_benchmark.py');
  if(fs.existsSync(pyBench)){
    try{
      await run('python3', [pyBench, '--reps', String(reps), '--warmup', String(warmup), ...(quick?['--quick']:[])], {allowFailure:true});
    } catch(e){ console.error('Python benchmark failed', e.message); }
  }

  // 3. Cross-lang benchmark (JS + Python bridge)
  const crossBench = path.join(HERE, 'cross_lang_benchmark.mjs');
  if(fs.existsSync(crossBench)){
    try{
      await run('node', [crossBench, '--reps', String(reps), '--warmup', String(warmup), '--variants', 'js=js,js2=js2,py=py', ...(quick?['--quick']:[])], {allowFailure:true});
    } catch(e){ console.error('Cross-lang benchmark failed', e.message); }
  }

  // 4. Rust benchmark (if cargo available)
  try{
    await run('cargo', ['--version'], {allowFailure:false});
    // cargo exists
    console.log('\nCargo found, attempting Rust benchmarks...');
    const rustDir = path.join(ROOT, 'src_root', 'rust');
    if(fs.existsSync(rustDir)){
      try{
        await run('cargo', ['run', '-p', 'singletext-core', '--bin', 'system_benchmark_v2', '--', '--reps', String(reps), '--warmup', String(warmup), ...(quick?['--quick']:[])], {cwd: rustDir, allowFailure:true});
      } catch(e){
        console.log('system_benchmark_v2 not found, trying benchmark binary...');
        try{
          await run('cargo', ['run', '-p', 'singletext-core', '--bin', 'benchmark', '--', '--all'], {cwd: rustDir, allowFailure:true});
        } catch(e2){ console.error('Rust benchmark failed', e2.message); }
      }
    }
  } catch(e){
    console.log('\nCargo not available, skipping Rust benchmarks (you can still run them where cargo is installed)');
  }

  // 5. Aggregate comparison
  const comparePy = path.join(HERE, 'compare_results.py');
  if(fs.existsSync(comparePy)){
    try{
      await run('python3', [comparePy], {allowFailure:true});
    } catch(e){ console.error('Compare failed', e.message); }
  }

  console.log('\n=== All benchmarks completed ===');
  console.log('Check JSON reports in:');
  console.log('  - src_root/js_bench/benchmark_results/ or js_bench/results/');
  console.log('  - cross_lang_bench/benchmark_results/');
  console.log('  - src_root/rust/benchmark_results/ or rust/benchmark_results/');
}

main().catch(e=>{ console.error(e); process.exitCode=1; });
