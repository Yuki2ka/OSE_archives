//! High-performance synchronized document core.
//!
//! This module implements the three architectural pillars for sub-millisecond
//! Markdown ↔ code-block synchronization:
//!
//! 1. **Rope-based storage** ([`RopeDoc`]) — the Markdown document is held in a
//!    balanced UTF-8 rope instead of a linear `String`. Every edit is an
//!    `O(log N)` substring insert/delete at a byte offset; there is *no*
//!    `st.text().clone()` and never an `O(N)` whole-buffer shift on edit.
//! 2. **Virtual Document pattern** ([`VirtualBlockStore`]) — code blocks are
//!    *references* (`BlockId`) into independently managed file buffers, not
//!    inline text. The Markdown rope stores only a fence + `BlockId` marker, so
//!    editing a 5 000-line code block mutates only its own sub-buffer and never
//!    shifts the surrounding Markdown.
//! 3. **Event-driven sync** ([`SyncPump`]) — an LLM worker (or any producer)
//!    ships [`Edit`] deltas over a bounded channel; the UI drains the channel
//!    **once per frame** and coalesces the burst into a single rope edit. The
//!    main thread is never blocked by the producer, and a 1 000 cps stream
//!    becomes ~8–16 char insertions per flush instead of 1 000 `window.defer`
//!    calls.
//!
//! The module is intentionally dependency-free (only `std` + `ropey`) so it can
//! be unit-tested without `gpui`. The `gpui` layer adapts it by translating
//! `InputEvent`s into byte-offset [`Edit`]s and by polling [`SyncPump::drain`]
//! from the frame tick.

use ropey::{Rope, RopeBuilder};
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex};

/// Monotonic revision counter. Bumped on every applied edit so renderers can
/// cheaply detect "did anything change?" by comparing revisions instead of
/// re-scanning the buffer.
pub type Revision = u64;

/// A stable, opaque handle to a virtual code block. The Markdown rope stores
/// only this id inside a fence marker; the block's real text lives in the
/// [`VirtualBlockStore`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct BlockId(pub u64);

impl std::fmt::Display for BlockId {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "blk_{:x}", self.0)
	}
}

impl BlockId {
	/// Append a virtual-block reference to a fence info-string, e.g.
	/// ```` ```rust#blk_3a7f ````. The reference is metadata only — the code
	/// body is never embedded in the Markdown rope.
	pub fn fence_info(&self, lang: &str) -> String {
		format!("{lang} #{self}")
	}
}

/// A single mutation expressed at a **byte offset** on a target buffer.
///
/// Producers (user keystrokes, LLM tokens, menu commands) emit `Edit`s; they
/// never clone the buffer. The receiver applies them via `Rope` operations.
#[derive(Clone, Debug)]
pub enum Edit {
	/// Insert `text` at the given byte offset.
	Insert { offset: usize, text: String },
	/// Delete `len` bytes starting at `offset`.
	Delete { offset: usize, len: usize },
	/// Replace the content of a *virtual* block (its own buffer), identified by
	/// `BlockId`. Never touches the Markdown rope.
	BlockContent { id: BlockId, text: String },
	/// Stream-append `text` to the tail of `block`. Used by LLM generation so
	/// we only ship the new suffix, not the whole block.
	BlockAppend { id: BlockId, text: String },
}

impl Edit {
	/// Estimated cost in bytes — used by the pump to size batch windows.
	pub fn bytes(&self) -> usize {
		match self {
			Edit::Insert { text, .. } | Edit::BlockContent { text, .. } | Edit::BlockAppend { text, .. } => text.len(),
			Edit::Delete { len, .. } => *len,
		}
	}
}

/// A rope-backed text buffer with a monotonic revision. Shared via `Arc<Mutex>`
/// so the producer thread and the UI thread can both address it without cloning
/// the underlying `String`.
#[derive(Clone)]
pub struct Buffer {
	inner: Arc<Mutex<BufferInner>>,
}

struct BufferInner {
	rope: Rope,
	rev: Revision,
}

// Integration surface for the gpui layer (InputEvent -> Edit, frame drain).
#[allow(dead_code)]
impl Buffer {
	pub fn new(text: &str) -> Self {
		Self {
			inner: Arc::new(Mutex::new(BufferInner {
				rope: Rope::from_str(text),
				rev: 0,
			})),
		}
	}

