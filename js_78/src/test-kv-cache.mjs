/* KV-cache tracker: pure logic, no DOM.
 *
 * Covers the cases from KV_CACHE_HIGHLIGHT_PLAN.md that motivated the
 * snapshot-derived design over edit-offset accumulation.
 */
import fs from 'node:fs';
import vm from 'node:vm';

const root = new URL('.', import.meta.url);
const read = (name) => fs.readFileSync(new URL(name, root), 'utf8');

const box = { console, Math, Date, JSON, String, Number, window: null };
box.window = box;
vm.createContext(box);
for (const file of [
  'digest.js', 'reference-utils.js', 'image-reference-parser.js',
  'audio-reference-parser.js', 'path-reference-parser.js',
  'chatml-parser.js', 'chat-document.js', 'kv-cache-tracker.js',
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

const { START, END } = box.ChatMLSyntax;
const { commonPrefixLength, snapToLineStart } = box.KvCacheUtils;
const KvCacheTracker = box.KvCacheTracker;

console.log('\n── commonPrefixLength ──');
eq('identical strings', commonPrefixLength('abc', 'abc'), 3);
eq('empty strings', commonPrefixLength('', ''), 0);
eq('one empty', commonPrefixLength('abc', ''), 0);
eq('diverge at 0', commonPrefixLength('abc', 'xbc'), 0);
eq('diverge in the middle', commonPrefixLength('abcdef', 'abcXef'), 3);
eq('b is a prefix of a', commonPrefixLength('abcdef', 'abc'), 3);
eq('a is a prefix of b', commonPrefixLength('abc', 'abcdef'), 3);
{
  // The fast path must not change the answer for large identical inputs.
  const big = 'x'.repeat(100000);
  eq('fast path agrees on large identical input', commonPrefixLength(big, big), 100000);
  eq('fast path agrees on late divergence',
    commonPrefixLength(big, big.slice(0, -1) + 'y'), 99999);
}

console.log('\n── snapToLineStart ──');
{
  const text = 'line one\nline two\nline three';
  eq('snaps into the last line', snapToLineStart(text, 20), 18);
  eq('start stays at start', snapToLineStart(text, 0), 0);
  eq('exact line start is kept', snapToLineStart(text, 9), 9);
  eq('past the end clamps to length', snapToLineStart(text, 999), text.length);
  eq('negative clamps to zero', snapToLineStart(text, -5), 0);
}

console.log('\n── tracker lifecycle ──');
{
  const tracker = new KvCacheTracker();
  check('inactive before any inference', !tracker.active);
  eq('boundary is null before inference', tracker.boundary('anything'), null);
  tracker.markInferred('hello\nworld\n');
  check('active after markInferred', tracker.active);
  tracker.clear();
  check('inactive after clear', !tracker.active);
  eq('boundary is null after clear', tracker.boundary('hello\nworld\n'), null);
}

console.log('\n── boundary basics ──');
{
  const tracker = new KvCacheTracker();
  const doc = 'alpha\nbeta\ngamma\n';
  tracker.markInferred(doc);

  const clean = tracker.boundary(doc);
  eq('unedited: nothing is stale', clean.pinkStart, null);
  eq('unedited: green covers everything', clean.greenEnd, doc.length);
  eq('unedited: not dirty', clean.dirty, false);
  eq('unedited: fully reusable', clean.reusable, 1);
}
{
  const tracker = new KvCacheTracker();
  const doc = 'alpha\nbeta\ngamma\n';
  tracker.markInferred(doc);

  // Edit inside the second line: boundary snaps back to that line's start.
  const edited = 'alpha\nbXta\ngamma\n';
  const result = tracker.boundary(edited);
  eq('edit is dirty', result.dirty, true);
  eq('green ends at the edited line start', result.greenEnd, 6);
  eq('pink starts at the same place', result.pinkStart, 6);
  eq('green text is whole lines', edited.slice(0, result.greenEnd), 'alpha\n');
}
{
  const tracker = new KvCacheTracker();
  tracker.markInferred('alpha\nbeta\n');
  const result = tracker.boundary('Xlpha\nbeta\n');
  eq('edit at position 0 leaves no green', result.greenEnd, 0);
  eq('edit at position 0 is dirty', result.dirty, true);
  eq('edit at position 0 has zero reuse', result.reusable, 0);
}

console.log('\n── append is not a break ──');
{
  // The one edit a prefix KV cache fully survives, and the common case in chat.
  const tracker = new KvCacheTracker();
  const doc = 'alpha\nbeta\n';
  tracker.markInferred(doc);

  const appended = doc + 'gamma\ndelta\n';
  const result = tracker.boundary(appended);
  eq('appending does not dirty the cache', result.dirty, false);
  eq('green covers the whole cached prompt', result.greenEnd, doc.length);
  eq('new text is pink', result.pinkStart, doc.length);
  eq('pink text is exactly what was added', appended.slice(result.pinkStart), 'gamma\ndelta\n');
  check('reuse is partial but high', result.reusable > 0.4 && result.reusable < 1);
}

console.log('\n── undo restores green ──');
{
  // An edit counter would stay stuck pink here; deriving from a snapshot
  // recovers on its own.
  const tracker = new KvCacheTracker();
  const doc = 'alpha\nbeta\ngamma\n';
  tracker.markInferred(doc);

  const broken = tracker.boundary('alpha\nbXta\ngamma\n');
  eq('edited document is dirty', broken.dirty, true);

  const restored = tracker.boundary(doc);
  eq('undo clears dirty', restored.dirty, false);
  eq('undo restores full green', restored.greenEnd, doc.length);
  eq('undo clears pink', restored.pinkStart, null);
}

console.log('\n── truncation ──');
{
  const tracker = new KvCacheTracker();
  tracker.markInferred('alpha\nbeta\ngamma\n');
  const result = tracker.boundary('alpha\nbeta\n');
  eq('deleting the tail is dirty', result.dirty, true);
  eq('green survives up to the cut', result.greenEnd, 11);
  eq('nothing after the cut to paint', result.pinkStart, 11);
}
{
  const tracker = new KvCacheTracker();
  tracker.markInferred('alpha\nbeta\n');
  const result = tracker.boundary('');
  eq('clearing the document leaves no green', result.greenEnd, 0);
  eq('empty document is fully reusable by convention', result.reusable, 1);
}

console.log('\n── structural ops (bypass applyEdit) ──');
{
  // These mutate the document without an offset, so an edit-tracking design
  // would miss them entirely.  Verified against the real backend.
  const doc = Array.from({ length: 8 }, (_, i) =>
    `${START}${i % 2 ? 'assistant' : 'user'}\nturn ${i} body\n${END}\n`).join('');

  for (const [label, mutate] of [
    ['moveMessage', (b, ids) => b.moveMessage(ids[4], +1)],
    ['deleteMessage', (b, ids) => b.deleteMessage(ids[3])],
    ['setMessageRole', (b, ids) => b.setMessageRole(ids[2], 'system')],
  ]) {
    const backend = new box.MessageBackend();
    backend.reset(doc);
    const tracker = new KvCacheTracker();
    tracker.markInferred(backend.text());
    eq(`${label}: clean before`, tracker.boundary(backend.text()).dirty, false);

    mutate(backend, backend.messages.map(m => m.id));
    const after = tracker.boundary(backend.text());
    check(`${label}: detected as dirty`, after.dirty, JSON.stringify(after));
    check(`${label}: break is inside the document`,
      after.greenEnd > 0 && after.greenEnd < backend.text().length,
      `greenEnd=${after.greenEnd} of ${backend.text().length}`);
  }
}
{
  // Appending a whole message through the document API must stay clean.
  const backend = new box.MessageBackend();
  backend.reset(`${START}user\nhi\n${END}\n`);
  const tracker = new KvCacheTracker();
  tracker.markInferred(backend.text());
  backend.document.appendMessage('assistant', 'hello there');
  const result = tracker.boundary(backend.text());
  eq('appendMessage does not dirty the cache', result.dirty, false);
  check('appended turn is pink', result.pinkStart !== null);
}

console.log('\n── streaming a reply ──');
{
  // While a reply streams into the last message, everything before it stays
  // green: each chunk only appends.
  const backend = new box.MessageBackend();
  backend.reset(`${START}user\nquestion\n${END}\n`);
  const tracker = new KvCacheTracker();
  tracker.markInferred(backend.text());
  const promptLength = backend.text().length;

  const assistant = backend.document.appendMessage('assistant', '');
  for (const chunk of ['Once ', 'upon ', 'a ', 'time']) {
    backend.editMessageContent(assistant.id, Number.MAX_SAFE_INTEGER, Number.MAX_SAFE_INTEGER, chunk);
    const result = tracker.boundary(backend.text());
    check(`streaming "${chunk.trim()}" keeps the prompt green`,
      !result.dirty && result.greenEnd === promptLength,
      `dirty=${result.dirty} greenEnd=${result.greenEnd} want ${promptLength}`);
  }

  // Marking again after the reply completes turns the whole thing green.
  tracker.markInferred(backend.text());
  const settled = tracker.boundary(backend.text());
  eq('post-reply snapshot is fully clean', settled.pinkStart, null);
  eq('post-reply reuse is total', settled.reusable, 1);
}

console.log('\n── memoisation ──');
{
  const tracker = new KvCacheTracker();
  tracker.markInferred('alpha\nbeta\n');
  const first = tracker.boundary('alpha\nbeta\n', 7);
  const second = tracker.boundary('alpha\nbeta\n', 7);
  check('same revision returns the memoised object', first === second);
  const third = tracker.boundary('alpha\nbXta\n', 8);
  check('changed text recomputes', third !== first);
  eq('recomputed value is correct', third.dirty, true);
}
{
  // A stale revision must not serve a wrong answer for different text.
  const tracker = new KvCacheTracker();
  tracker.markInferred('alpha\n');
  tracker.boundary('alpha\n', 1);
  const changed = tracker.boundary('Xlpha\n', 1);
  eq('different text bypasses the memo', changed.dirty, true);
}
{
  // markInferred must invalidate the memo.
  const tracker = new KvCacheTracker();
  tracker.markInferred('alpha\n');
  eq('dirty against the old snapshot', tracker.boundary('beta\n').dirty, true);
  tracker.markInferred('beta\n');
  eq('clean against the new snapshot', tracker.boundary('beta\n').dirty, false);
}

console.log('\n── performance ──');
{
  const tracker = new KvCacheTracker();
  const big = Array.from({ length: 4000 }, (_, i) => `line ${i} payload text here\n`).join('');
  tracker.markInferred(big);

  let start = process.hrtime.bigint();
  for (let i = 0; i < 500; i++) tracker.boundary(big);
  const cleanMs = Number(process.hrtime.bigint() - start) / 500 / 1e6;

  const edited = big.slice(0, -20) + 'CHANGED\n';
  start = process.hrtime.bigint();
  for (let i = 0; i < 500; i++) { tracker._cache = null; tracker.boundary(edited); }
  const dirtyMs = Number(process.hrtime.bigint() - start) / 500 / 1e6;

  console.log(`       ${big.length} chars: clean ${cleanMs.toFixed(4)}ms, worst-case break ${dirtyMs.toFixed(4)}ms`);
  check('unedited comparison is effectively free', cleanMs < 0.05, `${cleanMs.toFixed(4)}ms`);
  check('worst-case break stays under a frame', dirtyMs < 8, `${dirtyMs.toFixed(4)}ms`);
}

console.log('\n=========================================================================');
if (failures.length) {
  console.log(`KV CACHE TEST SUMMARY: ${failures.length} FAILED`);
  for (const failure of failures) console.log(`  - ${failure}`);
  console.log('=========================================================================');
  process.exit(1);
}
console.log(`KV CACHE TEST SUMMARY: ALL PASS\n${passed} passed, 0 failed`);
console.log('=========================================================================');
