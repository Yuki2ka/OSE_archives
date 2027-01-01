/* v70: projections, originals store, file registry, projection manager.
 * Mirrors py_70/tests/test_projection_manager.py.
 */
import fs from 'node:fs';
import vm from 'node:vm';

const root = new URL('.', import.meta.url);
const read = (name) => fs.readFileSync(new URL(name, root), 'utf8');

// Minimal browser surface the modules touch.
const storage = new Map();
const box = {
  console, Math, TextEncoder, TextDecoder, JSON, Date, Error, TypeError,
  Promise, Set, Map, Array, Object, String, Number, Boolean, RegExp,
  btoa: (s) => Buffer.from(s, 'binary').toString('base64'),
  atob: (s) => Buffer.from(s, 'base64').toString('binary'),
  Uint8Array, DataView, ArrayBuffer, Buffer,
  localStorage: {
    getItem: (k) => (storage.has(k) ? storage.get(k) : null),
    setItem: (k, v) => storage.set(k, v),
    removeItem: (k) => storage.delete(k),
  },
  window: null,
};
box.globalThis = box;
box.window = box;
vm.createContext(box);
for (const file of [
  'digest.js', 'reference-utils.js', 'image-reference-parser.js',
  'audio-reference-parser.js', 'path-reference-parser.js', 'chatml-parser.js',
  'chat-document.js', 'signature-extractor.js', 'originals-store.js',
  'projections.js', 'file-registry.js', 'projection-manager.js',
]) {
  vm.runInContext(read(file), box, { filename: file });
}

let passed = 0;
const failures = [];
function check(name, condition, detail = '') {
  if (condition) { passed++; console.log(`  ok   - ${name}`); }
  else { failures.push(`${name}${detail ? ` (${detail})` : ''}`); console.log(`  FAIL - ${name} ${detail}`); }
}
function eq(name, actual, expected) {
  const a = JSON.stringify(actual), e = JSON.stringify(expected);
  check(name, a === e, a === e ? '' : `got ${a}, want ${e}`);
}
async function throws(name, fn, matcher = null) {
  try { await fn(); check(name, false, 'did not throw'); }
  catch (error) {
    check(name, matcher ? matcher(error) : true, matcher ? `wrong error: ${error.message}` : '');
  }
}

const { START, END } = box.ChatMLSyntax;
const { ProjectionType, ProjectionMergeConflict, textStatistics } = box.Projections;

function sample() {
  return `${START}system\n`
    + 'Intro\n\n'
    + 'main.py\n'
    + '```py\n'
    + "def alpha(value):\n    return value + 1\n\n"
    + "def beta():\n    return 2\n"
    + '```\n'
    + `${END}\n`;
}

function makeBackend() {
  const backend = new box.MessageBackend();
  backend.reset(sample());
  return backend;
}

console.log('\n── digest ──');
{
  const { digest64, digest32 } = box.Digest;
  eq('digest is stable', digest64('hello'), digest64('hello'));
  check('digest differs for different input', digest64('hello') !== digest64('hellp'));
  eq('digest64 is 16 hex chars', digest64('x').length, 16);
  eq('digest32 is 8 hex chars', digest32('x').length, 8);
  eq('empty string digests', digest64(''), digest64(''));
}

console.log('\n── originals store ──');
{
  const store = new box.OriginalsStore();
  store.set('b1', 'full text', { activeProjection: 'stats' });
  eq('reads back full text', store.get('b1').fullText, 'full text');
  eq('reads back metadata', store.get('b1').metadata.activeProjection, 'stats');
  check('get returns a copy', store.get('b1') !== store.get('b1'));
  store.get('b1').fullText = 'mutated';
  eq('copy does not corrupt the store', store.get('b1').fullText, 'full text');
  const created = store.get('b1').createdAt;
  store.set('b1', 'second');
  eq('createdAt is preserved on update', store.get('b1').createdAt, created);
  store.delete('b1');
  eq('delete removes the entry', store.get('b1'), null);
}
{
  // Persisted store survives a reload of the same key.
  const first = new box.OriginalsStore('test.originals');
  first.set('b9', 'persisted');
  const second = new box.OriginalsStore('test.originals');
  eq('entry survives a reload', second.get('b9').fullText, 'persisted');
}

