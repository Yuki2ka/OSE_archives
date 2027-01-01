/* v70 smoke test: load index.html with every script in a real DOM and drive
 * the app the way a user would.  This catches wiring regressions (missing
 * globals, bad selectors, load-order mistakes) that the unit suites cannot.
 *
 * Requires jsdom:  npm install jsdom --no-save
 */
import fs from 'node:fs';
import path from 'node:path';
import { JSDOM, VirtualConsole } from 'jsdom';

const here = path.dirname(new URL(import.meta.url).pathname);
const projectRoot = path.resolve(here, '..');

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

const scriptErrors = [];
const virtualConsole = new VirtualConsole();
virtualConsole.on('jsdomError', error => scriptErrors.push(error.message));
virtualConsole.on('error', (...args) => scriptErrors.push(args.join(' ')));

const dom = new JSDOM(fs.readFileSync(path.join(projectRoot, 'index.html'), 'utf8'), {
  runScripts: 'dangerously',
  resources: undefined,
  url: 'http://localhost/',
  virtualConsole,
  pretendToBeVisual: true,
});
const { window } = dom;

// jsdom does not implement these; the app only needs them to not throw.
window.requestAnimationFrame = (fn) => setTimeout(() => fn(Date.now()), 0);
window.cancelAnimationFrame = (id) => clearTimeout(id);
window.HTMLElement.prototype.scrollTo = () => {};

// Load each script manually so `src=` resolution does not need a web server.
for (const tag of [...window.document.querySelectorAll('script[src]')]) {
  const file = path.join(projectRoot, tag.getAttribute('src'));
  const script = window.document.createElement('script');
  script.textContent = fs.readFileSync(file, 'utf8');
  try {
    window.document.head.appendChild(script);
  } catch (error) {
    scriptErrors.push(`${tag.getAttribute('src')}: ${error.message}`);
  }
}

const settle = () => new Promise(resolve => setTimeout(resolve, 30));
await settle();

console.log('\n── module registration ──');
for (const name of [
  'Digest', 'ReferenceUtils', 'ImageReferenceParser', 'AudioReferenceParser',
  'PathReferenceParser', 'ChatMLSyntax', 'ChatDocument', 'MessageBackend',
  'PieceBackend', 'SlotBackend', 'FileBlocks', 'SignatureExtractor',
  'OriginalsStore', 'Projections', 'FileRegistry', 'ProjectionManager',
  'LlmProvider', 'FsAdapters', 'ExplorerEngine', 'ExplorerUI',
  'MediaParser', 'MediaRenderer',
]) {
  check(`window.${name} is defined`, Boolean(window[name]));
}

console.log('\n── boot state ──');
check('no script errors during load', scriptErrors.length === 0, scriptErrors.join(' | '));
const source = window.document.querySelector('#source');
check('source editor has the sample document', source.value.includes('im_start'));
check('backend name is shown', window.document.querySelector('#backendName').textContent.length > 0);
eq('starts on the message backend', window.appGetBackend().name, 'MessageStore (Message[] authority)');

const tree = window.appGetTree();
check('tree parsed messages', (tree.messages || []).length >= 2, `${(tree.messages || []).length}`);
check('tree parsed blocks', (tree.blocks || []).length >= 2, `${(tree.blocks || []).length}`);
check('tree carries image references', (tree.images || []).length >= 1, `${(tree.images || []).length}`);
check('tree carries audio references', (tree.audios || []).length >= 1, `${(tree.audios || []).length}`);

console.log('\n── rendered panels ──');
const messageCards = window.document.querySelectorAll('#messages .card[data-kind="message"]');
const blockCards = window.document.querySelectorAll('#blocks .card[data-kind="block"]');
const mediaCards = window.document.querySelectorAll('#blocks .card[data-kind="media"]');
eq('one card per message', messageCards.length, (tree.messages || []).length);
eq('one card per block', blockCards.length, (tree.blocks || []).length);
check('media cards rendered', mediaCards.length >= 2, `${mediaCards.length}`);
check('block cards have a projection picker',
  window.document.querySelectorAll('#blocks .projection-picker').length === blockCards.length);
