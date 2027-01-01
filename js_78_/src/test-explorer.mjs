import fs from 'node:fs';
import vm from 'node:vm';

const root = new URL('.', import.meta.url);
const read = (name) => fs.readFileSync(new URL(name, root), 'utf8');

// Minimal browser-ish sandbox with crypto/TextEncoder
const box = {
  console,
  Math,
  TextEncoder,
  crypto,
  performance: { now: () => Number(process.hrtime.bigint()) / 1e6 },
  requestAnimationFrame: (cb) => setImmediate(() => cb(0)),
  setTimeout, clearTimeout, setInterval, clearInterval,
  URL: { createObjectURL: () => "blob:x", revokeObjectURL() {} },
  Blob: class {},
  window: null,
};
box.window = box;
box.global = box;
vm.createContext(box);

for (const file of [
  'piece-backend.js',
  'slot-backend.js',
  'reference-utils.js',
  'image-reference-parser.js',
  'audio-reference-parser.js',
  'path-reference-parser.js',
  'chatml-parser.js',
  'file-blocks.js',
  'signature-extractor.js',
  'fs-adapter.js',
  'explorer-engine.js'
]) {
  vm.runInContext(read(file), box, { filename: file });
}

const { START, END, parse } = box.ChatMLSyntax;
const { extFor, langForExt, fenceFor, buildChunk, chunkSpan, insertionFor, snapOutsideBlocks } = box.FileBlocks;
const { supportsSignatures, extractSignatures } = box.SignatureExtractor;
const { MemoryFsAdapter } = box.FsAdapters;
const { Attachment, AttachmentStore, ExplorerEngine } = box.ExplorerEngine;
const PieceBackend = box.PieceTextBackend;

function doc(...messages) {
  let parts = [];
  for (const [role, body] of messages) {
    parts.push(`${START}${role}\n${body}\n${END}\n`);
  }
  return parts.join('');
}

const SAMPLE = doc(
  ['system', 'You are terse.'],
  ['user', 'Please look at my files.']
);

const PY_SOURCE = "def alpha(x):\n\treturn x\n\nclass Beta:\n\tdef gamma(self):\n\t\tpass\n";

let passed = 0;
let failed = 0;

function assertEqual(actual, expected, msg) {
  if (actual === expected) {
    passed++;
    console.log(`  PASSED: ${msg}`);
  } else {
    failed++;
    console.error(`  FAILED: ${msg} (got: ${JSON.stringify(actual)}, expected: ${JSON.stringify(expected)})`);
  }
}

function assertTrue(val, msg) {
  assertEqual(!!val, true, msg);
}

function assertFalse(val, msg) {
  assertEqual(!!val, false, msg);
}

// Helper block tests
console.log("=== Testing FileBlocks and SignatureExtractor helpers ===");

assertEqual(extFor("a/b/x.PY"), "py", "extFor handles uppercase");
assertEqual(extFor("Makefile"), "makefile", "extFor handles Makefile");
assertEqual(extFor("archive.tar.gz"), "gz", "extFor handles double extensions");

assertEqual(langForExt("py"), "py", "langForExt standard python");
assertEqual(langForExt("unknownext"), "", "langForExt unknown ext");

assertEqual(fenceFor("plain"), "```", "fenceFor standard body");
assertEqual(fenceFor("uses ``` inside"), "````", "fenceFor nested fence");
assertEqual(fenceFor("````"), "`````", "fenceFor complex fence");

const mockEngine = new ExplorerEngine(null, null, null, "/root/w");
assertEqual(mockEngine.displayPath("/root/w/src/a.py"), "src/a.py", "displayPath relative");
assertEqual(mockEngine.displayPath("/elsewhere/b.py"), "/elsewhere/b.py", "displayPath external absolute");

// buildChunk test
const chunk = buildChunk("src/a.py", "print(1)", "py");
const parsedText = doc(['user', 'hello\n\n' + chunk]);
const tree = parse(parsedText);
assertEqual(tree.blocks.length, 1, "parse finds one block");
assertEqual(tree.blocks[0].name, "src/a.py", "block name is correct displayPath");
assertEqual(parsedText.slice(tree.blocks[0].bodyStart, tree.blocks[0].bodyEnd), "print(1)", "block body is correct");


