/* Durable, out-of-band storage for the full form of projected blocks.
 *
 * Port of py_70/src/originals_store.py.  The active document deliberately
 * contains no editor-specific metadata, so this store is the recovery point
 * used while a block is displayed as a projection (signatures, statistics, …).
 * It is memory-only by default and can be backed by localStorage.
 */
(() => {
'use strict';

class OriginalEntry {
  constructor(blockId, fullText, createdAt = Date.now() / 1000, metadata = {}) {
    this.blockId = blockId;
    this.fullText = fullText;
    this.createdAt = createdAt;
    this.metadata = metadata || {};
  }
  clone() {
    return new OriginalEntry(this.blockId, this.fullText, this.createdAt, { ...this.metadata });
  }
}

class OriginalsStore {
  /* `storageKey` makes the cache survive a page reload.  The document itself
   * stays free of hidden markers, so a caller must independently verify that a
   * persisted block identity still refers to the expected block before reuse
   * (ProjectionManager does this through digest + anchor recovery). */
  constructor(storageKey = null) {
    this.storageKey = storageKey;
    this.entries = new Map();
    if (this.storageKey) this._load();
  }

  get(blockId) {
    const entry = this.entries.get(blockId);
    return entry ? entry.clone() : null;
  }

  has(blockId) { return this.entries.has(blockId); }

  set(blockId, fullText, metadata = null) {
    if (!blockId) throw new Error('block_id must not be empty');
    if (typeof fullText !== 'string') throw new TypeError('full_text must be a string');
    const previous = this.entries.get(blockId);
    const entry = new OriginalEntry(
      blockId,
      fullText,
      previous ? previous.createdAt : Date.now() / 1000,
      { ...(metadata !== null ? metadata : (previous ? previous.metadata : {})) },
    );
    this.entries.set(blockId, entry);
    this._save();
    return entry.clone();
  }

  delete(blockId) {
    if (this.entries.delete(blockId)) this._save();
  }

  clear() {
    if (this.entries.size) { this.entries.clear(); this._save(); }
  }

  snapshot() {
    const out = new Map();
    for (const [blockId, entry] of this.entries) out.set(blockId, entry.clone());
    return out;
  }

  _load() {
    let raw;
    try {
      raw = JSON.parse(globalThis.localStorage?.getItem(this.storageKey) || 'null');
    } catch (error) { return; }
    if (!raw || raw.version !== 1 || typeof raw.entries !== 'object') return;
    for (const [blockId, payload] of Object.entries(raw.entries)) {
      if (typeof payload?.fullText !== 'string') continue;
      this.entries.set(blockId, new OriginalEntry(
        blockId, payload.fullText, Number(payload.createdAt) || Date.now() / 1000,
        payload.metadata && typeof payload.metadata === 'object' ? payload.metadata : {},
      ));
    }
  }

  _save() {
    if (!this.storageKey || !globalThis.localStorage) return;
    const entries = {};
    for (const [blockId, entry] of this.entries) {
      entries[blockId] = {
        blockId: entry.blockId, fullText: entry.fullText,
        createdAt: entry.createdAt, metadata: entry.metadata,
      };
    }
    try {
      globalThis.localStorage.setItem(this.storageKey, JSON.stringify({ version: 1, entries }));
    } catch (error) { /* quota or private mode: memory-only is still correct */ }
  }
}

window.OriginalsStore = OriginalsStore;
window.OriginalEntry = OriginalEntry;
})();
