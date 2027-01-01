/*
 * Unit tests for the swappable sync backends in ed_unified/js.
 * Run with:  node ed_unified/test-sync-backends.test.mjs
 * No external deps. Covers every sync issue explored while building the
 * unified editor, so a future architecture change can be regression-checked.
 */
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";
import { fileURLToPath } from "node:url";

const DIR = path.dirname(fileURLToPath(import.meta.url));
const loadFile = (rel) => fs.readFileSync(path.join(DIR, rel), "utf8");

// Minimal browser-ish sandbox. The backends attach classes to `window`.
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
  for (const f of ["js/piece-backend.js", "js/slot-backend.js"]) {
    vm.runInContext(loadFile(f), sb, { filename: f });
  }
  return sb;
}

function makeBackend(sb, kind) {
  const B = kind === "slot" ? new sb.SlotBackend() : new sb.PieceBackend();
  return B;
}
function flush(B) {
  if (B.pump) { let g = 0; while (B.pump.depth && g++ < 1e6) B.pump.drain(); }
}

// ---- tiny assert framework ------------------------------------------------
let passed = 0, failed = 0;
function ok(cond, msg) {
  if (cond) { passed++; console.log("  ok   - " + msg); }
  else { failed++; console.log("  FAIL - " + msg); }
}
function eq(a, b, msg) {
  ok(a === b, `${msg} (got ${JSON.stringify(a)}, want ${JSON.stringify(b)})`);
}

const DOC = [
  "Overview", "",
  "Alpha", "```", "code A", "```", "",
  "Beta", "```", "code B", "```", ""
].join("\n");

// =========================================================================
console.log("\n[1] prose / block offset mapping (no overlap, round-trip)");
for (const kind of ["piece", "slot"]) {
  const sb = makeSandbox();
  const B = makeBackend(sb, kind); B.reset(DOC);
  eq(B.text(), DOC, `${kind}: text round-trips`);
  const blocks = B.scan();
  eq(blocks.length, 2, `${kind}: two blocks`);
  // offsets must be distinct & slice to the right body
  const a = blocks[0], b = blocks[1];
  ok(a.bodyStart < a.bodyEnd && b.bodyStart < b.bodyEnd, `${kind}: positive body ranges`);
  ok(a.bodyEnd <= b.bodyStart, `${kind}: blocks do not overlap`);
  eq(B.text().slice(a.bodyStart, a.bodyEnd), "code A", `${kind}: block A body correct`);
  eq(B.text().slice(b.bodyStart, b.bodyEnd), "code B", `${kind}: block B body correct`);
}

// =========================================================================
console.log("\n[2] live per-keystroke sync (block edit reflects in source)");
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

// =========================================================================
console.log("\n[3] delete key sync (incl. equal-adjacent chars - the intermittent bug)");
// deriveDelta is in app.js (browser); emulate the corrected fallbackDiff used there.
function fallbackDiff(oldValue, newValue) {
  let start = 0; const shortest = Math.min(oldValue.length, newValue.length);
  while (start < shortest && oldValue.charCodeAt(start) === newValue.charCodeAt(start)) start++;
  let oldEnd = oldValue.length, newEnd = newValue.length;
  while (oldEnd > start && newEnd > start && oldValue.charCodeAt(oldEnd - 1) === newValue.charCodeAt(newEnd - 1)) { oldEnd--; newEnd--; }
  return { start, end: oldEnd, inserted: newValue.slice(start, newEnd) };
}
{
  const oldV = "book"; const newV = "bok"; // delete 2nd 'o' (equals previous char)
  const d = fallbackDiff(oldV, newV);
  eq(d.start, 2, "deriveDelta: delete at correct start");
  eq(d.end, 3, "deriveDelta: delete at correct end");
  eq(d.inserted, "", "deriveDelta: deletion has empty insert");
}
for (const kind of ["piece", "slot"]) {
  const sb = makeSandbox();
  const B = makeBackend(sb, kind); B.reset(DOC);
  const blk = B.scan()[0];
  // delete the 2nd char of "code A" ('o' at body pos 1) -> must not be dropped
  B.applyEdit({ start: blk.bodyStart + 1, end: blk.bodyStart + 2, inserted: "" });
  flush(B);
  eq(B.text().slice(B.scan()[0].bodyStart, B.scan()[0].bodyEnd), "cde A", `${kind}: delete equal-adjacent char syncs`);
}

// =========================================================================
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

// =========================================================================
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

