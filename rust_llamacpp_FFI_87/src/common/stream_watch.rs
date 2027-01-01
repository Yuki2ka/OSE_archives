//! Incremental watcher for model-output streams.
//!
//! Turns arbitrary text pieces (SSE deltas from an HTTP backend, replayed mock
//! scripts, buffered client output) into the same segment events the FFI token
//! loop produces, so the agent behaves identically in console/GUI mode and in
//! API/FFI builds:
//!
//! * `@@` **at line start** stops the segment *immediately*
//!   ([`WatchEvent::MenuOpen`]). The marker and everything after it in the
//!   current piece — and in every following piece — is discarded, even if the
//!   model ignores our stop and keeps streaming faster than we can abort.
//!   Only the text *before* `@@` survives.
//! * While the menu is active, the first completed line (terminated by `\n`)
//!   stops the segment ([`WatchEvent::MenuLine`]) so the line can be fed to
//!   the menu session. The rest of the piece is dropped for the same reason.
//! * `<end_of_turn>` cuts the segment as a natural stop without leaking the
//!   marker into the visible text.
//!
//! The watcher never blocks and never reads input itself; callers push pieces
//! in and consume the ordered events out.

/// Literal text marker some chat backends stream instead of stopping at the
/// EOG token (notably Gemma's `<end_of_turn>` when the server does not wire it
/// up as a stop string).
pub const STOP_MARKER: &str = "<end_of_turn>";

/// One piece of segment state produced by [`StreamWatcher::push`] /
/// [`StreamWatcher::finish`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchEvent {
	/// Visible text that belongs to the current segment. Already stripped of
	/// the `@@` marker (and of anything after it) and of the stop marker.
	Text(String),
	/// `@@` appeared on its own line: open (or reset) the menu at root. Any
	/// preceding text was already delivered as `Text` events. Everything the
	/// model emitted after `@@` is discarded.
	MenuOpen,
	/// The menu is active and the model finished one answer line.
	MenuLine(String),
}

/// Find a menu-open marker in `buf`: the earliest `@@` that begins a line.
///
/// `prev_emitted` is the last character already handed to the UI *before*
/// `buf` (or `None` at the start of a segment) — it decides whether `@@` at
/// `buf[0]` is a real line start. This closes the false-positive hole where
/// text like `a@@b` was misdetected because the earlier characters had already
/// been flushed out of the buffer.
pub(crate) fn menu_open_pos(buf: &str, prev_emitted: Option<char>) -> Option<usize> {
	let mut from = 0usize;
	while let Some(off) = buf[from..].find("@@") {
		let p = from + off;
		let at_line_start = if p == 0 {
			matches!(prev_emitted, None) || prev_emitted == Some('\n')
		} else {
			buf.as_bytes()[p - 1] == b'\n'
		};
		if at_line_start {
			return Some(p);
		}
		from = p + 1;
	}
	None
}

/// How many leading bytes of `buf` are safe to emit when no marker matched:
/// everything except a trailing run of `@` (a possibly-split `@@` opener) and
/// a trailing proper prefix of [`STOP_MARKER`] (a possibly-split stop marker).
pub(crate) fn safe_flush_len(buf: &str) -> usize {
	let mut safe = buf.len();
	let mk = STOP_MARKER;
	let max = mk.len().min(buf.len());
	// Longest *proper* prefix of the marker (1..marker.len()) that is a suffix
	// of the buffer. Marker is pure ASCII, so byte indexing is safe here.
	for len in (1..max).rev() {
		if buf.ends_with(&mk[..len]) {
			safe = buf.len() - len;
			break;
		}
	}
	while safe > 0 && buf.as_bytes()[safe - 1] == b'@' {
		safe -= 1;
	}
	safe
}

/// Stateful piece-at-a-time watcher. One watcher covers one segment; after a
/// `MenuOpen`/`MenuLine` event the watcher is `stopped` and further pushes are
/// ignored, mirroring "stop decoding and discard whatever is still streaming".
pub struct StreamWatcher {
	buf: String,
	/// In menu-active mode, how much of `buf` was already streamed to the UI
	/// (the line text is kept so `finish` can produce a `MenuLine`).
	streamed: usize,
	last_emitted: Option<char>,
	menu_active: bool,
	stopped: bool,
}

impl StreamWatcher {
	/// Create a watcher for a fresh segment. `menu_active` selects menu-answer
	/// mode (stop on the first completed line).
	pub fn new(menu_active: bool) -> Self {
		Self {
			buf: String::new(),
			streamed: 0,
			last_emitted: None,
			menu_active,
			stopped: false,
		}
	}

