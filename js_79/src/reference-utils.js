/* Shared helpers for the syntax-only reference parsers (image / audio / file).
 *
 * These mirror the small Python helpers used by py_70/src/*_reference_parser.py
 * so the three JS parsers stay byte-compatible with the reference behaviour.
 */
(() => {
'use strict';

/* Equivalent of Python's str.splitlines(keepends=True) for the line endings
 * that actually occur in ChatML documents (\n, \r\n, \r).  Returning the line
 * *with* its ending keeps running offsets exact. */
function linesWithEndings(text) {
  const source = String(text || '');
  const out = [];
  let start = 0;
  for (let i = 0; i < source.length; i++) {
    const ch = source[i];
    if (ch === '\n') {
      out.push(source.slice(start, i + 1));
      start = i + 1;
    } else if (ch === '\r') {
      const width = source[i + 1] === '\n' ? 2 : 1;
      out.push(source.slice(start, i + width));
      i += width - 1;
      start = i + 1;
    }
  }
  if (start < source.length) out.push(source.slice(start));
  return out;
}

/* Python's str.rstrip(".,;:!?") — trailing sentence punctuation is not part of
 * a URL that was written inline in prose. */
function trimTrailingPunctuation(source) {
  return String(source || '').replace(/[.,;:!?]+$/, '');
}

/* Lowercased final extension of a path/URL, ignoring query and fragment. */
function extensionOf(value) {
  const path = String(value || '').split('?')[0].split('#')[0].replace(/[/\\]+$/, '');
  const name = path.split(/[/\\]/).pop() || '';
  if (!name.includes('.')) return '';
  return name.slice(name.lastIndexOf('.') + 1).toLowerCase();
}

/* Leading-whitespace width of a line, used to anchor a stripped span. */
function leadingWhitespace(line) {
  const value = String(line || '');
  return value.length - value.replace(/^\s+/, '').length;
}

/* Assign IDs from a previous parse to the current one so cards, players, and
 * editors survive an edit.  Match by source first, then by ordinal. */
function assignStableIds(previous, current) {
  const old = Array.from(previous || []);
  const used = new Set();
  current.forEach((item, index) => {
    let candidate = old.find(prior => prior.source === item.source && !used.has(String(prior.id || '')));
    if (!candidate && index < old.length && !used.has(String(old[index].id || ''))) candidate = old[index];
    if (candidate && candidate.id) item.id = String(candidate.id);
    used.add(String(item.id));
  });
  return current;
}

/* The message whose body fully contains the span, or null. */
function messageIdFor(start, end, messages) {
  for (const message of messages || []) {
    if (start >= Number(message.bodyStart) && end <= Number(message.bodyEnd)) return String(message.id);
  }
  return null;
}

window.ReferenceUtils = {
  linesWithEndings,
  trimTrailingPunctuation,
  extensionOf,
  leadingWhitespace,
  assignStableIds,
  messageIdFor,
};
})();