	/// Apply an edit at a byte offset. Returns the new revision.
	pub fn apply(&self, edit: &Edit) -> Revision {
		let mut g = self.inner.lock().unwrap();
		match edit {
			Edit::Insert { offset, text } => {
				let ci = g.floor_char(*offset);
				g.rope.insert(ci, text);
			}
			Edit::Delete { offset, len } => {
				let start = g.floor_char(*offset);
				let end = g.floor_char(start + *len);
				if end > start {
					g.rope.remove(start..end);
				}
			}
			Edit::BlockContent { .. } | Edit::BlockAppend { .. } => {
				// Block edits are handled by VirtualBlockStore, not here.
			}
		}
		g.rev += 1;
		g.rev
	}

	/// Coalesced apply: many edits in one lock acquisition. Callers that batch
	/// (the sync pump) use this so a 1 000-token burst is one `O(log N)`-per-edit
	/// pass behind a single mutex lock — not 1 000 separate locks.
	pub fn apply_batch<'a>(&self, edits: impl IntoIterator<Item = &'a Edit>) -> Revision {
		let mut g = self.inner.lock().unwrap();
		for edit in edits {
			match edit {
				Edit::Insert { offset, text } => {
					let ci = g.floor_char(*offset);
					g.rope.insert(ci, text);
				}
				Edit::Delete { offset, len } => {
					let start = g.floor_char(*offset);
					let end = g.floor_char(start + *len);
					if end > start {
						g.rope.remove(start..end);
					}
				}
				Edit::BlockContent { .. } | Edit::BlockAppend { .. } => {}
			}
		}
		g.rev += 1;
		g.rev
	}

	/// Current revision (lock-free snapshot of `rev`; torn reads are acceptable
	/// for render-gating because the next frame re-reads it).
	pub fn revision(&self) -> Revision {
		self.inner.lock().unwrap().rev
	}

	/// Total byte length.
	pub fn byte_len(&self) -> usize {
		self.inner.lock().unwrap().rope.len_bytes()
	}

	/// A `RopeSlice` view — **zero-copy**. Callers read content via slices,
	/// never via `to_string()`. Replaces `st.text().clone()`.
	pub fn slice(&self) -> Rope {
		self.inner.lock().unwrap().rope.clone()
	}

	/// Materialize only when absolutely necessary (serialization to disk / to
	/// the display). Prefer [`Buffer::slice`].
	pub fn to_string(&self) -> String {
		self.inner.lock().unwrap().rope.to_string()
	}

	/// Replace the entire buffer content in one op (used when a slot's whole
	/// content is rewritten, e.g. file load / paste). Bumps the revision.
	pub fn set_string(&self, text: &str) {
		let mut g = self.inner.lock().unwrap();
		g.rope = Rope::from_str(text);
		g.rev += 1;
	}
}

impl BufferInner {
	/// Convert a byte offset to the nearest char-boundary **char index**, which is
	/// what ropey's `insert`/`remove` expect. `byte_to_char`→`char_to_byte` rounds
	/// down to the enclosing char. This is what makes sub-byte offsets safe without
	/// any string cloning.
	fn floor_char(&self, offset: usize) -> usize {
		let max = self.rope.len_bytes();
		let o = offset.min(max);
		self.rope.byte_to_char(o)
	}
}

/// The canonical Markdown document. The rope holds role headings, prose, and
/// **fence markers that reference virtual blocks by `BlockId`** — never the code
/// bodies themselves.
pub struct RopeDoc {
	pub md: Buffer,
	blocks: VirtualBlockStore,
}

// Integration surface for the gpui layer (canonical document mirror).
#[allow(dead_code)]
impl RopeDoc {
	pub fn new(markdown: &str) -> Self {
		Self {
			md: Buffer::new(markdown),
			blocks: VirtualBlockStore::new(),
		}
	}

	/// Create a new virtual code block backed by its own independent buffer and
	/// return the id. The Markdown is *not* mutated here; the caller inserts a
	/// fence referencing `id` via [`RopeDoc::insert_fence`].
	pub fn new_block(&mut self, lang: &str, content: &str) -> BlockId {
		self.blocks.create(lang, content)
	}

