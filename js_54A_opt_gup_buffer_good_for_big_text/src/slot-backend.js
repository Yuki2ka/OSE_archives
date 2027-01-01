/*
 * slot-backend.js
 * ----------------------------------------------------------------------------
 * "SyncPump" backend, faithful port of singletext-slot-architecture.html.
 *
 *   - Ordered Map of independent Slots, each backed by its own GapBuffer.
 *   - SyncPump: bounded queue with REAL backpressure (offer() -> false on
 *     saturation), requestAnimationFrame drain, append coalescing, byte-capped
 *     batches, applied inside a transaction() lock.
 *   - Source<->slot mapping via cached buildLayout() segment ranges.
 *
 * Implements the unified SyncBackend interface used by app.js:
 *   backend.name            : string
 *   backend.applyEdit(edit) : void   (edit = {start, end, inserted})
 *   backend.text()          : string (full document)
 *   backend.scan()          : Block[] (current block layout)
 *   backend.stats           : { applied, dropped, ops, coalesced }
 *   backend.reset(text)     : void
 *   backend.onStructure(cb) : register structural-change callback
 */

/* ------------------------- Unicode safety helpers ---------------------- *
 * Mirrors the guard in piece-backend.js: a JS string index is only unsafe
 * when it sits strictly between the two UTF-16 code units of a surrogate
 * pair (an astral-plane codepoint such as emoji). Every place in this file
 * that receives a flat document offset from outside (app.js, the pump) or
 * that computes one internally (segment mapping, GapBuffer splicing) must
 * make sure it never asks a `slice`/`splice` call to cut through such a
 * pair -- otherwise the two source of truth (per-slot cache vs the
 * serialized flat document) silently diverge into corrupt/unpaired
 * surrogates.
 *
 * Hybrid optimization: `isAsciiText` lets each GapBuffer/Slot skip the
 * boundary walk in the common case (pure ASCII content), only paying for
 * the surrogate-aware scan once multibyte text has actually been seen. ---- */
function isHighSurrogateUnit(code) { return code >= 0xd800 && code <= 0xdbff; }
function isLowSurrogateUnit(code) { return code >= 0xdc00 && code <= 0xdfff; }
function isAsciiText(text) {
  return !/[^\x00-\x7F]/.test(text);
}
/* Snap `index` into `text` left/right (per `dir`) until it is not between a
 * surrogate pair's two code units. `hasMultibyte` gates the whole walk so
 * pure-ASCII slots (the overwhelming common case) pay nothing extra. */
function snapToBoundary(text, index, hasMultibyte, dir = -1) {
  if (!hasMultibyte) return index;
  const len = text.length;
  while (index > 0 && index < len &&
    isHighSurrogateUnit(text.charCodeAt(index - 1)) &&
    isLowSurrogateUnit(text.charCodeAt(index))) {
    index += dir;
  }
  return index;
}

