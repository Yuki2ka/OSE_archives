//! KV-cache reuse tracker.
//!
//! Answers one question: if we sent the current document to the model right
//! now, how much of the prompt could the server reuse from its KV cache, and
//! where does reuse stop?
//!
//! The model is a prefix cache (llama.cpp / LM Studio / Ollama): the server can
//! reuse cached attention state for exactly as long as the new prompt matches
//! the old one from the very beginning. So we keep one immutable snapshot of
//! the text as it was when inference last ran, and derive the boundary:
//!
//! ```text
//! break_at = common_prefix_len(cached_text, current_text)
//! green    = [0, min(break_at, cached_text.len()))
//! pink     = [min(break_at, cached_text.len()), end)
//! ```
//!
//! Deriving from a snapshot rather than accumulating edit offsets is what makes
//! this correct in the awkward cases:
//!
//! * undo back to identical text restores full green on its own;
//! * `move_message` / `delete_message` / `set_message_role` bypass
//!   `apply_edit` entirely, so an offset-tracking design would miss them;
//! * appending a new turn at the end is *not* a break, which is the common case
//!   in chat and the one edit a prefix cache fully survives.
//!
//! GUI-agnostic: this mirrors `js_70/src/kv-cache-tracker.js` and
//! `py_70/src/kv_cache_tracker.py` exactly so the three stay comparable.

/// First byte index at which the two strings differ, or their common length.
///
/// Always returns a UTF-8 character boundary, so the result is safe to slice
/// with. Comparing raw bytes can stop mid-codepoint when two multi-byte
/// characters share a leading byte; we walk back to the boundary in that case.
///
/// The `a == b` fast path is not redundant with the scan: it lets the common
/// case (nothing edited since inference) short-circuit on a length check plus a
/// vectorised `memcmp` instead of a per-byte loop.
pub fn common_prefix_len(a: &str, b: &str) -> usize {
    if a == b {
        return a.len();
    }
    let limit = a.len().min(b.len());
    let (bytes_a, bytes_b) = (a.as_bytes(), b.as_bytes());
    let mut index = 0;
    while index < limit && bytes_a[index] == bytes_b[index] {
        index += 1;
    }
    // Snap back to a character boundary so callers can slice safely.
    while index > 0 && !a.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// Pull a byte offset back to the start of its line.
///
/// A real KV cache breaks at a token boundary, not a character. We cannot
/// tokenize without the server's vocabulary, so snapping back to the previous
/// line start puts whatever token contains the edit fully inside the pink
/// region. This can only ever under-report reuse, never over-report it, which
/// is the safe direction for a "will this be slow?" hint.
pub fn snap_to_line_start(text: &str, index: usize) -> usize {
    if index == 0 {
        return 0;
    }
    if index >= text.len() {
        return text.len();
    }
    match text[..index].rfind('\n') {
        Some(at) => at + 1,
        None => 0,
    }
}

/// Where KV reuse stops for one (snapshot, current) pair.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KvBoundary {
    /// End of the reusable prefix, exclusive. Always a char boundary.
    pub green_end: usize,
    /// Where recomputation begins, or `None` when nothing is stale.
    pub pink_start: Option<usize>,
    /// True when an edit invalidated part of the cached prefix.
    pub dirty: bool,
    pub cached_length: usize,
    pub current_length: usize,
    /// Fraction of the current document that is reusable, 0.0..=1.0.
    pub reusable: f32,
}

#[derive(Clone, Debug, Default)]
pub struct KvCacheTracker {
    cached_text: Option<String>,
    memo: Option<(String, Option<u64>, KvBoundary)>,
}

