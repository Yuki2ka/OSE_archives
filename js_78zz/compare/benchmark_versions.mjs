#!/usr/bin/env node
/**
 * Compare js_78's string-backed Message[] store with js_88's UTF-16 gap
 * buffer, using the same backend controls and correctness checks.
 *
 *   node js_88/compare/benchmark_versions.mjs --quick
 *   node js_88/compare/benchmark_versions.mjs --tokens 4000 --reps 5
 */
import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import { fileURLToPath } from 'node:url';
import { performance } from 'node:perf_hooks';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '../..');
const SAMPLE = [
  '<|im_start|>system\n',
  'You are a concise assistant.\n\n',
  'Policy\n```text\nAnswer directly and safely.\n```\n',
  '<|im_end|>\n',
  '<|im_start|>user\n',
  'Explain how this editor works.\n\n',
  'Example\n```js\nconsole.log("One source; two projections.");\n```\n',
  '<|im_end|>\n',
].join('');
const LARGE_SAMPLE = '<|im_start|>assistant\n' + 'A long streamed response. '.repeat(2600) + '\n<|im_end|>\n';

function sandboxFor(directory) {
  const raf = [];
  const sandbox = {
    console, Math, Date, performance,
    requestAnimationFrame(fn) { raf.push(fn); return raf.length; },
    cancelAnimationFrame() {},
    setTimeout() {}, clearTimeout() {},
  };
  sandbox.window = sandbox;
  sandbox.self = sandbox;
  sandbox.globalThis = sandbox;
  sandbox.__runFrames = () => { const fns = raf.splice(0); for (const fn of fns) fn(performance.now()); return fns.length; };
  vm.createContext(sandbox);
  const src = path.join(ROOT, directory, 'src');
  const files = [
    'reference-utils.js', 'image-reference-parser.js', 'audio-reference-parser.js',
    'path-reference-parser.js', 'piece-backend.js', 'slot-backend.js',
    'chatml-parser.js', 'chat-document.js',
  ];
  for (const file of files) {
    vm.runInContext(fs.readFileSync(path.join(src, file), 'utf8'), sandbox, { filename: path.join(src, file) });
  }
  return sandbox;
}

function makeTokens(n) {
  const snippets = [
    '  console.log("Processing batch chunk...");\n',
    '  const status = await db.save();\n',
    '  if (!status.ok) throw new Error("Sync failed");\n',
    '  // stream token update inside buffer\n',
    '  let revised = model.serialize();\n',
  ];
  const out = [];
  let i = 0;
  while (out.length < n) {
    for (const ch of snippets[i++ % snippets.length]) {
      out.push(ch);
      if (out.length >= n) break;
    }
  }
  return out;
}

function percentile(values, fraction) {
  const sorted = [...values].sort((a, b) => a - b);
  return sorted[Math.min(sorted.length - 1, Math.max(0, Math.ceil(sorted.length * fraction) - 1))] || 0;
}

function messageViewAppend(text, bodyStart, bodyEnd, inserted) {
  const body = text.slice(bodyStart, bodyEnd);
  let suffix = text.slice(bodyEnd);
  if (body && !body.endsWith('\n') && !body.endsWith('\r') && suffix.startsWith('\n')) suffix = suffix.slice(1);
  const next = body + inserted;
  const separator = next && !next.endsWith('\n') && !next.endsWith('\r') ? '\n' : '';
  return text.slice(0, bodyStart) + next + separator + suffix;
}

function okOf(result) { return result?.ok !== false; }

function makeBackend(box, kind) {
  if (kind === 'message') return new box.MessageBackend();
  if (kind === 'piece') return new box.PieceBackend();
  return new box.SlotBackend();
}

function settle(backend) {
  if (backend.pump) {
    while (backend.pump.depth > 0) {
      backend.pump.scheduled = false;
      backend.pump.drain();
    }
  }
}

