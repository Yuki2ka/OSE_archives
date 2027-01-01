/* Safe, digest-based bindings between live document blocks and disk files.
 *
 * Port of py_70/src/file_system_registry.py, adapted to the browser: paths are
 * resolved through the explorer's filesystem adapter (File System Access API,
 * a dropped-folder snapshot, or the in-memory adapter) instead of the OS path
 * API, so the working root is whatever folder the user granted.
 *
 * File changes are detected by content digest rather than timestamps alone, so
 * rapid edits and coarse timestamp resolution never suppress a conflict
 * warning.  `poll()` never overwrites either side: its result must be accepted
 * explicitly by the caller.
 */
(() => {
'use strict';

const { digest64 } = window.Digest;

class FileBindingError extends Error {}

class FileBinding {
  constructor(blockId, filePath, { active = true, contentDigest = '', lastSyncedDigest = '', updatedAt = 0 } = {}) {
    this.blockId = blockId;
    this.filePath = filePath;
    this.active = active;
    this.contentDigest = contentDigest;
    this.lastSyncedDigest = lastSyncedDigest;
    this.updatedAt = updatedAt;
  }
  clone() { return new FileBinding(this.blockId, this.filePath, { ...this }); }
}

class FileChange {
  constructor(blockId, path, kind, content, digest) {
    this.blockId = blockId;
    this.path = path;
    this.kind = kind; // 'modified' | 'deleted'
    this.content = content;
    this.digest = digest;
  }
}

class FileRegistry {
  constructor(adapter = null, storageKey = null) {
    this.adapter = adapter;
    this.storageKey = storageKey;
    this._bindings = new Map();
    if (this.storageKey) this._load();
  }

  setAdapter(adapter) { this.adapter = adapter; }

  static digest(content) { return digest64(content); }

  binding(blockId) {
    const value = this._bindings.get(blockId);
    return value ? value.clone() : null;
  }

  bindings() { return [...this._bindings.values()].map(binding => binding.clone()); }

  bindingForPath(path) {
    const clean = this._clean(path);
    for (const binding of this._bindings.values()) {
      if (binding.filePath === clean) return binding.clone();
    }
    return null;
  }

  /* Bind a block to a path and immediately write the current content. */
  async link(blockId, path, content) {
    if (!blockId) throw new FileBindingError('block_id must not be empty');
    const clean = this._clean(path);
    if (!clean) throw new FileBindingError('a file path is required');
    await this._write(clean, content);
    const digest = FileRegistry.digest(content);
    const binding = new FileBinding(blockId, clean, {
      contentDigest: digest, lastSyncedDigest: digest, updatedAt: Date.now() / 1000,
    });
    this._bindings.set(blockId, binding);
    this._save();
    return binding.clone();
  }

  /* Write the current full form of a linked block to its bound file. */
  async writeBound(blockId, content) {
    const binding = this._bindings.get(blockId);
    if (!binding || !binding.active) throw new FileBindingError(`block ${blockId} is not linked to a file`);
    await this._write(binding.filePath, content);
    binding.contentDigest = FileRegistry.digest(content);
    binding.lastSyncedDigest = binding.contentDigest;
    binding.updatedAt = Date.now() / 1000;
    this._save();
    return binding.clone();
  }

  unlink(blockId) {
    if (this._bindings.delete(blockId)) this._save();
  }

  /* Re-key a binding when the parser reallocates a block identity. */
  rebind(oldBlockId, newBlockId) {
    const binding = this._bindings.get(oldBlockId);
    if (!binding || oldBlockId === newBlockId) return;
    binding.blockId = newBlockId;
    this._bindings.delete(oldBlockId);
    this._bindings.set(newBlockId, binding);
    this._save();
  }

  /* Report bound files whose on-disk content no longer matches what we last
   * wrote.  Never mutates the document or the file. */
  async poll() {
    const changes = [];
    for (const binding of this._bindings.values()) {
      if (!binding.active) continue;
      let content = null;
      try {
        content = await this.adapter.readText(binding.filePath);
      } catch (error) {
        changes.push(new FileChange(binding.blockId, binding.filePath, 'deleted', null, null));
        continue;
      }
      const digest = FileRegistry.digest(content);
      if (digest !== binding.lastSyncedDigest) {
        changes.push(new FileChange(binding.blockId, binding.filePath, 'modified', content, digest));
      }
    }
    return changes;
  }

  /* Record that the caller adopted the given on-disk content. */
  acknowledgeExternal(blockId, content) {
    const binding = this._bindings.get(blockId);
    if (!binding) return;
    binding.contentDigest = FileRegistry.digest(content);
    binding.lastSyncedDigest = binding.contentDigest;
    binding.updatedAt = Date.now() / 1000;
    this._save();
  }

  async writeBytes(path, bytes) {
    const clean = this._clean(path);
    if (!this.adapter) throw new FileBindingError('no filesystem adapter is connected');
    if (typeof this.adapter.writeBuffer === 'function') {
      await this.adapter.writeBuffer(clean, bytes);
    } else {
      // Adapters without a binary path still accept a Latin-1 string round trip.
      await this.adapter.writeText(clean, String.fromCharCode(...bytes));
    }
    return clean;
  }

  async _write(path, content) {
    if (!this.adapter) throw new FileBindingError('no filesystem adapter is connected');
    if (!this.adapter.capabilities || !this.adapter.capabilities().canWrite) {
      throw new FileBindingError('the connected folder is read-only (drop a folder again with write access)');
    }
    await this.adapter.writeText(path, content);
  }

  _clean(path) {
    return String(path || '').replace(/\\/g, '/').replace(/\/+/g, '/').replace(/^\.\//, '');
  }

  _load() {
    let raw;
    try {
      raw = JSON.parse(globalThis.localStorage?.getItem(this.storageKey) || 'null');
    } catch (error) { return; }
    if (!raw || raw.version !== 1) return;
    for (const [blockId, payload] of Object.entries(raw.bindings || {})) {
      this._bindings.set(blockId, new FileBinding(blockId, String(payload.filePath || ''), payload));
    }
  }

  _save() {
    if (!this.storageKey || !globalThis.localStorage) return;
    const bindings = {};
    for (const [blockId, binding] of this._bindings) bindings[blockId] = { ...binding };
    try {
      globalThis.localStorage.setItem(this.storageKey, JSON.stringify({ version: 1, bindings }));
    } catch (error) { /* memory-only fallback */ }
  }
}

window.FileRegistry = FileRegistry;
window.FileBinding = FileBinding;
window.FileChange = FileChange;
window.FileBindingError = FileBindingError;
})();
