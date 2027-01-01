/* Syntax-only discovery of explicit audio references.
 * Port of py_70/src/audio_reference_parser.py.
 */
(() => {
'use strict';

const { linesWithEndings, trimTrailingPunctuation, leadingWhitespace, assignStableIds, messageIdFor } = window.ReferenceUtils;

const AUDIO_EXTENSIONS = new Set([
  'aac', 'aiff', 'flac', 'm4a', 'mka', 'mp3', 'oga', 'ogg', 'opus', 'wav', 'weba', 'wma',
]);

const MARKDOWN_RE = /!?\[[^\]]*\]\(([^)\s]+)(?:\s+[^)]*)?\)/g;
const URL_RE = /(?:https?:\/\/|file:\/\/)[^\s<>()]+/gi;

/* True only for a path/URL with a known audio extension. */
function isAudioReference(source) {
  const value = trimTrailingPunctuation(source);
  const path = value.split('?')[0].split('#')[0].replace(/\/+$/, '');
  if (!path.includes('.')) return false;
  return AUDIO_EXTENSIONS.has(path.slice(path.lastIndexOf('.') + 1).toLowerCase());
}

function findAudioReferences(text, messages = []) {
  const source = String(text || '');
  const spans = [];
  const used = [];

  function add(start, end, value) {
    if (!isAudioReference(value)) return;
    for (const [usedStart, usedEnd] of used) {
      if (start < usedEnd && end > usedStart) return;
    }
    spans.push([start, end, value]);
    used.push([start, end]);
  }

  MARKDOWN_RE.lastIndex = 0;
  let match;
  while ((match = MARKDOWN_RE.exec(source)) !== null) {
    const raw = match[1];
    const value = trimTrailingPunctuation(raw);
    const start = match.index + match[0].indexOf(raw, match[0].indexOf(']('));
    add(start, start + value.length, value);
  }
  URL_RE.lastIndex = 0;
  while ((match = URL_RE.exec(source)) !== null) {
    const value = trimTrailingPunctuation(match[0]);
    add(match.index, match.index + value.length, value);
  }

  let offset = 0;
  for (const line of linesWithEndings(source)) {
    const raw = line.replace(/[\r\n]+$/, '');
    const value = raw.trim();
    if (value && isAudioReference(value)) {
      const start = offset + leadingWhitespace(raw);
      add(start, start + value.length, value);
    }
    offset += line.length;
  }

  const records = Array.from(messages || []);
  spans.sort((a, b) => (a[0] - b[0]) || (a[1] - b[1]));
  return spans.map(([start, end, value], ordinal) => ({
    id: `audio:${ordinal}`,
    ordinal,
    start,
    end,
    source: value,
    messageId: messageIdFor(start, end, records),
  }));
}

function assignStableAudioIds(previous, current) {
  return assignStableIds(previous, current);
}

window.AudioReferenceParser = {
  AUDIO_EXTENSIONS,
  isAudioReference,
  findAudioReferences,
  assignStableAudioIds,
};
})();