/* ------------------------------ GapBuffer ------------------------------ */
class GapBuffer {
  constructor(initial = "") {
    this.text = initial;
    this.gapStart = initial.length;
    this.gapEnd = initial.length;
    this.hasMultibyte = !isAsciiText(initial);
  }
  get length() { return this.text.length - (this.gapEnd - this.gapStart); }
  _ensureCapacity(extra) {
    if (this.gapEnd - this.gapStart >= extra) return;
    const newGap = Math.max(1024, extra);
    this.text = this.text.slice(0, this.gapStart) + "\0".repeat(newGap) + this.text.slice(this.gapEnd);
    this.gapEnd = this.gapStart + newGap;
  }
  moveGap(pos) {
    if (pos < 0) pos = 0;
    if (pos > this.length) pos = this.length;
    if (pos === this.gapStart) return;
    const oldGapSize = this.gapEnd - this.gapStart;
    const text = this.text;
    const gapStart = this.gapStart;
    const gapEnd = this.gapEnd;
    if (pos < gapStart) {
      this.text = text.slice(0, pos) + text.slice(gapStart, gapEnd) + text.slice(pos, gapStart) + text.slice(gapEnd);
    } else {
      const delta = pos - gapStart;
      this.text = text.slice(0, gapStart) + text.slice(gapEnd, gapEnd + delta) + text.slice(gapStart, gapEnd) + text.slice(gapEnd + delta);
    }
    this.gapStart = pos;
    this.gapEnd = pos + oldGapSize;
  }
  splice(pos, deleteCount, insert) {
    const len = this.length;
    pos = Math.max(0, Math.min(pos, len));
    let del = Math.max(0, Math.min(deleteCount, len - pos));
    if (this.hasMultibyte) {
      if (del === 0) {
        pos = snapToBoundary(this.text, pos, true, -1);
        del = 0;
      } else {
        pos = snapToBoundary(this.text, pos, true, -1);
        const rawEnd = pos + del;
        const end = snapToBoundary(this.text, Math.min(rawEnd, len), true, 1);
        del = Math.max(0, end - pos);
      }
    }
    if (del === 0 && !insert) return;
    const gapStart = this.gapStart;
    const gapEnd = this.gapEnd;
    const insertLen = insert ? insert.length : 0;
    if (pos === gapStart) {
      if (del) this.gapEnd += del;
      if (insert) {
        const oldGapSize = this.gapEnd - this.gapStart;
        if (insertLen > oldGapSize) {
          const newGap = Math.max(1024, insertLen);
          this.text = this.text.slice(0, gapStart) + insert + "\0".repeat(newGap - insertLen) + this.text.slice(gapStart);
          this.gapStart = gapStart + insertLen;
          this.gapEnd = gapStart + newGap;
        } else {
          this.text = this.text.slice(0, gapStart) + insert + this.text.slice(gapStart);
          this.gapStart = gapStart + insertLen;
          this.gapEnd = this.gapEnd + insertLen;
        }
      }
    } else {
      const text = this.text;
      const oldGapSize = gapEnd - gapStart;
      if (pos < gapStart) {
        if (insert) {
          if (insertLen > oldGapSize) {
            const newGap = Math.max(1024, insertLen);
            this.text = text.slice(0, pos) + insert + "\0".repeat(newGap - insertLen) + text.slice(pos, gapStart) + text.slice(gapEnd);
            this.gapStart = pos + insertLen;
            this.gapEnd = pos + newGap;
          } else {
            this.text = text.slice(0, pos) + insert + text.slice(gapStart, gapEnd) + text.slice(pos, gapStart) + text.slice(gapEnd);
            this.gapStart = pos + insertLen;
            this.gapEnd = pos + oldGapSize;
          }
        } else {
          this.text = text.slice(0, pos) + text.slice(gapStart, gapEnd) + text.slice(pos, gapStart) + text.slice(gapEnd);
          this.gapStart = pos;
          this.gapEnd = pos + oldGapSize;
        }
      } else {
        const delta = pos - gapStart;
        if (insert) {
          if (insertLen > oldGapSize) {
            const newGap = Math.max(1024, insertLen);
            this.text = text.slice(0, gapStart) + text.slice(gapEnd, gapEnd + delta) + insert + "\0".repeat(newGap - insertLen) + text.slice(gapStart, gapEnd) + text.slice(gapEnd + delta);
            this.gapStart = pos + insertLen;
            this.gapEnd = pos + newGap;
          } else {
            this.text = text.slice(0, gapStart) + text.slice(gapEnd, gapEnd + delta) + insert + text.slice(gapStart, gapEnd) + text.slice(gapEnd + delta);
            this.gapStart = pos + insertLen;
            this.gapEnd = pos + oldGapSize;
          }
        } else {
          this.text = text.slice(0, gapStart) + text.slice(gapEnd, gapEnd + delta) + text.slice(gapStart, gapEnd) + text.slice(gapEnd + delta);
          this.gapStart = pos;
          this.gapEnd = pos + oldGapSize;
        }
      }
      if (del) this.gapEnd += del;
    }
    if (this.gapEnd - this.gapStart > 8192) {
      this.text = this.text.slice(0, this.gapStart) + this.text.slice(this.gapEnd);
      this.gapEnd = this.gapStart;
    }
  }
  set(text) { this.text = text; this.gapStart = text.length; this.gapEnd = text.length; this.hasMultibyte = !isAsciiText(text); }
  toString() { return this.text.slice(0, this.gapStart) + this.text.slice(this.gapEnd); }
}

