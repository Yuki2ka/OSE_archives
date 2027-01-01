/* KV highlighting in a real DOM: underlay wiring, metrics alignment, and the
 * IMAGINE KV CACHED button driving the same path a finished LLM reply does.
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
  url: 'http://localhost/',
  virtualConsole,
  pretendToBeVisual: true,
});
const { window } = dom;
window.requestAnimationFrame = (fn) => setTimeout(() => fn(Date.now()), 0);
window.cancelAnimationFrame = (id) => clearTimeout(id);
window.HTMLElement.prototype.scrollTo = () => {};

for (const tag of [...window.document.querySelectorAll('script[src]')]) {
  const script = window.document.createElement('script');
  script.textContent = fs.readFileSync(path.join(projectRoot, tag.getAttribute('src')), 'utf8');
  try { window.document.head.appendChild(script); }
  catch (error) { scriptErrors.push(`${tag.getAttribute('src')}: ${error.message}`); }
}

const settle = () => new Promise(resolve => setTimeout(resolve, 30));
await settle();

const doc = window.document;
const source = doc.querySelector('#source');
const underlay = doc.querySelector('#kvUnderlay');
const kvStatus = doc.querySelector('#kvStatus');
const greenText = () => underlay.querySelector('.kv-green')?.textContent ?? null;
const pinkText = () => underlay.querySelector('.kv-pink')?.textContent ?? null;

function typeInSource(newValue) {
  source.value = newValue;
  source.dispatchEvent(new window.Event('input', { bubbles: true }));
}

console.log('\n── markup ──');
check('no script errors on load', scriptErrors.length === 0, scriptErrors.join(' | '));
check('underlay exists', Boolean(underlay));
check('underlay is inside the source wrap', underlay?.parentElement?.id === 'sourceWrap');
check('textarea is inside the same wrap', source?.parentElement?.id === 'sourceWrap');
check('underlay is hidden from assistive tech', underlay.getAttribute('aria-hidden') === 'true');
check('underlay precedes the textarea in the DOM',
  underlay.compareDocumentPosition(source) & window.Node.DOCUMENT_POSITION_FOLLOWING);
check('IMAGINE KV CACHED button exists', Boolean(doc.querySelector('#kvImagine')));
check('kv status slot exists', Boolean(kvStatus));

console.log('\n── metrics alignment ──');
{
  // If these differ, the painted ranges drift away from the glyphs they mark.
  // This is the one genuinely fragile part of the underlay approach.
  const a = window.getComputedStyle(source);
  const b = window.getComputedStyle(underlay);
  for (const property of [
    'fontFamily', 'fontSize', 'lineHeight', 'letterSpacing', 'wordSpacing',
    'paddingTop', 'paddingRight', 'paddingBottom', 'paddingLeft',
    'borderTopWidth', 'borderLeftWidth', 'whiteSpace', 'tabSize',
  ]) {
    eq(`${property} matches`, b[property], a[property]);
  }
}

console.log('\n── nothing cached yet ──');
{
  eq('underlay is empty before any inference', underlay.childNodes.length, 0);
  eq('status is empty before any inference', kvStatus.textContent, '');
  check('tracker is inactive', !window.appKvTracker().active);
}

console.log('\n── imagine button marks everything green ──');
{
  doc.querySelector('#kvImagine').dispatchEvent(new window.Event('click', { bubbles: true }));
  await settle();
  const text = window.appGetBackend().text();
  check('tracker became active', window.appKvTracker().active);
  eq('green covers the whole document', greenText(), text);
  eq('nothing is pink', pinkText(), '');
  check('status reports full reuse', kvStatus.textContent.includes('100% reusable'), kvStatus.textContent);
  check('status shows the green swatch', Boolean(kvStatus.querySelector('.kv-swatch.green')));
}

console.log('\n── editing splits green and pink ──');
{
  const before = window.appGetBackend().text();
  // Change a character in the middle of the document.
  const at = Math.floor(before.length / 2);
  typeInSource(before.slice(0, at) + 'Z' + before.slice(at + 1));
  await settle();

  const current = window.appGetBackend().text();
  const green = greenText();
  const pink = pinkText();
  check('green and pink both rendered', green !== null && pink !== null);
  eq('the two spans reconstruct the document exactly', green + pink, current);
  check('green is shorter than the whole document', green.length < current.length);
  check('the edit is inside the pink region', pink.includes('Z'));
  check('green ends on a line boundary',
    green.length === 0 || green.endsWith('\n'),
    JSON.stringify(green.slice(-12)));
  check('status reports partial reuse', /\d+% reusable/.test(kvStatus.textContent), kvStatus.textContent);
  check('status shows the pink swatch', Boolean(kvStatus.querySelector('.kv-swatch.pink')));
}

console.log('\n── undo restores full green ──');
{
  const cached = window.appKvTracker().cachedText;
  typeInSource(cached);
  await settle();
  eq('green is whole again', greenText(), cached);
  eq('pink is empty again', pinkText(), '');
  check('status is back to full reuse', kvStatus.textContent.includes('100% reusable'), kvStatus.textContent);
}

console.log('\n── appending does not break the cache ──');
{
  const cached = window.appKvTracker().cachedText;
  typeInSource(cached + 'a brand new trailing line\n');
  await settle();
  eq('green still covers the cached prompt', greenText(), cached);
  eq('only the new text is pink', pinkText(), 'a brand new trailing line\n');
  check('status shows partial but high reuse',
    !kvStatus.textContent.includes('100% reusable'), kvStatus.textContent);
}

console.log('\n── re-marking after a reply ──');
{
  // This is the call a finished LLM stream makes.
  window.appKvMarkInferred('test');
  await settle();
  eq('everything is green again', pinkText(), '');
  check('status is full reuse', kvStatus.textContent.includes('100% reusable'), kvStatus.textContent);
}

console.log('\n── reset clears the snapshot ──');
{
  doc.querySelector('#reset').dispatchEvent(new window.Event('click', { bubbles: true }));
  await settle();
  check('tracker is inactive after reset', !window.appKvTracker().active);
  eq('underlay is cleared', underlay.childNodes.length, 0);
  eq('status is cleared', kvStatus.textContent, '');
}

console.log('\n── survives a backend switch ──');
{
  doc.querySelector('#kvImagine').dispatchEvent(new window.Event('click', { bubbles: true }));
  await settle();
  const cached = window.appKvTracker().cachedText;

  for (const kind of ['piece', 'slot', 'message']) {
    doc.querySelector(`[data-backend="${kind}"]`).dispatchEvent(new window.Event('click', { bubbles: true }));
    await settle();
    // The cached prompt belongs to the conversation, not the storage engine.
    eq(`${kind}: snapshot is preserved`, window.appKvTracker().cachedText, cached);
    eq(`${kind}: document stays fully green`, pinkText(), '');
  }
}

console.log('\n── hidden panel is not painted ──');
{
  const sourceToggle = doc.querySelector('#panelToggles [data-panel="source"]');
  sourceToggle.dispatchEvent(new window.Event('mousedown', { bubbles: true }));
  sourceToggle.dispatchEvent(new window.Event('mouseup', { bubbles: true }));
  await settle();
  check('source pane is hidden',
    doc.querySelector('.pane[data-panel="source"]').classList.contains('hidden'));
  eq('status readout is cleared while hidden', kvStatus.textContent, '');

  sourceToggle.dispatchEvent(new window.Event('mousedown', { bubbles: true }));
  sourceToggle.dispatchEvent(new window.Event('mouseup', { bubbles: true }));
  await settle();
  check('painting resumes when shown again', greenText() !== null);
}

console.log('\n── scroll mirroring ──');
{
  source.scrollTop = 42;
  source.scrollLeft = 17;
  source.dispatchEvent(new window.Event('scroll', { bubbles: true }));
  await settle();
  eq('underlay mirrors scrollTop', underlay.scrollTop, 42);
  eq('underlay mirrors scrollLeft', underlay.scrollLeft, 17);
}

check('still no script errors at the end', scriptErrors.length === 0, scriptErrors.join(' | '));

console.log('\n=========================================================================');
if (failures.length) {
  console.log(`KV DOM SUMMARY: ${failures.length} FAILED`);
  for (const failure of failures) console.log(`  - ${failure}`);
  console.log('=========================================================================');
  process.exit(1);
}
console.log(`KV DOM SUMMARY: ALL PASS\n${passed} passed, 0 failed`);
console.log('=========================================================================');
process.exit(0);
