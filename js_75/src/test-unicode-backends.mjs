/*
 * Unit and Unicode-handling tests for the JS swappable sync backends.
 * Covers standard scenarios and edge cases with multibyte / surrogate pair
 * characters like emoji, Cyrillic, Chinese, and Arabic.
 */
import fs from "node:fs";
import vm from "node:vm";
import { fileURLToPath } from "node:url";

const root = new URL(".", import.meta.url);
const read = (name) => fs.readFileSync(new URL(name, root), "utf8");

// Minimal browser-ish sandbox.
function makeSandbox() {
  const sb = {
    console,
    performance: { now: () => Number(process.hrtime.bigint()) / 1e6 },
    requestAnimationFrame: (cb) => setImmediate(() => cb(0)),
    setTimeout, clearTimeout, setInterval, clearInterval,
    URL: { createObjectURL: () => "blob:x", revokeObjectURL() {} },
    Worker: class { postMessage() {} onmessage = null; onerror = null; },
    Blob: class {},
    Math, Float64Array, Date,
  };
  sb.window = sb;
  sb.global = sb;
  vm.createContext(sb);
  for (const f of ["piece-backend.js", "slot-backend.js"]) {
    vm.runInContext(read(f), sb, { filename: f });
  }
  return sb;
}

function makeBackend(sb, kind) {
  return kind === "slot" ? new sb.SlotBackend() : new sb.PieceBackend();
}

function flush(B) {
  if (B.pump) {
    let g = 0;
    while (B.pump.depth && g++ < 1e6) B.pump.drain();
  }
}

// Assert framework
let passed = 0, failed = 0;
function ok(cond, msg) {
  if (cond) {
    passed++;
    console.log("  ok   - " + msg);
  } else {
    failed++;
    console.log("  FAIL - " + msg);
  }
}
function eq(a, b, msg) {
  ok(a === b, `${msg} (got ${JSON.stringify(a)}, want ${JSON.stringify(b)})`);
}

const DOC = [
  "Overview", "",
  "Alpha", "```", "code A", "```", "",
  "Beta", "```", "code B", "```", ""
].join("\n");

console.log("\n=========================================================================");
console.log("Running standard JS backend tests (adapted for js_unicode)");
console.log("=========================================================================");

// [1] prose / block offset mapping (no overlap, round-trip)
console.log("\n[1] prose / block offset mapping");
for (const kind of ["piece", "slot"]) {
  const sb = makeSandbox();
  const B = makeBackend(sb, kind); B.reset(DOC);
  eq(B.text(), DOC, `${kind}: text round-trips`);
  const blocks = B.scan();
  eq(blocks.length, 2, `${kind}: two blocks`);
  const a = blocks[0], b = blocks[1];
  ok(a.bodyStart < a.bodyEnd && b.bodyStart < b.bodyEnd, `${kind}: positive body ranges`);
  ok(a.bodyEnd <= b.bodyStart, `${kind}: blocks do not overlap`);
  eq(B.text().slice(a.bodyStart, a.bodyEnd), "code A", `${kind}: block A body correct`);
  eq(B.text().slice(b.bodyStart, b.bodyEnd), "code B", `${kind}: block B body correct`);
}

// [2] live per-keystroke sync
console.log("\n[2] live per-keystroke sync");
for (const kind of ["piece", "slot"]) {
  const sb = makeSandbox();
  const B = makeBackend(sb, kind); B.reset(DOC);
  let log = [];
  for (const ch of "XYZ") {
    const blk = B.scan()[0];
    B.applyEdit({ start: blk.bodyEnd, end: blk.bodyEnd, inserted: ch });
    flush(B);
    log.push(B.text().slice(B.scan()[0].bodyStart, B.scan()[0].bodyEnd));
  }
  eq(log.join("|"), "code AX|code AXY|code AXYZ", `${kind}: progressive block->source`);
}

// [3] delete key sync (equal-adjacent chars)
console.log("\n[3] delete key sync with adjacent equal chars");
for (const kind of ["piece", "slot"]) {
  const sb = makeSandbox();
  const B = makeBackend(sb, kind); B.reset(DOC);
  const blk = B.scan()[0];
  B.applyEdit({ start: blk.bodyStart + 1, end: blk.bodyStart + 2, inserted: "" });
  flush(B);
  eq(B.text().slice(B.scan()[0].bodyStart, B.scan()[0].bodyEnd), "cde A", `${kind}: delete equal-adjacent char syncs`);
}

// [4] block name sync via source rename
console.log("\n[4] block name sync via source rename");
for (const kind of ["piece", "slot"]) {
  const sb = makeSandbox();
  const B = makeBackend(sb, kind); B.reset(DOC);
  const i = B.text().indexOf("Alpha");
  B.applyEdit({ start: i, end: i + 5, inserted: "Gamma" });
  flush(B);
  eq(B.text(), DOC.replace("Alpha", "Gamma"), `${kind}: rename keeps text correct`);
  eq(B.scan()[0].name, "Gamma", `${kind}: block name updated to Gamma`);
}

