/* Syntax-only discovery of generic file/path references inside messages.
 *
 * Port of py_70/src/path_reference_parser.py.  Image and audio references have
 * specialised cards, but v70 also needs the block panel/explorer to see
 * ordinary file mentions such as `src/app.py` or `docs/spec.md` even when they
 * are not expanded into fenced code blocks yet.  No disk I/O; spans only.
 */
(() => {
'use strict';

const { linesWithEndings, extensionOf, leadingWhitespace, assignStableIds, messageIdFor } = window.ReferenceUtils;
const { isAudioReference } = window.AudioReferenceParser;

const FILE_EXTENSIONS = new Set([
  'asm', 'bat', 'c', 'cc', 'cfg', 'conf', 'cpp', 'cs', 'css', 'csv',
  'dockerfile', 'go', 'h', 'hpp', 'htm', 'html', 'ini', 'java', 'jl',
  'js', 'jsx', 'json', 'kt', 'lock', 'log', 'lua', 'm', 'md', 'mjs',
  'php', 'pl', 'ps1', 'py', 'pyw', 'r', 'rb', 'rs', 'rst', 'scss',
  'sh', 'sql', 'svg', 'swift', 'toml', 'ts', 'tsx', 'txt', 'xml', 'yaml', 'yml',
]);
const IMAGE_EXTENSIONS = new Set([
  'apng', 'avif', 'bmp', 'gif', 'heic', 'jpeg', 'jpg', 'png', 'svg', 'tif', 'tiff', 'webp',
]);
const MEDIA_EXTENSIONS = new Set([
  ...IMAGE_EXTENSIONS,
  'aac', 'aiff', 'flac', 'm4a', 'mka', 'mp3', 'oga', 'ogg', 'opus', 'wav', 'weba', 'wma',
]);

// Plain links only: `![alt](img.png)` is an image, handled elsewhere.
const MARKDOWN_LINK_RE = /(^|[^!])\[[^\]]*\]\(([^)\s]+)(?:\s+[^)]*)?\)/g;
const URL_RE = /(?:https?:\/\/|file:\/\/)[^\s<>()]+/gi;
const WINDOWS_ABS_RE = /^[A-Za-z]:[\\/]/;

function trim(source) {
  return String(source || '').trim().replace(/[.,;:!?]+$/, '');
}

function kindFor(source) {
  const lower = String(source || '').toLowerCase();
  if (lower.startsWith('http://') || lower.startsWith('https://')) return 'url';
  if (lower.startsWith('file://')) return 'file-url';
  return 'path';
}

/* Extension, with Makefile/Dockerfile treated as their own "extension". */
function extensionFor(source) {
  const value = String(source || '').split('?')[0].split('#')[0].replace(/[/\\]+$/, '');
  const name = (value.split(/[/\\]/).pop() || '').toLowerCase();
  if (!name.includes('.')) return (name === 'makefile' || name === 'dockerfile') ? name : '';
  return name.slice(name.lastIndexOf('.') + 1);
}

function looksLikeFileReference(source) {
  const value = String(source || '');
  if (/\s/.test(value)) return false;
  const lower = value.toLowerCase();
  if (lower.startsWith('http://') || lower.startsWith('https://') || lower.startsWith('file://')) {
    return Boolean(extensionFor(value));
  }
  const ext = extensionFor(value);
  if (!FILE_EXTENSIONS.has(ext) && !MEDIA_EXTENSIONS.has(ext)) return false;
  return value.startsWith('/') || WINDOWS_ABS_RE.test(value)
      || value.includes('/') || value.includes('\\') || value.includes('.');
}

function isMediaReference(source) {
  if (isAudioReference(source)) return true;
  return IMAGE_EXTENSIONS.has(extensionFor(source));
}

function fenceMarker(stripped) {
  const value = String(stripped || '');
  if (value.startsWith('```')) return ['`', value.length - value.replace(/^`+/, '').length];
  if (value.startsWith('~~~')) return ['~', value.length - value.replace(/^~+/, '').length];
  return null;
}

function findFileReferences(text, messages = []) {
  const source = String(text || '');
  const spans = [];
  const occupied = [];

  function add(start, end, rawSource, kind) {
    const value = trim(rawSource);
    if (!value || !looksLikeFileReference(value)) return;
    // Media cards are handled by image/audio parsers; avoid duplicate generic
    // file cards for the same path.
    if (isMediaReference(value)) return;
    for (const [usedStart, usedEnd] of occupied) {
      if (start < usedEnd && end > usedStart) return;
    }
    spans.push([start, end, value, kind]);
    occupied.push([start, end]);
  }

  MARKDOWN_LINK_RE.lastIndex = 0;
  let match;
  while ((match = MARKDOWN_LINK_RE.exec(source)) !== null) {
    const raw = match[2];
    const value = trim(raw);
    const start = match.index + match[0].indexOf(raw, match[0].indexOf(']('));
    add(start, start + value.length, value, kindFor(value));
    // The leading guard char may be the start of an adjacent link.
    MARKDOWN_LINK_RE.lastIndex = match.index + match[0].length;
  }

  URL_RE.lastIndex = 0;
  while ((match = URL_RE.exec(source)) !== null) {
    const value = trim(match[0]);
    add(match.index, match.index + value.length, value, kindFor(value));
  }

  // Standalone line references are common in LLM chat/context dumps:
  //     src/main.py
  //     ```python
  //     ...
  // Restrict to whole lines to avoid treating prose words as paths, and skip
  // a line that merely names the fenced block directly below it.
  let offset = 0;
  let inFence = false;
  let fenceMark = '';
  let fenceLen = 0;
  const lines = linesWithEndings(source);
  for (let lineIndex = 0; lineIndex < lines.length; lineIndex++) {
    const line = lines[lineIndex];
    const raw = line.replace(/[\r\n]+$/, '');
    const stripped = raw.trim();
    const fence = fenceMarker(stripped);
    if (fence && !inFence) {
      inFence = true;
      [fenceMark, fenceLen] = fence;
      offset += line.length;
      continue;
    }
    if (fence && inFence && fence[0] === fenceMark && fence[1] >= fenceLen) {
      inFence = false;
      fenceMark = '';
      fenceLen = 0;
      offset += line.length;
      continue;
    }
    const nextStripped = lineIndex + 1 < lines.length ? lines[lineIndex + 1].trim() : '';
    const namesAFencedBlock = Boolean(fenceMarker(nextStripped));
    if (!inFence && !namesAFencedBlock && stripped && looksLikeFileReference(stripped)) {
      const start = offset + leadingWhitespace(raw);
      add(start, start + stripped.length, stripped, kindFor(stripped));
    }
    offset += line.length;
  }

  const records = Array.from(messages || []);
  spans.sort((a, b) => (a[0] - b[0]) || (a[1] - b[1]));
  return spans.map(([start, end, value, kind], ordinal) => ({
    id: `file:${ordinal}`,
    ordinal,
    start,
    end,
    source: value,
    kind,
    messageId: messageIdFor(start, end, records),
  }));
}

function assignStableFileIds(previous, current) {
  return assignStableIds(previous, current);
}

window.PathReferenceParser = {
  FILE_EXTENSIONS,
  findFileReferences,
  assignStableFileIds,
  looksLikeFileReference,
};
})();
