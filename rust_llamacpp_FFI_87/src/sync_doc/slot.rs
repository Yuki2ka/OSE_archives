//! Slot-based virtual document core.
//!
//! This module introduces the **Slot-Based Virtual Document** architecture: the
//! canonical document is an ordered list of typed, self-contained *slots*. Each
//! slot owns its own rope-backed content buffer and its own metadata, so a
//! mutation addresses one slot by [`SlotId`] and touches only that slot — there
//! is no single markdown `String` that must be re-parsed on every change.
//!
//! Slots are the source of truth. The Text / Blocks / ChatML / Stat views are
//! pure, stateless renderers over the slot list. LLM streaming appends directly
//! to a target slot's buffer (an `O(log N)` rope op) and emits a single scoped
//! [`SlotEvent`], so a 1000 cps stream never triggers full-document
//! reconciliation.
//!
//! This layer is dependency-free (only `std` + `ropey`) so it can be unit
//! tested without `gpui`. The `gpui` integration (event routing, card
//! notifications) lives in `editor_app`.

use crate::common::llama_wrapper::Role;
use crate::types::FileKind;
use crate::types::SectionKind;
use crate::sync_doc::Buffer;
use std::cell::Cell;
use std::cell::RefCell;
use std::path::PathBuf;

/// Opaque, stable handle to a slot. Replaces the fragile `EntityId` +
/// positional/name matching that the legacy `reconcile_preview_blocks` path
/// relied on. Created once and used for all later addressing.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct SlotId(pub u64);

impl SlotId {
	pub fn as_u64(self) -> u64 {
		self.0
	}
}

/// A monotonic, per-slot revision. Bumped on every content/state change so
/// renderers can invalidate at slot granularity instead of using a global
/// `doc_revision` stamp that forces a whole-document re-render.
pub type Revision = u64;

/// First-class file status, replacing the scattered `is_dirty` flag and the
/// legacy disk-probe lookups.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FileStatus {
	/// In-memory content equals the last state written to (or read from) disk.
	Saved,
	/// In-memory content differs from disk because the user edited it and has
	/// not yet written it back.
	Unsaved,
	/// Disk content changed underneath us (external edit) — the in-memory copy
	/// is now divergent and a save would overwrite the external change.
	Diverged,
}

/// A grouping token that keeps multiple slots in a single chat message (e.g. a
/// `# @role` turn that mixes loose prose and a code block). `None` means
/// "no grouping hint" and the legacy role/merge rules decide grouping.
pub type TurnId = usize;

/// Shared header carried by every slot variant.
pub struct SlotHeader {
	pub id: SlotId,
	pub rev: Cell<Revision>,
	/// Position in the ordered document. Maintained by `SlotModel`.
	pub order: Cell<usize>,
	/// Whether this slot participates in the preview / chat document.
	pub include_in_preview: Cell<bool>,
	/// When true, the slot's content is sent raw (no path/fence wrapper).
	pub include_raw: Cell<bool>,
}

impl SlotHeader {
	fn new(id: SlotId, order: usize) -> Self {
		Self {
			id,
			rev: Cell::new(0),
			order: Cell::new(order),
			include_in_preview: Cell::new(true),
			include_raw: Cell::new(false),
		}
	}

	/// Bump this slot's revision. Called by every mutating op so renderers keyed
	/// on `(slot_id, rev)` repaint only the changed slot.
	pub fn touch(&self) {
		self.rev.set(self.rev.get().wrapping_add(1));
	}
}

/// Plain Markdown prose (no fence, no path). Content lives in its own rope.
pub struct MarkdownSlot {
	pub header: SlotHeader,
	pub body: Buffer,
}

/// A chat message: role metadata + a body buffer. Role switches mutate `role`
/// only — they never re-parse or rewrite any buffer.
pub struct ChatSlot {
	pub header: SlotHeader,
	pub role: Cell<Option<Role>>,
	pub body: Buffer,
	pub turn: Cell<Option<TurnId>>,
}