function runPass(box, kind, scenario, chars) {
  const backend = makeBackend(box, kind);
  const source = scenario === 'large_message_stream' ? LARGE_SAMPLE : SAMPLE;
  backend.reset(source);
  const blocks = backend.scan();
  const tree = kind === 'message' ? backend.tree() : null;
  let messageBodyStart;
  let messageBodyEnd;
  let blockBodyEnd;
  let blockId;
  let messageId;
  let directAt;
  if (kind === 'message') {
    const message = backend.messages[backend.messages.length - 1];
    messageId = message.id;
    directAt = message.contentLength == null ? message.content.length : message.contentLength;
    const parsed = tree.messages[tree.messages.length - 1];
    messageBodyStart = parsed.bodyStart;
    messageBodyEnd = parsed.bodyEnd;
    blockBodyEnd = tree.blocks.length ? tree.blocks[tree.blocks.length - 1].bodyEnd : null;
    blockId = tree.blocks.length ? tree.blocks[tree.blocks.length - 1].id : null;
  } else {
    messageBodyStart = blocks[blocks.length - 1].bodyStart;
    messageBodyEnd = blocks[blocks.length - 1].bodyEnd;
    blockBodyEnd = messageBodyEnd;
    blockId = blocks[blocks.length - 1].id;
  }

  let expected = backend.text();
  const t0 = performance.now();
  let accepted = 0;
  let rejected = 0;

  if (scenario === 'message_stream' || scenario === 'large_message_stream') {
    if (kind === 'message') {
      for (const ch of chars) {
        const r = backend.editMessageContent(messageId, directAt, directAt, ch);
        accepted += Number(okOf(r)); rejected += Number(!okOf(r)); directAt += ch.length;
      }
      expected = messageViewAppend(expected, messageBodyStart, messageBodyEnd, chars.join(''));
    } else {
      let pos = blockBodyEnd;
      for (const ch of chars) {
        const r = backend.applyEdit({ start: pos, end: pos, inserted: ch });
        accepted += Number(okOf(r)); rejected += Number(!okOf(r));
        expected = expected.slice(0, pos) + ch + expected.slice(pos); pos += ch.length;
      }
    }
  } else if (scenario === 'source_stream') {
    let pos = messageBodyEnd;
    for (const ch of chars) {
      const r = backend.applyEdit({ start: pos, end: pos, inserted: ch });
      accepted += Number(okOf(r)); rejected += Number(!okOf(r)); pos += ch.length;
    }
    expected = kind === 'message'
      ? messageViewAppend(expected, messageBodyStart, messageBodyEnd, chars.join(''))
      : expected.slice(0, messageBodyEnd) + chars.join('') + expected.slice(messageBodyEnd);
  } else if (scenario === 'block_stream') {
    if (kind === 'message') {
      let at = blockBodyEnd - messageBodyStart;
      for (const ch of chars) {
        const r = backend.editBlockBody(blockId, at, at, ch);
        accepted += Number(okOf(r)); rejected += Number(!okOf(r)); at += ch.length;
      }
    } else {
      let pos = blockBodyEnd;
      for (const ch of chars) {
        const r = backend.applyEdit({ start: pos, end: pos, inserted: ch });
        accepted += Number(okOf(r)); rejected += Number(!okOf(r)); pos += ch.length;
      }
    }
    expected = expected.slice(0, blockBodyEnd) + chars.join('') + expected.slice(blockBodyEnd);
  } else if (scenario === 'paste') {
    const parts = [];
    for (let i = 0; i < Math.max(1, Math.floor(chars.length / 8)); i++) {
      parts.push('<|im_start|>user\nSection ' + i + '\n```js\nconst value_' + i + ' = ' + i + ';\n```\n<|im_end|>\n');
    }
    const pasted = parts.join('');
    const pasteStart = performance.now();
    backend.reset(pasted);
    backend.scan();
    const wall = performance.now() - pasteStart;
    return { wall_ms: wall, ops: 1, accepted: 1, rejected: 0, final_len: backend.text().length, correct: backend.text() === pasted, stats: backend.stats || {} };
  } else {
    throw new Error(`unknown scenario ${scenario}`);
  }

  settle(backend);
  const actual = backend.text();
  return {
    wall_ms: performance.now() - t0,
    ops: chars.length, accepted, rejected,
    final_len: actual.length, correct: actual === expected,
    stats: backend.stats || {},
  };
}

function runFirehose(box, count) {
  const model = new box.SlotModel();
  const id = model.create({ kind: 'block', name: 'bench', hasNameLine: true, content: '', contentIsEmpty: true, openLine: '```', closed: true, closeLine: '```' });
  const pump = new box.SyncPump(model, { scheduler: () => {} });
  let offered = 0, rejected = 0;
  const t0 = performance.now();
  for (let i = 0; i < count; i++) {
    const good = pump.offer({ kind: 'append', slotId: id, text: 'x' });
    offered++; rejected += Number(!good);
    if (i % 700 === 699) { pump.scheduled = false; pump.drain(); }
  }
  while (pump.depth > 0) { pump.scheduled = false; pump.drain(); }
  return { wall_ms: performance.now() - t0, offered, rejected, applied: pump.stats.applied, coalesced: pump.stats.coalescedAway, peak_depth: pump.stats.peakDepth, flushes: pump.stats.flushes };
}

