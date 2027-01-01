import fs from 'node:fs';
import vm from 'node:vm';

const root = new URL('.', import.meta.url);
const read = (name) => fs.readFileSync(new URL(name, root), 'utf8');

// The full backend has a debounced maintenance scan.  This test checks the
// synchronous source-to-parser contract, so timers must exist but must not
// keep Node alive for the 500 ms maintenance delay.
const box = {
  console,
  Math,
  requestAnimationFrame: (fn) => { fn(); return 0; },
  cancelAnimationFrame: () => {},
  setTimeout: () => 0,
  clearTimeout: () => {},
  window: null,
};
box.window = box;
vm.createContext(box);
for (const file of ['piece-backend.js','slot-backend.js','reference-utils.js','image-reference-parser.js','audio-reference-parser.js','path-reference-parser.js','chatml-parser.js','chat-document.js']) {
  vm.runInContext(read(file), box, { filename: file });
}

const start = box.ChatMLSyntax.START;
const end = box.ChatMLSyntax.END;
const doc = `${start}system\nA\n\`\`\`js\nx\n\`\`\`\n${end}\n${start}user\nB\n${end}\n`;

for (const Backend of [box.MessageBackend, box.PieceTextBackend, box.SlotBackend]) {
  const backend = new Backend();
  backend.reset(doc);
  let text = backend.text();
  let tree = box.ChatMLSyntax.parse(text);
  if (tree.messages.length !== 2 || tree.blocks.length !== 1) {
    throw new Error(`${backend.name}: parse mismatch`);
  }

  const block = tree.blocks[0];
  backend.applyEdit({ start: block.bodyEnd, end: block.bodyEnd, inserted: 'y' });
  if (backend.flush) backend.flush();
  text = backend.text();
  tree = box.ChatMLSyntax.parse(text, tree);
  if (!text.includes('xy') || tree.blocks.length !== 1) {
    throw new Error(`${backend.name}: projected edit mismatch`);
  }
  console.log(`ok ${backend.name}`);
}
