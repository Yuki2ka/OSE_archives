#!/usr/bin/env node
/**
 * System-level, headless benchmark for the ChatML editor backends.
 *
 * This is deliberately NOT a storage-only microbenchmark.  A measured step is:
 *
 *   source edit -> backend / queued frame work -> backend.text() -> shared
 *   ChatML parser result
 *
 * The parser result is the headless equivalent of the data that app.js renders
 * into source, message, and code-block projections.  There is intentionally no
 * DOM work here: use the visual benchmark for layout/paint measurements.
 *
 * Each backend receives the exact same precomputed source-edit script.  After
 * every user-visible edit the runner checks:
 *   - the complete source text is byte-for-byte correct;
 *   - messages, blocks, closed/open state, titles, and diagnostics match;
 *   - a queued backend has drained before that frame is considered complete.
 *
 * Run from the repository root:
 *   node js_bench/4/system-benchmark.mjs
 *   node js_bench/4/system-benchmark.mjs --reps 9 --warmup 2
 *   node js_bench/4/system-benchmark.mjs --quick
 *   node js_bench/4/system-benchmark.mjs --scenarios paste,stream
 */

'use strict';

import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import os from 'node:os';
import { fileURLToPath } from 'node:url';
import { performance } from 'node:perf_hooks';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '..');

const DEFAULTS = {
  reps: 7,
  warmup: 1,
  scenarios: ['paste', 'stream', 'edit', 'reorder'],
  variants: ['js=js', 'js2=js2'],
  output: null,
  quick: false,
};

function usage(exitCode = 0) {
  const text = `
Usage: node js_bench/4/system-benchmark.mjs [options]

Options:
  --reps N                 Measured repetitions per backend and scenario (default: 7)
  --warmup N               Unreported warm-up repetitions (default: 1)
  --scenarios a,b,c        paste,stream,edit,reorder (default: all)
  --variants a=path,b=path Variants to compare (default: js=js,js2=js2)
  --quick                  Smaller documents and 3 reps; useful as a smoke check
  --output FILE            JSON report path (default: js_bench/4/results/...json)
  --help                   Show this help
`;
  console.log(text.trim());
  process.exit(exitCode);
}

function parseArgs(argv) {
  const opts = { ...DEFAULTS };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--reps') opts.reps = Number.parseInt(argv[++i], 10);
    else if (arg === '--warmup') opts.warmup = Number.parseInt(argv[++i], 10);
    else if (arg === '--scenarios') opts.scenarios = String(argv[++i] || '').split(',').filter(Boolean);
    else if (arg === '--variants') opts.variants = String(argv[++i] || '').split(',').filter(Boolean);
    else if (arg === '--output') opts.output = argv[++i];
    else if (arg === '--quick') opts.quick = true;
    else if (arg === '--help' || arg === '-h') usage();
    else {
      console.error(`Unknown option: ${arg}`);
      usage(1);
    }
  }
  if (!Number.isInteger(opts.reps) || opts.reps < 1) throw new Error('--reps must be at least 1');
  if (!Number.isInteger(opts.warmup) || opts.warmup < 0) throw new Error('--warmup must be 0 or greater');
  const known = new Set(DEFAULTS.scenarios);
  for (const scenario of opts.scenarios) {
    if (!known.has(scenario)) throw new Error(`Unknown scenario: ${scenario}`);
  }
  if (!opts.variants.length) throw new Error('--variants needs at least one name=path entry');
  const labels = new Set();
  opts.variants = opts.variants.map((entry) => {
    const cut = entry.indexOf('=');
    const name = cut < 0 ? entry : entry.slice(0, cut);
    const directory = cut < 0 ? entry : entry.slice(cut + 1);
    if (!name || !directory) throw new Error(`Invalid --variants entry: ${entry}; use name=path`);
    if (labels.has(name)) throw new Error(`Duplicate variant name: ${name}`);
    labels.add(name);
    return { name, directory };
  });
  if (opts.quick) {
    opts.reps = Math.min(opts.reps, 3);
    opts.warmup = Math.min(opts.warmup, 1);
  }
  return opts;
}

/* ------------------------------------------------------------------------- *
 * Browser-ish isolated loaders
 * ------------------------------------------------------------------------- */