/* ------------------------------- Slot ---------------------------------- */
class Slot {
  constructor(id, spec) {
    this.id = id;
    this.kind = spec.kind;
    this.name = spec.name ?? "";
    this.hasNameLine = spec.hasNameLine ?? this.name !== "";
    this.role = spec.role ?? "code";
    this.openLine = spec.openLine ?? "```";
    this.closed = spec.closed ?? true;
    this.closeLine = spec.closeLine ?? "```";
    this.contentIsEmpty = spec.contentIsEmpty ?? (spec.content ?? "") === "";
    this.status = "idle";
    this.revision = 0;
    this.buf = new GapBuffer(spec.content ?? "");
    this.cache = spec.content ?? "";
  }
  get text() { return this.cache; }
  get charCount() { return this.cache.length; }
  setText(t) {
    this.buf.set(t);
    this.cache = t;
    this.contentIsEmpty = t === "";
    this.revision++;
  }
  splice(off, del, ins) {
    const len = this.cache.length;
    off = Math.max(0, Math.min(off, len));
    del = Math.max(0, Math.min(del, len - off));
    if (this.buf.hasMultibyte) {
      // Keep the cache's splice window in lockstep with GapBuffer's own
      // surrogate-safe snapping (see GapBuffer.splice) so `cache` and `buf`
      // never disagree about where the edit landed.
      if (del === 0) {
        off = snapToBoundary(this.cache, off, true, -1);
        del = 0;
      } else {
        off = snapToBoundary(this.cache, off, true, -1);
        const rawEnd = off + del;
        const end = snapToBoundary(this.cache, Math.min(rawEnd, len), true, 1);
        del = Math.max(0, end - off);
      }
    }
    if (del === 0 && !ins) return;
    this.buf.splice(off, del, ins);
    this.cache = this.cache.slice(0, off) + ins + this.cache.slice(off + del);
    this.contentIsEmpty = this.cache === "";
    this.revision++;
  }
  append(suffix) { this.splice(this.cache.length, 0, suffix); }
}