	/// Switch menu-answer mode (e.g. reused watcher across segments).
	#[allow(dead_code)]
	pub fn set_menu_active(&mut self, active: bool) {
		self.menu_active = active;
	}

	/// Whether the watcher has stopped the segment (`@@`/menu line/stop
	/// marker seen). Callers should stop pulling pieces once this is true.
	pub fn is_stopped(&self) -> bool {
		self.stopped
	}

	fn emit(&mut self, events: &mut Vec<WatchEvent>, text: String) {
		if text.is_empty() {
			return;
		}
		self.last_emitted = text.chars().last().or(self.last_emitted);
		events.push(WatchEvent::Text(text));
	}

	/// Push one streamed piece; returns the events it produced, in order.
	pub fn push(&mut self, piece: &str) -> Vec<WatchEvent> {
		if self.stopped || piece.is_empty() {
			return Vec::new();
		}
		self.buf.push_str(piece);
		let mut events = Vec::new();

		if self.menu_active {
			// The menu is waiting for one answer: every completed line is it.
			if let Some(nl) = self.buf.find('\n') {
				let disp = self.buf[self.streamed..=nl].to_string();
				let line = self.buf[..nl].to_string();
				self.buf.clear();
				self.streamed = 0;
				self.stopped = true;
				self.emit(&mut events, disp);
				if line.trim() == "@@" {
					events.push(WatchEvent::MenuOpen);
				} else {
					events.push(WatchEvent::MenuLine(line));
				}
			} else {
				// Stream the (still incomplete) answer as it arrives, but keep
				// the accumulated line buffered so `finish` can return it.
				let disp = self.buf[self.streamed..].to_string();
				self.streamed = self.buf.len();
				self.emit(&mut events, disp);
			}
			return events;
		}

		let menu_p = menu_open_pos(&self.buf, self.last_emitted);
		let stop_p = self.buf.find(STOP_MARKER);
		match (menu_p, stop_p) {
			// `@@` comes first: immediate stop. Flush the text before it,
			// discard the marker and everything after it — the model may
			// still be streaming that junk, but it never reaches the
			// transcript.
			(Some(p), Some(s)) if s <= p => {
				let keep = self.buf[..s].to_string();
				self.buf.clear();
				self.stopped = true;
				self.emit(&mut events, keep);
			}
			(Some(p), _) => {
				let pre = self.buf[..p].to_string();
				self.buf.clear();
				self.stopped = true;
				self.emit(&mut events, pre);
				events.push(WatchEvent::MenuOpen);
			}
			// Natural stop marker: keep the text before it, end the segment.
			(_, Some(s)) => {
				let keep = self.buf[..s].to_string();
				self.buf.clear();
				self.stopped = true;
				self.emit(&mut events, keep);
			}
			// No marker: stream the safe prefix, keep the ambiguous tail.
			(None, None) => {
				let safe = safe_flush_len(&self.buf);
				if safe > 0 {
					let send = self.buf[..safe].to_string();
					self.buf.drain(..safe);
					self.emit(&mut events, send);
				}
			}
		}
		events
	}