function createSandbox() {
  const rafQueue = [];
  let rafId = 0;
  let timerId = 0;

  const sandbox = {
    console,
    Math,
    Date,
    Float64Array,
    performance: { now: () => performance.now() },
    // Backends schedule their normal browser work here.  The runner advances
    // this queue before parsing each visible frame, rather than letting Node's
    // event loop make one backend happen to run sooner than another.
    requestAnimationFrame(callback) {
      rafQueue.push(callback);
      return ++rafId;
    },
    cancelAnimationFrame() {},
    // PieceBackend's delayed internal scan is not consumed by app.js (app.js
    // uses ChatMLSyntax below).  Do not let a 500 ms debounce dominate a
    // source-edit-to-visible-result measurement.
    setTimeout() { return ++timerId; },
    clearTimeout() {},
  };
  sandbox.window = sandbox;
  sandbox.self = sandbox;
  sandbox.globalThis = sandbox;
  sandbox.__runAnimationFrame = () => {
    const callbacks = rafQueue.splice(0, rafQueue.length);
    for (const callback of callbacks) callback(performance.now());
    return callbacks.length;
  };
  sandbox.__pendingAnimationFrames = () => rafQueue.length;
  vm.createContext(sandbox);
  return sandbox;
}

function runSourceInSandbox(sandbox, filename) {
  vm.runInContext(fs.readFileSync(filename, 'utf8'), sandbox, { filename });
}

function loadVariant(name, relativeDirectory) {
  const directory = path.join(ROOT, relativeDirectory);
  const src = path.join(directory, 'src');
  for (const file of ['piece-backend.js', 'slot-backend.js', 'chatml-parser.js']) {
    if (!fs.existsSync(path.join(src, file))) throw new Error(`${name}: missing ${path.join(src, file)}`);
  }

  const sandbox = createSandbox();
  runSourceInSandbox(sandbox, path.join(src, 'piece-backend.js'));
  runSourceInSandbox(sandbox, path.join(src, 'slot-backend.js'));
  runSourceInSandbox(sandbox, path.join(src, 'chatml-parser.js'));

  const piece = sandbox.PieceTextBackend || sandbox.PieceBackend;
  const slot = sandbox.SlotBackend;
  if (!piece || !slot || !sandbox.ChatMLSyntax) {
    throw new Error(`${name}: could not load both backends and ChatMLSyntax`);
  }

  return {
    name,
    directory,
    sandbox,
    syntax: sandbox.ChatMLSyntax,
    make(kind) {
      const Ctor = kind === 'piece' ? piece : slot;
      return new Ctor();
    },
  };
}

/* ------------------------------------------------------------------------- *
 * Exact visible-state oracle
 * ------------------------------------------------------------------------- */

function applyString(text, edit) {
  const start = Math.max(0, Math.min(edit.start, text.length));
  const end = Math.max(start, Math.min(edit.end, text.length));
  return text.slice(0, start) + edit.inserted + text.slice(end);
}

function semanticShape(tree) {
  return {
    messages: tree.messages.map((message) => ({
      role: message.role,
      closed: Boolean(message.closed),
      bodyStart: message.bodyStart,
      bodyEnd: message.bodyEnd,
    })),
    blocks: tree.blocks.map((block) => ({
      messageRole: block.messageRole,
      title: block.title,
      closed: Boolean(block.closed),
      bodyStart: block.bodyStart,
      bodyEnd: block.bodyEnd,
    })),
    diagnostics: [...tree.diagnostics],
  };
}

function sameShape(a, b) {
  return JSON.stringify(a) === JSON.stringify(b);
}

function firstDifference(actual, expected) {
  const n = Math.min(actual.length, expected.length);
  let pos = 0;
  while (pos < n && actual.charCodeAt(pos) === expected.charCodeAt(pos)) pos++;
  if (pos === actual.length && pos === expected.length) return null;
  return {
    position: pos,
    expected: expected.slice(pos, pos + 80),
    actual: actual.slice(pos, pos + 80),
  };
}

function makeScript(name, syntax, build) {
  const initialText = 'Scratch source. Select all and paste a document.\n';
  let text = initialText;
  let tree = syntax.parse(text);
  const steps = [];

  function addStep(phase, label, edit) {
    if (typeof edit.inserted !== 'string') throw new Error(`${name}/${label}: inserted must be a string`);
    text = applyString(text, edit);
    tree = syntax.parse(text, tree);
    steps.push({
      phase,
      label,
      edit: { start: edit.start, end: edit.end, inserted: edit.inserted },
      expectedText: text,
      expectedShape: semanticShape(tree),
    });
    return tree;
  }

  build({
    syntax,
    addStep,
    get text() { return text; },
    get tree() { return tree; },
  });

  if (!steps.length) throw new Error(`${name}: script has no source edits`);
  return { name, initialText, steps, finalText: text, finalShape: semanticShape(tree) };
}