// [5] name length changes
console.log("\n[5] name length changes (shorten / lengthen)");
for (const kind of ["piece", "slot"]) {
  const sb = makeSandbox();
  const B = makeBackend(sb, kind); B.reset(DOC);
  let i = B.text().indexOf("Alpha");
  B.applyEdit({ start: i, end: i + 5, inserted: "Z" }); flush(B);
  eq(B.scan()[0].name, "Z", `${kind}: name shorten Alpha->Z`);
  i = B.text().indexOf("Z\n");
  B.applyEdit({ start: i, end: i + 1, inserted: "Zebra" }); flush(B);
  eq(B.scan()[0].name, "Zebra", `${kind}: name lengthen Z->Zebra`);
  const b = B.scan()[0];
  B.applyEdit({ start: b.bodyStart, end: b.bodyStart, inserted: "X" }); flush(B);
  eq(B.text().slice(B.scan()[0].bodyStart, B.scan()[0].bodyEnd), "Xcode A", `${kind}: body edit still works after renames`);
}

// [6] unnamed -> set new name
console.log("\n[6] unnamed -> set new name");
for (const kind of ["piece", "slot"]) {
  const sb = makeSandbox();
  const B = makeBackend(sb, kind); B.reset(DOC);
  const i = B.text().indexOf("Alpha");
  B.applyEdit({ start: i, end: i + 6, inserted: "" }); flush(B);
  eq(B.scan()[0].unnamed, true, `${kind}: block becomes unnamed after name delete`);
  const fence = B.text().indexOf("```");
  B.applyEdit({ start: fence, end: fence, inserted: "Gamma\n" }); flush(B);
  eq(B.scan()[0].name, "Gamma", `${kind}: new name set on previously-unnamed block`);
  ok(B.text().startsWith("Overview\n\nGamma\n```"), `${kind}: new name placed before fence`);
}

console.log("\n=========================================================================");
console.log("Running new Unicode and multibyte character tests");
console.log("=========================================================================");

// [10] Unicode round-trip and scanning with non-ASCII BMP characters (Arabic, Cyrillic, Chinese)
console.log("\n[10] Unicode round-trip and scanning with non-ASCII BMP scripts");
const UNI_DOC = [
  "Привет", "",
  "中文ブロック", "```", "content: 中国、日本、한국", "```", "",
  "مرحبا", "```", "content: السلام عليكم", "```", ""
].join("\n");

for (const kind of ["piece", "slot"]) {
  const sb = makeSandbox();
  const B = makeBackend(sb, kind); B.reset(UNI_DOC);
  eq(B.text(), UNI_DOC, `${kind}: multibyte non-ASCII text round-trips`);
  const blocks = B.scan();
  eq(blocks.length, 2, `${kind}: two multilingual blocks scanned`);
  eq(blocks[0].name, "中文ブロック", `${kind}: scanned block 0 name is correct`);
  eq(blocks[1].name, "مرحبا", `${kind}: scanned block 1 name is correct`);

  const a = blocks[0], b = blocks[1];
  eq(B.text().slice(a.bodyStart, a.bodyEnd), "content: 中国、日本、한국", `${kind}: block 0 body correct`);
  eq(B.text().slice(b.bodyStart, b.bodyEnd), "content: السلام عليكم", `${kind}: block 1 body correct`);
}

// [11] Handling of surrogate pairs (Emoji) and split protection
console.log("\n[11] Surrogate pair safety (emoji splitting protection)");
for (const kind of ["piece", "slot"]) {
  const sb = makeSandbox();
  const B = makeBackend(sb, kind);
  const emojiDoc = "hello 😀 world";
  B.reset(emojiDoc);

  const idx = emojiDoc.indexOf("😀");
  // Index inside the surrogate pair: idx + 1
  // If the backend splits it, it would insert 'X' between high/low surrogate, resulting in lone surrogates.
  // Our safe backends must snap the edit boundary and not split it.
  B.applyEdit({ start: idx + 1, end: idx + 1, inserted: "X" });
  flush(B);

  const result = B.text();
  // Safe snap should result in inserting X either before or after the emoji, but NEVER inside.
  // Thus we should have either "hello X😀 world" or "hello 😀X world" depending on snap direction.
  // In either case, the string must NOT contain any lone/unpaired surrogate.
  ok(!/[\uD800-\uDBFF][^\uDC00-\uDFFF]|[^\uD800-\uDBFF][\uDC00-\uDFFF]/.test(result), `${kind}: output does not contain any lone surrogates`);
  ok(result.includes("😀"), `${kind}: emoji stays fully intact`);
  ok(result.includes("X"), `${kind}: insertion was applied`);
}

// [12] Complex multi-byte edit sequence
console.log("\n[12] Complex multilingual editing sequence");
for (const kind of ["piece", "slot"]) {
  const sb = makeSandbox();
  const B = makeBackend(sb, kind);
  B.reset(UNI_DOC);

  let blocks = B.scan();
  // Edit body of Chinese block
  B.applyEdit({ start: blocks[0].bodyStart, end: blocks[0].bodyEnd, inserted: "新世界 😀" });
  flush(B);

  // Check name and content of Arabic block after Chinese edit
  blocks = B.scan();
  eq(blocks[0].name, "中文ブロック", `${kind}: Chinese block name unchanged`);
  eq(B.text().slice(blocks[0].bodyStart, blocks[0].bodyEnd), "新世界 😀", `${kind}: Chinese block body correctly updated`);
  eq(blocks[1].name, "مرحبا", `${kind}: Arabic block name unchanged`);
  eq(B.text().slice(blocks[1].bodyStart, blocks[1].bodyEnd), "content: السلام عليكم", `${kind}: Arabic block body unchanged`);
}

console.log(`\n=========================================================================`);
console.log(`JS UNICODE TEST SUMMARY: ${failed === 0 ? "ALL PASS" : "FAILURES"}`);
console.log(`${passed} passed, ${failed} failed`);
console.log(`=========================================================================`);
process.exit(failed === 0 ? 0 : 1);
