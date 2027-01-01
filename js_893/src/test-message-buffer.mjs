import fs from 'node:fs';
import vm from 'node:vm';

const root = new URL('.', import.meta.url);
const read = (name) => fs.readFileSync(new URL(name, root), 'utf8');
const box = { console, Math, window: null };
box.window = box;
vm.createContext(box);
for (const file of [
  'reference-utils.js', 'image-reference-parser.js', 'audio-reference-parser.js',
  'path-reference-parser.js', 'chatml-parser.js', 'chat-document.js',
]) vm.runInContext(read(file), box, { filename: file });

function assert(condition, message) {
  if (!condition) throw new Error(message);
}

let buffer = new box.MessageBuffer('hello');
let expected = 'hello';
for (const [start, count, inserted] of [
  [5, 0, ' world'],
  [0, 0, '😀 '],
  [3, 2, '中'],
  ['end', 0, '!'],
]) {
  const at = start === 'end' ? expected.length : start;
  buffer.splice(at, count, inserted);
  expected = expected.slice(0, at) + inserted + expected.slice(at + count);
  assert(String(buffer) === expected, `gap buffer mismatch after ${inserted}`);
}

const { START, END } = box.ChatMLSyntax;
const body = 'x'.repeat(50000);
const backend = new box.MessageBackend();
backend.reset(`${START}assistant\n${body}\n${END}\n`);
const message = backend.messages[0];
const parses = backend.document.stats.treeParses;
for (let i = 0; i < 1000; i++) {
  const at = message.contentLength == null ? message.content.length : message.contentLength;
  backend.editMessageContent(message.id, at, at, 'x');
}
assert(backend.document.stats.treeParses === parses, 'streaming edits re-parsed the tree');
assert(message.contentLength === body.length + 1 + 1000, 'message length is wrong');
assert(backend.text().endsWith(`x\n${END}\n`), 'serialized streamed message is wrong');
console.log('ok MessageBuffer / message streaming');
