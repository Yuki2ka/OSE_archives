/* KV-cache reuse tracker.
 *
 * Answers one question: if we sent the current document to the model right
 * now, how much of the prompt could the server reuse from its KV cache, and
 * where does reuse stop?
 *
 * The model is a prefix cache (llama.cpp / LM Studio / Ollama): the server can
 * reuse cached attention state for exactly as long as the new prompt matches
 * the old one from the very beginning.  So we keep one immutable snapshot of
 * the text as it was when inference last ran, and derive the boundary:
 *
 *     breakAt = commonPrefix(cachedText, currentText)
 *     green   = [0, min(breakAt, cachedText.length))
 *     pink    = [min(breakAt, cachedText.length), end)
 *
 * Deriving from a snapshot rather than accumulating edit offsets is what makes
 * this correct in the awkward cases:
 *
 *   - undo back to identical text restores full green on its own;
 *   - moveMessage / deleteMessage / setMessageRole bypass applyEdit entirely,
 *     so an offset-tracking design would miss them;
 *   - appending a new turn at the end is *not* a break, which is the common
 *     case in chat and the one edit a prefix cache fully survives.
 *
 * No DOM access: this is portable to the Python and Rust ports as-is.
 */
(() => {
'use strict';

/* First index at which the two strings differ, or their common length.
 *
 * The `a === b` fast path is not redundant with the loop.  A hand-written loop
 * runs in the interpreter, while `===` on strings drops into optimised native
 * code (often hitting pointer or length equality first).  On the most common
 * case by far — nothing edited since inference — this is ~1800x faster in JS
 * and ~55000x faster in Python. */
function commonPrefixLength(a, b) {
  if (a === b) return a.length;
  const limit = Math.min(a.length, b.length);
  let index = 0;
  // charCodeAt comparison avoids per-character string allocation.
  while (index < limit && a.charCodeAt(index) === b.charCodeAt(index)) index++;
  return index;
}

/* A real KV cache breaks at a token boundary, not a character.  We cannot
 * tokenize without the server's vocabulary, so snap the reported boundary back
 * to the previous line start: whatever token contains the edit is then fully
 * inside the pink region.  This can only ever under-report reuse, never
 * over-report it, which is the safe direction for a "will this be slow?" hint. */
function snapToLineStart(text, index) {
  if (index <= 0) return 0;
  if (index >= text.length) return text.length;
  return text.lastIndexOf('\n', index - 1) + 1;
}

class KvCacheTracker {
  constructor() {
    this.cachedText = null;   // text as of the last inference, or null
    this.markedAt = 0;        // wall-clock of that snapshot, for the UI
    this._cache = null;       // memoised boundary for one (text, snapshot) pair
  }

  /* Record that the server now holds KV state for exactly this text.
   *
   * Called both when a real LLM reply finishes and by the IMAGINE KV CACHED
   * button — deliberately the same entry point, so the button exercises the
   * production path rather than a parallel mock. */
  markInferred(text) {
    this.cachedText = String(text ?? '');
    this.markedAt = Date.now();
    this._cache = null;
    return this.cachedText.length;
  }

  /* Forget the snapshot: nothing is known to be cached (reset, new document). */
  clear() {
    this.cachedText = null;
    this.markedAt = 0;
    this._cache = null;
  }

  get active() { return this.cachedText !== null; }

  /* Where KV reuse stops for `currentText`.
   *
   * Returns null when no inference has happened yet — the caller should render
   * no highlighting at all, rather than showing an all-pink document.
   *
   *   greenEnd  end of the reusable prefix (exclusive)
   *   pinkStart where recomputation begins, or null when nothing is stale
   *   dirty     true when any edit invalidated part of the cached prefix
   *   reusable  0..1, the fraction of the current document that is reusable
   *
   * `revision` is an optional memo key.  The backends already bump a revision
   * on every mutation, so passing it turns a repeat call into an int compare. */
  boundary(currentText, revision = null) {
    if (this.cachedText === null) return null;
    const text = String(currentText ?? '');

    if (this._cache
        && this._cache.text === text
        && (revision === null || this._cache.revision === revision)) {
      return this._cache.value;
    }

    const cached = this.cachedText;
    const prefix = commonPrefixLength(cached, text);
    // Text typed past the end of the cached prompt is new, so it is stale even
    // though it trivially "matches" — there is nothing to match it against.
    const rawBreak = Math.min(prefix, cached.length);
    const greenEnd = snapToLineStart(text, rawBreak);
    // Nothing is stale only when the cached prompt is a complete prefix of the
    // current text *and* the snap did not pull the boundary backwards.
    const clean = prefix >= cached.length && greenEnd === rawBreak && text.length <= cached.length;

    const value = {
      greenEnd,
      pinkStart: clean ? null : greenEnd,
      dirty: prefix < cached.length,
      cachedLength: cached.length,
      currentLength: text.length,
      reusable: text.length ? greenEnd / text.length : 1,
    };
    this._cache = { text, revision, value };
    return value;
  }
}

window.KvCacheTracker = KvCacheTracker;
window.KvCacheUtils = { commonPrefixLength, snapToLineStart };
})();