impl KvCacheTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record that the server now holds KV state for exactly this text.
    ///
    /// Called both when a real LLM reply finishes and by the IMAGINE KV CACHED
    /// button -- deliberately the same entry point, so the button exercises the
    /// production path rather than a parallel mock.
    pub fn mark_inferred(&mut self, text: &str) -> usize {
        self.cached_text = Some(text.to_string());
        self.memo = None;
        text.len()
    }

    /// Forget the snapshot: nothing is known to be cached.
    pub fn clear(&mut self) {
        self.cached_text = None;
        self.memo = None;
    }

    pub fn is_active(&self) -> bool {
        self.cached_text.is_some()
    }

    pub fn cached_text(&self) -> Option<&str> {
        self.cached_text.as_deref()
    }

    /// Where KV reuse stops for `current_text`.
    ///
    /// Returns `None` when no inference has happened yet -- the caller should
    /// render no highlighting at all, rather than an all-pink document.
    ///
    /// `revision` is an optional memo key. The backends already bump a revision
    /// on every mutation, so passing it turns a repeat call into an int compare.
    pub fn boundary(&mut self, current_text: &str, revision: Option<u64>) -> Option<KvBoundary> {
        let cached = self.cached_text.as_ref()?;

        if let Some((memo_text, memo_revision, value)) = &self.memo {
            let revision_matches = revision.is_none() || *memo_revision == revision;
            if memo_text == current_text && revision_matches {
                return Some(*value);
            }
        }

        let prefix = common_prefix_len(cached, current_text);
        // Text typed past the end of the cached prompt is new, so it is stale
        // even though it trivially "matches" -- there is nothing to match it
        // against.
        let raw_break = prefix.min(cached.len());
        let green_end = snap_to_line_start(current_text, raw_break);
        // Nothing is stale only when the cached prompt is a complete prefix of
        // the current text and the snap did not pull the boundary backwards.
        let clean = prefix >= cached.len()
            && green_end == raw_break
            && current_text.len() <= cached.len();

        let value = KvBoundary {
            green_end,
            pink_start: if clean { None } else { Some(green_end) },
            dirty: prefix < cached.len(),
            cached_length: cached.len(),
            current_length: current_text.len(),
            reusable: if current_text.is_empty() {
                1.0
            } else {
                green_end as f32 / current_text.len() as f32
            },
        };
        self.memo = Some((current_text.to_string(), revision, value));
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn naive_prefix(a: &str, b: &str) -> usize {
        let limit = a.len().min(b.len());
        let mut index = 0;
        while index < limit && a.as_bytes()[index] == b.as_bytes()[index] {
            index += 1;
        }
        while index > 0 && !a.is_char_boundary(index) {
            index -= 1;
        }
        index
    }

    #[test]
    fn common_prefix_basic_cases() {
        assert_eq!(common_prefix_len("abc", "abc"), 3);
        assert_eq!(common_prefix_len("", ""), 0);
        assert_eq!(common_prefix_len("abc", ""), 0);
        assert_eq!(common_prefix_len("abc", "xbc"), 0);
        assert_eq!(common_prefix_len("abcdef", "abcXef"), 3);
        assert_eq!(common_prefix_len("abcdef", "abc"), 3);
        assert_eq!(common_prefix_len("abc", "abcdef"), 3);
    }

    #[test]
    fn common_prefix_agrees_with_naive_scan() {
        let samples = [
            "", "a", "ab\n", "ab\ncd", "\n\n\n", "hello world", "hello worlt",
            "héllo", "héllx", "日本語テキスト", "日本語テキヌト", "😀😀", "😀😁",
        ];
        for a in samples {
            for b in samples {
                assert_eq!(common_prefix_len(a, b), naive_prefix(a, b), "{a:?} vs {b:?}");
            }
        }
    }

    #[test]
    fn common_prefix_returns_a_char_boundary() {
        // These differ inside a multi-byte sequence; the result must still be
        // sliceable.
        let a = "日本語";
        let b = "日本菜";
        let at = common_prefix_len(a, b);
        assert!(a.is_char_boundary(at));
        assert_eq!(&a[..at], "日本");
    }

    #[test]
    fn snapping_moves_back_to_the_line_start() {
        let text = "line one\nline two\nline three";
        assert_eq!(snap_to_line_start(text, 20), 18);
        assert_eq!(snap_to_line_start(text, 0), 0);
        assert_eq!(snap_to_line_start(text, 9), 9);
        assert_eq!(snap_to_line_start(text, 9999), text.len());
    }

    #[test]
    fn tracker_is_inactive_until_marked() {
        let mut tracker = KvCacheTracker::new();
        assert!(!tracker.is_active());
        assert!(tracker.boundary("anything", None).is_none());

        tracker.mark_inferred("hello\n");
        assert!(tracker.is_active());

        tracker.clear();
        assert!(!tracker.is_active());
        assert!(tracker.boundary("hello\n", None).is_none());
    }

    #[test]
    fn unedited_document_is_fully_reusable() {
        let mut tracker = KvCacheTracker::new();
        let doc = "alpha\nbeta\ngamma\n";
        tracker.mark_inferred(doc);

        let view = tracker.boundary(doc, None).unwrap();
        assert_eq!(view.pink_start, None);
        assert_eq!(view.green_end, doc.len());
        assert!(!view.dirty);
        assert_eq!(view.reusable, 1.0);
    }

    #[test]
    fn edit_snaps_the_boundary_back_to_the_line_start() {
        let mut tracker = KvCacheTracker::new();
        tracker.mark_inferred("alpha\nbeta\ngamma\n");

        let view = tracker.boundary("alpha\nbXta\ngamma\n", None).unwrap();
        assert!(view.dirty);
        assert_eq!(view.green_end, 6);
        assert_eq!(view.pink_start, Some(6));
    }

    #[test]
    fn appending_is_not_a_cache_break() {
        let mut tracker = KvCacheTracker::new();
        let doc = "alpha\nbeta\n";
        tracker.mark_inferred(doc);

        let view = tracker.boundary("alpha\nbeta\ngamma\ndelta\n", None).unwrap();
        assert!(!view.dirty);
        assert_eq!(view.green_end, doc.len());
        assert_eq!(view.pink_start, Some(doc.len()));
    }

    #[test]
    fn undo_restores_full_green() {
        let mut tracker = KvCacheTracker::new();
        let doc = "alpha\nbeta\ngamma\n";
        tracker.mark_inferred(doc);

        assert!(tracker.boundary("alpha\nbXta\ngamma\n", None).unwrap().dirty);

        let restored = tracker.boundary(doc, None).unwrap();
        assert!(!restored.dirty);
        assert_eq!(restored.green_end, doc.len());
        assert_eq!(restored.pink_start, None);
    }

    #[test]
    fn truncation_and_clearing() {
        let mut tracker = KvCacheTracker::new();
        tracker.mark_inferred("alpha\nbeta\ngamma\n");

        let truncated = tracker.boundary("alpha\nbeta\n", None).unwrap();
        assert!(truncated.dirty);
        assert_eq!(truncated.green_end, 11);

        let emptied = tracker.boundary("", None).unwrap();
        assert_eq!(emptied.green_end, 0);
        assert_eq!(emptied.reusable, 1.0);
    }

    #[test]
    fn memo_respects_text_and_revision() {
        let mut tracker = KvCacheTracker::new();
        tracker.mark_inferred("alpha\nbeta\n");

        let first = tracker.boundary("alpha\nbeta\n", Some(7)).unwrap();
        let second = tracker.boundary("alpha\nbeta\n", Some(7)).unwrap();
        assert_eq!(first, second);

        // Same revision, different text: must recompute rather than serve the
        // memoised answer.
        let changed = tracker.boundary("Xlpha\nbeta\n", Some(7)).unwrap();
        assert!(changed.dirty);
    }

    #[test]
    fn mark_inferred_invalidates_the_memo() {
        let mut tracker = KvCacheTracker::new();
        tracker.mark_inferred("alpha\n");
        assert!(tracker.boundary("beta\n", None).unwrap().dirty);

        tracker.mark_inferred("beta\n");
        assert!(!tracker.boundary("beta\n", None).unwrap().dirty);
    }

    #[test]
    fn boundary_is_always_sliceable() {
        // A break inside a multi-byte character must not panic when the caller
        // slices the document into green and pink halves.
        let mut tracker = KvCacheTracker::new();
        tracker.mark_inferred("prefix\n日本語テキスト\n");

        let current = "prefix\n日本語テヌスト\n";
        let view = tracker.boundary(current, None).unwrap();
        let (green, pink) = current.split_at(view.green_end);
        assert_eq!(format!("{green}{pink}"), current);
    }
}