/// A linked code file — a first-class entity with independent path/status
/// tracking. Editing the path or status touches only this slot.
pub struct FileSlot {
	pub header: SlotHeader,
	pub path: RefCell<Option<PathBuf>>,
	pub lang: String,
	pub body: Buffer,
	pub file_kind: FileKind,
	/// Relative path the block was created from when pasted as markdown.
	pub markdown_rel_path: Option<String>,
	pub section_kind: SectionKind,
	pub status: Cell<FileStatus>,
	/// Last known disk signature, for cheap divergence detection.
	pub disk_mtime: Cell<Option<std::time::SystemTime>>,
	pub disk_len: Cell<Option<u64>>,
}

/// The discriminated union of document units.
pub enum Slot {
	Markdown(MarkdownSlot),
	Chat(ChatSlot),
	File(FileSlot),
}

impl Slot {
	pub fn header(&self) -> &SlotHeader {
		match self {
			Slot::Markdown(s) => &s.header,
			Slot::Chat(s) => &s.header,
			Slot::File(s) => &s.header,
		}
	}

	pub fn id(&self) -> SlotId {
		self.header().id
	}

	pub fn rev(&self) -> Revision {
		self.header().rev.get()
	}

	pub fn include_in_preview(&self) -> bool {
		self.header().include_in_preview.get()
	}

	pub fn is_code_like(&self) -> bool {
		matches!(self, Slot::File(_) | Slot::Chat(_))
	}
}

/// Events emitted by [`SlotModel`] so the UI can route scoped notifications
/// instead of repainting every card on a global `cx.notify()`.
#[derive(Clone, Debug)]
pub enum SlotEvent {
	/// Content appended to a slot (e.g. LLM streaming). Notify that one card.
	ContentAppended(SlotId),
	/// Whole-content replaced for a slot (e.g. user paste / file load).
	ContentReplaced(SlotId),
	/// The chat role of a slot changed.
	RoleChanged(SlotId),
	/// The on-disk path (or rel-path) of a file slot changed.
	PathChanged(SlotId),
	/// The divergence/save status of a file slot changed.
	StatusChanged(SlotId),
	/// A slot was reordered (up/down). Carries the moved id.
	Reordered(SlotId),
	/// A slot was deleted.
	Deleted(SlotId),
	/// A brand-new slot was created (appears in the list).
	Created(SlotId),
}

/// The canonical document: an ordered, typed collection of slots. Owns each
/// slot's content buffer independently so a change never shifts sibling slots.
pub struct SlotModel {
	next_id: u64,
	slots: Vec<Slot>,
	/// Subscribers notified on every emitted [`SlotEvent`]. The `gpui` layer
	/// routes each event to the affected card(s) and the minimal set of cache
	/// busts, preserving the existing per-card `notify_card` discipline.
	subscribers: Vec<Box<dyn Fn(&SlotEvent)>>,
}

impl SlotModel {
	pub fn new() -> Self {
		Self {
			next_id: 1,
			slots: Vec::new(),
			subscribers: Vec::new(),
		}
	}

	/// Register a listener for slot events. The closure is invoked synchronously
	/// on each emit; keep it cheap (typically just `notify_card(id)`). Returns a
	/// stable subscriber handle (its index in the subscriber list) so the host
	/// can track/drop the subscription; the `Box` is owned by the model for the
	/// model's lifetime.
	pub fn subscribe(&mut self, f: Box<dyn Fn(&SlotEvent)>) -> usize {
		self.subscribers.push(f);
		self.subscribers.len() - 1
	}

	fn emit(&self, ev: SlotEvent) {
		for s in &self.subscribers {
			s(&ev);
		}
	}

	fn alloc_id(&mut self) -> SlotId {
		let id = SlotId(self.next_id);
		self.next_id += 1;
		id
	}

	/// Number of slots (drives list virtualization `splice`).
	pub fn len(&self) -> usize {
		self.slots.len()
	}

	pub fn is_empty(&self) -> bool {
		self.slots.is_empty()
	}

	/// Ordered slot ids (matches render order).
	pub fn ids(&self) -> Vec<SlotId> {
		self.slots.iter().map(|s| s.id()).collect()
	}

	pub fn get(&self, id: SlotId) -> Option<&Slot> {
		self.slots.iter().find(|s| s.id() == id)
	}

	pub fn get_mut(&mut self, id: SlotId) -> Option<&mut Slot> {
		self.slots.iter_mut().find(|s| s.id() == id)
	}

