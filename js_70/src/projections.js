/* Loss-aware text and image projections for a ChatML block.
 *
 * Port of py_70/src/projections.py.  A projection changes the *visible active
 * document representation* while the manager retains the full form elsewhere.
 * Projections never add private syntax to the ChatML text.
 *
 * Browser deltas vs the Python reference:
 *   - signature folding uses the shared regex SignatureExtractor rather than
 *     Python's `ast`, so it covers every language the explorer supports rather
 *     than Python only.  Merging is correspondingly conservative: a folded
 *     header may be edited in place, but definitions may not be added,
 *     removed, or reordered;
 *   - image reads are asynchronous (fetch / FileReader), so the image-backed
 *     projections expose async `toRepresentedText` / `mergeEdits`.  The
 *     manager awaits every projection uniformly.
 */
(() => {
'use strict';

const { digest64, digestBytes } = window.Digest;

class ProjectionError extends Error {}
class ProjectionMergeConflict extends ProjectionError {}

const ProjectionType = Object.freeze({
  FULL: 'full',
  STATS: 'stats',
  SIGNATURES: 'signatures',
  PREVIEW: 'preview',
  BASE64: 'base64',
});
const PROJECTION_TYPES = Object.freeze(Object.values(ProjectionType));

function coerceProjectionType(value) {
  const kind = String(value || '').toLowerCase();
  if (!PROJECTION_TYPES.includes(kind)) throw new ProjectionError(`unsupported projection type: ${value}`);
  return kind;
}

// ── text projections ─────────────────────────────────────────────────────

class FullProjection {
  constructor() { this.projectionType = ProjectionType.FULL; }
  async toRepresentedText(originalText) { return originalText; }
  async mergeEdits(representedText) { return representedText; }
}

function textStatistics(text) {
  const encoded = new TextEncoder().encode(text);
  const lines = text === '' ? 0 : text.split('\n').length;
  return [
    'Statistics',
    `characters: ${[...text].length}`,
    `utf8_bytes: ${encoded.length}`,
    `lines: ${lines}`,
    `digest64: ${digest64(text)}`,
  ].join('\n');
}

class StatisticsProjection {
  constructor() { this.projectionType = ProjectionType.STATS; }
  async toRepresentedText(originalText) { return textStatistics(originalText); }
  async mergeEdits(representedText, originalText) {
    if (representedText !== textStatistics(originalText)) {
      throw new ProjectionMergeConflict(
        'statistics are derived data and cannot be edited; restore the full text first');
    }
    return originalText;
  }
}

/* Signature folding.
 *
 * Each rendered entry maps to one source-order definition.  A user may change
 * a one-line header, but may not add, remove, or reorder definitions while
 * folded — those restrictions make restoring the complete source deterministic.
 */
class SignaturesProjection {
  constructor(extension = 'py') {
    this.projectionType = ProjectionType.SIGNATURES;
    this.extension = String(extension || '').toLowerCase();
  }

  _entries(source) {
    const extractor = window.SignatureExtractor;
    if (!extractor || !extractor.supportsSignatures(this.extension)) {
      throw new ProjectionError(`signature folding is not supported for .${this.extension || '?'} content`);
    }
    const [text, count] = extractor.extractSignatures(source, this.extension, 'A');
    const lines = String(text || '').split('\n').filter(line => line.trim());
    if (!count || !lines.length) return [];
    return lines;
  }

  async toRepresentedText(originalText) {
    const entries = this._entries(originalText);
    if (!entries.length) return '# No functions or classes found.';
    return entries.join('\n');
  }

  async mergeEdits(representedText, originalText) {
    const entries = this._entries(originalText);
    if (!entries.length) {
      if (representedText === await this.toRepresentedText(originalText)) return originalText;
      throw new ProjectionMergeConflict('this block has no definitions to merge');
    }
    const lines = String(representedText).split('\n').filter(line => line.trim());
    if (lines.length !== entries.length) {
      throw new ProjectionMergeConflict('folded signatures must keep the same number of definitions');
    }
    // Apply each edited header back over the matching original header text.
    let merged = originalText;
    for (let index = 0; index < lines.length; index++) {
      const before = entries[index].trim();
      const after = lines[index].trim();
      if (before === after) continue;
      const at = merged.indexOf(before);
      if (at < 0) {
        throw new ProjectionMergeConflict('a folded definition no longer matches its source header');
      }
      merged = merged.slice(0, at) + after + merged.slice(at + before.length);
    }
    return merged;
  }
}

// ── image projections ────────────────────────────────────────────────────

class ImageInfo {
  constructor(mimeType, sizeBytes, width, height, digest) {
    this.mimeType = mimeType;
    this.sizeBytes = sizeBytes;
    this.width = width;
    this.height = height;
    this.digest = digest;
  }
}

function sniffMime(bytes) {
  const b = bytes;
  if (b.length >= 8 && b[0] === 0x89 && b[1] === 0x50 && b[2] === 0x4e && b[3] === 0x47) return 'image/png';
  if (b.length >= 6 && b[0] === 0x47 && b[1] === 0x49 && b[2] === 0x46) return 'image/gif';
  if (b.length >= 3 && b[0] === 0xff && b[1] === 0xd8 && b[2] === 0xff) return 'image/jpeg';
  if (b.length >= 12 && b[0] === 0x52 && b[1] === 0x49 && b[2] === 0x46 && b[3] === 0x46
      && b[8] === 0x57 && b[9] === 0x45 && b[10] === 0x42 && b[11] === 0x50) return 'image/webp';
  return null;
}

function imageDimensions(bytes) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (bytes.length >= 24 && bytes[0] === 0x89 && bytes[1] === 0x50) {
    return [view.getUint32(16, false), view.getUint32(20, false)];
  }
  if (bytes.length >= 10 && bytes[0] === 0x47 && bytes[1] === 0x49) {
    return [view.getUint16(6, true), view.getUint16(8, true)];
  }
  if (bytes.length >= 4 && bytes[0] === 0xff && bytes[1] === 0xd8) return jpegDimensions(bytes, view);
  if (bytes.length >= 30 && bytes[0] === 0x52 && bytes[8] === 0x57) return webpDimensions(bytes, view);
  return [null, null];
}

function jpegDimensions(bytes, view) {
  let index = 2;
  while (index + 9 < bytes.length) {
    if (bytes[index] !== 0xff) { index++; continue; }
    const marker = bytes[index + 1];
    if (marker === 0xd8 || marker === 0x01 || (marker >= 0xd0 && marker <= 0xd7)) { index += 2; continue; }
    const length = view.getUint16(index + 2, false);
    // SOF0..SOF15, excluding the DHT/JPG/DAC markers that share the range.
    if (marker >= 0xc0 && marker <= 0xcf && marker !== 0xc4 && marker !== 0xc8 && marker !== 0xcc) {
      return [view.getUint16(index + 7, false), view.getUint16(index + 5, false)];
    }
    index += 2 + length;
  }
  return [null, null];
}

function webpDimensions(bytes, view) {
  const format = String.fromCharCode(bytes[12], bytes[13], bytes[14], bytes[15]);
  if (format === 'VP8 ' && bytes.length >= 30) {
    return [view.getUint16(26, true) & 0x3fff, view.getUint16(28, true) & 0x3fff];
  }
  if (format === 'VP8L' && bytes.length >= 25) {
    const bits = view.getUint32(21, true);
    return [(bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1];
  }
  if (format === 'VP8X' && bytes.length >= 30) {
    const width = 1 + (bytes[24] | (bytes[25] << 8) | (bytes[26] << 16));
    const height = 1 + (bytes[27] | (bytes[28] << 8) | (bytes[29] << 16));
    return [width, height];
  }
  return [null, null];
}

function bytesToBase64(bytes) {
  let binary = '';
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode.apply(null, bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

function base64ToBytes(value) {
  const binary = atob(value);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) out[i] = binary.charCodeAt(i);
  return out;
}

/* Resolves image references and validates data URLs.
 *
 * In the browser a "local" reference is resolved through the explorer's
 * filesystem adapter rather than the OS path API, and remote references are
 * fetched with a bounded response size and a per-session memory cache. */
class ImageCodec {
  constructor(adapter = null, { maxBytes = 20 * 1024 * 1024, allowNetwork = true } = {}) {
    this.adapter = adapter;
    this.maxBytes = maxBytes;
    this.allowNetwork = allowNetwork;
    this._remoteCache = new Map();
  }

  setAdapter(adapter) { this.adapter = adapter; }
  clearRemoteCache() { this._remoteCache.clear(); }
  hasRemoteCache(url) { return this._remoteCache.has(url); }

  async read(source) {
    const value = String(source || '').trim();
    if (!value) throw new ProjectionError('empty image reference');
    if (value.startsWith('data:')) return this.decodeDataUrl(value);
    if (/^https?:\/\//i.test(value)) return this.fetchRemote(value);
    return this.readLocal(value);
  }

  decodeDataUrl(value) {
    const match = /^data:([^;,]+);base64,(.*)$/is.exec(String(value).trim());
    if (!match) throw new ProjectionError('not a base64 image data URL');
    const mimeType = match[1].toLowerCase();
    if (!mimeType.startsWith('image/')) throw new ProjectionError(`not an image data URL: ${mimeType}`);
    let bytes;
    try {
      bytes = base64ToBytes(match[2].replace(/\s+/g, ''));
    } catch (error) {
      throw new ProjectionError('image data URL contains invalid Base64');
    }
    this._checkSize(bytes);
    return [mimeType, bytes];
  }

  async readLocal(reference) {
    if (!this.adapter) throw new ProjectionError('no filesystem adapter is connected');
    const path = reference.replace(/^file:\/\//i, '');
    let buffer;
    try {
      buffer = await this.adapter.readBuffer(path);
    } catch (error) {
      throw new ProjectionError(`cannot read image ${path}: ${error.message || error}`);
    }
    const bytes = new Uint8Array(buffer);
    this._checkSize(bytes);
    const mimeType = sniffMime(bytes);
    if (!mimeType) throw new ProjectionError(`${path} is not a recognised image`);
    return [mimeType, bytes];
  }

  async fetchRemote(url) {
    const cached = this._remoteCache.get(url);
    if (cached) return [cached[0], cached[1]];
    if (!this.allowNetwork) throw new ProjectionError('remote image fetching is disabled');
    let response;
    try {
      response = await fetch(url);
    } catch (error) {
      throw new ProjectionError(`cannot fetch ${url}: ${error.message || error}`);
    }
    if (!response.ok) throw new ProjectionError(`cannot fetch ${url}: HTTP ${response.status}`);
    const bytes = new Uint8Array(await response.arrayBuffer());
    this._checkSize(bytes);
    const mimeType = sniffMime(bytes) || (response.headers.get('content-type') || '').split(';')[0].trim();
    if (!mimeType.startsWith('image/')) throw new ProjectionError(`${url} did not return an image`);
    this._remoteCache.set(url, [mimeType, bytes]);
    return [mimeType, bytes];
  }

  async toDataUrl(source) {
    const [mimeType, bytes] = await this.read(source);
    return `data:${mimeType};base64,${bytesToBase64(bytes)}`;
  }

  async inspect(source) {
    const [mimeType, bytes] = await this.read(source);
    const [width, height] = imageDimensions(bytes);
    return new ImageInfo(mimeType, bytes.length, width, height, digestBytes(bytes));
  }

  _checkSize(bytes) {
    if (bytes.length > this.maxBytes) {
      throw new ProjectionError(`image exceeds configured size limit of ${this.maxBytes} bytes`);
    }
  }
}

class Base64Projection {
  constructor(codec) { this.projectionType = ProjectionType.BASE64; this.codec = codec; }
  async toRepresentedText(originalText) { return this.codec.toDataUrl(originalText); }
  async mergeEdits(representedText, originalText) {
    const [mimeType, edited] = this.codec.decodeDataUrl(String(representedText).trim());
    const [, original] = await this.codec.read(originalText);
    if (digestBytes(edited) === digestBytes(original)) return originalText;
    return `data:${mimeType};base64,${bytesToBase64(edited)}`;
  }
}

/* Non-destructive: UI code renders the preview separately. */
class PreviewProjection {
  constructor(codec) { this.projectionType = ProjectionType.PREVIEW; this.codec = codec; }
  async toRepresentedText(originalText) { await this.codec.inspect(originalText); return originalText; }
  async mergeEdits(representedText, originalText) {
    if (representedText !== originalText) {
      throw new ProjectionMergeConflict('preview mode does not expose editable text');
    }
    return originalText;
  }
  async preview(originalText) { return this.codec.inspect(originalText); }
}

class ImageStatisticsProjection {
  constructor(codec) { this.projectionType = ProjectionType.STATS; this.codec = codec; }
  async toRepresentedText(originalText) {
    const info = await this.codec.inspect(originalText);
    const dimensions = (info.width == null || info.height == null) ? 'unknown' : `${info.width}x${info.height}`;
    return [
      'Image statistics',
      `mime_type: ${info.mimeType}`,
      `bytes: ${info.sizeBytes}`,
      `dimensions: ${dimensions}`,
      `digest64: ${info.digest}`,
    ].join('\n');
  }
  async mergeEdits(representedText, originalText) {
    if (representedText !== await this.toRepresentedText(originalText)) {
      throw new ProjectionMergeConflict(
        'image statistics are derived data and cannot be edited; restore first');
    }
    return originalText;
  }
}

window.Projections = {
  ProjectionError,
  ProjectionMergeConflict,
  ProjectionType,
  PROJECTION_TYPES,
  coerceProjectionType,
  FullProjection,
  StatisticsProjection,
  SignaturesProjection,
  Base64Projection,
  PreviewProjection,
  ImageStatisticsProjection,
  ImageCodec,
  ImageInfo,
  textStatistics,
  bytesToBase64,
  base64ToBytes,
  sniffMime,
  imageDimensions,
};
})();
