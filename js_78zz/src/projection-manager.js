/* Coordinates document projections, originals, and optional file bindings.
 *
 * Port of py_70/src/projection_manager.py.  The supplied backend remains the
 * only mutable document source: this class reads live block offsets
 * immediately before every replacement and calls `backend.applyEdit` for every
 * mutation; it never retains a detached text buffer.
 *
 * Every entry point is async because the browser image codec is async.
 */
(() => {
'use strict';

const {
  ProjectionError, ProjectionType, coerceProjectionType,
  FullProjection, SignaturesProjection, Base64Projection,
  PreviewProjection, StatisticsProjection, ImageStatisticsProjection,
  ImageCodec,
} = window.Projections;
const { digest64 } = window.Digest;

class BlockNotFoundError extends Error {}

class ProjectionState {
  constructor(blockId, projectionType) {
    this.blockId = blockId;
    this.projectionType = projectionType;
  }
}

class ProjectionManager {
  constructor(backend, { adapter = null, originals = null, files = null, images = null } = {}) {
    this.backend = backend;
    this.originals = originals || new window.OriginalsStore();
    this.files = files || new window.FileRegistry(adapter);
    this.images = images || new ImageCodec(adapter);
    this._states = new Map();
  }

  setBackend(backend) { this.backend = backend; }

  setAdapter(adapter) {
    this.files.setAdapter(adapter);
    this.images.setAdapter(adapter);
  }

  state(blockId) {
    let kind;
    try {
      kind = this._recoverState(blockId);
    } catch (error) {
      if (error instanceof BlockNotFoundError) return null;
      throw error;
    }
    return kind ? new ProjectionState(blockId, kind) : null;
  }

  /* Live IDs with an active non-full projection. */
  projectedBlockIds() {
    const result = new Set(this._states.keys());
    for (const block of this._scan()) {
      const blockId = String(block.id || '');
      if (blockId && this._recoverState(blockId)) result.add(blockId);
    }
    return [...result];
  }

  /* Switch a block to a new representation and return its active text. */
  async apply(blockId, projectionType) {
    const targetType = coerceProjectionType(projectionType);
    if (targetType === ProjectionType.FULL) return this.restore(blockId);

    const original = await this._materializeCurrent(blockId);
    const projection = this._projectionFor(targetType, blockId, original);
    const represented = await projection.toRepresentedText(original);
    const block = this._block(blockId);
    // Store before replacing the source document so a failed UI update never
    // discards the recovery value.  The represented digest and source anchor
    // let us recover after the parser reallocates a live ID.
    this.originals.set(blockId, original, {
      activeProjection: targetType,
      anchorStart: Number(block.bodyStart),
      representedDigest: digest64(represented),
    });
    this._replaceBody(blockId, represented);
    this._states.set(blockId, targetType);
    return represented;
  }

  /* Restore full text, merging supported edits made while folded. */
  async restore(blockId) {
    const original = await this._materializeCurrent(blockId);
    this._replaceBody(blockId, original);
    this._states.delete(blockId);
    this.originals.delete(blockId);
    return original;
  }

  async previewInfo(blockId) {
    return this.images.inspect(await this._materializeCurrent(blockId));
  }

  /* Link the full source behind a block and immediately write it to disk. */
  async linkToFile(blockId, path) {
    return this.files.link(blockId, path, await this._materializeCurrent(blockId));
  }

  async syncToDisk(blockId) {
    return this.files.writeBound(blockId, await this._materializeCurrent(blockId));
  }

  unlinkFile(blockId) { this.files.unlink(blockId); }

  async pollFileChanges() { return this.files.poll(); }

  /* Accept a detected file change after the caller has shown a prompt.
   *
   * External content is full-form text.  When the block is currently
   * projected, the active document stays in that projection but is
   * regenerated from the accepted full source. */
  async acceptExternalChange(change) {
    if (change.kind === 'deleted' || change.content == null) {
      throw new ProjectionError('a deleted linked file cannot be imported as block text');
    }
    this._block(change.blockId);
    const activeType = this._states.get(change.blockId) || null;
    this.originals.set(change.blockId, change.content, {
      activeProjection: activeType || ProjectionType.FULL,
    });
    let replacement;
    if (!activeType) {
      replacement = change.content;
      this.originals.delete(change.blockId);
    } else {
      replacement = await this._projectionFor(activeType, change.blockId, change.content)
        .toRepresentedText(change.content);
    }
    this._replaceBody(change.blockId, replacement);
    this.files.acknowledgeExternal(change.blockId, change.content);
    return replacement;
  }

  /* Write an image data/path reference to disk and replace it with a path.
   *
   * No hidden disk write happens during Base64 conversion; this explicit call
   * performs the write, then switches the block back to a portable path. */
  async saveImageToPath(blockId, path) {
    const fullSource = await this._materializeCurrent(blockId);
    const [, payload] = await this.images.read(fullSource);
    const reference = await this.files.writeBytes(path, payload);
    this._replaceBody(blockId, reference);
    this._states.delete(blockId);
    this.originals.delete(blockId);
    return reference;
  }

  /* Drop out-of-band state only for blocks that no longer parse.  Returns the
   * removed IDs so a UI can warn before clearing recoverable originals. */
  discardMissingBlocks() {
    const existing = new Set(this._scan().map(block => String(block.id || '')));
    const missing = [...this._states.keys()].filter(blockId => !existing.has(blockId));
    for (const blockId of missing) {
      this._states.delete(blockId);
      this.originals.delete(blockId);
      this.files.unlink(blockId);
    }
    return missing;
  }

  async _materializeCurrent(blockId) {
    const block = this._block(blockId);
    const current = this._bodyText(block);
    const activeType = this._recoverState(blockId, block, current);
    if (!activeType) return current;
    const entry = this.originals.get(blockId);
    if (!entry) throw new ProjectionError(`missing original content for projected block ${blockId}`);
    const projection = this._projectionFor(activeType, blockId, entry.fullText);
    const full = await projection.mergeEdits(current, entry.fullText);
    const metadata = {
      ...entry.metadata,
      activeProjection: activeType,
      anchorStart: Number(block.bodyStart),
      representedDigest: digest64(current),
    };
    if (full !== entry.fullText || JSON.stringify(metadata) !== JSON.stringify(entry.metadata)) {
      this.originals.set(blockId, full, metadata);
    }
    return full;
  }

  /* Recover a projection when a backend has reallocated a block ID.
   *
   * IDs are authoritative only for a live backend session.  The cache also
   * records a represented-content digest and a source anchor, so a changed ID
   * is reattached only when the current representation uniquely proves the
   * association (or, for edited Base64, has exactly one nearby anchor). */
  _recoverState(blockId, block = null, current = null) {
    const remembered = this._states.get(blockId);
    if (remembered) return remembered;
    if (!block) block = this._block(blockId);
    if (current == null) current = this._bodyText(block);
    const digest = digest64(current);

    const direct = this.originals.get(blockId);
    if (direct) {
      const kind = this._kindOf(direct);
      const editedBase64NearAnchor = kind === ProjectionType.BASE64
        && current.trimStart().startsWith('data:image/')
        && Math.abs(Number(direct.metadata.anchorStart ?? -1e9) - Number(block.bodyStart)) <= 512;
      if (kind && kind !== ProjectionType.FULL
          && (direct.metadata.representedDigest === digest || editedBase64NearAnchor)) {
        this._states.set(blockId, kind);
        return kind;
      }
    }

    const candidates = [];
    for (const entry of this.originals.snapshot().values()) {
      const kind = this._kindOf(entry);
      if (!kind || kind === ProjectionType.FULL) continue;
      if (entry.metadata.representedDigest === digest) candidates.push([entry, kind]);
    }
    // A user may edit a Base64 value.  Its digest then changes, but the source
    // anchor remains a conservative recovery hint as long as there is exactly
    // one nearby Base64 candidate.
    if (!candidates.length && current.trimStart().startsWith('data:image/')) {
      for (const entry of this.originals.snapshot().values()) {
        const kind = this._kindOf(entry);
        if (kind !== ProjectionType.BASE64) continue;
        if (Math.abs(Number(entry.metadata.anchorStart ?? -1e9) - Number(block.bodyStart)) <= 512) {
          candidates.push([entry, kind]);
        }
      }
    }
    if (candidates.length !== 1) return null;

    const [entry, kind] = candidates[0];
    this.originals.set(blockId, entry.fullText, {
      ...entry.metadata, anchorStart: Number(block.bodyStart), representedDigest: digest,
    });
    if (entry.blockId !== blockId) {
      this.originals.delete(entry.blockId);
      this.files.rebind(entry.blockId, blockId);
    }
    this._states.set(blockId, kind);
    return kind;
  }

  _kindOf(entry) {
    const value = entry?.metadata?.activeProjection;
    try {
      return value ? coerceProjectionType(value) : null;
    } catch (error) {
      return null;
    }
  }

  _projectionFor(projectionType, blockId, original) {
    if (projectionType === ProjectionType.FULL) return new FullProjection();
    if (projectionType === ProjectionType.SIGNATURES) {
      return new SignaturesProjection(this._extensionFor(blockId));
    }
    if (projectionType === ProjectionType.BASE64) return new Base64Projection(this.images);
    if (projectionType === ProjectionType.PREVIEW) return new PreviewProjection(this.images);
    if (projectionType === ProjectionType.STATS) {
      // A local path or data URL gets binary metrics; ordinary code/text gets
      // Unicode text metrics.  Only a reference-shaped body can be an image.
      const value = String(original || '').trim();
      const looksLikeImage = value.startsWith('data:image/')
        || (!value.includes('\n') && window.ImageReferenceParser?.looksLikeImageSource(value));
      return looksLikeImage ? new ImageStatisticsProjection(this.images) : new StatisticsProjection();
    }
    throw new ProjectionError(`unsupported projection type: ${projectionType}`);
  }

  /* Signature folding needs a language.  The block's fence title is the best
   * hint (```python), then the block name when it looks like a filename. */
  _extensionFor(blockId) {
    const block = this._block(blockId);
    const title = String(block.title || '').trim().toLowerCase();
    const known = { python: 'py', javascript: 'js', typescript: 'ts', rust: 'rs', csharp: 'cs' };
    if (title && title !== 'plain text') return known[title] || title;
    const name = String(block.name || '');
    if (!block.unnamed && name.includes('.')) return name.slice(name.lastIndexOf('.') + 1).toLowerCase();
    return '';
  }

  _scan() {
    if (typeof this.backend.scan === 'function') return this.backend.scan() || [];
    return (this.backend.tree?.().blocks) || [];
  }

  _block(blockId) {
    for (const block of this._scan()) {
      if (String(block.id || '') === blockId) return block;
    }
    throw new BlockNotFoundError(`block ${blockId} was not found`);
  }

  _bodyText(block) {
    return this.backend.text().slice(Number(block.bodyStart), Number(block.bodyEnd));
  }

  _replaceBody(blockId, replacement) {
    const block = this._block(blockId);
    const result = this.backend.applyEdit({
      start: Number(block.bodyStart),
      end: Number(block.bodyEnd),
      inserted: replacement,
    });
    if (result && result.ok === false) {
      throw new ProjectionError('backend rejected projected document replacement');
    }
  }
}

window.ProjectionManager = ProjectionManager;
window.ProjectionState = ProjectionState;
window.BlockNotFoundError = BlockNotFoundError;
})();