/* ----------------------------- SlotModel ------------------------------- */
class SlotModel {
  constructor() {
    this.slots = new Map();
    this.order = [];
    this.docRevision = 0;
    this.seq = 0;
    this.listeners = new Set();
    this.txDepth = 0;
    this.txEvents = [];
    this.hasMultibyte = false;
  }
  on(fn) { this.listeners.add(fn); return () => this.listeners.delete(fn); }
  transaction(fn) {
    this.txDepth++;
    try { fn(); } finally {
      this.txDepth--;
      if (this.txDepth === 0) this.flushEvents();
    }
  }
  flushEvents() {
    if (!this.txEvents.length) return;
    const evs = this.txEvents.slice();
    this.txEvents.length = 0;
    for (const e of evs) for (const l of this.listeners) l(e);
  }
  emit(type, slotId, slotRevision) {
    this.docRevision++;
    this.txEvents.push({ type, slotId, slotRevision, docRevision: this.docRevision });
    if (this.txDepth === 0) this.flushEvents();
  }
  allocId() { return "s" + (++this.seq).toString(36); }
  must(id) { const s = this.slots.get(id); if (!s) throw new Error("unknown slot " + id); return s; }
  create(spec, index) {
    const id = this.allocId();
    const slot = new Slot(id, spec);
    if (slot.buf.hasMultibyte) this.hasMultibyte = true;
    this.slots.set(id, slot);
    const i = index == null ? this.order.length : Math.max(0, Math.min(index, this.order.length));
    this.order.splice(i, 0, id);
    this.emit("created", id, slot.revision);
    return id;
  }
  remove(id) {
    if (!this.slots.has(id)) return;
    this.slots.delete(id);
    this.order = this.order.filter((x) => x !== id);
    this.emit("deleted", id);
  }
  get(id) { return this.slots.get(id); }
  ordered() { return this.order.map((id) => this.slots.get(id)).filter(Boolean); }
  setContent(id, text, contentIsEmpty) {
    const s = this.must(id); s.setText(text);
    if (s.buf.hasMultibyte) this.hasMultibyte = true;
    if (contentIsEmpty !== undefined) s.contentIsEmpty = contentIsEmpty;
    this.emit("content", id, s.revision);
  }
  spliceContent(id, off, del, ins) {
    const s = this.must(id); s.splice(off, del, ins);
    if (s.buf.hasMultibyte) this.hasMultibyte = true;
    this.emit("content", id, s.revision);
  }
  appendContent(id, suffix) {
    const s = this.must(id); s.append(suffix);
    if (s.buf.hasMultibyte) this.hasMultibyte = true;
    this.emit("content", id, s.revision);
  }
  setName(id, name, hasNameLine = true) { const s = this.must(id); s.name = name; s.hasNameLine = hasNameLine; s.revision++; this.emit("name", id, s.revision); }
  setRole(id, role) { const s = this.must(id); s.role = role; s.revision++; this.emit("role", id, s.revision); }
  setStatus(id, status) { const s = this.must(id); s.status = status; s.revision++; this.emit("status", id, s.revision); }
  setOrder(ids) { this.order = [...ids]; this.emit("reordered"); }
  revisionMap() { const out = {}; for (const [id, s] of this.slots) out[id] = s.revision; return out; }
}

/* ------------------------------ document ------------------------------- */
const fenceRe = /^\s*```/;

function parseDocument(text) {
  const lines = text.split("\n");
  const items = [];
  let prose = [];
  const flushProse = () => {
    if (prose.length) {
      items.push({ kind: "prose", name: "", hasNameLine: false, content: prose.join("\n"), contentIsEmpty: prose.length === 0, openLine: "", closed: true, closeLine: "" });
      prose = [];
    }
  };
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    if (fenceRe.test(line)) {
      let name = "", hasNameLine = false;
      if (prose.length && prose[prose.length - 1].trim() !== "") { name = prose.pop(); hasNameLine = true; }
      const openLine = line; i++;
      const inner = [];
      let closed = false, closeLine = "```";
      while (i < lines.length) {
        if (fenceRe.test(lines[i])) { closed = true; closeLine = lines[i]; i++; break; }
        inner.push(lines[i]); i++;
      }
      flushProse();
      items.push({ kind: "block", name, hasNameLine, content: inner.join("\n"), contentIsEmpty: inner.length === 0, openLine, closed, closeLine });
    } else { prose.push(line); i++; }
  }
  flushProse();
  return items;
}

function serializeOne(s) {
  if (s.kind === "prose") return s.text;
  let out = "";
  if (s.hasNameLine) out += s.name + "\n";
  out += s.openLine;
  if (!s.contentIsEmpty) out += "\n" + s.text;
  if (s.closed) out += "\n" + s.closeLine;
  return out;
}
function serializeSlots(ordered) { return ordered.map(serializeOne).join("\n"); }