function makeDocument(syntax, { messages, blocksPerMessage, bodyLines, prefix }) {
  const roles = ['system', 'user', 'assistant'];
  const parts = [];
  const filler = 'abcdefghijklmnopqrstuvwxyz 0123456789 stable benchmark payload';
  for (let message = 0; message < messages; message++) {
    parts.push(`${syntax.START}${roles[message % roles.length]}`);
    parts.push(`[${prefix}:message:${message}] User-visible message content.`);
    parts.push('');
    for (let block = 0; block < blocksPerMessage; block++) {
      parts.push(`\`\`\`js ${prefix}:block:${message}:${block}`);
      for (let line = 0; line < bodyLines; line++) {
        parts.push(`const value_${message}_${block}_${line} = ${line}; // ${filler}`);
      }
      parts.push('```');
      parts.push('');
    }
    parts.push(syntax.END);
  }
  return parts.join('\n') + '\n';
}

function findMessage(tree, text, marker) {
  const message = tree.messages.find((item) => text.slice(item.bodyStart, item.bodyEnd).includes(marker));
  if (!message) throw new Error(`message not found: ${marker}`);
  return message;
}

function findBlock(tree, marker) {
  const block = tree.blocks.find((item) => item.title === marker);
  if (!block) throw new Error(`block not found: ${marker}`);
  return block;
}

function buildScripts(syntax, quick) {
  const scale = quick ? {
    paste: { messages: 20, blocksPerMessage: 2, bodyLines: 8 },
    session: { messages: 14, blocksPerMessage: 2, bodyLines: 7 },
    streamFrames: 24,
    streamChunkChars: 96,
    edits: 18,
    messageMoves: 2,
    blockMoves: 3,
  } : {
    paste: { messages: 80, blocksPerMessage: 3, bodyLines: 16 },
    session: { messages: 36, blocksPerMessage: 3, bodyLines: 12 },
    streamFrames: 96,
    streamChunkChars: 192,
    edits: 48,
    messageMoves: 4,
    blockMoves: 6,
  };

  const scripts = new Map();

  scripts.set('paste', makeScript('paste', syntax, (s) => {
    const document = makeDocument(s.syntax, { ...scale.paste, prefix: 'paste' });
    s.addStep('input', 'replace the complete source with a large pasted document', {
      start: 0,
      end: s.text.length,
      inserted: document,
    });
  }));

  scripts.set('stream', makeScript('stream', syntax, (s) => {
    const document = makeDocument(s.syntax, { ...scale.session, prefix: 'stream' });
    s.addStep('input', 'paste the current document before streaming', {
      start: 0,
      end: s.text.length,
      inserted: document,
    });
    for (let frame = 0; frame < scale.streamFrames; frame++) {
      const target = findBlock(s.tree, 'js stream:block:7:1');
      const payload = `\n// streamed frame ${String(frame).padStart(3, '0')} ${'x'.repeat(scale.streamChunkChars - 28)}`;
      s.addStep('interaction', `stream frame ${frame + 1}`, {
        start: target.bodyEnd,
        end: target.bodyEnd,
        inserted: payload,
      });
    }
  }));

  scripts.set('edit', makeScript('edit', syntax, (s) => {
    const document = makeDocument(s.syntax, { ...scale.session, prefix: 'edit' });
    s.addStep('input', 'paste the document before editing code blocks', {
      start: 0,
      end: s.text.length,
      inserted: document,
    });
    for (let operation = 0; operation < scale.edits; operation++) {
      const message = (operation * 7 + 3) % scale.session.messages;
      const blockIndex = operation % scale.session.blocksPerMessage;
      const block = findBlock(s.tree, `js edit:block:${message}:${blockIndex}`);
      const bodyLength = block.bodyEnd - block.bodyStart;
      const offset = Math.min(bodyLength - 1, 9 + ((operation * 37) % Math.max(1, bodyLength - 18)));
      const start = block.bodyStart + Math.max(0, offset);
      if (operation % 3 === 0) {
        s.addStep('interaction', `insert into code block ${operation + 1}`, {
          start,
          end: start,
          inserted: `/* edit-${operation} */`,
        });
      } else if (operation % 3 === 1) {
        s.addStep('interaction', `replace inside code block ${operation + 1}`, {
          start,
          end: Math.min(block.bodyEnd, start + 11),
          inserted: `v${operation}_changed`,
        });
      } else {
        s.addStep('interaction', `delete inside code block ${operation + 1}`, {
          start,
          end: Math.min(block.bodyEnd, start + 9),
          inserted: '',
        });
      }
    }
  }));

  scripts.set('reorder', makeScript('reorder', syntax, (s) => {
    const document = makeDocument(s.syntax, { ...scale.session, prefix: 'reorder' });
    s.addStep('input', 'paste the document before structural reordering', {
      start: 0,
      end: s.text.length,
      inserted: document,
    });

    function moveMessageBefore(from, before, ordinal) {
      const source = findMessage(s.tree, s.text, `[reorder:message:${from}]`);
      const selected = s.text.slice(source.openStart, source.closeEnd);
      s.addStep('interaction', `cut message ${from} for reorder ${ordinal}`, {
        start: source.openStart,
        end: source.closeEnd,
        inserted: '',
      });
      const target = findMessage(s.tree, s.text, `[reorder:message:${before}]`);
      s.addStep('interaction', `insert message ${from} before ${before}`, {
        start: target.openStart,
        end: target.openStart,
        inserted: selected,
      });
    }

    function moveBlockBefore(fromMessage, fromBlock, beforeMessage, beforeBlock, ordinal) {
      const source = findBlock(s.tree, `js reorder:block:${fromMessage}:${fromBlock}`);
      const selected = s.text.slice(source.openStart, source.closeEnd);
      s.addStep('interaction', `cut fenced block ${ordinal}`, {
        start: source.openStart,
        end: source.closeEnd,
        inserted: '',
      });
      const target = findBlock(s.tree, `js reorder:block:${beforeMessage}:${beforeBlock}`);
      s.addStep('interaction', `insert fenced block ${ordinal}`, {
        start: target.openStart,
        end: target.openStart,
        inserted: selected,
      });
    }

    const n = scale.session.messages;
    for (let i = 0; i < scale.messageMoves; i++) {
      moveMessageBefore(n - 2 - i, 2 + i * 3, i + 1);
    }
    for (let i = 0; i < scale.blockMoves; i++) {
      moveBlockBefore(n - 3 - i, i % scale.session.blocksPerMessage, 1 + i * 4, (i + 1) % scale.session.blocksPerMessage, i + 1);
    }
  }));

  return scripts;
}