function main() {
  const argv = process.argv.slice(2);
  let tokens = 4000, reps = 5, output = null, quick = false;
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === '--tokens') tokens = Number(argv[++i]);
    else if (argv[i] === '--reps') reps = Number(argv[++i]);
    else if (argv[i] === '--output') output = argv[++i];
    else if (argv[i] === '--quick') quick = true;
  }
  if (quick) { tokens = Math.min(tokens, 500); reps = Math.min(reps, 3); }
  const variants = { js_78: sandboxFor('js_78'), js_88: sandboxFor('js_88') };
  const chars = makeTokens(tokens);
  const scenarios = ['message_stream', 'large_message_stream', 'source_stream', 'block_stream', 'paste'];
  const rows = [];
  console.log(`JavaScript sync benchmark: tokens=${tokens}, reps=${reps}, Node ${process.version}`);

  for (const scenario of scenarios) {
    for (const [version, box] of Object.entries(variants)) {
      const kinds = scenario === 'large_message_stream' ? ['message'] : ['message', 'piece', 'slot'];
      for (const kind of kinds) {
        runPass(box, kind, scenario, chars);
        const samples = Array.from({ length: reps }, () => runPass(box, kind, scenario, chars));
        const walls = samples.map(s => s.wall_ms);
        const row = {
          version, scenario, backend: kind,
          correct: samples.every(s => s.correct), samples,
          median_ms: percentile(walls, 0.5), p95_ms: percentile(walls, 0.95),
          min_ms: Math.min(...walls), max_ms: Math.max(...walls),
          ops: scenario === 'paste' ? 1 : tokens,
        };
        rows.push(row);
        console.log(`  ${scenario.padEnd(20)} ${version}/${kind.padEnd(7)} ${row.correct ? 'PASS' : 'FAIL'} ` +
          `median ${row.median_ms.toFixed(3).padStart(9)} ms  p95 ${row.p95_ms.toFixed(3).padStart(9)} ms`);
      }
    }
  }

  const firehose = {};
  for (const [version, box] of Object.entries(variants)) {
    runFirehose(box, tokens);
    const samples = Array.from({ length: reps }, () => runFirehose(box, tokens));
    firehose[version] = { samples, median_ms: percentile(samples.map(s => s.wall_ms), 0.5), rejected: samples[0].rejected };
    console.log(`  ${'firehose'.padEnd(20)} ${version}/slot    PASS median ${firehose[version].median_ms.toFixed(3).padStart(9)} ms rejected ${firehose[version].rejected}`);
  }

  const speedups = {};
  for (const scenario of scenarios) {
    const old = rows.find(r => r.version === 'js_78' && r.backend === 'message' && r.scenario === scenario);
    const fresh = rows.find(r => r.version === 'js_88' && r.backend === 'message' && r.scenario === scenario);
    speedups[scenario] = old.median_ms / Math.max(fresh.median_ms, 1e-12);
  }
  const report = {
    schema: 'singletext-sync-benchmark/v1',
    created_at: new Date().toISOString(),
    platform: { node: process.version, platform: process.platform, arch: process.arch },
    options: { tokens, reps, scenarios },
    measured: 'backend setup excluded; edit loop plus final pump drain included',
    rows, firehose, message_speedup_js78_over_js88: speedups,
  };
  const out = output || path.join(HERE, 'benchmark_results', `sync-${new Date().toISOString().replace(/[:.]/g, '-')}.json`);
  fs.mkdirSync(path.dirname(out), { recursive: true });
  fs.writeFileSync(out, JSON.stringify(report, null, 2));
  console.log(`\nJSON report: ${out}`);
  console.log('MessageStore speedup (js_78 / js_88; >1 means 88 is faster):');
  for (const [scenario, value] of Object.entries(speedups)) console.log(`  ${scenario.padEnd(20)} ${value.toFixed(2)}x`);
  return rows.every(r => r.correct) ? 0 : 1;
}

process.exitCode = main();