check('block cards have LINK and SYNC',
  window.document.querySelectorAll('#blocks .mini-button').length >= blockCards.length * 2);

console.log('\n── new toolbar controls ──');
for (const id of ['llmModels', 'llmSend', 'checkFiles', 'benchButton', 'reset']) {
  check(`#${id} exists`, Boolean(window.document.querySelector(`#${id}`)));
}

console.log('\n── editing round trip ──');
{
  const before = window.appGetBackend().text().length;
  const area = messageCards[0].querySelector('textarea');
  area.value = 'EDITED ' + area.value;
  area.dispatchEvent(new window.Event('input', { bubbles: true }));
  await settle();
  check('typing in a message card reaches the backend',
    window.appGetBackend().text().includes('EDITED'));
  check('document grew by the inserted text',
    window.appGetBackend().text().length === before + 7,
    `${window.appGetBackend().text().length} vs ${before + 7}`);
  await settle();
  check('source panel mirrors the edit', window.document.querySelector('#source').value.includes('EDITED'));
}

console.log('\n── backend switching ──');
for (const kind of ['piece', 'slot', 'message']) {
  const button = window.document.querySelector(`[data-backend="${kind}"]`);
  const textBefore = window.appGetBackend().text();
  button.dispatchEvent(new window.Event('click', { bubbles: true }));
  await settle();
  eq(`switching to ${kind} preserves the document`, window.appGetBackend().text(), textBefore);
  check(`${kind} button is active`, button.classList.contains('active'));
}

console.log('\n── panel toggles ──');
{
  const blocksButton = window.document.querySelector('#panelToggles [data-panel="blocks"]');
  blocksButton.dispatchEvent(new window.Event('mousedown', { bubbles: true }));
  blocksButton.dispatchEvent(new window.Event('mouseup', { bubbles: true }));
  await settle();
  check('blocks pane hides on toggle',
    window.document.querySelector('.pane[data-panel="blocks"]').classList.contains('hidden'));
  blocksButton.dispatchEvent(new window.Event('mousedown', { bubbles: true }));
  blocksButton.dispatchEvent(new window.Event('mouseup', { bubbles: true }));
  await settle();
  check('blocks pane comes back',
    !window.document.querySelector('.pane[data-panel="blocks"]').classList.contains('hidden'));
}

console.log('\n── projection picker ──');
{
  const picker = window.document.querySelector('#blocks .projection-picker');
  eq('picker starts on full', picker.value, 'full');
  eq('picker lists every projection type',
    [...picker.options].map(o => o.value), window.Projections.PROJECTION_TYPES);
  picker.value = 'stats';
  picker.dispatchEvent(new window.Event('change', { bubbles: true }));
  await settle();
  check('choosing stats folds the block', window.appGetBackend().text().includes('characters:'));
  await settle();
  const live = window.document.querySelector('#blocks .projection-picker');
  eq('picker reflects the folded state after re-render', live.value, 'stats');
  live.value = 'full';
  live.dispatchEvent(new window.Event('change', { bubbles: true }));
  await settle();
  check('choosing full restores the block', !window.appGetBackend().text().includes('characters:'));
}

console.log('\n── reset ──');
{
  window.document.querySelector('#reset').dispatchEvent(new window.Event('click', { bubbles: true }));
  await settle();
  check('reset restores the sample', !window.appGetBackend().text().includes('EDITED'));
}

check('still no script errors at the end', scriptErrors.length === 0, scriptErrors.join(' | '));

console.log('\n=========================================================================');
if (failures.length) {
  console.log(`APP BOOT SUMMARY: ${failures.length} FAILED`);
  for (const failure of failures) console.log(`  - ${failure}`);
  console.log('=========================================================================');
  process.exit(1);
}
console.log(`APP BOOT SUMMARY: ALL PASS\n${passed} passed, 0 failed`);
console.log('=========================================================================');
process.exit(0);