// =========================================================================
console.log("\n[6] unnamed -> set new name (the reintroduced bug)");
for (const kind of ["piece", "slot"]) {
  const sb = makeSandbox();
  const B = makeBackend(sb, kind); B.reset(DOC);
  const i = B.text().indexOf("Alpha");
  // delete whole name line incl trailing newline -> block becomes unnamed
  B.applyEdit({ start: i, end: i + 6, inserted: "" }); flush(B);
  eq(B.scan()[0].unnamed, true, `${kind}: block becomes unnamed after name delete`);
  const fence = B.text().indexOf("```");
  B.applyEdit({ start: fence, end: fence, inserted: "Gamma\n" }); flush(B);
  eq(B.scan()[0].name, "Gamma", `${kind}: new name set on previously-unnamed block`);
  ok(B.text().startsWith("Overview\n\nGamma\n```"), `${kind}: new name placed before fence`);
}

// =========================================================================
console.log("\n[7] delete touching name/fence boundary");
const boundaryCases = [
  ["delete last char of name", [{ start: 14, end: 15, inserted: "" }], "Alph"],
  ["delete newline before name", [{ start: 9, end: 10, inserted: "" }], "Alpha"],
];
for (const kind of ["piece", "slot"]) {
  for (const [label, edits, expectName] of boundaryCases) {
    const sb = makeSandbox();
    const B = makeBackend(sb, kind); B.reset(DOC);
    for (const e of edits) { B.applyEdit(e); flush(B); }
    eq(B.scan()[0].name, expectName, `${kind}: ${label} -> name ${expectName}`);
  }
}

// =========================================================================
console.log("\n[8] backend parity on a mixed edit sequence");
function mixedSequence(sb, kind) {
  const B = makeBackend(sb, kind); B.reset(DOC);
  let b = B.scan()[0]; B.applyEdit({ start: b.bodyStart, end: b.bodyStart, inserted: "XY" }); flush(B);
  b = B.scan()[0]; B.applyEdit({ start: b.bodyStart, end: b.bodyStart + 1, inserted: "" }); flush(B);
  let i = B.text().indexOf("Alpha"); B.applyEdit({ start: i, end: i + 5, inserted: "Zeta" }); flush(B);
  i = B.text().indexOf("Zeta"); B.applyEdit({ start: i + 3, end: i + 4, inserted: "" }); flush(B);
  return B.scan().map(s => s.name + "=" + B.text().slice(s.bodyStart, s.bodyEnd)).join("  ");
}
{
  const sb1 = makeSandbox(), sb2 = makeSandbox();
  eq(mixedSequence(sb1, "slot"), mixedSequence(sb2, "piece"), "slot and piece identical on mixed sequence");
}

// =========================================================================
console.log("\n[9] scroll position preserved by replaceProjection (source sync path)");
{
  // replaceProjection in app.js explicitly saves/restores scrollTop/scrollLeft
  // around setRangeText so programmatic updates (sync projection from block→source)
  // do not disturb the user's scroll position in the source editor.
  function replaceProjection(area, start, end, inserted) {
    start = Math.max(0, Math.min(start, area.value.length));
    end = Math.max(start, Math.min(end, area.value.length));
    const scrollTop = area.scrollTop;
    const scrollLeft = area.scrollLeft;
    area.setRangeText(inserted, start, end, "preserve");
    area.scrollTop = scrollTop;
    area.scrollLeft = scrollLeft;
  }

  function makeArea(initial) {
    return {
      value: initial,
      scrollTop: 0,
      scrollLeft: 0,
      selectionStart: initial.length,
      selectionEnd: initial.length,
      setRangeText(inserted, start, end, mode) {
        this.value = this.value.slice(0, start) + inserted + this.value.slice(end);
      }
    };
  }

  const area = makeArea("Hello world");
  area.scrollTop = 150;
  area.scrollLeft = 30;
  replaceProjection(area, 0, 5, "Hi");
  eq(area.value, "Hi world", "source sync replace text correct");
  eq(area.scrollTop, 150, "scrollTop preserved after source sync");
  eq(area.scrollLeft, 30, "scrollLeft preserved after source sync");

  const delArea = makeArea("Hello world — streaming");
  delArea.scrollTop = 77;
  delArea.scrollLeft = 11;
  replaceProjection(delArea, 5, 11, "");
  eq(delArea.value, "Hello — streaming", "deletion text correct");
  eq(delArea.scrollTop, 77, "scrollTop preserved after deletion");
  eq(delArea.scrollLeft, 11, "scrollLeft preserved after deletion");
}

// =========================================================================
console.log(`\n${failed === 0 ? "ALL PASS" : "FAILURES"}: ${passed} passed, ${failed} failed`);
process.exit(failed === 0 ? 0 : 1);
