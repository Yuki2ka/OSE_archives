/* Syntax-only discovery of image references in ChatML-compatible text.
 *
 * Port of py_70/src/image_reference_parser.py.  Performs no I/O: it only
 * records source spans so an image card can appear while a user is still
 * typing or streaming a Base64 value.
 */
(() => {
'use strict';

const { linesWithEndings, trimTrailingPunctuation, extensionOf, leadingWhitespace, messageIdFor } = window.ReferenceUtils;

const IMAGE_EXTENSIONS = new Set([
  'apng', 'avif', 'bmp', 'gif', 'heic', 'jpeg', 'jpg', 'png', 'svg', 'tif', 'tiff', 'webp',
]);

const DATA_RE = /data:image\/[A-Za-z0-9.+-]+;base64,[^\s<>()]*/gi;
const MARKDOWN_RE = /!\[[^\]]*\]\(([^)\s]+)(?:\s+[^)]*)?\)/g;
const WEB_RE = /https?:\/\/[^\s<>()]+/gi;
const FILE_RE = /file:\/\/[^\s<>()]+/gi;
const WINDOWS_ABS_RE = /^[A-Za-z]:[\\/]/;

function kindFor(source) {
  const lower = String(source || '').toLowerCase();
  if (lower.startsWith('data:image/')) return 'data';
  if (lower.startsWith('http://') || lower.startsWith('https://')) return 'url';
  return 'path';
}

function looksLikeLocalImagePath(value) {
  const lower = String(value || '').toLowerCase();
  if (lower.startsWith('file://') || lower.startsWith('data:image/')
      || lower.startsWith('http://') || lower.startsWith('https://')) return false;
  const absolute = value.startsWith('/') || WINDOWS_ABS_RE.test(value);
  // Paths are image references only when their extension is known.  An
  // absolute slash-prefixed string (for example /1111) is not enough: it is
  // commonly prose, a command argument, or an incomplete path.
  if (!IMAGE_EXTENSIONS.has(extensionOf(lower))) return false;
  return (absolute || value.includes('/') || value.includes('.')) && !/\s/.test(value);
}

function looksLikeImageSource(value) {
  const lower = String(value || '').toLowerCase();
  if (lower.startsWith('data:image/')) return true;
  if (lower.startsWith('http://') || lower.startsWith('https://') || lower.startsWith('file://')) {
    return IMAGE_EXTENSIONS.has(extensionOf(lower));
  }
  return looksLikeLocalImagePath(value);
}

function findImageReferences(text, messages = []) {
  const source = String(text || '');
  const spans = [];
  const occupied = [];

  function add(start, end, value, kind) {
    if (!value) return;
    for (const [usedStart, usedEnd] of occupied) {
      if (start < usedEnd && end > usedStart) return;
    }
    spans.push([start, end, value, kind]);
    occupied.push([start, end]);
  }

  // Markdown has priority so its source range, rather than the surrounding
  // syntax, becomes the editable value in the image card.
  MARKDOWN_RE.lastIndex = 0;
  let match;
  while ((match = MARKDOWN_RE.exec(source)) !== null) {
    const value = match[1];
    const start = match.index + match[0].indexOf(value, match[0].indexOf(']('));
    if (looksLikeImageSource(value)) add(start, start + value.length, value, kindFor(value));
  }

  DATA_RE.lastIndex = 0;
  while ((match = DATA_RE.exec(source)) !== null) {
    add(match.index, match.index + match[0].length, match[0], 'data');
  }
  WEB_RE.lastIndex = 0;
  while ((match = WEB_RE.exec(source)) !== null) {
    const value = trimTrailingPunctuation(match[0]);
    if (looksLikeImageSource(value)) add(match.index, match.index + value.length, value, 'url');
  }
  FILE_RE.lastIndex = 0;
  while ((match = FILE_RE.exec(source)) !== null) {
    const value = trimTrailingPunctuation(match[0]);
    if (looksLikeImageSource(value)) add(match.index, match.index + value.length, value, 'path');
  }

  // A standalone line with an image-like relative or absolute local path is
  // common in LLM responses.  Restricting this to an entire line avoids
  // treating ordinary prose words as paths.
  let offset = 0;
  for (const line of linesWithEndings(source)) {
    const withoutNewline = line.replace(/[\r\n]+$/, '');
    const stripped = withoutNewline.trim();
    if (stripped && looksLikeLocalImagePath(stripped)) {
      const lead = leadingWhitespace(withoutNewline);
      const start = offset + lead;
      add(start, start + stripped.length, stripped, 'path');
    }
    offset += line.length;
  }

  spans.sort((a, b) => (a[0] - b[0]) || (a[1] - b[1]));
  const records = Array.from(messages || []);
  return spans.map(([start, end, value, kind], ordinal) => ({
    id: `image:${ordinal}`,
    ordinal,
    start,
    end,
    source: value,
    kind,
    messageId: messageIdFor(start, end, records),
  }));
}

/* Reuse live IDs across edits, including path-to-Base64 conversion. */
function assignStableImageIds(previous, current) {
  const old = Array.from(previous || []);
  const used = new Set();
  current.forEach((item, index) => {
    let candidate = null;
    let bestDistance = null;
    for (const prior of old) {
      const priorId = String(prior.id || '');
      if (!priorId || used.has(priorId) || prior.source !== item.source) continue;
      const distance = Math.abs(Number(prior.start || 0) - item.start);
      if (bestDistance === null || distance < bestDistance) { candidate = prior; bestDistance = distance; }
    }
    if (!candidate && index < old.length && !used.has(String(old[index].id || ''))) candidate = old[index];
    if (!candidate) candidate = old.find(prior => !used.has(String(prior.id || ''))) || null;
    if (candidate && candidate.id) item.id = String(candidate.id);
    used.add(String(item.id));
  });
  return current;
}

window.ImageReferenceParser = {
  IMAGE_EXTENSIONS,
  findImageReferences,
  assignStableImageIds,
  looksLikeImageSource,
  looksLikeLocalImagePath,
};
})();