/* ------------------------------------------------------------------------- *
 * Execution and validation
 * ------------------------------------------------------------------------- */

function settleToVisibleFrame(backend, sandbox) {
  let loops = 0;
  while (loops++ < 100000) {
    const rafs = sandbox.__runAnimationFrame();
    if (typeof backend.flush === 'function') backend.flush();
    const depth = backend.pump && typeof backend.pump.depth === 'number' ? backend.pump.depth : 0;
    if (depth === 0 && sandbox.__pendingAnimationFrames() === 0) return { ok: true, loops };
    // A backend should normally need only one frame.  The loop is just a safe
    // completion barrier for byte-capped pumps, and the report records it.
    if (rafs === 0 && depth === 0) return { ok: true, loops };
  }
  return { ok: false, loops, reason: 'queue or animation frame did not settle' };
}

function runScript(variant, kind, script) {
  const backend = variant.make(kind);
  backend.reset(script.initialText); // editor startup state; deliberately not timed
  let actualTree = variant.syntax.parse(script.initialText);
  let totalMs = 0;
  const phaseMs = new Map();
  const phaseSteps = new Map();
  let maxStepMs = 0;
  let maxSettleLoops = 0;
  let failure = null;

  for (let index = 0; index < script.steps.length; index++) {
    const step = script.steps[index];
    const started = performance.now();
    const result = backend.applyEdit(step.edit);
    const settled = settleToVisibleFrame(backend, variant.sandbox);
    const actualText = backend.text();
    actualTree = variant.syntax.parse(actualText, actualTree);
    const elapsed = performance.now() - started;

    totalMs += elapsed;
    maxStepMs = Math.max(maxStepMs, elapsed);
    maxSettleLoops = Math.max(maxSettleLoops, settled.loops);
    phaseMs.set(step.phase, (phaseMs.get(step.phase) || 0) + elapsed);
    phaseSteps.set(step.phase, (phaseSteps.get(step.phase) || 0) + 1);

    if (!failure) {
      const rejected = result && result.ok === false;
      const textDiff = firstDifference(actualText, step.expectedText);
      const actualShape = semanticShape(actualTree);
      const shapeMatches = sameShape(actualShape, step.expectedShape);
      if (rejected || !settled.ok || textDiff || !shapeMatches) {
        failure = {
          step: index + 1,
          phase: step.phase,
          label: step.label,
          rejected,
          settle: settled,
          textDiff,
          expectedShape: step.expectedShape,
          actualShape,
        };
      }
    }
  }

  const finalText = backend.text();
  const finalTree = variant.syntax.parse(finalText, actualTree);
  const finalTextDiff = firstDifference(finalText, script.finalText);
  const finalShapeMatches = sameShape(semanticShape(finalTree), script.finalShape);
  if (!failure && (finalTextDiff || !finalShapeMatches)) {
    failure = {
      step: script.steps.length,
      phase: 'final',
      label: 'final result check',
      textDiff: finalTextDiff,
      expectedShape: script.finalShape,
      actualShape: semanticShape(finalTree),
    };
  }

  return {
    pass: !failure,
    failure,
    totalMs,
    inputMs: phaseMs.get('input') || 0,
    interactionMs: phaseMs.get('interaction') || 0,
    maxStepMs,
    maxSettleLoops,
    operations: script.steps.length,
    inputOperations: phaseSteps.get('input') || 0,
    interactionOperations: phaseSteps.get('interaction') || 0,
    finalChars: finalText.length,
    finalMessages: finalTree.messages.length,
    finalBlocks: finalTree.blocks.length,
    finalDiagnostics: [...finalTree.diagnostics],
  };
}