function buildLayout(ordered) {
  const segs = [];
  let p = 0;
  ordered.forEach((s, idx) => {
    if (idx > 0) p += 1;
    if (s.kind === "prose") {
      segs.push({ slotId: s.id, kind: "prose", start: p, end: p + s.text.length });
      p += s.text.length;
    } else {
      if (s.hasNameLine) { segs.push({ slotId: s.id, kind: "name", start: p, end: p + s.name.length }); p += s.name.length + 1; }
      segs.push({ slotId: s.id, kind: "fenceOpen", start: p, end: p + s.openLine.length }); p += s.openLine.length;
      if (!s.contentIsEmpty) { p += 1; segs.push({ slotId: s.id, kind: "content", start: p, end: p + s.text.length }); p += s.text.length; }
      if (s.closed) { p += 1; segs.push({ slotId: s.id, kind: "fenceClose", start: p, end: p + s.closeLine.length }); p += s.closeLine.length; }
    }
  });
  return { text: serializeSlots(ordered), segs };
}

function diffStrings(a, b) {
  if (a === b) return { start: 0, end: 0, insert: "" };
  const minLen = Math.min(a.length, b.length);
  let p = 0;
  while (p < minLen && a.charCodeAt(p) === b.charCodeAt(p)) p++;
  // Guard against splitting a surrogate pair at the shared-prefix boundary.
  if (p > 0 && p < a.length && isHighSurrogateUnit(a.charCodeAt(p - 1)) && isLowSurrogateUnit(a.charCodeAt(p))) p--;
  if (p > 0 && p < b.length && isHighSurrogateUnit(b.charCodeAt(p - 1)) && isLowSurrogateUnit(b.charCodeAt(p))) p--;
  let sa = a.length, sb = b.length;
  while (sa > p && sb > p && a.charCodeAt(sa - 1) === b.charCodeAt(sb - 1)) { sa--; sb--; }
  // Same guard on the shared-suffix boundary.
  if (sa > p && sa < a.length && isHighSurrogateUnit(a.charCodeAt(sa - 1)) && isLowSurrogateUnit(a.charCodeAt(sa))) { sa++; sb++; }
  return { start: p, end: sa, insert: b.slice(p, sb) };
}

const NEW_PREFIX = "__new__";
function planReconcile(items, model) {
  const existing = model.ordered();
  const used = new Set();
  const order = [];
  const updates = [];
  const creates = [];
  for (const item of items) {
    let match = existing.find((s) => !used.has(s.id) && s.kind === item.kind && (item.kind === "prose" || (s.name === item.name && s.hasNameLine === item.hasNameLine)));
    if (!match) match = existing.find((s) => !used.has(s.id) && s.kind === item.kind);
    if (match) {
      used.add(match.id);
      order.push(match.id);
      const u = { id: match.id };
      if (match.text !== item.content) { u.content = item.content; u.contentIsEmpty = item.contentIsEmpty; }
      else if (match.contentIsEmpty !== item.contentIsEmpty) u.contentIsEmpty = item.contentIsEmpty;
      if (item.kind === "block") {
        if (match.name !== item.name || match.hasNameLine !== item.hasNameLine) { u.name = item.name; u.hasNameLine = item.hasNameLine; }
        if (match.openLine !== item.openLine) u.openLine = item.openLine;
        if (match.closed !== item.closed) u.closed = item.closed;
        if (match.closeLine !== item.closeLine) u.closeLine = item.closeLine;
      }
      if (Object.keys(u).length > 1) updates.push(u);
    } else {
      order.push(NEW_PREFIX + creates.length);
      creates.push({ spec: item });
    }
  }
  const removes = existing.filter((s) => !used.has(s.id)).map((s) => s.id);
  return { creates, updates, removes, order };
}
function sameOrder(a, b) { if (a.length !== b.length) return false; for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false; return true; }

/* ------------------------------ SyncPump ------------------------------- */
const deltaBytes = (d) => (d.kind === "append" ? d.text.length : d.insert.length) + 16;