	// ------------------------------------------------------------------
	// Creation — one constructor per slot kind.
	// ------------------------------------------------------------------

	pub fn push_markdown(&mut self, text: &str) -> SlotId {
		let id = self.alloc_id();
		let order = self.slots.len();
		let slot = Slot::Markdown(MarkdownSlot {
			header: SlotHeader::new(id, order),
			body: Buffer::new(text),
		});
		self.slots.push(slot);
		self.emit(SlotEvent::Created(id));
		id
	}

	pub fn push_chat(&mut self, role: Option<Role>, text: &str) -> SlotId {
		let id = self.alloc_id();
		let order = self.slots.len();
		let slot = Slot::Chat(ChatSlot {
			header: SlotHeader::new(id, order),
			role: Cell::new(role),
			body: Buffer::new(text),
			turn: Cell::new(None),
		});
		self.slots.push(slot);
		self.emit(SlotEvent::Created(id));
		id
	}

	#[allow(clippy::too_many_arguments)]
	pub fn push_file(
		&mut self,
		path: Option<PathBuf>,
		lang: &str,
		content: &str,
		file_kind: FileKind,
		markdown_rel_path: Option<String>,
		section_kind: SectionKind,
	) -> SlotId {
		let id = self.alloc_id();
		let order = self.slots.len();
		let slot = Slot::File(FileSlot {
			header: SlotHeader::new(id, order),
			path: RefCell::new(path),
			lang: lang.to_string(),
			body: Buffer::new(content),
			file_kind,
			markdown_rel_path,
			section_kind,
			status: Cell::new(FileStatus::Saved),
			disk_mtime: Cell::new(None),
			disk_len: Cell::new(None),
		});
		self.slots.push(slot);
		self.emit(SlotEvent::Created(id));
		id
	}

	// ------------------------------------------------------------------
	// Content mutations — scoped, no document-wide re-parse.
	// ------------------------------------------------------------------

	/// Replace a slot's entire content. Bumps that slot's rev only.
	pub fn set_content(&mut self, id: SlotId, text: &str) {
		if let Some(slot) = self.get_mut(id) {
			let body = match slot {
				Slot::Markdown(s) => &s.body,
				Slot::Chat(s) => &s.body,
				Slot::File(s) => &s.body,
			};
			body.set_string(text);
			slot.header().touch();
			if let Slot::File(f) = slot {
				f.status.set(FileStatus::Unsaved);
			}
			let ev = if slot.header().rev.get() == 1 {
				SlotEvent::ContentReplaced(id)
			} else {
				SlotEvent::ContentReplaced(id)
			};
			self.emit(ev);
		}
	}

	/// Append to a slot's content (LLM streaming hot path). `O(log N)` against
	/// that slot's own rope; the rest of the document is untouched.
	pub fn append(&mut self, id: SlotId, text: &str) {
		if let Some(slot) = self.get_mut(id) {
			let body = match slot {
				Slot::Markdown(s) => &s.body,
				Slot::Chat(s) => &s.body,
				Slot::File(s) => &s.body,
			};
			let end = body.byte_len();
			body.apply(&crate::sync_doc::Edit::Insert {
				offset: end,
				text: text.to_string(),
			});
			slot.header().touch();
			if let Slot::File(f) = slot {
				f.status.set(FileStatus::Unsaved);
			}
			self.emit(SlotEvent::ContentAppended(id));
		}
	}

	// ------------------------------------------------------------------
	// Metadata mutations.
	// ------------------------------------------------------------------

	pub fn set_role(&mut self, id: SlotId, role: Option<Role>) {
		if let Some(Slot::Chat(s)) = self.get_mut(id) {
			s.role.set(role);
			s.header.touch();
			self.emit(SlotEvent::RoleChanged(id));
		}
	}

	pub fn set_path(&mut self, id: SlotId, path: Option<PathBuf>) {
		if let Some(Slot::File(s)) = self.get_mut(id) {
			*s.path.borrow_mut() = path;
			s.header.touch();
			self.emit(SlotEvent::PathChanged(id));
		}
	}

