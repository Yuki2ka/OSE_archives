import fs from 'node:fs';
import vm from 'node:vm';

const root = new URL('.', import.meta.url);
const read = (name) => fs.readFileSync(new URL(name, root), 'utf8');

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
for (const file of ['reference-utils.js','image-reference-parser.js','audio-reference-parser.js','path-reference-parser.js','chatml-parser.js','chat-document.js']) {
  vm.runInContext(read(file), box, { filename: file });
}

const { START, END } = box.ChatMLSyntax;
const doc = `${START}system\nIntro\n\nmain.js\n\`\`\`js\nconsole.log(1)\n\`\`\`\n${END}\n${START}user\nRun it\n${END}\n`;

function assert(cond, message) {
  if (!cond) throw new Error(message);
}

const backend = new box.MessageBackend();
backend.reset(doc);
assert(backend.messages.length === 2, 'parses messages into Message[]');
const firstId = backend.messages[0].id;
let tree = backend.tree();
assert(tree.messages[0].id === firstId, 'tree preserves message id');
assert(tree.blocks.length === 1, 'tree finds code block');
const parses = backend.document.stats.treeParses;

backend.editMessageContent(firstId, 0, 0, 'FAST ');
assert(backend.messages[0].content.startsWith('FAST Intro'), 'message edit mutates Message.content');
assert(backend.document.stats.treeParses === parses, 'message edit does not parse tree immediately');
assert(backend.text().includes('FAST Intro'), 'ChatML view reflects Message.content');

tree = backend.tree();
const blockId = tree.blocks[0].id;
const parsesAfterTree = backend.document.stats.treeParses;
backend.editBlockBody(blockId, 0, 0, '// ');
backend.editBlockBody(blockId, 3, 3, 'edited\n');
assert(backend.messages[0].content.includes('// edited\nconsole.log(1)'), 'block edits write back into owning message');
assert(backend.document.stats.treeParses === parsesAfterTree, 'cached block range avoids reparse per block edit');

backend.setMessageRole(firstId, 'assistant');
backend.moveMessage(firstId, +1);
assert(backend.messages[1].id === firstId, 'message move preserves id');
assert(backend.tree().messages[1].role === 'assistant', 'role change visible in tree');
backend.deleteMessage(backend.messages[0].id);
assert(backend.messages.length === 1 && backend.messages[0].id === firstId, 'delete message updates Message[]');

console.log('ok MessageBackend / ChatDocument');
