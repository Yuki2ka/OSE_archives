import fs from 'node:fs';
import vm from 'node:vm';
import { buildFullScenario } from './stress_scenario.js';

const root = new URL('.', import.meta.url);
const box = {
  console, Math, window: null, clearTimeout, setTimeout,
  requestAnimationFrame: (fn) => { fn(); return 0; },
  cancelAnimationFrame: () => {},
};
box.window = box;
vm.createContext(box);
for (const file of [
  'reference-utils.js', 'image-reference-parser.js', 'audio-reference-parser.js',
  'path-reference-parser.js', 'piece-backend.js', 'slot-backend.js',
  'chatml-parser.js', 'chat-document.js',
]) vm.runInContext(fs.readFileSync(new URL(file, root), 'utf8'), box, { filename: file });

function moveMessage(backend, id, direction) {
  const tree = box.ChatMLSyntax.parse(backend.text());
  const messages = tree.messages;
  const index = messages.findIndex((message) => message.id === id);
  const other = index + direction;
  if (index < 0 || other < 0 || other >= messages.length) return;
  if (typeof backend.moveMessage === 'function') {
    backend.moveMessage(id, direction);
    return;
  }
  const first = direction < 0 ? messages[other] : messages[index];
  const second = direction < 0 ? messages[index] : messages[other];
  const text = backend.text();
  const aEnd = first.closed ? first.closeEnd : first.bodyEnd;
  const bEnd = second.closed ? second.closeEnd : second.bodyEnd;
  const swapped = text.slice(second.openStart, bEnd) + text.slice(aEnd, second.openStart)
    + text.slice(first.openStart, aEnd);
  backend.applyEdit({ start: first.openStart, end: bEnd, inserted: swapped });
}

function deleteMessage(backend, id) {
  const tree = box.ChatMLSyntax.parse(backend.text());
  const message = tree.messages.find((item) => item.id === id);
  if (!message) return;
  if (typeof backend.deleteMessage === 'function') {
    backend.deleteMessage(id);
    return;
  }
  const text = backend.text();
  let end = message.closed ? message.closeEnd : message.bodyEnd;
  while (end < text.length && text[end] === '\n') end++;
  backend.applyEdit({ start: message.openStart, end, inserted: '' });
}

function run(backend) {
  for (const op of buildFullScenario(1).ops) {
    if (op.type === 'Load') backend.reset(op.text);
    else if (op.type === 'AppendMessage') {
      const current = backend.text();
      const prefix = !current || current.endsWith('\n') ? '' : '\n';
      const content = op.content || '';
      const body = !content || content.endsWith('\n') ? content : content + '\n';
      backend.applyEdit({
        start: current.length, end: current.length,
        inserted: `${prefix}<|im_start|>${op.role}\n${body}<|im_end|>\n`,
      });
    } else if (op.type === 'StreamIntoLast') {
      for (const chunk of op.chunks) {
        const tree = box.ChatMLSyntax.parse(backend.text());
        const end = tree.messages.at(-1).bodyEnd;
        backend.applyEdit({ start: end, end, inserted: chunk });
      }
    } else if (op.type === 'EditMessage') {
      const message = box.ChatMLSyntax.parse(backend.text()).messages[op.index];
      if (typeof backend.editMessageContent === 'function') {
        backend.editMessageContent(message.id, op.at, op.at, op.text);
      } else {
        const at = message.bodyStart + op.at;
        backend.applyEdit({ start: at, end: at, inserted: op.text });
      }
    } else if (op.type === 'EditBlockBody') {
      const block = backend.scan()[op.index];
      const at = op.at;
      if (typeof backend.editBlockBody === 'function') {
        backend.editBlockBody(block.id, at, at, op.text);
      } else {
        const absolute = block.bodyStart + at;
        backend.applyEdit({ start: absolute, end: absolute, inserted: op.text });
      }
    } else if (op.type === 'MoveMessage') {
      const message = box.ChatMLSyntax.parse(backend.text()).messages[op.index];
      moveMessage(backend, message.id, op.by);
    } else if (op.type === 'DeleteMessage') {
      const message = box.ChatMLSyntax.parse(backend.text()).messages[op.index];
      deleteMessage(backend, message.id);
    }
    if (backend.pump) {
      backend.pump.scheduled = false;
      backend.pump.drain();
    }
  }
  while (backend.pump?.depth) {
    backend.pump.scheduled = false;
    backend.pump.drain();
  }
  return { text: backend.text(), scan: backend.scan(), tree: box.ChatMLSyntax.parse(backend.text()) };
}

const results = [
  run(new box.MessageBackend()),
  run(new box.PieceBackend()),
  run(new box.SlotBackend()),
];
if (!results.every((result) => result.scan.length === 8)) throw new Error('stress visible block count is not 8');
if (!results.every((result) => result.text === results[0].text)) throw new Error('backend stress text mismatch');
if (!results.every((result) => result.tree.messages.length === 8)) throw new Error('stress message count mismatch');
console.log('ok full stress parity: 8 blocks, 8 messages');