console.log('\n── text projections ──');
{
  const stats = textStatistics('ab\ncd');
  check('stats reports characters', stats.includes('characters: 5'));
  check('stats reports lines', stats.includes('lines: 2'));
  eq('empty text has zero lines', textStatistics('').includes('lines: 0'), true);
}

console.log('\n── projection manager: stats ──');
{
  const backend = makeBackend();
  const manager = new box.ProjectionManager(backend);
  const blockId = backend.scan()[0].id;

  const represented = await manager.apply(blockId, ProjectionType.STATS);
  check('stats replaces the block body', backend.text().includes('characters:'));
  check('original is no longer visible', !backend.text().includes('def alpha'));
  eq('apply returns the represented text', represented.startsWith('Statistics'), true);
  eq('state reports the projection', manager.state(blockId).projectionType, 'stats');

  const restored = await manager.restore(blockId);
  check('restore brings the source back', backend.text().includes('def alpha(value):'));
  check('restored text matches the original', restored.includes('def beta():'));
  eq('state is cleared after restore', manager.state(blockId), null);
}
{
  const backend = makeBackend();
  const manager = new box.ProjectionManager(backend);
  const blockId = backend.scan()[0].id;
  await manager.apply(blockId, ProjectionType.STATS);
  // Derived data is not editable: the manager must refuse rather than
  // silently lose the original.
  const block = backend.scan()[0];
  backend.applyEdit({ start: block.bodyStart, end: block.bodyEnd, inserted: 'characters: 999' });
  await throws('editing stats is rejected',
    () => manager.restore(backend.scan()[0].id),
    error => error instanceof ProjectionMergeConflict);
}

console.log('\n── projection manager: signatures ──');
{
  const backend = makeBackend();
  const manager = new box.ProjectionManager(backend);
  const blockId = backend.scan()[0].id;

  const folded = await manager.apply(blockId, ProjectionType.SIGNATURES);
  check('folded text keeps both headers',
    folded.includes('def alpha') && folded.includes('def beta'), folded);
  check('folded text drops the bodies', !folded.includes('return value + 1'), folded);

  const restored = await manager.restore(backend.scan()[0].id);
  check('restore recovers the bodies', restored.includes('return value + 1'), restored);
  check('restore recovers the second body', restored.includes('return 2'), restored);
}
{
  const backend = makeBackend();
  const manager = new box.ProjectionManager(backend);
  await manager.apply(backend.scan()[0].id, ProjectionType.SIGNATURES);
  // Removing a folded line would make restoring ambiguous.
  const block = backend.scan()[0];
  backend.applyEdit({ start: block.bodyStart, end: block.bodyEnd, inserted: 'def alpha(value): ...' });
  await throws('dropping a folded definition is rejected',
    () => manager.restore(backend.scan()[0].id),
    error => error instanceof ProjectionMergeConflict);
}

console.log('\n── projection manager: switching ──');
{
  const backend = makeBackend();
  const manager = new box.ProjectionManager(backend);
  let blockId = backend.scan()[0].id;
  await manager.apply(blockId, ProjectionType.SIGNATURES);
  blockId = backend.scan()[0].id;
  await manager.apply(blockId, ProjectionType.STATS);
  check('switching goes through the full form', backend.text().includes('characters:'));
  const restored = await manager.restore(backend.scan()[0].id);
  check('the original survives two switches', restored.includes('return value + 1'), restored);
}
{
  const backend = makeBackend();
  const manager = new box.ProjectionManager(backend);
  const blockId = backend.scan()[0].id;
  eq('projectedBlockIds is empty initially', manager.projectedBlockIds(), []);
  await manager.apply(blockId, ProjectionType.STATS);
  eq('projectedBlockIds reports the folded block', manager.projectedBlockIds().length, 1);
  await manager.restore(backend.scan()[0].id);
  eq('projectedBlockIds empties after restore', manager.projectedBlockIds(), []);
}