class SyncPump {
  constructor(model, opts = {}) {
    this.model = model;
    this.maxQueue = opts.maxQueue ?? 512;
    this.maxQueueBytes = opts.maxQueueBytes ?? 128 * 1024;
    this.maxBatchBytes = opts.maxBatchBytes ?? 16 * 1024;
    this.scheduler = opts.scheduler;
    this.queue = [];
    this.head = 0;
    this.queuedBytes = 0;
    this.scheduled = false;
    this.disposed = false;
    this.stats = { offered: 0, dropped: 0, flushes: 0, applied: 0, coalescedAway: 0, peakDepth: 0, lastBatchRaw: 0, lastBatchOps: 0 };
  }
  get depth() { return this.queue.length - this.head; }
  get pendingBytes() { return this.queuedBytes; }
  offer(delta) {
    if (this.disposed) return false;
    this.stats.offered++;
    const bytes = deltaBytes(delta);
    if (this.depth >= this.maxQueue || this.queuedBytes + bytes > this.maxQueueBytes) {
      this.stats.dropped++;
      return false;
    }
    this.queue.push(delta);
    this.queuedBytes += bytes;
    if (this.queue.length > this.stats.peakDepth) this.stats.peakDepth = this.queue.length;
    this.schedule();
    return true;
  }
  schedule() {
    if (this.scheduled || this.disposed) return;
    this.scheduled = true;
    const run = () => { this.scheduled = false; this.drain(); };
    if (this.scheduler) this.scheduler(run); else requestAnimationFrame(run);
  }
  drain() {
    const depth = this.depth;
    if (!depth) return 0;
    const merged = [];
    let raw = 0, batchBytes = 0;
    while (this.head < this.queue.length && batchBytes < this.maxBatchBytes) {
      const d = this.queue[this.head++];
      raw++;
      const bytes = deltaBytes(d);
      this.queuedBytes -= bytes;
      batchBytes += bytes;
      const last = merged[merged.length - 1];
      if (d.kind === "append" && last && last.kind === "append" && last.slotId === d.slotId) last.text += d.text;
      else merged.push(d);
    }
    if (this.head > 128 && this.head > this.queue.length / 2) {
      this.queue = this.queue.slice(this.head);
      this.head = 0;
    }
    this.stats.coalescedAway += raw - merged.length;
    let applied = 0;
    this.model.transaction(() => {
      for (const d of merged) {
        if (!this.model.get(d.slotId)) continue;
        if (d.kind === "append") this.model.appendContent(d.slotId, d.text);
        else this.model.spliceContent(d.slotId, d.start, d.deleteCount, d.insert);
        applied++;
      }
    });
    this.stats.applied += applied;
    this.stats.flushes++;
    this.stats.lastBatchRaw = raw;
    this.stats.lastBatchOps = merged.length;
    return merged.length;
  }
  dispose() { this.disposed = true; this.queue.length = 0; this.head = 0; this.queuedBytes = 0; }
}

/* ----------------------------- SlotBackend ----------------------------- */
class SlotBackend {
  constructor() {
    this.name = "SyncPump (slot)";
    this.model = new SlotModel();
    this.pump = new SyncPump(this.model, { maxQueue: 512, maxQueueBytes: 128 * 1024, maxBatchBytes: 16 * 1024 });
    this.structureCb = null;
    this.pendingEdits = 0;
    this.stats = { applied: 0, dropped: 0, ops: 0, coalesced: 0 };
    const self = this;
    this.renderer = {
      cached: null,
      lastRev: -1,
      layout() {
        if (!this.cached || this.lastRev !== self.model.docRevision) {
          this.cached = buildLayout(self.model.ordered());
          this.lastRev = self.model.docRevision;
        }
        return this.cached;
      },
      text() { return this.layout().text; }
    };
  }

