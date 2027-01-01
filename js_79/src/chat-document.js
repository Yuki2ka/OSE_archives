/*
 * chat-document.js — v70 message-first document model.
 *
 * ChatDocument owns Message[] and treats ChatML as a serializer/view.  The
 * MessageBackend adapter preserves the old backend protocol used by app.js,
 * explorer-engine.js, and tests: text(), scan(), applyEdit(), reset().
 *
 * Note: Chrome/V8 strings are already very fast.  This backend intentionally
 * keeps Message.content as normal JS strings and optimizes by scoping edits to
 * one message/block and delaying ChatML parsing until a visible view needs it.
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

class MessageRecord {
  constructor(id, role, content, metadata = {}) {
    this.id = id;
    this.role = role || 'user';
    this.content = content || '';
    this.blocks = [];
    this.metadata = metadata || {};
    // Text that followed this message's END marker in the source, before the
    // next message began.  ChatML documents legitimately carry blank lines and
    // commentary between turns; dropping it on every serialize would silently
    // destroy the user's text and make MessageBackend disagree with the
    // PieceTable and SyncPump backends, which preserve it.
    this.trailing = '';
  }
  digest() { return fnv1a(this.content); }
  toJSON() { return { id: this.id, role: this.role, content: this.content, metadata: this.metadata }; }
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
    this.previousTree = tree;
    this.revision++;
    this.invalidate(false);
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
      parts.push(message.content); pos += message.content.length;
      if (message.content && !message.content.endsWith('\n') && !message.content.endsWith('\r')) {
        // Synthetic view separator so END stays on its own line.  It is not
        // part of Message.content and direct edit ranges below exclude it.
        parts.push('\n'); pos++;
      }
      ranges.set(message.id, { messageId: message.id, bodyStart, bodyEnd: bodyStart + message.content.length });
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
    const len = message.content.length;
    const s = Math.max(0, Math.min(start | 0, len));
    const e = Math.max(s, Math.min(end | 0, len));
    const removed = message.content.slice(s, e);
    if (s === e && !inserted) return { start: s, end: e, inserted, removed, delta: 0, ok: true, messageId };
    message.content = message.content.slice(0, s) + inserted + message.content.slice(e);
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
    return this.editMessageContent(messageId, 0, message.content.length, content || '');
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
    const old = this.toChatML();
    const len = old.length;
    const s = Math.max(0, Math.min(start | 0, len));
    const e = Math.max(s, Math.min(end | 0, len));
    const removed = old.slice(s, e);
    if (s === e && !inserted) return { start: s, end: e, inserted, removed, delta: 0, ok: true };
    const hit = this.messageForTextRange(s, e);
    if (hit) return this.editMessageContent(hit.message.id, s - hit.bodyStart, e - hit.bodyStart, inserted);
    this.resetChatML(old.slice(0, s) + inserted + old.slice(e));
    this.stats.chatmlEdits++;
    return { start: s, end: e, inserted, removed, delta: inserted.length - (e - s), ok: true };
  }

  setMessageRole(messageId, role) {
    this.message(messageId).role = (role || 'user').trim() || 'user';
    this.revision++;
    this.invalidateViewsOnly();
  }

  moveMessage(messageId, direction) {
    const index = this.messageIndex(messageId);
    const other = index + (direction | 0);
    if (other < 0 || other >= this.messages.length) return false;
    [this.messages[index], this.messages[other]] = [this.messages[other], this.messages[index]];
    this.revision++;
    this.invalidateViewsOnly();
    return true;
  }

  deleteMessage(messageId) {
    const index = this.messageIndex(messageId);
    this.messages.splice(index, 1);
    this.revision++;
    this.invalidateViewsOnly();
    return true;
  }

  appendMessage(role, content = '') {
    const message = new MessageRecord(this.newMessageId(role), role || 'user', content || '');
    this.messages.push(message);
    this.revision++;
    this.invalidateViewsOnly();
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

window.ChatDocument = ChatDocument;
window.MessageRecord = MessageRecord;
window.MessageBackend = MessageBackend;
window.MessageStoreBackend = MessageBackend;
})();