	/// The upstream ended (EOF / `[DONE]` / transcript finished). Flush state:
	/// emits leftover text, converts a never-completed menu answer into a
	/// `MenuLine`, and opens the menu when the stream ended right after `@@`.
	pub fn finish(&mut self) -> Vec<WatchEvent> {
		if self.stopped {
			return Vec::new();
		}
		self.stopped = true;
		let mut events = Vec::new();
		if self.menu_active {
			let line = self.buf.trim().to_string();
			self.buf.clear();
			if line == "@@" {
				events.push(WatchEvent::MenuOpen);
			} else if !line.is_empty() {
				events.push(WatchEvent::MenuLine(line));
			}
			return events;
		}
		if let Some(p) = menu_open_pos(&self.buf, self.last_emitted) {
			let pre = self.buf[..p].to_string();
			self.buf.clear();
			self.emit(&mut events, pre);
			events.push(WatchEvent::MenuOpen);
			return events;
		}
		let safe = safe_flush_len(&self.buf);
		if safe > 0 {
			let send = self.buf[..safe].to_string();
			self.buf.clear();
			self.emit(&mut events, send);
		} else {
			self.buf.clear();
		}
		events
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn texts(events: &[WatchEvent]) -> String {
		events
			.iter()
			.filter_map(|e| match e {
				WatchEvent::Text(t) => Some(t.clone()),
				_ => None,
			})
			.collect()
	}

	#[test]
	fn menu_open_split_across_pieces_stops_immediately() {
		let mut w = StreamWatcher::new(false);
		let e1 = w.push("Let me open the menu.\n@");
		assert_eq!(texts(&e1), "Let me open the menu.\n");
		assert!(e1.iter().all(|e| !matches!(e, WatchEvent::MenuOpen)));
		// The second piece completes `@@` and carries a lot of junk the model
		// streamed before we could stop it: all of it must be discarded.
		let e2 = w.push("@garbage that must never reach the transcript\nmore junk\n");
		assert_eq!(texts(&e2), "");
		assert!(e2.iter().any(|e| matches!(e, WatchEvent::MenuOpen)), "{e2:?}");
		assert!(w.is_stopped());
		// Anything still streaming after the stop is ignored as well.
		assert!(w.push("still junk").is_empty());
		assert!(w.finish().is_empty());
	}

	#[test]
	fn menu_open_junk_same_piece_is_dropped() {
		let mut w = StreamWatcher::new(false);
		let e = w.push("reasoning\n@@junk junk junk\n");
		assert_eq!(texts(&e), "reasoning\n");
		assert!(e.iter().any(|e| matches!(e, WatchEvent::MenuOpen)));
	}

	#[test]
	fn mid_line_at_at_is_false_positive_free() {
		// `a@@b` never opens the menu, even when split so the buffer starts
		// with a kept-back `@` (the old buffer-local check misfired here).
		let mut w = StreamWatcher::new(false);
		assert_eq!(texts(&w.push("email a@")), "email a");
		// "@@" inside a word is emitted as plain text, no MenuOpen.
		assert_eq!(texts(&w.push("@b.com\nnext\n")), "@@b.com\nnext\n");
		assert!(!w.is_stopped());
		// Real opener after a newline still works.
		let e = w.push("@@");
		assert!(e.iter().any(|e| matches!(e, WatchEvent::MenuOpen)));
	}

	#[test]
	fn line_start_at_segment_start_opens_menu() {
		let mut w = StreamWatcher::new(false);
		let e = w.push("@@\n");
		assert!(e.iter().any(|e| matches!(e, WatchEvent::MenuOpen)));
	}

	#[test]
	fn menu_line_stops_and_drops_remaining_answer() {
		let mut w = StreamWatcher::new(true);
		let e = w.push("7\n2\n2\n");
		assert_eq!(texts(&e), "7\n");
		assert_eq!(
			e.iter().find_map(|e| match e {
				WatchEvent::MenuLine(l) => Some(l.clone()),
				_ => None,
			}),
			Some("7".to_string())
		);
		assert!(w.is_stopped());
	}

	#[test]
	fn menu_reset_while_active_opens_menu() {
		let mut w = StreamWatcher::new(true);
		let e = w.push("@@\n");
		assert!(e.iter().any(|e| matches!(e, WatchEvent::MenuOpen)));
	}

	#[test]
	fn endlless_menu_answer_finish_yields_line() {
		let mut w = StreamWatcher::new(true);
		assert_eq!(texts(&w.push("42")), "42");
		let e = w.finish();
		assert_eq!(
			e.iter().find_map(|e| match e {
				WatchEvent::MenuLine(l) => Some(l.clone()),
				_ => None,
			}),
			Some("42".to_string())
		);
	}

	#[test]
	fn stop_marker_cuts_and_marker_tail_is_held_back() {
		let mut w = StreamWatcher::new(false);
		assert_eq!(texts(&w.push("the answer<end_o")), "the answer");
		let e = w.push("f_turn>trailing");
		assert_eq!(texts(&e), "");
		assert!(w.is_stopped());
		// Bare stop marker in one piece likewise ends the segment cleanly.
		let mut w2 = StreamWatcher::new(false);
		let e = w2.push("done!<end_of_turn>");
		assert_eq!(texts(&e), "done!");
		assert!(w2.is_stopped());
	}

	#[test]
	fn trailing_lone_at_is_kept_back_then_emitted() {
		let mut w = StreamWatcher::new(false);
		assert_eq!(texts(&w.push("value @")), "value ");
		assert_eq!(texts(&w.push("is here.")), "@is here.");
		// At EOF a dangling `@` is dropped, mirroring the FFI token loop.
		assert_eq!(texts(&w.finish()), "");
	}

	#[test]
	fn stream_ending_right_after_opener_opens_menu() {
		let mut w = StreamWatcher::new(false);
		let e = w.push("check this\n@@");
		assert_eq!(texts(&e), "check this\n");
		assert!(e.iter().any(|e| matches!(e, WatchEvent::MenuOpen)));
	}
}