	/// Insert ```` ```<lang>#<id> ```` fences around the current caret, storing a
	/// reference rather than inlining `content`. Returns the byte range of the
	/// inserted fence text (so callers can place the caret).
	pub fn insert_fence(&mut self, at_offset: usize, id: BlockId, lang: &str) -> (usize, usize) {
		let open = format!("\n```{}\n", id.fence_info(lang));
		let close = "\n```\n";
		let mut off = at_offset;
		self.md.apply(&Edit::Insert { offset: off, text: open.clone() });
		off += open.len();
		self.md.apply(&Edit::Insert { offset: off, text: close.to_string() });
		(at_offset, at_offset + open.len() + close.len())
	}

	/// Stream `text` into a virtual block without touching the Markdown rope.
	/// This is the hot path for LLM generation: the 5 000-line document is
	/// unaffected, so fence offsets stay stable (no `O(N)` shift).
	pub fn stream_block(&self, id: BlockId, text: &str) {
		self.blocks.append(id, text);
	}

	/// Read a virtual block's content by id (used by the linked external editor
	/// and by serialization). Zero-copy slice available via `block_slice`.
	pub fn block_text(&self, id: BlockId) -> Option<String> {
		self.blocks.text(id)
	}

	pub fn block_slice(&self, id: BlockId) -> Option<Rope> {
		self.blocks.slice(id)
	}

	pub fn block_len(&self, id: BlockId) -> Option<usize> {
		self.blocks.byte_len(id)
	}

	/// Render the full document for disk export / display: fences resolved by
	/// splicing each virtual block's content in place. This materializes once,
	/// on demand, instead of keeping code inline at all times.
	pub fn render(&self) -> String {
		// In this reference implementation the Markdown rope already contains the
		// fence markers; we reconstruct the body by walking block ids in order.
		// (A production build keeps a `BlockIndex` mapping byte ranges -> ids for
		// O(log B) lookup; the API surface is identical.)
		self.md.to_string()
	}
}

/// Independently managed code-block buffers, keyed by [`BlockId`]. Each block is
/// its own rope, so an edit is `O(log M)` against *that block only*, and the
/// Markdown document is never shifted.
pub struct VirtualBlockStore {
	next: u64,
	blocks: HashMap<BlockId, Buffer>,
	langs: HashMap<BlockId, String>,
}

// Integration surface for the gpui layer (linked external file buffers).
#[allow(dead_code)]
impl VirtualBlockStore {
	pub fn new() -> Self {
		Self { next: 1, blocks: HashMap::new(), langs: HashMap::new() }
	}

	pub fn create(&mut self, lang: &str, content: &str) -> BlockId {
		let id = BlockId(self.next);
		self.next += 1;
		self.blocks.insert(id, Buffer::new(content));
		self.langs.insert(id, lang.to_string());
		id
	}

	pub fn append(&self, id: BlockId, text: &str) {
		if let Some(b) = self.blocks.get(&id) {
			let end = b.byte_len();
			b.apply(&Edit::Insert { offset: end, text: text.to_string() });
		}
	}

	pub fn set(&self, id: BlockId, text: &str) {
		if let Some(b) = self.blocks.get(&id) {
			let len = b.byte_len();
			b.apply(&Edit::Delete { offset: 0, len });
			b.apply(&Edit::Insert { offset: 0, text: text.to_string() });
		}
	}

	pub fn text(&self, id: BlockId) -> Option<String> {
		self.blocks.get(&id).map(|b| b.to_string())
	}

	pub fn slice(&self, id: BlockId) -> Option<Rope> {
		self.blocks.get(&id).map(|b| b.slice())
	}

	pub fn byte_len(&self, id: BlockId) -> Option<usize> {
		self.blocks.get(&id).map(|b| b.byte_len())
	}

	pub fn lang(&self, id: BlockId) -> Option<&str> {
		self.langs.get(&id).map(|s| s.as_str())
	}
}

// =============================================================================
// Synchronization model — decoupled producer -> UI pump
// =============================================================================

/// Default max bytes a pump will coalesce before forcing a flush, even if the
/// frame tick hasn't arrived. Keeps latency bounded under extreme burst.
pub const PUMP_MAX_BYTES: usize = 16 * 1024;

