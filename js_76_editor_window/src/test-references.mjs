/* v70: reference parsers + tree integration.
 *
 * Cross-checked against py_70/tests/test_image_reference_parser.py,
 * test_audio_reference_parser.py, and test_path_reference_parser.py.
 */
import fs from 'node:fs';
import vm from 'node:vm';

const root = new URL('.', import.meta.url);
const read = (name) => fs.readFileSync(new URL(name, root), 'utf8');

const box = { console, Math, TextEncoder, TextDecoder, window: null };
box.window = box;
vm.createContext(box);
for (const file of [
  'digest.js', 'reference-utils.js', 'image-reference-parser.js',
  'audio-reference-parser.js', 'path-reference-parser.js', 'chatml-parser.js',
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

const { START, END, parse } = box.ChatMLSyntax;
const images = box.ImageReferenceParser;
const audios = box.AudioReferenceParser;
const files = box.PathReferenceParser;

console.log('\n── image references ──');
{
  const text = 'see ![logo](images/avatar.png) and https://cdn.example.com/a.jpg here';
  const found = images.findImageReferences(text);
  eq('finds both image references', found.map(r => r.source),
    ['images/avatar.png', 'https://cdn.example.com/a.jpg']);
  eq('markdown span covers only the url', text.slice(found[0].start, found[0].end), 'images/avatar.png');
  eq('kinds are classified', found.map(r => r.kind), ['path', 'url']);
}
{
  const found = images.findImageReferences('data:image/png;base64,iVBORw0KGgo=');
  eq('data url is one reference', found.length, 1);
  eq('data url kind', found[0].kind, 'data');
}
{
  // A bare absolute string without a known image extension is prose, not a path.
  eq('rejects extensionless absolute path', images.findImageReferences('/1111').length, 0);
  eq('rejects prose word', images.findImageReferences('just a sentence.').length, 0);
  eq('accepts standalone relative line', images.findImageReferences('photos/cat.jpeg\n')[0].source, 'photos/cat.jpeg');
}
{
  const before = images.findImageReferences('a.png\n');
  images.assignStableImageIds([], before);
  const after = images.findImageReferences('prefix\na.png\n');
  images.assignStableImageIds(before, after);
  eq('image id survives a shift', after[0].id, before[0].id);
}

console.log('\n── audio references ──');
{
  const found = audios.findAudioReferences('intro\naudio/intro.mp3\n[clip](sounds/x.wav)\n');
  eq('finds both audio references', found.map(r => r.source), ['audio/intro.mp3', 'sounds/x.wav']);
  check('mp3 is audio', audios.isAudioReference('a/b.mp3'));
  check('png is not audio', !audios.isAudioReference('a/b.png'));
  check('trailing punctuation trimmed', audios.isAudioReference('a/b.mp3.'));
}

console.log('\n── file references ──');
{
  const found = files.findFileReferences('look at src/app.py and docs/spec.md\n');
  eq('finds prose-line paths', found.map(r => r.source).sort(), []);
  const lines = files.findFileReferences('src/app.py\nfree text\ndocs/spec.md\n');
  eq('finds standalone-line paths', lines.map(r => r.source), ['src/app.py', 'docs/spec.md']);
}
{
  // A path line directly above a fence names that block; the explorer owns it.
  const text = 'src/app.py\n```py\nprint(1)\n```\n';
  eq('skips a line that names a fenced block', files.findFileReferences(text).length, 0);
}
{
  const text = '```\nsrc/inside.py\n```\n';
  eq('skips paths inside a fence', files.findFileReferences(text).length, 0);
}
{
  // Media has dedicated cards, so the generic file parser must not duplicate it.
  eq('skips image paths', files.findFileReferences('img/a.png\n').length, 0);
  eq('skips audio paths', files.findFileReferences('snd/a.mp3\n').length, 0);
}

console.log('\n── tree integration ──');
{
  const doc = `${START}system\n`
    + `You are helpful.\n\n`
    + `![logo](images/avatar.png)\n`
    + `audio/intro.mp3\n`
    + `notes/todo.md\n`
    + `${END}\n`
    + `${START}user\nHi\n${END}\n`;
  const tree = parse(doc);
  eq('two messages', tree.messages.length, 2);
  eq('one image', tree.images.map(r => r.source), ['images/avatar.png']);
  eq('one audio', tree.audios.map(r => r.source), ['audio/intro.mp3']);
  eq('one file', tree.files.map(r => r.source), ['notes/todo.md']);
  const systemId = tree.messages[0].id;
  check('references are attributed to their message',
    tree.images[0].messageId === systemId
    && tree.audios[0].messageId === systemId
    && tree.files[0].messageId === systemId);

  // Offsets are absolute into the whole document.
  eq('image offsets are absolute', doc.slice(tree.images[0].start, tree.images[0].end), 'images/avatar.png');
  eq('audio offsets are absolute', doc.slice(tree.audios[0].start, tree.audios[0].end), 'audio/intro.mp3');
  eq('file offsets are absolute', doc.slice(tree.files[0].start, tree.files[0].end), 'notes/todo.md');

  // Editing an unrelated message must not re-key the reference cards.
  const edited = doc.replace('Hi', 'Hello there');
  const next = parse(edited, tree);
  eq('image id stable across an unrelated edit', next.images[0].id, tree.images[0].id);
  eq('audio id stable across an unrelated edit', next.audios[0].id, tree.audios[0].id);
  eq('file id stable across an unrelated edit', next.files[0].id, tree.files[0].id);
}
{
  // A fenced block and its name line must not also become a file card.
  const doc = `${START}user\nmain.py\n\`\`\`py\nprint(1)\n\`\`\`\n${END}\n`;
  const tree = parse(doc);
  eq('one fenced block', tree.blocks.length, 1);
  eq('block name is the path line', tree.blocks[0].name, 'main.py');
  eq('no duplicate file card for a block name', tree.files.length, 0);
}
{
  const tree = parse(`${START}user\nplain\n${END}\n`);
  eq('empty reference arrays exist', [tree.images.length, tree.audios.length, tree.files.length], [0, 0, 0]);
}

console.log('\n=========================================================================');
if (failures.length) {
  console.log(`REFERENCE TEST SUMMARY: ${failures.length} FAILED`);
  for (const failure of failures) console.log(`  - ${failure}`);
  console.log('=========================================================================');
  process.exit(1);
}
console.log(`REFERENCE TEST SUMMARY: ALL PASS\n${passed} passed, 0 failed`);
console.log('=========================================================================');