// Chunk span and insertion tests
console.log("\n=== Testing ChunkSpan and InsertionFor ===");

async function testRoundtrip(beforeBody, afterBody = "") {
  const chunk = buildChunk("src/a.py", "print(1)", "py");
  const base = doc(['user', beforeBody.replace(/\n$/, '') || "hello"]);
  const tree1 = parse(base);
  const message = tree1.messages[0];
  let position = message.bodyEnd;
  const { position: finalPos, inserted, padded } = insertionFor(base, position, chunk);
  const text = base.slice(0, finalPos) + inserted + base.slice(finalPos);
  const tree2 = parse(text);
  const block = tree2.blocks.find(b => b.name === "src/a.py");
  assertTrue(!!block, "block found after insertion");
  const span = chunkSpan(text, block);
  let start = span.start;
  if (padded && text[start - 1] === "\n" && text[start - 2] === "\n") {
    start -= 1;
  }
  const restored = text.slice(0, start) + text.slice(span.end);
  assertEqual(restored, base, `roundtrip exact match for body: ${JSON.stringify(beforeBody)}`);
}

await testRoundtrip("hello");
await testRoundtrip("hello\n");

// empty message insertion test
{
  const chunk = buildChunk("x.txt", "data", "");
  const base = doc(['user', '']);
  const tree1 = parse(base);
  const message = tree1.messages[0];
  const { position: finalPos, inserted, padded } = insertionFor(base, message.bodyEnd, chunk);
  assertFalse(padded, "empty body needs no separator padding");
  const text = base.slice(0, finalPos) + inserted + base.slice(finalPos);
  const tree2 = parse(text);
  const block = tree2.blocks.find(b => b.name === "x.txt");
  assertTrue(!!block, "block found for empty message insert");
  const span = chunkSpan(text, block);
  assertEqual(text.slice(0, span.start) + text.slice(span.end), base, "empty message delete exact match");
}

// snapOutsideBlocks test
{
  const chunk = buildChunk("a.py", "print(1)", "py");
  const text = doc(['user', 'top\n\n' + chunk + '\n\nbottom']);
  const tree = parse(text);
  const message = tree.messages[0];
  const block = tree.blocks[0];
  const inside = Math.floor((block.bodyStart + block.bodyEnd) / 2);
  const snapped = snapOutsideBlocks(inside, message, tree.blocks, text);
  const span = chunkSpan(text, block);
  assertEqual(snapped, span.end, "snaps outside block body to span.end");
  assertEqual(snapOutsideBlocks(message.bodyStart, message, tree.blocks, text), message.bodyStart, "does not snap when already outside block");
}


// ExplorerEngine core tests
console.log("\n=== Testing ExplorerEngine ===");

class EngineHarness {
  constructor() {
    this.root = "/root/w";
    this.adapter = new MemoryFsAdapter({
      "src/mod.py": PY_SOURCE,
      "notes.txt": "plain notes\n"
    });
    this.backend = new PieceBackend();
    this.backend.reset(SAMPLE);
    this.store = new AttachmentStore("test_harness");
    this.engine = new ExplorerEngine(this.backend, this.adapter, this.store, this.root);
  }

  tree() {
    return parse(this.backend.text());
  }

  userId() {
    return this.tree().messages.find(m => m.role === "user").id;
  }

  async cycle(path) {
    const res = await this.engine.cycle(path, this.tree(), this.userId());
    assertTrue(res.ok, `cycle op ok for ${path}: ${res.message}`);
    return res;
  }
}

// 1. full attach inserts named chunk
{
  const h = new EngineHarness();
  await h.cycle("src/mod.py");
  const tree = h.tree();
  const block = tree.blocks.find(b => b.name === "src/mod.py");
  assertTrue(!!block, "block for src/mod.py is inserted");
  const body = h.backend.text().slice(block.bodyStart, block.bodyEnd);
  assertEqual(body, PY_SOURCE, "block body has full python source");
  assertEqual(await h.engine.modeFor("src/mod.py", h.userId()), "full", "mode is full");
}

