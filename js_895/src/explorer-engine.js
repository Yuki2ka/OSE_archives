/* Ports explorer_engine.py for lossless attach/detach file operations including preview mode */
(() => {
'use strict';

class Attachment {
  constructor(data) {
    this.path = data.path;
    this.message_id = data.message_id;
    this.mode = data.mode || "none";
    this.anchor = typeof data.anchor === "number" ? data.anchor : 0;
    this.full_text = data.full_text || "";
    this.disk_digest = data.disk_digest || "";
    this.padded = !!data.padded;
  }
}

class AttachmentStore {
  constructor(stableId = "default") {
    this.stableId = stableId;
    this.records = new Map(); // key -> Attachment
    this.db = null;
    this.isNode = typeof window === "undefined" || !window.indexedDB;
  }

  async init() {
    if (this.isNode) {
      return;
    }
    return new Promise((resolve, reject) => {
      const request = indexedDB.open("explorer-state", 1);
      request.onupgradeneeded = (e) => {
        const db = e.target.result;
        if (!db.objectStoreNames.contains("attachments")) {
          db.createObjectStore("attachments", { keyPath: "id" });
        }
        if (!db.objectStoreNames.contains("roots")) {
          db.createObjectStore("roots", { keyPath: "id" });
        }
      };
      request.onsuccess = (e) => {
        this.db = e.target.result;
        this._loadFromDB().then(resolve).catch(reject);
      };
      request.onerror = (e) => {
        console.error("IndexedDB open error", e);
        resolve();
      };
    });
  }

  _key(path, message_id) {
    return `${this.stableId}|${message_id}|${path}`;
  }

  async _loadFromDB() {
    if (!this.db) return;
    return new Promise((resolve, reject) => {
      const transaction = this.db.transaction("attachments", "readonly");
      const storeRef = transaction.objectStore("attachments");
      const request = storeRef.getAll();
      request.onsuccess = (e) => {
        const list = e.target.result || [];
        for (const item of list) {
          if (item.id.startsWith(this.stableId + "|")) {
            const record = new Attachment(item.record);
            const key = `${record.message_id}|${record.path}`;
            this.records.set(key, record);
          }
        }
        resolve();
      };
      request.onerror = (e) => {
        reject(e.target.error);
      };
    });
  }

  async _saveToDB(record) {
    if (!this.db) return;
    const key = this._key(record.path, record.message_id);
    return new Promise((resolve, reject) => {
      const transaction = this.db.transaction("attachments", "readwrite");
      const store = transaction.objectStore("attachments");
      const request = store.put({
        id: key,
        record: {
          path: record.path,
          message_id: record.message_id,
          mode: record.mode,
          anchor: record.anchor,
          full_text: record.full_text,
          disk_digest: record.disk_digest,
          padded: record.padded
        }
      });
      request.onsuccess = () => resolve();
      request.onerror = (e) => reject(e.target.error);
    });
  }

  async _deleteFromDB(path, message_id) {
    if (!this.db) return;
    const key = this._key(path, message_id);
    return new Promise((resolve, reject) => {
      const transaction = this.db.transaction("attachments", "readwrite");
      const store = transaction.objectStore("attachments");
      const request = store.delete(key);
      request.onsuccess = () => resolve();
      request.onerror = (e) => reject(e.target.error);
    });
  }

  async get(path, message_id) {
    const key = `${message_id}|${path}`;
    const record = this.records.get(key);
    if (!record) return null;
    return new Attachment(record);
  }

  async saveRootHandle(handle) {
    if (!this.db) return;
    return new Promise((resolve, reject) => {
      const transaction = this.db.transaction("roots", "readwrite");
      const store = transaction.objectStore("roots");
      const request = store.put({ id: "active", handle: handle, name: handle.name });
      request.onsuccess = () => resolve();
      request.onerror = (e) => reject(e.target.error);
    });
  }

  async getRootHandle() {
    if (!this.db) return null;
    return new Promise((resolve, reject) => {
      const transaction = this.db.transaction("roots", "readonly");
      const store = transaction.objectStore("roots");
      const request = store.get("active");
      request.onsuccess = (e) => {
        resolve(e.target.result ? e.target.result.handle : null);
      };
      request.onerror = (e) => resolve(null);
    });
  }

  async clearRootHandle() {
    if (!this.db) return;
    return new Promise((resolve, reject) => {
      const transaction = this.db.transaction("roots", "readwrite");
      const store = transaction.objectStore("roots");
      const request = store.delete("active");
      request.onsuccess = () => resolve();
      request.onerror = (e) => reject(e.target.error);
    });
  }

  async put(record) {
    const key = `${record.message_id}|${record.path}`;
    this.records.set(key, record);
    await this._saveToDB(record);
  }

  async delete(path, message_id) {
    const key = `${message_id}|${path}`;
    this.records.delete(key);
    await this._deleteFromDB(path, message_id);
  }

  async all() {
    return Array.from(this.records.values()).map(r => new Attachment(r));
  }

  async clear() {
    this.records.clear();
    if (!this.db) return;
    return new Promise((resolve, reject) => {
      const transaction = this.db.transaction("attachments", "readwrite");
      const store = transaction.objectStore("attachments");
      const request = store.clear();
      request.onsuccess = () => resolve();
      request.onerror = (e) => reject(e.target.error);
    });
  }

  async rename_message(old_id, new_id) {
    if (old_id === new_id) return 0;
    let moved = 0;
    const recordsToMove = [];
    for (const record of this.records.values()) {
      if (record.message_id === old_id) {
        recordsToMove.push(record);
      }
    }
    for (const record of recordsToMove) {
      const oldKey = `${old_id}|${record.path}`;
      this.records.delete(oldKey);
      await this._deleteFromDB(record.path, old_id);

      record.message_id = new_id;
      const newKey = `${new_id}|${record.path}`;
      this.records.set(newKey, record);
      await this._saveToDB(record);
      moved++;
    }
    return moved;
  }
}

class ExplorerEngine {
constructor(backend, adapter, store = null, workingRoot = "") {
     this.backend = backend;
     this.adapter = adapter;
     this.store = store || new AttachmentStore("default");
     this.workingRoot = workingRoot;
     this.cycling = new Set();
     this._lastTreeKey = "";
   }

  setWorkingRoot(workingRoot) {
    this.workingRoot = workingRoot;
  }

  isAbsolute(path) {
    return path.startsWith("/") || /^[a-zA-Z]:[\\/]/.test(path);
  }

  displayPath(path) {
    path = String(path).replace(/\\/g, "/");
    const root = String(this.workingRoot || "").replace(/\\/g, "/");
    if (root && path.startsWith(root)) {
      let rel = path.slice(root.length);
      if (rel.startsWith("/")) rel = rel.slice(1);
      return rel || ".";
    }
    return path;
  }

  absPath(display) {
    display = String(display).replace(/\\/g, "/");
    if (this.isAbsolute(display)) {
      return display;
    }
    const root = String(this.workingRoot || "").replace(/\\/g, "/");
    return root ? `${root}/${display}`.replace(/\/+/g, "/") : display;
  }

  async modeFor(absPath, messageId) {
    if (!messageId) return "";
    const record = await this.store.get(this.displayPath(absPath), messageId);
    if (!record || record.mode === "none") return "";
    return record.mode;
  }

  async folderMode(absFolder, messageId) {
    if (!messageId) return "";
    const prefix = this.displayPath(absFolder);
    const modes = new Set();
    const all = await this.store.all();
    for (const record of all) {
      if (record.message_id !== messageId || record.mode === "none") {
        continue;
      }
      if (record.path === prefix || record.path.startsWith(prefix + "/")) {
        modes.add(record.mode);
        if (modes.size > 1) {
          return "..."; // MODE_MIXED
        }
      }
    }
    return modes.size === 1 ? modes.values().next().value : "";
  }

  async attachmentsForMessage(messageId) {
    const all = await this.store.all();
    return all.filter(r => r.message_id === messageId);
  }

  async externalPaths() {
    const seen = new Set();
    const all = await this.store.all();
    for (const record of all) {
      if (this.isAbsolute(record.path)) {
        seen.add(record.path);
      }
    }
    return Array.from(seen);
  }

  async reconcile(tree) {
    const treeKey = `${(tree.messages||[]).length}:${(tree.blocks||[]).length}`;
    if (treeKey === this._lastTreeKey) return false;
    this._lastTreeKey = treeKey;
    let changed = false;
    const blocksByKey = new Map();
    for (const block of (tree.blocks || [])) {
      blocksByKey.set(`${block.messageId}|${block.name}`, block);
    }
    const messageIds = new Set((tree.messages || []).map(m => m.id));
    const all = await this.store.all();
    for (const record of all) {
      if (record.mode === "none") {
        continue;
      }
      const block = blocksByKey.get(`${record.message_id}|${record.path}`);
      if (!block || !messageIds.has(record.message_id)) {
        record.mode = "none";
        await this.store.put(record);
        changed = true;
      }
    }
    return changed;
  }

  async nextMode(absPath, messageId) {
    const ext = window.FileBlocks.extFor(absPath);
    const isImg = ["png", "jpg", "jpeg", "gif", "webp", "svg", "apng", "avif"].includes(ext);
    const current = (await this.modeFor(absPath, messageId)) || "none";
    if (isImg) {
      if (current === "none") return "preview";
      if (current === "preview") return "full";
      return "none";
    }
    const signatureOk = window.SignatureExtractor.supportsSignatures(ext);
    if (current === "none") {
      return "full";
    }
    if (current === "full") {
      return signatureOk ? "signature" : "none";
    }
    return "none";
  }

  async cycle(absPath, tree, messageId, insertAt = null) {
    const pathKey = this.displayPath(absPath);
    if (this.cycling.has(pathKey)) {
      return { ok: false, changed: false, mode: "none", message: "Cycle operation already in progress" };
    }
    this.cycling.add(pathKey);
    try {
      const next = await this.nextMode(absPath, messageId);
      return await this.setMode(absPath, tree, messageId, next, insertAt);
    } finally {
      this.cycling.delete(pathKey);
    }
  }

  async setMode(absPath, tree, messageId, target, insertAt = null) {
    const validModes = ["none", "preview", "full", "signature"];
    if (!validModes.includes(target)) {
      return { ok: false, changed: false, mode: "none", message: `unknown mode ${target}` };
    }
    const display = this.displayPath(absPath);
    const record = await this.store.get(display, messageId);
    const current = record ? record.mode : "none";
    if (current === target) {
      return { ok: true, changed: false, mode: target, message: "" };
    }

    const message = (tree.messages || []).find(m => m.id === messageId);
    if (!message) {
      return { ok: false, changed: false, mode: current, message: "target message not found — click a message first" };
    }

    const block = this._findBlock(tree, messageId, display);
    try {
      if (target === "none") {
        return await this._detach(tree, message, record, block);
      } else if (current === "none" || current === "preview") {
        if (target === "preview") {
          const updated = record || new Attachment({ path: display, message_id: String(message.id) });
          updated.mode = "preview";
          updated.full_text = `![image](${display})`;
          await this.store.put(updated);
          return { ok: true, changed: true, mode: "preview", message: `${display} → preview` };
        } else {
          if (current === "preview" && block) {
            await this._detach(tree, message, record, block);
          }
          return await this._attach(tree, message, display, absPath, target, record, insertAt);
        }
      } else {
        if (target === "preview") {
          const res = await this._detach(tree, message, record, block);
          if (res.ok) {
            record.mode = "preview";
            await this.store.put(record);
            return { ok: true, changed: true, mode: "preview", message: `${display} → preview` };
          }
          return res;
        } else {
          return await this._swapBody(tree, display, absPath, record, block, target);
        }
      }
    } catch (exc) {
      console.error("explorer_op_failed", display, messageId, exc);
      return { ok: false, changed: false, mode: current, message: `operation failed: ${exc.message || exc}` };
    }
  }

  /* Update the body of an attached (full) chunk in place and refresh the
   * stored text so later mode swaps / signature extraction see the new
   * content. Returns ok:false when the chunk is not attached in full mode.
   * Used by the model-settings block editor to keep an included config in
   * sync while the user types (the "link" semantics). */
  async updateAttachedBody(absPath, tree, messageId, newBody) {
    const display = this.displayPath(absPath);
    const record = await this.store.get(display, messageId);
    if (!record || record.mode !== "full") {
      return { ok: false, changed: false, mode: "none", message: "not attached in full mode" };
    }
    const block = this._findBlock(tree, messageId, display);
    if (!block) {
      return { ok: false, changed: false, mode: record.mode, message: "chunk not found" };
    }
    try {
      this.backend.applyEdit({
        start: parseInt(block.bodyStart, 10),
        end: parseInt(block.bodyEnd, 10),
        inserted: newBody,
      });
    } catch (exc) {
      return { ok: false, changed: false, mode: record.mode, message: `update failed: ${exc.message || exc}` };
    }
    record.full_text = newBody;
    await this.store.put(record);
    return { ok: true, changed: true, mode: "full", message: `${display} synced` };
  }

  async _attach(tree, message, display, absPath, target, record, insertAt) {
    const [content, source] = await this._loadContent(absPath, record);
    if (content === null) {
      return { ok: false, changed: false, mode: "none", message: `cannot read ${display} (missing or binary)` };
    }
    const ext = window.FileBlocks.extFor(absPath);
    let body;
    if (target === "signature") {
      body = this._signaturesOf(content, ext);
    } else {
      body = content;
    }
    const chunk = window.FileBlocks.buildChunk(display, body, window.FileBlocks.langForExt(ext));

    const text = this.backend.text();
    const bodyStart = parseInt(message.bodyStart, 10);
    const bodyEnd = parseInt(message.bodyEnd, 10);
    let position;
    if (insertAt !== null && typeof insertAt !== "undefined") {
      position = insertAt;
    } else if (record !== null && typeof record !== "undefined") {
      position = bodyStart + Math.min(record.anchor, Math.max(0, bodyEnd - bodyStart));
    } else {
      position = bodyEnd;
    }
    position = window.FileBlocks.snapOutsideBlocks(position, message, tree.blocks || [], text);
    const { position: finalPos, inserted, padded } = window.FileBlocks.insertionFor(text, position, chunk);
    this.backend.applyEdit({ start: finalPos, end: finalPos, inserted: inserted });

    const updated = record || new Attachment({ path: display, message_id: String(message.id) });
    updated.mode = target;
    updated.full_text = content;
    if (source === "disk") {
      updated.disk_digest = await window.FileBlocks.digest(content);
    }
    updated.anchor = finalPos - bodyStart;
    updated.padded = padded;
    await this.store.put(updated);
    return { ok: true, changed: true, mode: target, message: `${display} → ${target}` };
  }

  async _detach(tree, message, record, block) {
    if (!record) {
      return { ok: true, changed: false, mode: "none", message: "" };
    }
    if (!block) {
      record.mode = "none";
      await this.store.put(record);
      return { ok: true, changed: false, mode: "none", message: "" };
    }
    const text = this.backend.text();
    if (record.mode === "full") {
      record.full_text = text.slice(parseInt(block.bodyStart, 10), parseInt(block.bodyEnd, 10));
    }
    const span = window.FileBlocks.chunkSpan(text, block);
    let start = span.start;
    if (record.padded && start >= 2 && text[start - 1] === "\n" && text[start - 2] === "\n") {
      start -= 1;
    }
    this.backend.applyEdit({ start: start, end: span.end, inserted: "" });
    record.mode = "none";
    record.anchor = start - parseInt(message.bodyStart, 10);
    await this.store.put(record);
    return { ok: true, changed: true, mode: "none", message: `${record.path} → none (link kept)` };
  }

  async _swapBody(tree, display, absPath, record, block, target) {
    if (!record || !block) {
      const message = (tree.messages || []).find(m => m.id === (record ? record.message_id : null));
      if (!message) {
        return { ok: false, changed: false, mode: "none", message: "chunk not found" };
      }
      return await this._attach(tree, message, display, absPath, target, record, null);
    }
    const text = this.backend.text();
    const currentBody = text.slice(parseInt(block.bodyStart, 10), parseInt(block.bodyEnd, 10));
    if (record.mode === "full") {
      record.full_text = currentBody;
    }
    let newBody;
    if (target === "signature") {
      newBody = this._signaturesOf(record.full_text, window.FileBlocks.extFor(absPath));
    } else {
      newBody = record.full_text;
    }
    this.backend.applyEdit({
      start: parseInt(block.bodyStart, 10),
      end: parseInt(block.bodyEnd, 10),
      inserted: newBody
    });
    record.mode = target;
    await this.store.put(record);
    return { ok: true, changed: true, mode: target, message: `${display} → ${target}` };
  }

  async _loadContent(absPath, record) {
    if (record && record.full_text && !record.full_text.startsWith("![image]")) {
      return [record.full_text, "cache"];
    }
    const ext = window.FileBlocks.extFor(absPath);
    const isImg = ["png", "jpg", "jpeg", "gif", "webp", "svg", "apng", "avif"].includes(ext);
    if (isImg) {
      return [`![${ext} image](${this.displayPath(absPath)})`, "disk"];
    }
    try {
      const buf = await this.adapter.readBuffer(absPath);
      if (window.FileBlocks.isBinaryContent(buf)) {
        return [null, "disk"];
      }
      const text = await this.adapter.readText(absPath);
      return [text, "disk"];
    } catch (e) {
      console.error("Error reading file", absPath, e);
      return [null, "disk"];
    }
  }

  _signaturesOf(content, ext) {
    const [signatures, count] = window.SignatureExtractor.extractSignatures(content, ext);
    if (!count) {
      return "(no signatures found)";
    }
    return signatures.replaceAll("````", "'''");
  }

  _findBlock(tree, messageId, display) {
    return (tree.blocks || []).find(b => b.messageId === messageId && b.name === display);
  }
}

window.ExplorerEngine = {
  Attachment,
  AttachmentStore,
  ExplorerEngine
};
})();