	pub fn set_include_in_preview(&mut self, id: SlotId, inc: bool) {
		if let Some(slot) = self.get_mut(id) {
			slot.header().include_in_preview.set(inc);
			slot.header().touch();
			self.emit(SlotEvent::StatusChanged(id));
		}
	}

	/// Set this slot's ordinal position in the document (no event — callers
	/// renumber in bulk after structural changes).
	pub fn set_order(&mut self, id: SlotId, order: usize) {
		if let Some(slot) = self.get_mut(id) {
			slot.header().order.set(order);
		}
	}

	/// Cheap inequality check against a candidate string without cloning the
	/// whole buffer when equal (we still clone on mismatch, which is the rare
	/// case during steady-state mirroring).
	pub fn content_eq(&self, id: SlotId, text: &str) -> bool {
		self.get(id)
			.map(|s| match s {
				Slot::Markdown(s) => s.body.to_string() == text,
				Slot::Chat(s) => s.body.to_string() == text,
				Slot::File(s) => s.body.to_string() == text,
			})
			.unwrap_or(false)
	}

	pub fn set_include_raw(&mut self, id: SlotId, raw: bool) {
		if let Some(slot) = self.get_mut(id) {
			slot.header().include_raw.set(raw);
			slot.header().touch();
			self.emit(SlotEvent::StatusChanged(id));
		}
	}

	pub fn set_status(&mut self, id: SlotId, status: FileStatus) {
		if let Some(Slot::File(s)) = self.get_mut(id) {
			s.status.set(status);
			s.header.touch();
			self.emit(SlotEvent::StatusChanged(id));
		}
	}

	/// Update a file slot's structural metadata. These are cheap, low-frequency
	/// changes (re-link, raw toggle, lang change) so they don't need a separate
	/// event — they are applied during the guarded mirror / write path.
	pub fn set_section_kind(&mut self, id: SlotId, kind: SectionKind) {
		if let Some(Slot::File(s)) = self.get_mut(id) {
			s.section_kind = kind;
			s.header.touch();
		}
	}

	pub fn set_lang(&mut self, id: SlotId, lang: &str) {
		if let Some(Slot::File(s)) = self.get_mut(id) {
			s.lang = lang.to_string();
			s.header.touch();
		}
	}

	pub fn set_markdown_rel_path(&mut self, id: SlotId, rel: Option<String>) {
		if let Some(Slot::File(s)) = self.get_mut(id) {
			s.markdown_rel_path = rel;
			s.header.touch();
		}
	}

	pub fn set_file_kind(&mut self, id: SlotId, kind: FileKind) {
		if let Some(Slot::File(s)) = self.get_mut(id) {
			s.file_kind = kind;
			s.header.touch();
		}
	}

	// ------------------------------------------------------------------
	// Structural mutations.
	// ------------------------------------------------------------------

	/// Move a slot one step toward the top/bottom. Emits `Reordered` for the
	/// moved id so the virtualized list can `splice`/`remeasure` only it.
	pub fn move_slot(&mut self, id: SlotId, up: bool) {
		let pos = match self.slots.iter().position(|s| s.id() == id) {
			Some(p) => p,
			None => return,
		};
		let target = if up {
			if pos == 0 {
				return;
			}
			pos - 1
		} else {
			if pos + 1 >= self.slots.len() {
				return;
			}
			pos + 1
		};
		self.slots.swap(pos, target);
		self.renumber();
		self.emit(SlotEvent::Reordered(id));
	}

	pub fn remove(&mut self, id: SlotId) {
		if let Some(pos) = self.slots.iter().position(|s| s.id() == id) {
			self.slots.remove(pos);
			self.renumber();
			self.emit(SlotEvent::Deleted(id));
		}
	}

	fn renumber(&mut self) {
		for (i, s) in self.slots.iter_mut().enumerate() {
			s.header().order.set(i);
		}
	}

	// ------------------------------------------------------------------
	// Read helpers for renderers.
	// ------------------------------------------------------------------

	/// All file + chat slots in order (the Blocks / ChatML render surface).
	pub fn code_like_slots(&self) -> Vec<SlotId> {
		self.slots
			.iter()
			.filter(|s| s.is_code_like() && s.include_in_preview())
			.map(|s| s.id())
			.collect()
	}