console.log('\n── file registry ──');
{
  // In-memory adapter standing in for the browser filesystem adapters.
  const disk = new Map([['src/app.py', 'print(1)\n']]);
  const adapter = {
    capabilities: () => ({ canWrite: true, isSnapshot: false }),
    async readText(path) {
      if (!disk.has(path)) throw new Error('ENOENT');
      return disk.get(path);
    },
    async writeText(path, text) { disk.set(path, text); },
  };

  const registry = new box.FileRegistry(adapter);
  const binding = await registry.link('b1', 'out/generated.py', 'print(42)\n');
  eq('link writes the file', disk.get('out/generated.py'), 'print(42)\n');
  eq('binding records the path', binding.filePath, 'out/generated.py');
  eq('no change right after linking', (await registry.poll()).length, 0);

  disk.set('out/generated.py', 'print(43)\n');
  const changes = await registry.poll();
  eq('external edit is detected', changes.length, 1);
  eq('change kind is modified', changes[0].kind, 'modified');
  eq('change carries the content', changes[0].content, 'print(43)\n');
  eq('poll does not mutate the file', disk.get('out/generated.py'), 'print(43)\n');

  registry.acknowledgeExternal('b1', 'print(43)\n');
  eq('acknowledged change stops repeating', (await registry.poll()).length, 0);

  disk.delete('out/generated.py');
  eq('deletion is reported', (await registry.poll())[0].kind, 'deleted');

  registry.unlink('b1');
  eq('unlink removes the binding', registry.binding('b1'), null);
}
{
  const readOnly = { capabilities: () => ({ canWrite: false }), async writeText() {} };
  const registry = new box.FileRegistry(readOnly);
  await throws('read-only adapter is refused', () => registry.link('b1', 'x.py', 'text'));
}

console.log('\n── manager + file bindings ──');
{
  const disk = new Map();
  const adapter = {
    capabilities: () => ({ canWrite: true }),
    async readText(path) { if (!disk.has(path)) throw new Error('ENOENT'); return disk.get(path); },
    async writeText(path, text) { disk.set(path, text); },
  };
  const backend = makeBackend();
  const manager = new box.ProjectionManager(backend, { adapter });
  const blockId = backend.scan()[0].id;

  await manager.linkToFile(blockId, 'src/out.py');
  check('link writes the full block body', disk.get('src/out.py').includes('def alpha(value):'));

  // Linking must write the full form even while the block is folded.
  await manager.apply(backend.scan()[0].id, ProjectionType.SIGNATURES);
  await manager.syncToDisk(backend.scan()[0].id);
  check('sync writes the full form, not the fold',
    disk.get('src/out.py').includes('return value + 1'), disk.get('src/out.py'));

  // Accepting an external change while folded keeps the fold but refreshes it.
  disk.set('src/out.py', 'def gamma():\n    return 3\n');
  const [change] = await manager.pollFileChanges();
  await manager.acceptExternalChange(change);
  const body = backend.text();
  check('accepted change is refolded', body.includes('def gamma'), body);
  check('accepted change hides the new body', !body.includes('return 3'), body);
  const restored = await manager.restore(backend.scan()[0].id);
  eq('restoring yields the external content', restored, 'def gamma():\n    return 3\n');
}

console.log('\n── missing blocks ──');
{
  const backend = makeBackend();
  const manager = new box.ProjectionManager(backend);
  const blockId = backend.scan()[0].id;
  await manager.apply(blockId, ProjectionType.STATS);
  backend.reset(`${START}user\nnothing here\n${END}\n`);
  const missing = manager.discardMissingBlocks();
  eq('missing projected block is reported', missing.length, 1);
  eq('state is cleared for it', manager.projectedBlockIds(), []);
}

console.log('\n=========================================================================');
if (failures.length) {
  console.log(`PROJECTION TEST SUMMARY: ${failures.length} FAILED`);
  for (const failure of failures) console.log(`  - ${failure}`);
  console.log('=========================================================================');
  process.exit(1);
}
console.log(`PROJECTION TEST SUMMARY: ALL PASS\n${passed} passed, 0 failed`);
console.log('=========================================================================');