// 2. full cycle is byte exact
{
  const h = new EngineHarness();
  const base = h.backend.text();
  await h.cycle("src/mod.py"); // none -> full
  const afterFull = h.backend.text();
  await h.cycle("src/mod.py"); // full -> signature
  assertTrue(h.backend.text().includes("def alpha(x)"), "signature has def alpha");
  assertFalse(h.backend.text().includes("return x"), "signature has no return x");
  await h.cycle("src/mod.py"); // signature -> none
  assertEqual(h.backend.text(), base, "none mode is back to base exactly");
  await h.cycle("src/mod.py"); // none -> full again
  assertEqual(h.backend.text(), afterFull, "full mode after restore matches exactly");
}

// 3. rapid double cycle stable
{
  const h = new EngineHarness();
  await h.cycle("src/mod.py"); // none -> full
  const firstFull = h.backend.text();
  for (let i = 0; i < 2; i++) {
    await h.cycle("src/mod.py"); // full -> signature
    await h.cycle("src/mod.py"); // signature -> none
    await h.cycle("src/mod.py"); // none -> full
  }
  assertEqual(h.backend.text(), firstFull, "rapid cycles are stable and exact");
}

// 4. unsupported ext skips signature
{
  const h = new EngineHarness();
  await h.cycle("notes.txt"); // none -> full
  const baseLen = h.backend.text().length;
  const res = await h.cycle("notes.txt"); // full -> none (since txt has no signatures)
  assertEqual(res.mode, "none", "notes.txt skipped signature and cycled straight to none");
  assertTrue(h.backend.text().length < baseLen, "reverted back successfully");
}

// 5. reattach after none survives other message edit
{
  const h = new EngineHarness();
  await h.cycle("src/mod.py");
  const fullDoc = h.backend.text();
  await h.cycle("src/mod.py"); // signature
  await h.cycle("src/mod.py"); // none
  
  // Edit the *system* message
  const tree = h.tree();
  const system = tree.messages.find(m => m.role === "system");
  h.backend.applyEdit({
    start: system.bodyStart, end: system.bodyStart,
    inserted: "PREFIX "
  });
  
  await h.cycle("src/mod.py"); // none -> full
  const tree2 = h.tree();
  const block = tree2.blocks.find(b => b.name === "src/mod.py");
  const body = h.backend.text().slice(block.bodyStart, block.bodyEnd);
  assertEqual(body, PY_SOURCE, "restored body is correct");
  
  // check that it is inside user message
  const user = tree2.messages.find(m => m.role === "user");
  assertTrue(block.openStart >= user.bodyStart && block.bodyEnd <= user.bodyEnd, "is inside user message body");
  assertEqual(h.backend.text(), fullDoc.replace("You are terse.", "PREFIX You are terse."), "prefix shift is correct");
}

// 6. edits in full mode survive none cycle
{
  const h = new EngineHarness();
  await h.cycle("src/mod.py");
  let tree = h.tree();
  let block = tree.blocks.find(b => b.name === "src/mod.py");
  h.backend.applyEdit({
    start: block.bodyStart, end: block.bodyStart,
    inserted: "# edited\n"
  });
  await h.cycle("src/mod.py"); // signature (captures edit)
  await h.cycle("src/mod.py"); // none
  await h.cycle("src/mod.py"); // full
  tree = h.tree();
  block = tree.blocks.find(b => b.name === "src/mod.py");
  const body = h.backend.text().slice(block.bodyStart, block.bodyEnd);
  assertTrue(body.startsWith("# edited\n"), "edits are preserved in full text cache");
}

// 7. deleted disk file still round-trips from full text cache
{
  const h = new EngineHarness();
  await h.cycle("src/mod.py");
  await h.cycle("src/mod.py"); // signature
  await h.cycle("src/mod.py"); // none
  
  // Simulate deleting the file from the adapter
  h.adapter.files.delete("src/mod.py");
  const res = await h.cycle("src/mod.py"); // should recover from full_text cache
  assertEqual(res.mode, "full", "cycled to full successfully using cache");
  assertTrue(h.backend.text().includes("class Beta"), "recovered content correct");
}