function percentile(sorted, fraction) {
  if (!sorted.length) return 0;
  return sorted[Math.min(sorted.length - 1, Math.ceil(sorted.length * fraction) - 1)];
}

function summarize(samples) {
  const values = (key) => samples.map((sample) => sample[key]).sort((a, b) => a - b);
  const total = values('totalMs');
  const input = values('inputMs');
  const interaction = values('interactionMs');
  const maxStep = values('maxStepMs');
  const firstFailure = samples.find((sample) => !sample.pass)?.failure || null;
  return {
    pass: samples.every((sample) => sample.pass),
    repetitions: samples.length,
    totalMs: { median: percentile(total, 0.5), p95: percentile(total, 0.95), min: total[0], max: total.at(-1) },
    inputMs: { median: percentile(input, 0.5), p95: percentile(input, 0.95) },
    interactionMs: { median: percentile(interaction, 0.5), p95: percentile(interaction, 0.95) },
    maxStepMs: { median: percentile(maxStep, 0.5), p95: percentile(maxStep, 0.95) },
    firstFailure,
    final: {
      chars: samples[0].finalChars,
      messages: samples[0].finalMessages,
      blocks: samples[0].finalBlocks,
      diagnostics: samples[0].finalDiagnostics,
      operations: samples[0].operations,
      inputOperations: samples[0].inputOperations,
      interactionOperations: samples[0].interactionOperations,
    },
  };
}

function formatMs(value) {
  return `${value.toFixed(2)} ms`;
}

function status(summary) {
  return summary.pass ? 'PASS' : 'FAIL';
}

function printSummary(rows) {
  console.log('\nResults (median and p95 use complete, validated runs)');
  console.log('─'.repeat(126));
  console.log(
    'scenario'.padEnd(10) +
    'backend'.padEnd(28) +
    'check'.padEnd(8) +
    'total median'.padStart(15) +
    ' total p95'.padStart(13) +
    ' input median'.padStart(15) +
    ' action median'.padStart(16) +
    ' max step p95'.padStart(15) +
    ' result'.padStart(20)
  );
  console.log('─'.repeat(126));
  for (const row of rows) {
    const s = row.summary;
    const result = `${s.final.chars}ch ${s.final.messages}m/${s.final.blocks}b`;
    console.log(
      row.scenario.padEnd(10) +
      row.backend.padEnd(28) +
      status(s).padEnd(8) +
      formatMs(s.totalMs.median).padStart(15) +
      formatMs(s.totalMs.p95).padStart(13) +
      formatMs(s.inputMs.median).padStart(15) +
      formatMs(s.interactionMs.median).padStart(16) +
      formatMs(s.maxStepMs.p95).padStart(15) +
      result.padStart(20)
    );
  }
  console.log('─'.repeat(126));
}

