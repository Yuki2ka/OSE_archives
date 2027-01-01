/*
 * chat-document.js — v88 message-first document model.
 *
 * ChatDocument owns Message[] and treats ChatML as a serializer/view.  The
 * MessageBackend adapter preserves the old backend protocol used by app.js,
 * explorer-engine.js, and tests: text(), scan(), applyEdit(), reset().
 *
 * Message.content remains a compatibility string property, but the authority
 * is a per-message UTF-16 gap buffer.  The hot edit/streaming path changes only
 * one message and does not rebuild that message's entire string.
 */
(() => {
'use strict';

const { START, END, parse } = window.ChatMLSyntax;

function fnv1a(str) {
  let h = 0x811c9dc5;
  for (let i = 0; i < str.length; i++) {
    h ^= str.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return (h >>> 0).toString(16);
}

function isHighSurrogate(code) { return code >= 0xd800 && code <= 0xdbff; }
function isLowSurrogate(code) { return code >= 0xdc00 && code <= 0xdfff; }

function snapMessageBoundary(buffer, index, direction) {
  let p = Math.max(0, Math.min(index, buffer.length));
  if (!buffer.hasMultibyte || p <= 0 || p >= buffer.length) return p;
  const before = buffer.codeUnitAt(p - 1);
  const after = buffer.codeUnitAt(p);
  if (isHighSurrogate(before) && isLowSurrogate(after)) p += direction;
  return p;
}

/* A UTF-16 gap buffer.  Array entries are one JS code unit (split('') is
 * intentional; Array.from would combine surrogate pairs). */
class MessageBuffer {
  constructor(initial = '') {
    this.hasMultibyte = /[^\\x00-\\x7F]/.test(initial);
    const chars = String(initial).split('');
    const gap = Math.max(128, Math.min(1024, chars.length));
    this.buf = chars.concat(new Array(gap).fill(''));
    this.gapStart = chars.length;
    this.gapEnd = chars.length + gap;
    // V8 can represent append-only strings as cheap ropes.  Keep a tail for
    // the overwhelmingly common streaming-at-end path and fold it into the
    // gap only when a later edit needs a non-terminal position.
    this.tail = '';
  }
  get baseLength() { return this.gapStart + this.buf.length - this.gapEnd; }
  get length() { return this.baseLength + this.tail.length; }
  get gapSize() { return this.gapEnd - this.gapStart; }
  codeUnitAt(position) {
    if (position < 0 || position >= this.length) return NaN;
    if (position >= this.baseLength) return this.tail.charCodeAt(position - this.baseLength);
    const physical = position < this.gapStart
      ? position
      : this.gapEnd + position - this.gapStart;
    return this.buf[physical].charCodeAt(0);
  }
  flushTail() {
    if (!this.tail) return;
    const suffix = this.tail;
    this.tail = '';
    this.moveGap(this.baseLength);
    this.ensureGap(suffix.length);
    for (let i = 0; i < suffix.length; i++) this.buf[this.gapStart + i] = suffix[i];
    this.gapStart += suffix.length;
  }
  ensureGap(minimum) {
    if (this.gapSize >= minimum) return;
    const gap = Math.max(minimum, this.gapSize * 2, 128);
    this.buf = this.buf.slice(0, this.gapStart)
      .concat(new Array(gap).fill(''), this.buf.slice(this.gapEnd));
    this.gapEnd = this.gapStart + gap;
  }
  moveGap(position) {
    position = Math.max(0, Math.min(position | 0, this.length));
    if (position === this.gapStart) return;
    if (position < this.gapStart) {
      const oldGapStart = this.gapStart;
      const oldGapEnd = this.gapEnd;
      const distance = oldGapStart - position;
      const target = oldGapEnd - distance;
      // copyWithin handles overlap without spreading a potentially very large
      // array through the JS call stack.
      this.buf.copyWithin(target, position, oldGapStart);
      this.buf.fill('', position, target);
      this.gapStart = position;
      this.gapEnd = target;
    } else {
      const oldGapStart = this.gapStart;
      const oldGapEnd = this.gapEnd;
      const distance = position - oldGapStart;
      this.buf.copyWithin(oldGapStart, oldGapEnd, oldGapEnd + distance);
      const newGapStart = oldGapStart + distance;
      const newGapEnd = oldGapEnd + distance;
      this.buf.fill('', newGapStart, newGapEnd);
      this.gapStart = newGapStart;
      this.gapEnd = newGapEnd;
    }
  }
  splice(position, deleteCount, inserted = '') {
    position = Math.max(0, Math.min(position | 0, this.length));
    let del = Math.max(0, Math.min(deleteCount | 0, this.length - position));
    inserted = String(inserted);
    // Keep append-only streams as a V8 rope; no per-character array write or
    // gap movement is needed.  Any replacement/deletion first materializes the
    // tail into the regular gap representation.
    if (!del && position === this.length && inserted) {
      if (/[^\\x00-\\x7F]/.test(inserted)) this.hasMultibyte = true;
      this.tail += inserted;
      return;
    }
    if (this.tail) this.flushTail();
    position = Math.max(0, Math.min(position, this.length));
    del = Math.max(0, Math.min(del, this.length - position));
    if (this.hasMultibyte) {
      position = snapMessageBoundary(this, position, -1);
      if (del) {
        const end = snapMessageBoundary(this, Math.min(this.length, position + del), 1);
        del = Math.max(0, end - position);
      }
    }
    if (!del && !inserted) return;
    this.moveGap(position);
    this.gapEnd += del;
    if (inserted) {
      const chars = inserted.split('');
      this.ensureGap(chars.length);
      for (let i = 0; i < chars.length; i++) this.buf[this.gapStart + i] = chars[i];
      this.gapStart += chars.length;
    }
    if (this.gapSize > 8192) {
      const suffix = this.buf.slice(this.gapEnd);
      this.buf = this.buf.slice(0, this.gapStart)
        .concat(suffix, new Array(128).fill(''));
      this.gapEnd = this.gapStart + suffix.length + 128;
    }
  }
  slice(start, end) {
    start = Math.max(0, Math.min(start | 0, this.length));
    end = Math.max(start, Math.min(end | 0, this.length));
    if (start === end) return '';
    const baseEnd = Math.min(end, this.baseLength);
    let result = '';
    if (start < baseEnd) {
      const leftLength = this.gapStart;
      if (baseEnd <= leftLength) result = this.buf.slice(start, baseEnd).join('');
      else if (start >= leftLength) {
        const a = this.gapEnd + start - leftLength;
        const b = this.gapEnd + baseEnd - leftLength;
        result = this.buf.slice(a, b).join('');
      } else {
        const left = this.buf.slice(start, leftLength);
        const right = this.buf.slice(this.gapEnd, this.gapEnd + baseEnd - leftLength);
        result = left.concat(right).join('');
      }
    }
    if (end > this.baseLength) {
      const tailStart = Math.max(start, this.baseLength) - this.baseLength;
      result += this.tail.slice(tailStart, end - this.baseLength);
    }
    return result;
  }
  toString() {
    return this.buf.slice(0, this.gapStart).concat(this.buf.slice(this.gapEnd)).join('') + this.tail;
  }
  set(text) {
    const fresh = new MessageBuffer(text);
    this.buf = fresh.buf;
    this.gapStart = fresh.gapStart;
    this.gapEnd = fresh.gapEnd;
    this.hasMultibyte = fresh.hasMultibyte;
    this.tail = fresh.tail;
  }
}

class MessageRecord {
  constructor(id, role, content, metadata = {}) {
    this.id = id;
    this.role = role || 'user';
    this.buffer = new MessageBuffer(content || '');
    this.blocks = [];
    this.metadata = metadata || {};
    // Text that followed this message's END marker in the source, before the
    // next message began.  ChatML documents legitimately carry blank lines and
    // commentary between turns; dropping it on every serialize would silently
    // destroy the user's text and make MessageBackend disagree with the
    // PieceTable and SyncPump backends, which preserve it.
    this.trailing = '';
  }
  get content() { return this.buffer.toString(); }
  set content(value) { this.buffer = new MessageBuffer(value || ''); }
  get contentLength() { return this.buffer.length; }
  contentString() { return this.buffer.toString(); }
  contentSlice(start, end) { return this.buffer.slice(start, end); }
  spliceContent(start, count, inserted) { this.buffer.splice(start, count, inserted); }
  digest() { return fnv1a(this.contentString()); }
  toJSON() { return { id: this.id, role: this.role, content: this.contentString(), metadata: this.metadata }; }
}

class ChatDocument {
  constructor(messages = []) {
    this.messages = [...messages];
    this.revision = 0;
    this.rawText = null;
    this.prologue = '';
    this.seq = 1;
    this.chatmlCache = null;
    this.chatmlRevision = -1;
    this.treeCache = null;
    this.treeRevision = -1;
    this.previousTree = { messages: [], blocks: [], images: [], audios: [], files: [], diagnostics: [] };
    this.messageRanges = new Map(); // messageId -> {bodyStart, bodyEnd}
    this.blockRanges = new Map();   // blockId -> {messageId, relBodyStart, relBodyEnd}
    this.stats = { messageEdits: 0, chatmlEdits: 0, treeParses: 0, serializes: 0 };
    this.ensureUniqueIds();
  }

  static fromChatML(text) { const doc = new ChatDocument(); doc.loadChatML(text); return doc; }

  loadChatML(text) {
    // A file/backend reset starts a fresh identity namespace. resetChatML()
    // remains the structural-edit path that may reuse the previous tree.
    this.previousTree = { messages: [], blocks: [], images: [], audios: [], files: [], diagnostics: [] };
    this.seq = 1;
    this.messageRanges.clear();
    this.blockRanges.clear();
    this.resetChatML(text);
  }

  resetChatML(text) {
    const tree = parse(text, this.previousTree || { messages: [] });
    if ((!tree.messages || tree.messages.length === 0) && text) {
      this.messages = [];
      this.rawText = text;
      this.previousTree = tree;
      this.revision++;
      this.invalidate(true);
      return;
    }
    this.rawText = null;
    const parsed = tree.messages || [];
    // Anything before the first opener is a document prologue.
    this.prologue = parsed.length ? text.slice(0, parsed[0].openStart || 0) : '';
    this.messages = parsed.map((msg, index) => {
      const body = text.slice(msg.bodyStart || 0, msg.bodyEnd || 0);
      const record = new MessageRecord(
        String(msg.id || this.newMessageId(msg.role || 'user')),
        String(msg.role || 'user'),
        body,
      );
      // Everything between this message's end and the next one's start.
      const gapStart = msg.closed ? (msg.closeEnd || 0) : (msg.bodyEnd || 0);
      const gapEnd = index + 1 < parsed.length ? (parsed[index + 1].openStart || 0) : text.length;
      record.trailing = gapEnd > gapStart ? text.slice(gapStart, gapEnd) : '';
      return record;
    });
    this.ensureUniqueIds();
    // Keep absolute ranges warm after a load.  Source edits that land inside a
    // message can now route directly to its MessageBuffer without a serialize
    // or parser round trip.
    this.overlayMessageIds(tree);
    this.previousTree = tree;
    this.revision++;
    this.invalidate(false);
    this.rebuildRanges(tree);
  }

  toChatML() {
    if (this.rawText !== null) return this.rawText;
    if (this.chatmlCache !== null && this.chatmlRevision === this.revision) return this.chatmlCache;
    const parts = [];
    const ranges = new Map();
    let pos = 0;
    if (this.prologue) { parts.push(this.prologue); pos += this.prologue.length; }
    for (const message of this.messages) {
      const role = (message.role || 'user').trim() || 'user';
      const opener = `${START}${role}\n`;
      parts.push(opener); pos += opener.length;
      const bodyStart = pos;
      // Materialization is confined to explicit view serialization.  Direct
      // message edits mutate MessageBuffer without rebuilding this body.
      const body = message.contentString();
      parts.push(body); pos += body.length;
      if (body && !body.endsWith('\n') && !body.endsWith('\r')) {
        // Synthetic view separator so END stays on its own line.  It is not
        // part of Message.content and direct edit ranges below exclude it.
        parts.push('\n'); pos++;
      }
      ranges.set(message.id, { messageId: message.id, bodyStart, bodyEnd: bodyStart + body.length });
      const closer = `${END}\n`;
      parts.push(closer); pos += closer.length;
      if (message.trailing) { parts.push(message.trailing); pos += message.trailing.length; }
    }
    this.messageRanges = ranges;
    this.chatmlCache = parts.join('');
    this.chatmlRevision = this.revision;
    this.stats.serializes++;
    return this.chatmlCache;
  }

  toJSON(indent = 2) { return JSON.stringify({ version: 1, messages: this.messages.map(m => m.toJSON()) }, null, indent); }

  tree(force = false) {
    if (!force && this.treeCache && this.treeRevision === this.revision) return this.treeCache;
    const text = this.toChatML();
    const tree = parse(text, this.previousTree || { messages: [] });
    this.stats.treeParses++;
    if (this.rawText === null) {
      this.overlayMessageIds(tree);
      this.attachBlocksToMessages(tree);
    }
    this.previousTree = tree;
    this.treeCache = tree;
    this.treeRevision = this.revision;
    this.rebuildRanges(tree);
    return tree;
  }

  scan() {
    const text = this.toChatML();
    const blocks = this.tree().blocks || [];
    // Keep the parser's unfinished-fence diagnostic in tree(), but expose the
    // same completed-structure projection as Rust's scanner. In particular, a
    // closing-looking fence with an info string is not a bare close fence.
    return blocks.filter(block => {
      if (block.closed === false || block.closeStart == null) return false;
      const closeLine = text.slice(block.closeStart, block.closeEnd == null ? block.closeStart : block.closeEnd).trim();
      const match = closeLine.match(/^(`{3,}|~{3,})$/);
      if (!match) return false;
      const mark = block.mark || match[1][0];
      return match[1][0] === mark && match[1].length >= (block.length || 3);
    }).map((block, index) => ({ ...block, mappingValid: true, _index: index }));
  }

  editMessageContent(messageId, start, end, inserted = '') {
    const message = this.message(messageId);
    const len = message.contentLength;
    const s = Math.max(0, Math.min(start | 0, len));
    const e = Math.max(s, Math.min(end | 0, len));
    const removed = message.contentSlice(s, e);
    if (s === e && !inserted) return { start: s, end: e, inserted, removed, delta: 0, ok: true, messageId };
    // MessageBuffer owns the body; this avoids allocating prefix + suffix for
    // every character in a long streamed response.
    message.spliceContent(s, e - s, inserted);
    const delta = inserted.length - (e - s);
    this.shiftBlockRangesForMessageEdit(messageId, s, e, delta);
    this.shiftMessageRangesForEdit(messageId, delta);
    this.revision++;
    this.stats.messageEdits++;
    this.invalidateViewsOnly();
    return { start: s, end: e, inserted, removed, delta, ok: true, messageId };
  }

  setMessageContent(messageId, content) {
    const message = this.message(messageId);
    return this.editMessageContent(messageId, 0, message.contentLength, content || '');
  }

  /* Edit a fenced block body by block id without reparsing per keystroke.
   *
   * The block-to-message range is learned from the most recent tree render.
   * If it is missing (e.g. an operation against a cold backend) one parse
   * rebuilds it; subsequent keystrokes reuse and shift the cached range. */
  editBlockBody(blockId, start, end, inserted = '') {
    let info = this.blockRanges.get(blockId);
    if (!info) { this.tree(); info = this.blockRanges.get(blockId); }
    if (!info) throw new Error(`unknown block id ${blockId}`);
    const len = Math.max(0, info.relBodyEnd - info.relBodyStart);
    const s = Math.max(0, Math.min(start | 0, len));
    const e = Math.max(s, Math.min(end | 0, len));
    const result = this.editMessageContent(info.messageId, info.relBodyStart + s, info.relBodyStart + e, inserted);
    // editMessageContent shifts every range in the message, including this
    // block's own start when the edit lands at offset 0.  The block's body
    // start is an anchor and must stay put: only its end absorbs the delta.
    const current = this.blockRanges.get(blockId);
    if (current) {
      this.blockRanges.set(blockId, {
        blockId: current.blockId,
        messageId: current.messageId,
        relBodyStart: info.relBodyStart,
        relBodyEnd: info.relBodyEnd + result.delta,
      });
    }
    return { start: s, end: e, inserted, removed: result.removed, delta: result.delta, ok: true, messageId: info.messageId };
  }

  applyChatMLEdit(start, end, inserted = '') {
    const rawStart = Math.max(0, start | 0);
    const rawEnd = Math.max(rawStart, end | 0);
    if (this.rawText === null && this.messages.length) {
      const hit = this.messageForTextRange(rawStart, rawEnd);
      if (hit) {
        return this.editMessageContent(
          hit.message.id,
          rawStart - hit.bodyStart,
          rawEnd - hit.bodyStart,
          inserted,
        );
      }
    }
    // Structural edits need the materialized view and a full model rebuild.
    const old = this.toChatML();
    const len = old.length;
    const s = Math.max(0, Math.min(rawStart, len));
    const e = Math.max(s, Math.min(rawEnd, len));
    const removed = old.slice(s, e);
    if (s === e && !inserted) return { start: s, end: e, inserted, removed, delta: 0, ok: true };
    this.resetChatML(old.slice(0, s) + inserted + old.slice(e));
    this.stats.chatmlEdits++;
    return { start: s, end: e, inserted, removed, delta: inserted.length - (e - s), ok: true };
  }

  setMessageRole(messageId, role) {
    this.message(messageId).role = (role || 'user').trim() || 'user';
    this.revision++;
    this.invalidateStructure();
  }

  moveMessage(messageId, direction) {
    const index = this.messageIndex(messageId);
    const other = index + (direction | 0);
    if (other < 0 || other >= this.messages.length) return false;
    [this.messages[index], this.messages[other]] = [this.messages[other], this.messages[index]];
    this.revision++;
    this.invalidateStructure();
    return true;
  }

  deleteMessage(messageId) {
    const index = this.messageIndex(messageId);
    this.messages.splice(index, 1);
    this.revision++;
    this.invalidateStructure();
    return true;
  }

  appendMessage(role, content = '') {
    const message = new MessageRecord(this.newMessageId(role), role || 'user', content || '');
    this.messages.push(message);
    this.revision++;
    this.invalidateStructure();
    return message;
  }

  message(messageId) {
    const message = this.messages.find(m => m.id === messageId);
    if (!message) throw new Error(`unknown message id ${messageId}`);
    return message;
  }
  messageIndex(messageId) {
    const index = this.messages.findIndex(m => m.id === messageId);
    if (index < 0) throw new Error(`unknown message id ${messageId}`);
    return index;
  }

  messageForTextRange(start, end) {
    if (this.rawText !== null || !this.messages.length) return null;
    if (!this.messageRanges.size) this.toChatML();
    const byId = new Map(this.messages.map(m => [m.id, m]));
    for (const [messageId, span] of this.messageRanges) {
      if (start >= span.bodyStart && end <= span.bodyEnd && byId.has(messageId)) {
        return { message: byId.get(messageId), bodyStart: span.bodyStart };
      }
    }
    const tree = this.tree();
    for (let i = 0; i < (tree.messages || []).length && i < this.messages.length; i++) {
      const msg = tree.messages[i];
      if (start >= msg.bodyStart && end <= msg.bodyEnd) return { message: this.messages[i], bodyStart: msg.bodyStart };
    }
    return null;
  }

  overlayMessageIds(tree) {
    const oldToNew = new Map();
    (tree.messages || []).forEach((parsed, index) => {
      if (index >= this.messages.length) return;
      const message = this.messages[index];
      oldToNew.set(String(parsed.id || ''), message.id);
      parsed.id = message.id;
      parsed.role = message.role;
      parsed.bodyDigest = message.digest();
    });
    (tree.blocks || []).forEach(block => {
      const old = String(block.messageId || '');
      if (oldToNew.has(old)) block.messageId = oldToNew.get(old);
      // Re-key block ids from the owning message id and per-message index.
      block.id = `${block.messageId}:b:${block.index || 0}`;
    });
    for (const collection of ['images', 'audios', 'files']) {
      for (const item of tree[collection] || []) {
        const old = String(item.messageId || '');
        if (oldToNew.has(old)) item.messageId = oldToNew.get(old);
      }
    }
  }

  attachBlocksToMessages(tree) {
    const byMessage = new Map(this.messages.map(m => [m.id, []]));
    for (const block of tree.blocks || []) {
      if (!byMessage.has(block.messageId)) byMessage.set(block.messageId, []);
      byMessage.get(block.messageId).push(block);
    }
    for (const message of this.messages) message.blocks = byMessage.get(message.id) || [];
  }

  rebuildRanges(tree) {
    this.messageRanges = new Map();
    const starts = new Map();
    for (const msg of tree.messages || []) {
      starts.set(String(msg.id), msg.bodyStart || 0);
      this.messageRanges.set(String(msg.id), { messageId: String(msg.id), bodyStart: msg.bodyStart || 0, bodyEnd: msg.bodyEnd || 0 });
    }
    this.blockRanges = new Map();
    for (const block of tree.blocks || []) {
      const messageId = String(block.messageId || '');
      const bodyStart = starts.get(messageId);
      if (bodyStart == null) continue;
      this.blockRanges.set(String(block.id), {
        blockId: String(block.id),
        messageId,
        relBodyStart: (block.bodyStart || 0) - bodyStart,
        relBodyEnd: (block.bodyEnd || 0) - bodyStart,
      });
    }
  }

  shiftBlockRangesForMessageEdit(messageId, start, end, delta) {
    if (!this.blockRanges.size || delta === 0) return;
    const updated = new Map();
    for (const [blockId, info] of this.blockRanges) {
      if (info.messageId !== messageId) { updated.set(blockId, info); continue; }
      let relBodyStart = info.relBodyStart;
      let relBodyEnd = info.relBodyEnd;
      if (end <= relBodyStart) { relBodyStart += delta; relBodyEnd += delta; }
      else if (start >= relBodyEnd) { /* unchanged */ }
      else { relBodyEnd = Math.max(relBodyStart, relBodyEnd + delta); }
      updated.set(blockId, { blockId, messageId, relBodyStart, relBodyEnd });
    }
    this.blockRanges = updated;
  }

  shiftMessageRangesForEdit(messageId, delta) {
    if (!this.messageRanges.size || delta === 0) return;
    const edited = this.messageRanges.get(messageId);
    if (!edited) return;
    const oldBodyEnd = edited.bodyEnd;
    const updated = new Map();
    for (const [mid, span] of this.messageRanges) {
      if (mid === messageId) updated.set(mid, { messageId: mid, bodyStart: span.bodyStart, bodyEnd: Math.max(span.bodyStart, span.bodyEnd + delta) });
      else if (span.bodyStart >= oldBodyEnd) updated.set(mid, { messageId: mid, bodyStart: span.bodyStart + delta, bodyEnd: span.bodyEnd + delta });
      else updated.set(mid, span);
    }
    this.messageRanges = updated;
  }

  invalidate(keepRaw = false) {
    if (!keepRaw && this.rawText !== null && this.messages.length) this.rawText = null;
    this.chatmlCache = null; this.chatmlRevision = -1;
    this.treeCache = null; this.treeRevision = -1;
    this.messageRanges.clear(); this.blockRanges.clear();
  }
  invalidateViewsOnly() {
    this.chatmlCache = null; this.chatmlRevision = -1;
    this.treeCache = null; this.treeRevision = -1;
  }
  invalidateStructure() {
    this.invalidateViewsOnly();
    this.messageRanges.clear();
    this.blockRanges.clear();
  }

  ensureUniqueIds() {
    const used = new Set();
    for (const message of this.messages) {
      if (!message.id || used.has(message.id)) message.id = this.newMessageId(message.role, used);
      used.add(message.id);
    }
  }
  newMessageId(role = 'user', used = new Set(this.messages.map(m => m.id))) {
    const safe = (role || 'user').trim() || 'user';
    while (true) {
      const candidate = `m:${safe}:${this.seq++}`;
      if (!used.has(candidate)) return candidate;
    }
  }
}

class MessageBackend {
  constructor(document = new ChatDocument()) {
    this.name = 'MessageStore (Message[] authority)';
    this.document = document;
    this.stats = { applied: 0, dropped: 0, ops: 0, coalesced: 0 };
  }
  get revision() { return this.document.revision; }
  get messages() { return this.document.messages; }
  reset(text) { this.document.loadChatML(text || ''); }
  text() { return this.document.toChatML(); }
  tree(force = false) { return this.document.tree(force); }
  scan() { return this.document.scan(); }
  flush() {}
  onStructure(_cb) {}
  applyEdit(edit) {
    const result = this.document.applyChatMLEdit(edit.start || 0, edit.end == null ? (edit.start || 0) : edit.end, edit.inserted || '');
    this.stats.applied++; this.stats.ops++;
    return result;
  }
  editMessageContent(messageId, start, end, inserted = '') {
    const result = this.document.editMessageContent(messageId, start, end, inserted);
    this.stats.applied++; this.stats.ops++;
    return result;
  }
  editBlockBody(blockId, start, end, inserted = '') {
    const result = this.document.editBlockBody(blockId, start, end, inserted);
    this.stats.applied++; this.stats.ops++;
    return result;
  }
  setMessageRole(messageId, role) { this.document.setMessageRole(messageId, role); this.stats.ops++; }
  moveMessage(messageId, direction) { const ok = this.document.moveMessage(messageId, direction); if (ok) this.stats.ops++; return ok; }
  deleteMessage(messageId) { const ok = this.document.deleteMessage(messageId); if (ok) this.stats.ops++; return ok; }
  toJSON(indent = 2) { return this.document.toJSON(indent); }
}

window.MessageBuffer = MessageBuffer;
window.ChatDocument = ChatDocument;
window.MessageRecord = MessageRecord;
window.MessageBackend = MessageBackend;
window.MessageStoreBackend = MessageBackend;
})();