// 8. anchor clamped when message shrinks
{
  const h = new EngineHarness();
  await h.cycle("src/mod.py");
  await h.cycle("src/mod.py"); // signature
  await h.cycle("src/mod.py"); // none
  
  let tree = h.tree();
  const user = tree.messages.find(m => m.role === "user");
  h.backend.applyEdit({
    start: user.bodyStart, end: user.bodyEnd,
    inserted: "tiny"
  });
  
  const res = await h.cycle("src/mod.py");
  assertTrue(res.ok, "clamps correctly without crash");
  tree = h.tree();
  const block = tree.blocks.find(b => b.name === "src/mod.py");
  const user2 = tree.messages.find(m => m.role === "user");
  assertTrue(block.openStart >= user2.bodyStart, "clamp remains in bounds");
}


// Reconcile and folders
console.log("\n=== Testing Reconcile and Folders ===");

// 1. hand-deleted chunk downgrades to none
{
  const h = new EngineHarness();
  await h.cycle("src/mod.py");
  let tree = h.tree();
  const block = tree.blocks.find(b => b.name === "src/mod.py");
  const span = chunkSpan(h.backend.text(), block);
  h.backend.applyEdit({ start: span.start, end: span.end, inserted: "" });
  
  const changed = await h.engine.reconcile(h.tree());
  assertTrue(changed, "reconcile reported change");
  assertEqual(await h.engine.modeFor("src/mod.py", h.userId()), "", "mode is now empty");
  const record = await h.engine.store.get("src/mod.py", h.userId());
  assertTrue(!!record, "record link kept");
  assertEqual(record.mode, "none", "record downgraded to none");
}

// 2. folder mode aggregation
{
  const h = new EngineHarness();
  h.adapter.files.set("src/other.py", { content: "def x():\n\tpass\n", mtime: Date.now(), size: 15 });
  const uid = h.userId();
  await h.cycle("src/mod.py"); // full
  assertEqual(await h.engine.folderMode("src", uid), "full", "folderMode src is full");
  await h.engine.setMode("src/other.py", h.tree(), uid, "signature");
  assertEqual(await h.engine.folderMode("src", uid), "...", "folderMode is mixed");
}

// 3. same file in two messages
{
  const h = new EngineHarness();
  const systemId = h.tree().messages.find(m => m.role === "system").id;
  const userId = h.userId();
  await h.engine.setMode("src/mod.py", h.tree(), userId, "full");
  await h.engine.setMode("src/mod.py", h.tree(), systemId, "signature");
  assertEqual(await h.engine.modeFor("src/mod.py", userId), "full", "user msg is full");
  assertEqual(await h.engine.modeFor("src/mod.py", systemId), "signature", "system msg is signature");
  assertEqual(h.tree().blocks.filter(b => b.name === "src/mod.py").length, 2, "2 blocks inserted overall");
}

// 4. store persists
{
  const h = new EngineHarness();
  await h.cycle("src/mod.py");
  await h.cycle("src/mod.py"); // signature
  
  // instantiate new engine on the same store
  const engine2 = new ExplorerEngine(h.backend, h.adapter, h.store, h.root);
  assertEqual(await engine2.modeFor("src/mod.py", h.userId()), "signature", "restored signature mode successfully");
}

// 5. external paths
{
  const h = new EngineHarness();
  h.adapter.files.set("/outside/external.js", { content: "def ext():\n\tpass\n", mtime: Date.now(), size: 15 });
  await h.engine.setMode("/outside/external.js", h.tree(), h.userId(), "full");
  assertEqual(await h.engine.modeFor("/outside/external.js", h.userId()), "full", "external file works");
  const extPaths = await h.engine.externalPaths();
  assertEqual(extPaths.length, 1, "has one external path");
  assertEqual(extPaths[0], "/outside/external.js", "external path is correct");
}

console.log("\n=========================================================================");
console.log(`EXPLORER TEST SUMMARY: ${failed === 0 ? "ALL PASS" : "FAILURES"}`);
console.log(`${passed} passed, ${failed} failed`);
console.log(`=========================================================================`);
process.exit(failed === 0 ? 0 : 1);