  _ensureListener() {
    if (this._listenerUnsub) {
      this._listenerUnsub();
      this._listenerUnsub = null;
    }
    if (this.structureCb) {
      this._listener = (e) => {
        if (e.type === "created" || e.type === "deleted" || e.type === "reordered" || e.type === "name") {
          this.structureCb(this.scan());
        }
      };
      this._listenerUnsub = this.model.on(this._listener);
    }
  }

  reset(text) {
    this.model.hasMultibyte = !isAsciiText(text);
    this.model.transaction(() => {
      this.model.order.slice().forEach((id) => this.model.remove(id));
      for (const item of parseDocument(text)) {
        this.model.create({
          kind: item.kind, name: item.name, hasNameLine: item.hasNameLine,
          content: item.content, contentIsEmpty: item.contentIsEmpty,
          openLine: item.openLine, closed: item.closed, closeLine: item.closeLine
        });
      }
    });
    this.renderer.lastRev = -1;
  }

  /* Re-derive the slot model from the authoritative parsed text. Used when an
   * edit touches a name line / structural boundary, where per-slot name or
   * content caches would otherwise go stale (mirrors PieceTable re-scanning).
   * Slot IDs are preserved by stable matching so live views are not disturbed. */
  reconcile(sourceText) {
    const text = sourceText !== undefined ? sourceText : this.text();
    this.model.transaction(() => {
      const plan = planReconcile(parseDocument(text), this.model);
      for (const u of plan.updates) {
        const s = this.model.get(u.id);
        if (!s) continue;
        if (u.content !== undefined) this.model.setContent(u.id, u.content, u.contentIsEmpty);
        if (u.name !== undefined) this.model.setName(u.id, u.name, u.hasNameLine);
        if (u.openLine !== undefined) s.openLine = u.openLine;
        if (u.closed !== undefined) s.closed = u.closed;
        if (u.closeLine !== undefined) s.closeLine = u.closeLine;
      }
      for (const c of plan.creates) this.model.create({
        kind: c.spec.kind, name: c.spec.name, hasNameLine: c.spec.hasNameLine,
        content: c.spec.content, contentIsEmpty: c.spec.contentIsEmpty,
        openLine: c.spec.openLine, closed: c.spec.closed, closeLine: c.spec.closeLine
      });
      for (const id of plan.removes) this.model.remove(id);
      if (!sameOrder(this.model.order, plan.order)) this.model.setOrder(plan.order);
    });
    this.renderer.lastRev = -1;
    if (this.structureCb) this.structureCb(this.scan());
  }

  flush() {
    if (this.pump.depth) this.pump.drain();
  }

  text() {
    return this.renderer.text();
  }

  scan() {
    // Emit only fenced block slots, matching the PieceBackend contract so both
    // backends present the same card set (prose lives in the source editor).
    const segs = this.renderer.layout().segs;
    return this.model.ordered()
      .filter((s) => s.kind === "block")
      .map((s, i) => {
        const c = segs.find((x) => x.slotId === s.id && x.kind === "content");
        const fo = segs.find((x) => x.slotId === s.id && x.kind === "fenceOpen");
        const bodyStart = c ? c.start : (fo ? fo.start + s.openLine.length + 1 : 0);
        const bodyLen = s.text.length;
        return {
          id: s.id,
          name: s.name || "Unnamed block",
          unnamed: !s.name,
          kind: "block",
          bodyStart,
          bodyEnd: bodyStart + bodyLen,
          openStart: bodyStart - (s.hasNameLine ? s.name.length + 1 : 0),
          mappingValid: true,
          _index: i
        };
      });
  }

  onStructure(cb) { this.structureCb = cb; this._ensureListener(); }