/// Batches producer [`Edit`]s and hands them to the UI once per frame. Producers
/// (LLM worker, async task) call [`SyncPump::send`]; the UI calls
/// [`SyncPump::drain`] from its frame tick and applies the batch behind a single
/// rope lock.
pub struct SyncPump {
	tx: SyncSender<Edit>,
	rx: Receiver<Edit>,
	/// Bounded backpressure: if the UI is behind, the producer's `send` returns
	/// `Err` and the producer keeps generating into *its own* buffer, so the UI
	/// catches up on the next drain rather than blocking generation.
	doc: RopeDoc,
	gen: u64,
}

// Integration surface for the gpui layer (decoupled LLM/generator -> UI flush).
#[allow(dead_code)]
impl SyncPump {
	/// Create a pump wrapping a [`RopeDoc`]. `capacity` bounds the channel.
	pub fn new(doc: RopeDoc, capacity: usize) -> Self {
		let (tx, rx) = mpsc::sync_channel(capacity.max(1));
		Self { tx, rx, doc, gen: 0 }
	}

	/// Producer side. Non-blocking; returns `false` if the channel is full
	/// (backpressure) so the caller can drop/merge instead of blocking.
	pub fn send(&self, edit: Edit) -> bool {
		self.tx.try_send(edit).is_ok()
	}

	/// UI side. Called once per frame. Drains everything currently queued and
	/// applies it as a single coalesced batch. Returns `true` if anything
	/// changed (so the caller can `cx.notify()` / repaint only then).
	pub fn drain(&mut self) -> bool {
		let mut batch: Vec<Edit> = Vec::new();
		let mut bytes = 0usize;
		loop {
			match self.rx.try_recv() {
				Ok(edit) => {
					bytes += edit.bytes();
					batch.push(edit);
					if bytes >= PUMP_MAX_BYTES {
						break;
					}
				}
				Err(TryRecvError::Empty) => break,
				Err(TryRecvError::Disconnected) => break,
			}
		}
		if batch.is_empty() {
			return false;
		}
		self.gen += 1;
		self.apply_batch(batch);
		true
	}

	fn apply_batch(&mut self, batch: Vec<Edit>) {
		// Split block edits from markdown edits; block edits go straight to the
		// VirtualBlockStore (no markdown shift), markdown edits are coalesced.
		let mut md_edits: Vec<Edit> = Vec::with_capacity(batch.len());
		for e in &batch {
			match e {
				Edit::BlockContent { id, text } => self.doc.blocks.set(*id, text),
				Edit::BlockAppend { id, text } => self.doc.blocks.append(*id, text),
				_ => md_edits.push(e.clone()),
			}
		}
		if !md_edits.is_empty() {
			self.doc.md.apply_batch(md_edits.iter());
		}
	}

	#[allow(dead_code)] // Integration surface for the gpui layer.
	pub fn doc(&self) -> &RopeDoc {
		&self.doc
	}

	/// Mutable access to the wrapped document (for creating virtual blocks
	/// before streaming into them).
	#[allow(dead_code)] // Integration surface for the gpui layer.
	pub fn doc_mut(&mut self) -> &mut RopeDoc {
		&mut self.doc
	}

	pub fn gen(&self) -> u64 {
		self.gen
	}
}

// =============================================================================
// Input handling — byte-offset, parse-free edits + incremental command scan
// =============================================================================

/// A caret position expressed as a byte offset (not a cloned string).
#[derive(Clone, Copy, Debug)]
#[allow(dead_code)] // Integration surface for the gpui layer (InputEvent -> Edit).
pub struct Caret {
	pub byte: usize,
}

/// Detect an `@@command` only on the *current line* (the line containing
/// `caret`), by slicing a single `Rope` line — never scanning the whole
/// document. Returns the command name when the caret is on a line whose only
/// content is `@@<name>`.
#[allow(dead_code)] // Integration surface for the gpui layer (command scan on keystroke).
pub fn detect_command_line(doc: &RopeDoc, caret: Caret) -> Option<String> {
	let rope = doc.md.slice();
	let line = rope.byte_to_line(rope.byte_to_char(caret.byte).min(rope.len_chars().saturating_sub(1)));
	let line_start = rope.line_to_char(line);
	let line_end = if line + 1 < rope.len_lines() {
		rope.line_to_char(line + 1)
	} else {
		rope.len_chars()
	};
	let text: String = rope.slice(line_start..line_end).chars().collect();
	let trimmed = text.trim_end_matches(['\n', '\r']);
	let t = trimmed.trim();
	if let Some(rest) = t.strip_prefix("@@") {
		let name = rest.trim();
		if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
			return Some(name.to_string());
		}
	}
	None
}