	/// Ordered snapshot of all slot ids (document order), used by the gpui
	/// layer to drive list virtualization without borrowing `&Slot` across
	/// frames.
	pub fn ordered_ids(&self) -> Vec<(usize, SlotId)> {
		self.slots
			.iter()
			.map(|s| (s.header().order.get(), s.id()))
			.collect()
	}

	/// Read a slot's content. Callers that only need a slice should use
	/// `content_slice`; materialize a `String` only at the serialization edge.
	pub fn content(&self, id: SlotId) -> Option<String> {
		self.get(id).map(|s| match s {
			Slot::Markdown(s) => s.body.to_string(),
			Slot::Chat(s) => s.body.to_string(),
			Slot::File(s) => s.body.to_string(),
		})
	}

	pub fn role(&self, id: SlotId) -> Option<Option<Role>> {
		match self.get(id) {
			Some(Slot::Chat(s)) => Some(s.role.get()),
			_ => None,
		}
	}

	pub fn status(&self, id: SlotId) -> Option<FileStatus> {
		match self.get(id) {
			Some(Slot::File(s)) => Some(s.status.get()),
			_ => None,
		}
	}

	// ------------------------------------------------------------------
	// Structural read accessors — used by the gpui render path now that the
	// `SlotModel` is the canonical source of truth for content/role/path/
	// status. These replace re-reading each `FileBlock.editor` (the old
	// `build_doc` path) so the preview renderers consume slot state directly.
	// ------------------------------------------------------------------

	pub fn path(&self, id: SlotId) -> Option<PathBuf> {
		match self.get(id) {
			Some(Slot::File(s)) => s.path.borrow().clone(),
			_ => None,
		}
	}

	pub fn markdown_rel_path(&self, id: SlotId) -> Option<String> {
		match self.get(id) {
			Some(Slot::File(s)) => s.markdown_rel_path.clone(),
			_ => None,
		}
	}

	pub fn lang(&self, id: SlotId) -> String {
		match self.get(id) {
			Some(Slot::File(s)) => s.lang.clone(),
			_ => String::new(),
		}
	}

	pub fn section_kind(&self, id: SlotId) -> Option<SectionKind> {
		match self.get(id) {
			Some(Slot::File(s)) => Some(s.section_kind),
			_ => None,
		}
	}

	pub fn file_kind(&self, id: SlotId) -> Option<FileKind> {
		match self.get(id) {
			Some(Slot::File(s)) => Some(s.file_kind),
			_ => None,
		}
	}

	pub fn include_raw(&self, id: SlotId) -> bool {
		self.get(id)
			.map(|s| s.header().include_raw.get())
			.unwrap_or(false)
	}
}

impl Default for SlotModel {
	fn default() -> Self {
		Self::new()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn append_is_scoped_and_does_not_touch_siblings() {
		let mut m = SlotModel::new();
		let a = m.push_file(None, "rs", "fn a() {}", FileKind::Text, None, SectionKind::Code);
		let b = m.push_file(None, "rs", "fn b() {}", FileKind::Text, None, SectionKind::Code);
		let rev_a_before = m.rev(a);
		for _ in 0..1000 {
			m.append(b, "x");
		}
		// Only slot b advanced.
		assert_eq!(m.rev(a), rev_a_before);
		assert!(m.rev(b) > rev_a_before);
		assert_eq!(m.content(a).as_deref(), Some("fn a() {}"));
		assert_eq!(m.content(b).unwrap().len(), "fn b() {}".len() + 1000);
	}

	#[test]
	fn role_change_is_localized() {
		let mut m = SlotModel::new();
		let id = m.push_chat(None, "hello");
		m.set_role(id, Some(Role::Assistant));
		assert_eq!(m.role(id), Some(Some(Role::Assistant)));
	}

	#[test]
	fn reorder_swaps_only_positions() {
		let mut m = SlotModel::new();
		let a = m.push_markdown("a");
		let b = m.push_markdown("b");
		m.move_slot(b, true);
		assert_eq!(m.ids(), vec![b, a]);
	}
}

// Convenience accessor used by the gpui layer.
impl SlotModel {
	pub fn rev(&self, id: SlotId) -> Revision {
		self.get(id).map(|s| s.rev()).unwrap_or(0)
	}
}