  /* Offered into the pump; coalesced + backpressured. */
  applyEdit(edit) {
    let { start, end, inserted } = edit;
    // Settle any queued content edits so offsets are current before we
    // inspect segments for a name-line edit.
    if (this.pump.depth) this.pump.drain();
    const layout = this.renderer.layout();
    const segs = layout.segs;

    // A caller-supplied flat offset can land between the two UTF-16 code
    // units of a surrogate pair (astral emoji, etc.) in the serialized
    // document. Snap both ends outward to the nearest codepoint boundary
    // before doing any segment lookup, so the surrogate pair is never torn
    // apart by the per-slot splice below.
    const docText = layout.text;
    if (start === end) {
      start = snapToBoundary(docText, start, this.model.hasMultibyte, -1);
      end = start;
    } else {
      start = snapToBoundary(docText, start, this.model.hasMultibyte, -1);
      end = snapToBoundary(docText, end, this.model.hasMultibyte, 1);
    }

    // Any edit overlapping a name line, a fence line, or the line immediately
    // before an opening fence (where a name line would be created/removed)
    // must re-derive the model from the parsed text. The slot keeps name and
    // body separate, so a content splice cannot represent these structural
    // changes and would leave the cached name stale or corrupt the block.
    // Crucially this also fires for UNNAMED blocks: typing a name before the
    // fence has no `name` seg yet, so we must also watch the fenceOpen region.
    const touchesName = segs.some((s) =>
      (s.kind === "name" && start <= s.end && end >= s.start) ||
      ((s.kind === "fenceOpen" || s.kind === "fenceClose") &&
        start <= s.end + 1 && end >= s.start - 1)
    );
    if (touchesName) {
      // Apply the edit to the authoritative text, then re-derive the model
      // from the result. This way boundary-crossing deletes are reflected
      // (a name line can be destroyed, or a new one created) instead of being
      // silently undone or spliced into the wrong place.
      const cur = this.text();
      const newText = cur.slice(0, start) + inserted + cur.slice(end);
      this.reconcile(newText);
      this.stats.ops++;
      this._markPending();
      return { start, end, inserted, ok: true };
    }

    const local = this._mapFlatToSlot(layout, start, end);
    this.stats.ops++;
    if (!local || !local.single) {
      // Straddles a boundary -> fall back to full reconcile next drain via direct offer of splice on whole doc.
      const ok = this.pump.offer({ kind: "splice", slotId: local ? local.slotId : this.model.order[0], start: Math.max(0, local ? local.start : start), deleteCount: local ? local.delLen : (end - start), insert: inserted });
      if (!ok) this.stats.dropped++;
      this._markPending();
      return { start, end, inserted, ok: !!ok };
    }
    const ok = this.pump.offer({ kind: "splice", slotId: local.slotId, start: local.start, deleteCount: local.delLen, insert: inserted });
    if (!ok) this.stats.dropped++;
    this._markPending();
    return { start, end, inserted, ok: !!ok };
  }

  _mapFlatToSlot(layout, start, end) {
    const segs = layout.segs;
    const findSeg = (pos) => {
      for (const s of segs) if (pos >= s.start && pos <= s.end) return s;
      if (segs.length && pos > segs[segs.length - 1].end) return segs[segs.length - 1];
      return null;
    };
    const a = findSeg(start), b = findSeg(end === start ? start : Math.max(start, end - 1));
    if (!a || !b || a.slotId !== b.slotId) return null;
    const slot = this.model.get(a.slotId);
    if (!slot) return null;
    const localStart = start - a.start;
    // Delete length comes from the flat edit (end - start). Using end-1 here
    // (the boundary-insert trick) would collapse a deletion to zero length.
    const delLen = Math.min(end - start, slot.text.length - localStart);
    return { slotId: a.slotId, start: Math.max(0, localStart), delLen: Math.max(0, delLen), single: true };
  }

  _markPending() {
    this.pendingEdits++;
    // Mirror applied count from pump after each flush.
    this.stats.applied = this.pump.stats.applied;
    this.stats.coalesced = this.pump.stats.coalescedAway;
    this.stats.dropped = this.pump.stats.dropped;
  }
}

window.SlotBackend = SlotBackend;
window.SlotModel = SlotModel;
window.SyncPump = SyncPump;