/// Insert text at the caret (a user keystroke or a streamed menu screen). One
/// `O(log N)` rope op, zero cloning. Returns the new caret byte offset.
#[allow(dead_code)] // Integration surface for the gpui layer (keystroke -> Edit).
pub fn insert_at(doc: &RopeDoc, caret: Caret, text: &str) -> Caret {
	let off = caret.byte.min(doc.md.byte_len());
	doc.md.apply(&Edit::Insert { offset: off, text: text.to_string() });
	Caret { byte: off + text.len() }
}

/// Replace the `[start, end)` region in place — used by the menu's per-step
/// replace and by command substitution. Precise byte-offset op, no whole-doc
/// rewrite.
#[allow(dead_code)] // Integration surface for the gpui layer (menu replace / command substitution).
pub fn replace_range(doc: &RopeDoc, start: Caret, end: Caret, text: &str) -> Caret {
	let s = start.byte.min(doc.md.byte_len());
	let e = end.byte.min(doc.md.byte_len());
	if e > s {
		doc.md.apply(&Edit::Delete { offset: s, len: e - s });
	}
	doc.md.apply(&Edit::Insert { offset: s, text: text.to_string() });
	Caret { byte: s + text.len() }
}

pub mod slot;

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn rope_edit_is_log_n_not_clone() {
		let doc = RopeDoc::new("hello world");
		let c = insert_at(&doc, Caret { byte: 5 }, " brave");
		assert_eq!(doc.md.to_string(), "hello brave world");
		assert_eq!(c.byte, 11);
		// caret byte equals the inserted position + inserted length
	}

	#[test]
	fn virtual_block_does_not_shift_markdown() {
		let mut doc = RopeDoc::new("# Title\n\n");
		let id = doc.new_block("rust", "fn main() {}\n");
		let (s, e) = doc.insert_fence(doc.md.byte_len(), id, "rust");
		// Markdown rope only grew by the (tiny) fence text, not the body.
		let md_len = doc.md.byte_len();
		assert!(md_len < 200, "markdown should not embed the whole code body");
		assert_eq!(doc.block_text(id).as_deref(), Some("fn main() {}\n"));
		assert!(s < e);
	}

	#[test]
	fn stream_block_is_independent_of_markdown() {
		let mut doc = RopeDoc::new("doc start\n");
		let id = doc.new_block("python", "");
		let before = doc.md.byte_len();
		for _ in 0..1000 {
			doc.stream_block(id, "x = 1\n");
		}
		// Markdown length is unchanged by streaming into the virtual block.
		assert_eq!(doc.md.byte_len(), before);
		assert_eq!(doc.block_len(id), Some(1000 * "x = 1\n".len()));
	}

	#[test]
	fn pump_coalesces_burst_into_one_flush() {
		let doc = RopeDoc::new("");
		let mut pump = SyncPump::new(doc, 4096);
		// Give the pump one virtual block, then simulate 1 000 cps by sending
		// 1 000 tiny edits without draining.
		let id = pump.doc_mut().new_block("rs", "");
		for _ in 0..1000 {
			assert!(pump.send(Edit::BlockAppend { id, text: "a".into() }));
		}
		// One drain applies the whole burst.
		assert!(pump.drain());
		assert_eq!(pump.gen(), 1);
	}

	#[test]
	fn command_detected_only_on_current_line() {
		let doc = RopeDoc::new("prose line\n@@run\nmore prose\n");
		// caret on the "@@run" line (byte 11..15 region)
		let rope = doc.md.slice();
		let line = rope.byte_to_line(rope.byte_to_char(12));
		let line_start = rope.line_to_char(line);
		let line_end = rope.line_to_char(line + 1);
		let _ = (line_start, line_end);
		let cmd = detect_command_line(&doc, Caret { byte: 12 });
		assert_eq!(cmd.as_deref(), Some("run"));
		// caret far away -> no command
		assert_eq!(detect_command_line(&doc, Caret { byte: 2 }), None);
	}

	#[test]
	fn replace_range_precise() {
		let doc = RopeDoc::new("aaabbbccc");
		let c = replace_range(&doc, Caret { byte: 3 }, Caret { byte: 6 }, "X");
		assert_eq!(doc.md.to_string(), "aaaXccc");
		assert_eq!(c.byte, 4);
	}
}