function printableFailure(failure) {
  if (!failure) return null;
  const copy = {
    step: failure.step,
    phase: failure.phase,
    label: failure.label,
    rejected: failure.rejected,
    settle: failure.settle,
    textDiff: failure.textDiff,
  };
  if (failure.expectedShape || failure.actualShape) {
    copy.expectedCounts = failure.expectedShape && {
      messages: failure.expectedShape.messages.length,
      blocks: failure.expectedShape.blocks.length,
      diagnostics: failure.expectedShape.diagnostics,
    };
    copy.actualCounts = failure.actualShape && {
      messages: failure.actualShape.messages.length,
      blocks: failure.actualShape.blocks.length,
      diagnostics: failure.actualShape.diagnostics,
    };
  }
  return copy;
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  const variants = opts.variants.map(({ name, directory }) => loadVariant(name, directory));
  const scripts = buildScripts(variants[0].syntax, opts.quick);

  console.log('Headless editor-system benchmark');
  console.log('Measured path: source edit -> backend/frame work -> text -> shared ChatML parse');
  console.log('Validation: exact source text + parsed message/block structure after every edit');
  console.log(`Node ${process.version}; ${process.platform}/${process.arch}; reps=${opts.reps}; warmup=${opts.warmup}; mode=${opts.quick ? 'quick' : 'full'}`);
  console.log(`Scenarios: ${opts.scenarios.join(', ')}`);

  const rows = [];
  const samplesByRow = {};
  for (const scenario of opts.scenarios) {
    const script = scripts.get(scenario);
    if (!script) throw new Error(`No generated script for ${scenario}`);
    console.log(`\n${scenario}: ${script.steps.length} source edits; expected final ${script.finalText.length} chars, ${script.finalShape.messages.length} messages, ${script.finalShape.blocks.length} blocks`);

    for (const variant of variants) {
      for (const kind of ['piece', 'slot']) {
        const backend = `${variant.name}/${kind}`;
        for (let i = 0; i < opts.warmup; i++) runScript(variant, kind, script);
        const samples = [];
        for (let i = 0; i < opts.reps; i++) samples.push(runScript(variant, kind, script));
        const summary = summarize(samples);
        rows.push({ scenario, backend, summary });
        samplesByRow[`${scenario}:${backend}`] = samples;
        const suffix = summary.pass ? '' : ` first failure: ${summary.firstFailure.phase}/${summary.firstFailure.label}`;
        console.log(`  ${backend.padEnd(12)} ${status(summary)}  median total ${formatMs(summary.totalMs.median)}${suffix}`);
      }
    }
  }

  printSummary(rows);
  const report = {
    schema: 'chatml-editor-system-benchmark/v1',
    createdAt: new Date().toISOString(),
    node: process.version,
    platform: `${process.platform}-${process.arch}`,
    hostname: os.hostname(),
    options: opts,
    measuredPath: 'source edit -> backend/frame work -> backend.text() -> shared ChatML parser',
    validation: 'after every edit: exact source text, message/block structural shape, diagnostics, and drained queue',
    scenarios: Object.fromEntries([...scripts].map(([name, script]) => [name, {
      sourceEdits: script.steps.length,
      finalChars: script.finalText.length,
      finalMessages: script.finalShape.messages.length,
      finalBlocks: script.finalShape.blocks.length,
    }])),
    rows: rows.map((row) => ({
      ...row,
      summary: { ...row.summary, firstFailure: printableFailure(row.summary.firstFailure) },
      samples: samplesByRow[`${row.scenario}:${row.backend}`].map((sample) => ({
        ...sample,
        failure: printableFailure(sample.failure),
      })),
    })),
  };

  const output = opts.output
    ? path.resolve(process.cwd(), opts.output)
    : path.join(HERE, 'results', `system-benchmark-${new Date().toISOString().replace(/[:.]/g, '-')}.json`);
  fs.mkdirSync(path.dirname(output), { recursive: true });
  fs.writeFileSync(output, JSON.stringify(report, null, 2));
  console.log(`\nJSON report: ${output}`);

  const failures = rows.filter((row) => !row.summary.pass);
  if (failures.length) {
    console.error(`\n${failures.length} benchmark row(s) failed validation. Timing for a failed row is not a performance result.`);
    for (const row of failures) console.error(`- ${row.scenario}/${row.backend}: ${JSON.stringify(printableFailure(row.summary.firstFailure))}`);
    process.exitCode = 1;
  }
}

try {
  main();
} catch (error) {
  console.error(error && error.stack ? error.stack : error);
  process.exitCode = 1;
}
