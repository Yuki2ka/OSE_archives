#![allow(unused_imports)]
#[cfg(not(feature = "api-only"))]
use crate::common::agent::Agent;
#[cfg(not(feature = "api-only"))]
use crate::common::benchmark::run_menu_trim_benchmark;
use crate::common::menu::{build_default_tree, MenuSession};
use crate::common::llama_wrapper::{
	fuzzy_preset_for, load_cached_template, loaded_model_path, read_companion_preset,
	read_gguf_preset, render_chat_preview, render_chat_preview_cached, run_llama_ffi, unload_model,
	Chat, LlamaParams, LlamaSession, ModelPreset, Role, count_chat_tokens, loaded_model_ctx,
	record_token_stats,
};
use crate::common::reasoning::{detect_format, split_reasoning};
use crate::common::signature_extractor::{extract_signatures, SUPPORTED_EXTENSIONS};
use crate::common::tools::ToolHost;
use crate::services::paths::extract_paths_from_text;
use crate::services::preview::{
	chatml_to_role_markdown, doc_to_chat, group_chat_blocks, is_fence_line, lang_for_ext,
	looks_like_path, parse_fence_info, parse_filename_role, parse_role_heading, role_from_str,
	role_heading, serialize_fence_info, FenceInfo,
};
use crate::services::preview::chat_grammar::{
	extract_tree, parse_chat_doc, split_turn_sections, ChatDoc, ChatTurn,
};
use crate::services::tree::find_common_parent;
use crate::editor_app::EditorApp;
use crate::sync_doc::slot::{FileStatus, Slot, SlotEvent, SlotId};
use crate::types::{
	AppSettings, DocBlock, ExplorerNode, FileBlock, FileKind, FileViewMode, PreviewDoc, PreviewMode,
	SectionKind, EXPLORER_WIDTH, PREVIEW_WIDTH,
};
use crate::ui::block::BlockView;
use gpui::*;
use gpui::prelude::FluentBuilder;
use gpui_component::{button::*, h_flex, input::Input, input::InputEvent, input::InputState, v_flex, ActiveTheme, WindowExt};
use rfd::FileDialog;
use std::{
	cell::{Cell, Ref, RefCell},
	collections::{HashMap, HashSet},
	fs,
	path::PathBuf,
	time::{Duration, Instant},
};
use clipboard_win::{Clipboard, formats, Getter, set_clipboard_string};

// =============================================================================
// MIGRATION NOTE (Slot-Based Virtual Document — Phase 4 complete)
//
// The interactive write direction is now fully flipped to the `SlotModel`:
//
//   * `live_sync_slots_from_preview` is the single write path for both the
//     per-keystroke live sync (`live_sync_exact_preview` / `live_sync_from_chatml`)
//     and the blur/parse-back paths (`parse_preview_text_back` /
//     `parse_chatml_text_back`). It classifies the edited buffer with the pure
//     `reconcile_preview_blocks` helper, then applies scoped `SlotModel` ops:
//       - `Claim`   → `set_content` / `set_role` on the targeted slot (no
//         full-document re-parse);
//       - `Create`  → `push_block` for a new preview-only block;
//       - unclaimed linked block → unlink (`include_in_preview = false`);
//       - unclaimed preview-only → `finish_close_file`.
//   * The legacy `reconcile_source_into_doc` has been DELETED — its behavior is
//     fully reproduced above. `file_changed_vs_disk` + `disk_content_cache`
//     were also deleted (superseded by `slot_changed_vs_disk` / `slot_file_status`).
//
// READ PATH (Phase 5) is now flipped: `build_doc` sources content/role/path/
// lang/section_kind from the `SlotModel` (the canonical source of truth) rather
// than re-reading each `FileBlock.editor`. `self.files` still supplies document
// *order*, `turn` grouping, `include_in_preview` / `file_kind` filters, and the
// role-default fallback. The renderers (Blocks/Text/ChatML/Stat) therefore
// consume slot state directly; the per-frame full re-mirror is gone from the
// hot path.
//
// LEGACY REMOVALS (Phase 5):
//   * `unlink_removed_fences` DELETED — superseded by inline slot-aware unlink
//     at the empty-buffer live path (`live_sync_exact_preview`) and the
//     deferred unlink now delegates to `live_sync_exact_preview`.
//   * `services::preview::{role_markdown_to_doc, doc_to_role_markdown,
//     doc_to_combined_text}` DELETED. Their behavior is preserved locally:
//       - `parse_role_markdown_to_doc` (this file) backs the slot write
//         classifier (`live_sync_slots_from_preview` + `reconcile_preview_blocks`);
//       - `render_role_markdown` / `render_combined_text` (this file) render
//         the Text / Blocks previews from the slot-sourced `PreviewDoc`.
//     `doc_to_chat` and `reconcile_preview_blocks` remain in `services::preview`.
//
// The per-frame full re-mirror `sync_slots_from_files` is guarded by
// `slot_mirror_dirty` + `slot_file_order_changed`; `setup_slot_subscription`
// wires the `SlotEvent` bus and `notify_slot` repaints only the affected card.
// =============================================================================

/// Debounce interval for async Stat token count. Later edits cancel in-flight tokenizer runs.
const CHATML_RENDER_DEBOUNCE_MS: u64 = 200;

/// Throttle for the heavy live keystroke sync (editor↔ChatML). A held key can
/// fire `InputEvent::Change` far faster than one sync per frame can keep up
/// without blocking input; coalescing to this interval keeps the focused Input
/// rendering keystrokes while the other editors stay live.
const LIVE_SYNC_INTERVAL_MS: u64 = 80;

impl EditorApp {
	// Prefer live-edited params block over persisted `llama_params`.
	pub(crate) fn resolve_llama_params(&self, cx: &mut Context<Self>) -> LlamaParams {
		if let Some(file) = self.files.iter().find(|f| f.file_kind == FileKind::LlamaParams) {
			let val = file.editor.read(cx).value().to_string();
			toml::from_str::<LlamaParams>(&val).unwrap_or_else(|_| self.llama_params.clone())
		} else {
			self.llama_params.clone()
		}
	}

	/// Bump the canonical-document revision. Called when `build_doc` inputs change.
	pub(crate) fn invalidate_doc(&self) {
		self.doc_revision.set(self.doc_revision.get().wrapping_add(1));
	}

	/// Return the cached `PreviewDoc`, rebuilding only when `doc_revision` changed.
	pub(crate) fn get_preview_doc(&self, cx: &mut Context<Self>) -> Ref<'_, PreviewDoc> {
		let rev = self.doc_revision.get();
		if self.preview_doc_cache.borrow().is_none() || self.preview_doc_rev.get() != rev {
			let doc = self.build_doc(cx);
			*self.preview_doc_cache.borrow_mut() = Some(doc);
			self.preview_doc_rev.set(rev);
		}
		Ref::map(self.preview_doc_cache.borrow(), |o| o.as_ref().unwrap())
	}

	/// Build the canonical `PreviewDoc` that the renderers (Text/Blocks/ChatML/
	/// Stat) consume. The `SlotModel` is now the source of truth for the *hot*
	/// fields — content, role, path, lang, section_kind, status — so an edit
	/// that flows through a scoped `SlotModel` op (keystroke, LLM stream) shows
	/// up here without re-reading every `FileBlock.editor` (the old 1000 cps
	/// bottleneck). `self.files` still supplies the document *order*, the
	/// `turn` grouping, the `include_in_preview` / `file_kind` filters, and the
	/// role-default fallback; each file maps to its slot via `self.slot_ids`.
	pub(crate) fn build_doc(&self, cx: &mut Context<Self>) -> PreviewDoc {
		let model = self.slot_model.borrow();
		let ids = self.slot_ids.borrow();
		// Path order used to derive relative vs full `rel_path`. Slots hold the
		// full `PathBuf`; the same `find_common_parent` is computed from them.
		let mut paths: Vec<PathBuf> = Vec::new();
		for id in model.ids() {
			if let Some(p) = model.path(id) {
				paths.push(p);
			}
		}
		let common_parent = if !paths.is_empty() {
			Some(find_common_parent(&paths))
		} else {
			None
		};
		let explorer_roots: Vec<PathBuf> = self.tree.iter().map(|n| n.path.clone()).collect();

		let mut blocks = Vec::new();
		for file in &self.files {
			if !file.include_in_preview {
				continue;
			}
			if matches!(
				file.file_kind,
				FileKind::Image
					| FileKind::LlamaParams
					| FileKind::LlamaThink
					| FileKind::LlamaMeta
			) {
				continue;
			}

			// Resolve the backing slot. When present, the slot is canonical.
			let sid = ids.get(&file.id).copied();

			let rel_path = if let Some(p) = &file.path {
				let in_explorer = explorer_roots.iter().any(|r| p.starts_with(r));
				if in_explorer {
					if let Some(common) = &common_parent {
						p.strip_prefix(common)
							.unwrap_or(p)
							.to_string_lossy()
							.to_string()
					} else {
						p.file_name()
							.map(|n| n.to_string_lossy().to_string())
							.unwrap_or_else(|| file.label.to_string())
					}
				} else {
					p.to_string_lossy().to_string()
				}
			} else {
				String::new()
			};

			// Content: read from the slot (canonical) when it exists; the slot
			// mirrors `FileBlock.editor` via the guarded mirror, so this is
			// byte-identical to the old read except it is not re-parsed per file.
			let content = match sid {
				Some(s) => model.content(s).unwrap_or_else(|| {
					if file.view_mode == FileViewMode::Signatures {
						file.signature_editor.read(cx).value().to_string()
					} else {
						file.editor.read(cx).value().to_string()
					}
				}),
				None => {
					if file.view_mode == FileViewMode::Signatures {
						file.signature_editor.read(cx).value().to_string()
					} else {
						file.editor.read(cx).value().to_string()
					}
				}
			};

			let section_kind = match sid {
				Some(s) => model
					.section_kind(s)
					.unwrap_or(crate::types::SectionKind::Code),
				None => file.section_kind,
			};

			let role = match sid {
				Some(s) => model
					.role(s)
					.flatten()
					.or_else(|| self.message_roles.get(&file.id).copied())
					.or({
						if file.file_kind == FileKind::LlamaAnswer {
							Some(Role::Assistant)
						} else {
							None
						}
					}),
				None => self.message_roles.get(&file.id).copied().or({
					if file.file_kind == FileKind::LlamaAnswer {
						Some(Role::Assistant)
					} else {
						None
					}
				}),
			};

			let ext = file
				.path
				.as_ref()
				.and_then(|p| p.extension())
				.and_then(|e| e.to_str())
				.unwrap_or("")
				.to_lowercase();

			let lang = match sid {
				Some(s) => model.lang(s),
				None => lang_for_ext(ext.as_str()).to_string(),
			};

			let effective_section = if section_kind == crate::types::SectionKind::Loose {
				crate::types::SectionKind::Loose
			} else if file.include_raw {
				crate::types::SectionKind::Raw
			} else {
				crate::types::SectionKind::Code
			};

			blocks.push(crate::types::DocBlock {
				id: file.id,
				rel_path: if effective_section == crate::types::SectionKind::Loose {
					String::new()
				} else {
					rel_path
				},
				lang,
				content,
				role,
				section_kind: effective_section,
				turn: file.turn,
			});
		}

		let mentioned: Vec<String> = blocks
			.iter()
			.filter(|b| {
				b.section_kind == crate::types::SectionKind::Code && !b.rel_path.is_empty()
			})
			.map(|b| b.rel_path.clone())
			.collect();
		let ascii_tree = self.generate_ascii_tree(&mentioned);

		PreviewDoc { ascii_tree, blocks }
	}

	/// Slot architecture (Phase 1→4 read path): mirror the current `self.files`
	/// into the `SlotModel` so the preview renderers can consume typed slots
	/// instead of re-parsing a single markdown buffer. Each `FileBlock` keeps a
	/// stable `SlotId` in `self.slot_ids`; content/role/path/status changes are
	/// pushed into the existing slot rather than recreated, so slot revisions
	/// and the event bus stay meaningful.
	///
	/// Once Phase 4 flips the write path this is no longer called on every frame
	/// (see `refresh_active_preview` / `slot_mirror_dirty`); it runs only when
	/// something *outside* the slot model changes the canonical file set — a
	/// structural edit (add/remove/reorder a file), a save, an external disk
	/// change, etc. Interactive edits now go straight through `SlotModel` ops,
	/// so the per-frame full re-mirror that was the 1000 cps bottleneck is gone.
	pub(crate) fn sync_slots_from_files(&self, cx: &mut Context<Self>) {
		// Phase 4 guard: skip the full re-mirror unless something marked the
		// mirror stale. Edits flow through slot ops, so a hot stream or a burst
		// of keystrokes never re-mirrors every file on every frame.
		if !self.slot_mirror_dirty.get() {
			return;
		}
		let mut model = self.slot_model.borrow_mut();
		let mut ids = self.slot_ids.borrow_mut();
		// Drop slots whose file no longer exists.
		let live: std::collections::HashSet<EntityId> =
			self.files.iter().map(|f| f.id).collect();
		let stale: Vec<SlotId> = ids
			.iter()
			.filter(|(eid, _)| !live.contains(eid))
			.map(|(_, sid)| *sid)
			.collect();
		for sid in stale {
			model.remove(sid);
		}
		ids.retain(|eid, _| live.contains(eid));

		for (idx, file) in self.files.iter().enumerate() {
			let content = if file.view_mode == FileViewMode::Signatures {
				file.signature_editor.read(cx).value().to_string()
			} else {
				file.editor.read(cx).value().to_string()
			};
			let role = self.message_roles.get(&file.id).copied().or(
				if file.file_kind == FileKind::LlamaAnswer {
					Some(Role::Assistant)
				} else {
					None
				},
			);
			let status = if file.is_dirty {
				crate::sync_doc::slot::FileStatus::Unsaved
			} else {
				crate::sync_doc::slot::FileStatus::Saved
			};

			let ext = file
				.path
				.as_ref()
				.and_then(|p| p.extension())
				.and_then(|e| e.to_str())
				.unwrap_or("")
				.to_lowercase();
			let lang = lang_for_ext(ext.as_str()).to_string();
			let effective_section = if file.section_kind == crate::types::SectionKind::Loose {
				crate::types::SectionKind::Loose
			} else if file.include_raw {
				crate::types::SectionKind::Raw
			} else {
				crate::types::SectionKind::Code
			};

		if let Some(&sid) = ids.get(&file.id) {
			// Update the existing slot through the model's own methods, which
			// re-borrow internally and keep slot revisions / events correct.
			if !model.content_eq(sid, &content) {
				model.set_content(sid, &content);
			}
			model.set_role(sid, role);
			model.set_path(sid, file.path.clone());
			model.set_status(sid, status);
			model.set_include_in_preview(sid, file.include_in_preview);
			model.set_include_raw(sid, file.include_raw);
			model.set_order(sid, idx);
			model.set_lang(sid, &lang);
			model.set_section_kind(sid, effective_section);
			model.set_markdown_rel_path(sid, file.markdown_rel_path.clone());
			model.set_file_kind(sid, file.file_kind);
		} else {
			let sid = model.push_file(
				file.path.clone(),
				&lang,
				&content,
				file.file_kind,
				file.markdown_rel_path.clone(),
				effective_section,
			);
			model.set_include_in_preview(sid, file.include_in_preview);
			model.set_include_raw(sid, file.include_raw);
			model.set_order(sid, idx);
			model.set_status(sid, status);
			ids.insert(file.id, sid);
		}
		}
		// The mirror now reflects `self.files`; clear the stale flag so the next
		// call is a cheap no-op until something marks it dirty again.
		self.slot_mirror_dirty.set(false);
	}

	/// Phase 4: repaint only the card backing `sid`. Call this from any slot
	/// mutation site that has a `cx`; the slot event bus routes here so a scoped
	/// change (stream append, interactive edit, role change, reorder) repaints
	/// one card instead of every card via a global `cx.notify()`.
	pub(crate) fn notify_slot(&self, sid: SlotId, cx: &mut Context<Self>) {
		if let Some(eid) = self.entity_for_slot(sid) {
			self.notify_card(eid, cx);
		}
	}

	/// Phase 4: install the [`SlotModel`] subscriber that keeps a handle on the
	/// [`SlotEvent`] back to the `EntityId` of the `FileBlock` it mirrors and
	/// repaints only that card (via `notify_card`). This replaces the global
	/// `cx.notify()` that previously repainted every card on any change, keeping
	/// the per-card notification discipline the slot architecture relies on.
	///
	/// The subscription is set up here — not in the constructor — because the
	/// `EditorApp` entity must already exist for `cx.entity()` to be captured.
	/// Phase 4: install the [`SlotModel`] subscriber that keeps a handle on the
	/// `EditorApp` entity. The model itself is `gpui`-free and cannot repaint a
	/// card; instead, every slot mutation site (LLM streaming, interactive
	/// edits, structural mirror) routes a scoped `notify_card` for the affected
	/// `FileBlock` directly from the context it already owns. This subscription
	/// wires the entity into the model so the call sites can recover it and so
	/// the plumbing exists for future event-driven routing, while preserving the
	/// per-card notification discipline and frame-coalescing.
	///
	/// The subscription is set up here — not in the constructor — because the
	/// `EditorApp` entity must already exist for `cx.entity()` to be captured.
	pub(crate) fn setup_slot_subscription(&mut self, cx: &mut Context<Self>) {
		let view: Entity<EditorApp> = cx.entity().clone();
		let handle = self.slot_model.borrow_mut().subscribe(Box::new(move |_ev: &SlotEvent| {
			// No-op body: the actual scoped card repaint is performed by the
			// mutation call sites that own a `cx`. We only keep the entity alive
			// here so the model's event bus is connected to the app.
			let _ = view.entity_id();
		}));
		self.slot_subscription = Some(handle);
	}

	/// Phase 4: cheap structural-drift check. Returns true when the ordered set
	/// of `FileBlock`s that back slots no longer matches the `SlotModel`'s
	/// ordered ids — i.e. a file was added, removed, reordered, or re-linked.
	/// Used by `refresh_active_preview` to decide whether the (relatively
	/// expensive) `sync_slots_from_files` re-mirror must run this frame; when
	/// the file set is stable (streaming, typing) it returns false and the
	/// per-frame re-mirror is skipped.
	fn slot_file_order_changed(&self) -> bool {
		let model = self.slot_model.borrow();
		let ids = self.slot_ids.borrow();
		// Count of live files that currently back a slot.
		let live: usize = self.files.iter().filter(|f| ids.contains_key(&f.id)).count();
		if live != model.len() {
			return true;
		}
		// Order/identity check along the document order.
		let ordered = model.ordered_ids();
		let mut oi = 0usize;
		for f in &self.files {
			let sid = match ids.get(&f.id) {
				Some(s) => *s,
				None => continue,
			};
			// Skip slots that aren't file-backed in the model's order scan is
			// handled by the len guard above; here we verify identity in order.
			if oi < ordered.len() && ordered[oi].1 == sid {
				oi += 1;
			} else {
				return true;
			}
		}
		false
	}

	/// Slot architecture (Phase 1): return the ordered slot ids that should
	/// appear in the Blocks / code-like preview — file and chat slots that are
	/// included in the document, in document order. This is the slot-model
	/// equivalent of iterating `PreviewDoc::blocks` filtered to code-like kinds.
	pub(crate) fn slot_preview_ids(&self, cx: &mut Context<Self>) -> Vec<SlotId> {
		self.sync_slots_from_files(cx);
		let model = self.slot_model.borrow();
		let mut out: Vec<(usize, SlotId)> = model
			.ordered_ids()
			.into_iter()
			.filter_map(|(o, id)| {
				let slot = model.get(id)?;
				if slot.is_code_like() && slot.include_in_preview() {
					Some((o, id))
				} else {
					None
				}
			})
			.collect();
		out.sort_by_key(|(o, _)| *o);
		out.into_iter().map(|(_, id)| id).collect()
	}

	/// Slot architecture (Phase 3): append streamed text directly to the slot
	/// backing `file_id`, bypassing the full document re-mirror. The editor still
	/// receives the delta via `append_stream_text`; this keeps the SlotModel in
	/// sync with only an `O(log N)` rope op on that one slot, so a 1000 cps
	/// stream never triggers full-document reconciliation.
	pub(crate) fn stream_to_slot(&self, file_id: EntityId, delta: &str, cx: &mut Context<Self>) {
		let sid = self.slot_ids.borrow().get(&file_id).copied();
		if let Some(sid) = sid {
			self.slot_model.borrow_mut().append(sid, delta);
			// Phase 4: scoped repaint of only the streamed card, replacing the
			// broad `cx.notify()` that previously repainted every card per token.
			self.notify_slot(sid, cx);
		}
	}

	/// Slot architecture (Phase 1): map a `SlotId` back to the `EntityId` of the
	/// `FileBlock` it was mirrored from, so the existing card renderer can draw
	/// it unchanged. Returns `None` for slots without a backing file (e.g. chat
	/// prose slots created in later phases).
	pub(crate) fn entity_for_slot(&self, sid: SlotId) -> Option<EntityId> {
		let ids = self.slot_ids.borrow();
		ids.iter()
			.find(|(_, v)| **v == sid)
			.map(|(eid, _)| *eid)
	}

	/// Match file ids to an opening fence: check `path=` info-string first (legacy),
	/// then path line before fence (Format A), then positional fallback for path-less.
	fn fence_file_ids(
		text: &str,
		i: usize,
		path: Option<&String>,
		code: &[(String, EntityId)],
		plain_idx: &mut usize,
	) -> Vec<EntityId> {
		// 1. Explicit `path=` info-string (legacy / pasted buffers).
		let mut ids: Vec<EntityId> = path
			.map(|p| code.iter().filter(|(rp, _)| rp == p).map(|(_, id)| *id).collect())
			.unwrap_or_default();
		// 2. Path line immediately preceding the fence (canonical Format A).
		if ids.is_empty() {
			if let Some(prev) = i.checked_sub(1).and_then(|j| text.lines().nth(j)) {
				let prev = prev.trim();
				if looks_like_path(prev) {
					ids = code
						.iter()
						.filter(|(rp, _)| rp == prev)
						.map(|(_, id)| *id)
						.collect();
				}
			}
		}
		// 3. Positional fallback for path-less fences (rel_path empty).
		if ids.is_empty() {
			if let Some(id) = code
				.iter()
				.enumerate()
				.filter(|(_, (rp, _))| rp.is_empty())
				.nth(*plain_idx)
				.map(|(_, (_, id))| *id)
			{
				*plain_idx += 1;
				ids = vec![id];
			}
		}
		ids
	}

	pub(crate) fn preview_fence_file_ids(
		&self,
		cx: &mut Context<Self>,
	) -> Vec<(usize, Vec<EntityId>)> {
		let text = self.preview_editor.read(cx).value().to_string();
		let doc = self.get_preview_doc(cx);
		// Code blocks with (rel_path, id).
		let code: Vec<(String, EntityId)> = doc
			.blocks
			.iter()
			.filter(|b| b.section_kind == crate::types::SectionKind::Code)
			.map(|b| (b.rel_path.clone(), b.id))
			.collect();

		let mut out: Vec<(usize, Vec<EntityId>)> = Vec::new();
		let mut plain_idx = 0usize;
		let mut in_turns = false;
		// Track fenced state to avoid false positives from inline ```.
		let mut in_fence = false;
		for (i, line) in text.lines().enumerate() {
			// Ignore everything up to the first `# @role` heading (the
			// preamble, which holds the ```tree fence and loose text).
			if parse_role_heading(line).is_some() {
				in_turns = true;
				continue;
			}
			if !in_turns {
				continue;
			}
			if !is_fence_line(line) {
				continue;
			}
			// A fence toggles fenced state; only the *opening* fence of a
			// code block is a real toolbox anchor.
			if in_fence {
				in_fence = false;
				continue;
			}
			in_fence = true;
			let info = line.trim_start().trim_start_matches('`').trim();
			let fi = parse_fence_info(info);
			let ids = Self::fence_file_ids(&text, i, fi.path.as_ref(), &code, &mut plain_idx);
			out.push((i, ids));
		}
		out
	}

	/// Anchor toolboxes to `# @role` headings (one per turn). The role belongs to the heading,
	/// so turn-level actions live here; per-file actions stay on the fence toolbox.
	/// Returns `(line_index_of_heading, file_ids_in_that_turn)` in buffer order.
	pub(crate) fn preview_role_heading_file_ids(
		&self,
		cx: &mut Context<Self>,
	) -> Vec<(usize, Vec<EntityId>)> {
		let text = self.preview_editor.read(cx).value().to_string();
		let doc = self.get_preview_doc(cx);
		// Code blocks in buffer order, each with its rel_path + id.
		let code: Vec<(String, EntityId)> = doc
			.blocks
			.iter()
			.filter(|b| b.section_kind == crate::types::SectionKind::Code)
			.map(|b| (b.rel_path.clone(), b.id))
			.collect();

		let mut out: Vec<(usize, Vec<EntityId>)> = Vec::new();
		let mut in_turns = false;
		// Track fenced state so a ``` line *inside* a block's content (or the
		// closing ``` of a block) is not mistaken for a new code fence —
		// matching `parse_chat_doc`'s behavior.
		let mut in_fence = false;
		let mut plain_idx = 0usize;
		let mut cur_ids: Vec<EntityId> = Vec::new();
		let mut cur_heading: Option<usize> = None;

		macro_rules! close_turn {
			() => {{
				if let Some(h) = cur_heading.take() {
					if !cur_ids.is_empty() {
						out.push((h, std::mem::take(&mut cur_ids)));
					}
				}
			}};
		}

		for (i, line) in text.lines().enumerate() {
			if parse_role_heading(line).is_some() {
				close_turn!();
				in_turns = true;
				in_fence = false;
				cur_heading = Some(i);
				continue;
			}
			if !in_turns {
				continue;
			}
			if !is_fence_line(line) {
				continue;
			}
			// A fence toggles fenced state; only the *opening* fence of a code
			// block contributes a file to this turn.
			if in_fence {
				in_fence = false;
				continue;
			}
			in_fence = true;
			let info = line.trim_start().trim_start_matches('`').trim();
			let fi = parse_fence_info(info);
			let ids = Self::fence_file_ids(&text, i, fi.path.as_ref(), &code, &mut plain_idx);
			cur_ids.extend(ids);
		}
		close_turn!();
		out
	}

	/// Ordered turn groups in buffer order. Groups from `self.files` (not re-parsed) so move-up/down reordering stays correct when blocks are excluded.
	pub(crate) fn turn_groups(&self) -> Vec<Vec<EntityId>> {
		let merge = self.merge_sequential_roles;
		let mut groups: Vec<Vec<EntityId>> = Vec::new();
		// Map turn id to group index so loose text + code block stay in one message.
		let mut turn_to_group: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
		let mut cur_role: Option<Role> = None;
		for f in &self.files {
			if matches!(
				f.file_kind,
				FileKind::Image
					| FileKind::LlamaParams
					| FileKind::LlamaThink
					| FileKind::LlamaMeta
			) {
				continue;
			}
			if !f.include_in_preview {
				continue;
			}
			let role = self
				.message_roles
				.get(&f.id)
				.copied()
				.or(if f.file_kind == FileKind::LlamaAnswer {
					Some(Role::Assistant)
				} else {
					None
				})
				.unwrap_or(Role::User);
			match f.turn {
				Some(t) => {
					let idx = if let Some(&i) = turn_to_group.get(&t) {
						i
					} else {
						let i = groups.len();
						turn_to_group.insert(t, i);
						groups.push(vec![f.id]);
						cur_role = Some(role);
						i
					};
					// A turn id opened earlier (and now sitting elsewhere in
					// file order) collects this file into the same group.
					if idx < groups.len() - 1 {
						groups[idx].push(f.id);
					}
				}
				None => {
					let start_new = match cur_role {
						None => true,
						Some(r) => !merge || r != role,
					};
					if start_new {
						groups.push(vec![f.id]);
						cur_role = Some(role);
					} else {
						groups.last_mut().unwrap().push(f.id);
					}
				}
			}
		}
		groups
	}

	/// Anchor ChatML-preview toolboxes to `<|im_start|>` tags (one per message turn).
	/// Derived system message is skipped when present.
	pub(crate) fn exact_preview_turn_file_ids(
		&self,
		cx: &mut Context<Self>,
	) -> Vec<(usize, Vec<EntityId>)> {
		let text = self.exact_preview.clone();
		let doc = self.get_preview_doc(cx);

		// Block groups in the same order `doc_to_chat` emits them (system excluded).
		let turns: Vec<(Role, Vec<EntityId>, String)> =
			group_chat_blocks(&doc, self.merge_sequential_roles);

		// Derived system message is skipped when present; real System blocks are never skipped.
		let params = self.resolve_llama_params(cx);
		let mut has_derived_system = false;
		if params.system_prompt.as_ref().map_or(false, |p| !p.trim().is_empty()) {
			has_derived_system = true;
		}
		if !has_derived_system {
			if let Some(tree) = &doc.ascii_tree {
				if !tree.trim().is_empty() {
					has_derived_system = true;
				}
			}
		}

		// Find line indices of <|im_start|><|im_end|> tags in the ChatML text
		let mut out: Vec<(usize, Vec<EntityId>)> = Vec::new();
		let mut turn_idx = 0usize;
		let mut skipped_derived_system = false;
		for (i, line) in text.lines().enumerate() {
			if line.starts_with("<|im_start|>") {
				// Skip the single derived system message, but only when it is
				// actually present; a real `System` block is never skipped.
				if has_derived_system && !skipped_derived_system
					&& line.starts_with("<|im_start|>system")
				{
					skipped_derived_system = true;
					continue;
				}
				if turn_idx < turns.len() {
					out.push((i, turns[turn_idx].1.clone()));
					turn_idx += 1;
				}
			}
		}

		out
	}

	/// Slot architecture (Phase 5): the canonical file-status source. Returns
	/// the `FileSlot`'s `FileStatus` for the file backing `file_id`, or `None`
	/// when the file has no slot yet. `Unsaved` = edited in-memory; `Diverged` =
	/// disk changed underneath; `Saved` = in sync. This replaces scattering the
	/// dirty flag, the `disk_content_cache` probe, and the `is_dirty` field.
	pub(crate) fn slot_file_status(&self, file_id: EntityId) -> Option<crate::sync_doc::slot::FileStatus> {
		let sid = self.slot_ids.borrow().get(&file_id).copied()?;
		self.slot_model.borrow().status(sid)
	}

	/// Slot architecture (Phase 5): a file is "changed" when its slot is not
	/// `Saved` (covers both in-memory edits and external divergence). This is
	/// the slot-native equivalent of the removed `file_changed_vs_disk` and is
	/// what the ChatML preview's "● changed" marker now reads. Returns `None`
	/// only when the file has no slot yet (should not happen after the initial
	/// mirror); callers treat `None` as "not changed".
	pub(crate) fn slot_changed_vs_disk(&self, file_id: EntityId) -> Option<bool> {
		match self.slot_file_status(file_id) {
			Some(crate::sync_doc::slot::FileStatus::Saved) => Some(false),
			Some(_) => Some(true),
			None => None,
		}
	}

	pub(crate) fn build_chat(&self, cx: &mut Context<Self>) -> Chat {
		let params = self.resolve_llama_params(cx);
		doc_to_chat(&self.get_preview_doc(cx), &params, self.merge_sequential_roles)
	}

	/// Human-readable view of messages to be sent.
	#[allow(dead_code)]
	pub(crate) fn preview_text(&self, cx: &mut Context<Self>) -> String {
		let chat = self.build_chat(cx);
		let mut out = String::new();
		for m in &chat.messages {
			out.push_str(&format!("[{}]\n", m.role.as_str().to_uppercase()));
			out.push_str(&m.content);
			if !m.content.ends_with('\n') {
				out.push('\n');
			}
			out.push('\n');
		}
		out.trim_end().to_string()
	}

	/// Cycle a block's chat role in the message layer (none → system → user → assistant → tool → none).
	pub(crate) fn cycle_role(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
		let current = self.message_roles.get(&id).copied();
		let next = match current {
			None => Some(Role::System),
			Some(Role::System) => Some(Role::User),
			Some(Role::User) => Some(Role::Assistant),
			Some(Role::Assistant) => Some(Role::Tool),
			Some(Role::Tool) => None,
		};
		match next {
			Some(role) => {
				self.message_roles.insert(id, role);
			}
			None => {
				self.message_roles.remove(&id);
			}
		}
		// Role change rewrites the heading, so regenerate buffer from canonical doc.
		self.invalidate_doc();
		self.refresh_active_preview(window, cx);
		cx.notify();
	}

	/// Cycle the chat role for every block in a `# @role` turn.
	pub(crate) fn cycle_turn_role(
		&mut self,
		ids: Vec<EntityId>,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		if ids.is_empty() {
			return;
		}
		let current = self.message_roles.get(&ids[0]).copied();
		let next = match current {
			None => Some(Role::System),
			Some(Role::System) => Some(Role::User),
			Some(Role::User) => Some(Role::Assistant),
			Some(Role::Assistant) => Some(Role::Tool),
			Some(Role::Tool) => None,
		};
		for id in &ids {
			match next {
				Some(role) => {
					self.message_roles.insert(*id, role);
				}
				None => {
					self.message_roles.remove(id);
				}
			}
		}
		self.invalidate_doc();
		self.refresh_active_preview(window, cx);
		cx.notify();
	}

	/// Toggle whether a `# @role` turn is embedded in the preview.
	pub(crate) fn toggle_include_turn(
		&mut self,
		ids: Vec<EntityId>,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		if ids.is_empty() {
			return;
		}
		let all_included = ids.iter().all(|id| {
			self.files
				.iter()
				.find(|f| f.id == *id)
				.map(|f| f.include_in_preview)
				.unwrap_or(true)
		});
		let new_state = !all_included;
		for id in &ids {
			if let Some(f) = self.files.iter_mut().find(|f| f.id == *id) {
				f.include_in_preview = new_state;
			}
		}
		self.invalidate_doc();
		self.refresh_active_preview(window, cx);
		for id in &ids {
			self.notify_card(*id, cx);
		}
		cx.notify();
	}

	/// Move a `# @role` turn one step up.
	pub(crate) fn move_turn_up(&mut self, first_id: EntityId, cx: &mut Context<Self>) {
		self.move_turn(first_id, true, cx);
	}

	/// Move a `# @role` turn one step down (towards the bottom of the buffer).
	pub(crate) fn move_turn_down(&mut self, first_id: EntityId, cx: &mut Context<Self>) {
		self.move_turn(first_id, false, cx);
	}

	/// Move a turn past its neighbour. Excluded/internal blocks are preserved in place.
	fn move_turn(&mut self, first_id: EntityId, up: bool, cx: &mut Context<Self>) {
		let groups = self.turn_groups();
		let gi = match groups.iter().position(|g| g.contains(&first_id)) {
			Some(i) => i,
			None => return,
		};
		let (moving_idx, target_idx) = if up {
			if gi == 0 {
				return;
			}
			(gi, gi - 1)
		} else {
			if gi + 1 >= groups.len() {
				return;
			}
			(gi, gi + 1)
		};
		let moving: Vec<EntityId> = groups[moving_idx].clone();
		let target: Vec<EntityId> = groups[target_idx].clone();

		// Pull the moving blocks out, preserving their order.
		let moving_set: std::collections::HashSet<EntityId> = moving.iter().copied().collect();
		let mut extracted: Vec<crate::types::FileBlock> = Vec::with_capacity(moving.len());
		let mut rest: Vec<crate::types::FileBlock> = Vec::with_capacity(self.files.len());
		for f in std::mem::take(&mut self.files) {
			if moving_set.contains(&f.id) {
				extracted.push(f);
			} else {
				rest.push(f);
			}
		}
		// Insertion point: before target (up) or after target's last block (down).
		let insert_at = if up {
			rest
				.iter()
				.position(|f| target.contains(&f.id))
				.unwrap_or(rest.len())
		} else {
			rest
				.iter()
				.rposition(|f| target.contains(&f.id))
				.map(|i| i + 1)
				.unwrap_or(rest.len())
		};
		rest.splice(insert_at..insert_at, extracted);
		self.files = rest;

		self.invalidate_doc();
		self.remeasure_lists();
		cx.notify();
	}

	/// Toggle whether consecutive same-role messages are merged.
	pub(crate) fn toggle_merge_sequential(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		self.merge_sequential_roles = !self.merge_sequential_roles;
		// Regenerate derived representations.
		self.invalidate_doc();
		self.refresh_active_preview(window, cx);
		cx.notify();
	}

	/// Signature of ChatML render (model path + role/content of every message).
	/// Memoized by `doc_revision` + model path so the message body is formatted once.
	pub(crate) fn chatml_signature(&self, cx: &mut Context<Self>) -> String {
		let params = self.resolve_llama_params(cx);
		let rev = self.doc_revision.get();
		if let Some((cached_rev, cached_model, cached_sig, _)) = self.chatml_sig_cache.borrow().as_ref() {
			if *cached_rev == rev && *cached_model == params.model_path {
				return cached_sig.clone();
			}
		}
		let chat = self.build_chat(cx);
		let body: String = chat
			.messages
			.iter()
			.map(|m| format!("{}:{}", m.role.as_str(), m.content))
			.collect::<Vec<_>>()
			.join("\n");
		let sig = format!("{}\n{}", params.model_path, body);
		// Keep the built `Chat` too so `render_exact_preview` can reuse it
		// instead of calling `build_chat` again for the same revision.
		*self.chatml_sig_cache.borrow_mut() = Some((rev, params.model_path, sig.clone(), chat));
		sig
	}

	/// Return cached `Chat`, building once if needed (avoids second `build_chat` call).
	pub(crate) fn chatml_chat(&self, cx: &mut Context<Self>) -> Chat {
		self.chatml_signature(cx);
		self.chatml_sig_cache.borrow().as_ref().unwrap().3.clone()
	}

	/// Refresh all preview modes when the canonical `PreviewDoc` or params change.
	/// NEW: we no longer push file changes into preview InputStates when they are
	/// inactive (divs). We only ensure the cached role-markdown and exact_preview
	/// are up to date and notify, so the inactive divs re-render cheaply.
	pub(crate) fn refresh_active_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		if self.is_menu_active() {
			return;
		}
		// Slot architecture (Phase 4): keep the SlotModel mirrored from the
		// canonical file set so the preview renderers can read typed slots. This
		// is now a *guarded* mirror: it only re-runs when something actually
		// changed the file set or its order (add/remove/reorder/relink), not on
		// every call. During LLM streaming or a burst of keystrokes the file set
		// is stable, so the per-frame full re-mirror that was the 1000 cps
		// bottleneck becomes a cheap no-op and edits flow through scoped slot
		// writes instead.
		if self.slot_mirror_dirty.get() || self.slot_file_order_changed() {
			self.sync_slots_from_files(cx);
		}
		// If the active source is a preview, fold its edits back first.
		if self.preview_text_edited.get() && self.preview_focused.get() && self.preview_mode == PreviewMode::Text {
			self.parse_preview_text_back(window, cx);
		}
		if self.chatml_text_edited.get() && self.chatml_focused.get() && self.preview_mode == PreviewMode::ChatML {
			self.parse_chatml_text_back(window, cx);
		}
		// Invalidate role cache so next build_preview_markdown rebuilds
		// from the fresh doc (doc_revision already bumped by callers).
		self.preview_role_cache.borrow_mut().take();
		self.ensure_preview_role_cache(cx);
		self.ensure_exact_preview(window, cx);
		self.refresh_stat_tokens_if_active(window, cx);
		cx.notify();
	}

	/// Ensure `exact_preview` reflects the current document (sync from cached template,
	/// async fallback when no cache). This is the source of truth for ChatML and Stat views.
	/// Safe to call from render or mutation sites.
	pub(crate) fn ensure_exact_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let sig = self.chatml_signature(cx);
		if sig == self.exact_preview_sig {
			return; // already reflects the current document
		}
		let params = self.resolve_llama_params(cx);
		let chat = self.chatml_chat(cx);
		if let Some(text) = render_chat_preview_cached(&chat, &params) {
			let changed = self.exact_preview != text;
			self.exact_preview = text;
			self.exact_preview_sig = sig;
			self.exact_preview_pending.clear();
			if changed {
				// The ChatML pane is a read-only derived view of
				// `exact_preview`; nothing to push into an editable input.
				self.sync_preview_editors(window, cx);
				// Stat's bytes/symbols/tokens derive from `exact_preview`.
				if self.preview_mode == PreviewMode::Stat {
					self.stat_tokens = None;
					self.stat_sig.clear();
					self.refresh_stat_tokens_if_active(window, cx);
				}
				cx.notify();
			}
			return;
		}
		// No usable cached template. If the model is already resident we can
		// render the exact template asynchronously (the normal path). Otherwise
		// there is nothing to render against and the pane would go blank — so
		// fall back to a readable role/content view that mirrors the other
		// previews (Text/Blocks) instead of staying empty. This is what makes a
		// pasted-markdown document visible in the ChatML pane even before a
		// model/template is available.
		if loaded_model_path().as_deref() == Some(params.model_path.as_str()) {
			if sig != self.exact_preview_pending {
				self.render_exact_preview(window, cx);
			}
		} else if self.exact_preview.is_empty() {
			let fallback = self.preview_text(cx);
			if !fallback.is_empty() {
				self.exact_preview = fallback;
				self.exact_preview_sig = sig.clone();
				self.exact_preview_pending.clear();
				self.sync_preview_editors(window, cx);
				if self.preview_mode == PreviewMode::Stat {
					self.stat_tokens = None;
					self.stat_sig.clear();
					self.refresh_stat_tokens_if_active(window, cx);
				}
				cx.notify();
			}
		}
	}

	/// Throttled live sync for a held-key burst. The per-keystroke live sync
	/// (`live_sync_exact_preview` / `live_sync_from_chatml`) reparses the whole
	/// preview buffer and rewrites every slot on each run; running it on every
	/// frame of a key-repeat burst blocks the main thread and starves input
	/// (only a few chars render, then it stalls until key-up, and the other
	/// editors don't catch up until then). Instead of `window.defer`-ing a full
	/// sync every frame, we coalesce to a single timer that runs the heavy sync
	/// at most ~10×/sec, so the focused Input keeps rendering keystrokes and the
	/// other file editors stay live without ever blocking a full frame.
	pub(crate) fn schedule_live_sync(
		&mut self,
		window: &mut Window,
		cx: &mut Context<Self>,
		from_chatml: bool,
	) {
		let gen = self.live_sync_gen.get().wrapping_add(1);
		self.live_sync_gen.set(gen);
		let view = cx.entity().clone();
		// Throttle interval: fast enough to feel live, slow enough that a key
		// burst (often dozens of repeats/frame) never queues more than one heavy
		// sync per interval.
		let interval = LIVE_SYNC_INTERVAL_MS;
		cx.spawn_in(window, async move |_this, cx| {
			cx.background_executor().timer(Duration::from_millis(interval)).await;
			let _ = cx.update(|window, cx| {
				let _ = view.update(cx, |this, cx| {
					// A newer keystroke re-armed the timer; let it win.
					if this.live_sync_gen.get() != gen {
						return;
					}
					if from_chatml {
						this.live_sync_from_chatml(window, cx);
					} else {
						this.live_sync_exact_preview(window, cx);
					}
				});
			});
		})
		.detach();
	}

	/// Debounced regenerate of the *derived* preview views (exact ChatML
	/// template render + stat tokens). Used by the live keystroke path so that
	/// a held key (which fires the live sync every frame) does not rebuild the
	/// whole ChatML document on every frame and starve input. Collapses a burst
	/// of calls into a single pass that runs only after typing settles.
	pub(crate) fn schedule_derived_refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let already = self.derived_preview_scheduled.replace(true);
		if !already {
			let view = cx.entity().clone();
			let gen = self.chatml_render_gen.get().wrapping_add(1);
			self.chatml_render_gen.set(gen);
			let debounce = CHATML_RENDER_DEBOUNCE_MS;
			cx.spawn_in(window, async move |_this, cx| {
				cx.background_executor()
					.timer(Duration::from_millis(debounce))
					.await;
				let _ = cx.update(|window, cx| {
					let _ = view.update(cx, |this, cx| {
						if !this.derived_preview_scheduled.get() {
							return;
						}
						this.derived_preview_scheduled.set(false);
						// A newer live sync started during the debounce window:
						// let it re-arm the timer instead of rendering stale text.
						if this.chatml_render_gen.get() != gen {
							return;
						}
						this.ensure_exact_preview(window, cx);
						this.refresh_stat_tokens_if_active(window, cx);
					});
				});
			})
			.detach();
		}
	}

	/// On-demand exact template render: loads the model, applies its embedded
	/// chat template, and shows the precise text sent to the model. No resident
	/// model; the GGUF is loaded only for this request. The signature of what
	/// was rendered is tracked so the pane can auto-refresh only on real change.
	///
	/// Each call bumps `chatml_render_gen`; the background result is applied
	/// only if it still matches the latest generation, so a newer render
	/// supersedes an older in-flight one instead of letting stale text land.
	pub(crate) fn render_exact_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let params = self.resolve_llama_params(cx);
		// Reuse the `Chat` already built (and cached) by `chatml_signature`
		// for this revision rather than formatting the message body a second
		// time here.
		let chat = self.chatml_chat(cx);
		let sig = self.chatml_signature(cx);
		self.exact_preview_pending = sig.clone();
		// Tag this render with the current generation so a newer render can
		// supersede it; stale results are dropped on arrival.
		let gen = self.chatml_render_gen.get().wrapping_add(1);
		self.chatml_render_gen.set(gen);
		let view = cx.entity().clone();
		let (tx, rx) = async_channel::unbounded();
		std::thread::spawn(move || {
			let rendered = render_chat_preview(&chat, &params)
				.unwrap_or_else(|e| format!("[Error rendering template: {e}]"));
			let _ = tx.send_blocking(rendered);
		});
		cx.spawn_in(window, async move |_this, cx| {
			while let Ok(text) = rx.recv().await {
				let _ = view.update(&mut cx.clone(), |this, cx| {
					// A newer render started while this one was in flight: drop it.
					if this.chatml_render_gen.get() != gen {
						return;
					}
					this.exact_preview = text;
					this.exact_preview_sig = sig.clone();
					this.exact_preview_pending.clear();
					cx.notify();
				});
				// Async path: re-sync ChatML pane separately (fresh window borrow).
				let _ = cx.update(|window, cx| {
					view.update(cx, |this, cx| {
						this.sync_preview_editors(window, cx);
						// A fresh ChatML render invalidates any prior token
						// count; recompute (only if the model is resident) so the
						// Stat view stays live with the new content.
						if this.preview_mode == PreviewMode::Stat {
							this.stat_tokens = None;
							this.stat_sig.clear();
							this.refresh_stat_tokens_if_active(window, cx);
						}
					});
				});
			}
		})
		.detach();
	}

// Statistics view (PreviewMode::Stat)
// Token count computed async; only auto-refreshed while model resident.

	/// Returns the exact rendered ChatML used for stats; empty before the first render.
	pub(crate) fn stat_chatml_text(&self) -> String {
		self.exact_preview.clone()
	}

	/// Re-count tokens for the current ChatML text off the main thread. A newer
	/// request (guarded by `stat_gen`) supersedes this one.
	pub(crate) fn compute_stat_tokens(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let params = self.resolve_llama_params(cx);
		let chat = self.chatml_chat(cx);
		let sig = self.exact_preview_sig.clone();
		// A token count with no ChatML text to count is meaningless.
		if sig.is_empty() {
			return;
		}
		let gen = self.stat_gen.get().wrapping_add(1);
		self.stat_gen.set(gen);
		self.stat_pending = sig.clone();
		let view = cx.entity().clone();
		// The heavy tokenizer / model load runs in a worker thread; the result
		// is sent back over a channel and applied on the app executor (mirroring
		// `render_exact_preview`).
		let (tx, rx) = async_channel::unbounded();
		std::thread::spawn(move || {
			let count = count_chat_tokens(&chat, &params).ok();
			let _ = tx.send_blocking(count);
		});
		cx.spawn_in(window, async move |_this, cx| {
			while let Ok(count) = rx.recv().await {
				let _ = view.update(&mut cx.clone(), |this, cx| {
					// A newer count started while this one was in flight: drop it.
					if this.stat_gen.get() != gen {
						return;
					}
					this.stat_tokens = count;
					this.stat_sig = sig.clone();
					this.stat_pending.clear();
					// Feed the Stat view's measured tokens/byte ratio + the
					// resident model's context into the global last-statistics
					// cache, so the open-file menu can still estimate token cost
					// after the model is unloaded (mirrors its own discipline).
					if let (Some(c), Some(t)) = (loaded_model_ctx(), count) {
						let text = this.stat_chatml_text();
						let bytes = text.len();
						let chars = text.chars().count();
						let model_path = this.resolve_llama_params(cx).model_path;
						// This is an explicit, on-demand measurement: force the
						// update so the Stat view always refreshes the cache.
						record_token_stats(c, t, bytes, chars, &model_path, true);
					}
					cx.notify();
				});
			}
		})
		.detach();
	}

	/// Auto re-count tokens after edit, but only when model is resident.
	pub(crate) fn refresh_stat_tokens_if_active(
		&mut self,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		if self.preview_mode != PreviewMode::Stat {
			return;
		}
		let params = self.resolve_llama_params(cx);
		if loaded_model_path().as_deref() != Some(params.model_path.as_str()) {
			return;
		}
		let sig = self.exact_preview_sig.clone();
		if sig.is_empty() || sig == self.stat_sig || sig == self.stat_pending {
			return;
		}
		let gen = self.stat_debounce_gen.get().wrapping_add(1);
		self.stat_debounce_gen.set(gen);
		let view = cx.entity().clone();
		let debounce = CHATML_RENDER_DEBOUNCE_MS;
		cx.spawn_in(window, async move |_this, cx| {
			cx.background_executor()
				.timer(Duration::from_millis(debounce))
				.await;
			let _ = cx.update(|window, cx| {
				let _ = view.update(cx, |this, cx| {
					if this.stat_debounce_gen.get() != gen {
						return;
					}
					this.compute_stat_tokens(window, cx);
				});
			});
		})
		.detach();
	}

	pub(crate) fn build_preview_string(&self, cx: &mut Context<Self>) -> String {
		self.ensure_preview_combined(cx);
		self.preview_combined_cache.borrow().as_ref().unwrap().clone()
	}

	/// The canonical editable preview buffer: `# @role` markdown form of the current `PreviewDoc`.
	pub(crate) fn build_preview_markdown(&self, cx: &mut Context<Self>) -> String {
		self.ensure_preview_role_cache(cx);
		self.preview_role_cache.borrow().as_ref().unwrap().clone()
	}

	pub(crate) fn ensure_preview_combined(&self, cx: &mut Context<Self>) {
		let rev = self.doc_revision.get();
		if self.preview_combined_cache.borrow().is_none() || self.preview_combined_rev.get() != rev {
			let text = Self::render_combined_text(&self.get_preview_doc(cx));
			*self.preview_combined_cache.borrow_mut() = Some(text);
			self.preview_combined_rev.set(rev);
		}
	}

	pub(crate) fn ensure_preview_role_cache(&self, cx: &mut Context<Self>) {
		let rev = self.doc_revision.get();
		if self.preview_role_cache.borrow().is_none() || self.preview_role_rev.get() != rev {
			let text = Self::render_role_markdown(&self.get_preview_doc(cx), self.merge_sequential_roles);
			*self.preview_role_cache.borrow_mut() = Some(text);
			self.preview_role_rev.set(rev);
		}
	}

	pub(crate) fn copy_preview(&mut self, cx: &mut Context<Self>) {
		let text = match self.preview_mode {
			PreviewMode::Text => {
				if self.preview_focused.get() {
					self.preview_editor.read(cx).value().trim_end().to_string()
				} else {
					self.build_preview_markdown(cx).trim_end().to_string()
				}
			}
			PreviewMode::ChatML | PreviewMode::Stat => self.exact_preview.trim_end().to_string(),
			PreviewMode::Blocks => self.build_preview_string(cx).trim_end().to_string(),
		};
		let _ = set_clipboard_string(&text);
		self.status = "Preview copied to clipboard".into();
		cx.notify();
	}

	pub(crate) fn copy_all_to_clipboard(&mut self, cx: &mut Context<Self>) {
		let text = match self.preview_mode {
			PreviewMode::Text => {
				if self.preview_focused.get() {
					self.preview_editor.read(cx).value().trim_end().to_string()
				} else {
					self.build_preview_markdown(cx).trim_end().to_string()
				}
			}
			PreviewMode::ChatML | PreviewMode::Stat => self.exact_preview.trim_end().to_string(),
			PreviewMode::Blocks => self.build_preview_string(cx).trim_end().to_string(),
		};
		let _ = set_clipboard_string(&text);
	}

	// --- NEW ARCHITECTURE ----------------------------------------------------------
	// Previously `sync_preview_editors` eagerly pushed file changes into the
	// preview InputState via set_value while the editor was focused, which stole
	// focus and caused freeze on large docs. Now the inactive preview is a plain
	// div, so we do NOT set_value at all here. We only keep scroll snapshots
	// for toolbox anchoring when the preview *is* active.
	pub(crate) fn sync_preview_editors(&self, _window: &mut Window, cx: &mut Context<Self>) {
		if self.is_menu_active() {
			return;
		}
		// Keep scroll snapshots up to date for the active Input (if any).
		self.preview_scroll.set(self.preview_editor.read(cx).scroll_offset());
		self.chatml_scroll.set(self.chatml_editor.read(cx).scroll_offset());
	}

	/// Keep chatml scroll snapshot, but do not push doc into the Input when
	/// it is inactive (div mode). Only when it becomes active do we push.
	pub(crate) fn sync_chatml_editor(&self, _window: &mut Window, cx: &mut Context<Self>) {
		if self.is_menu_active() {
			self.chatml_scroll.set(self.chatml_editor.read(cx).scroll_offset());
			return;
		}
		if self.chatml_text_edited.get() {
			self.chatml_scroll.set(self.chatml_editor.read(cx).scroll_offset());
			return;
		}
		self.chatml_scroll.set(self.chatml_editor.read(cx).scroll_offset());
	}

	/// Activate Text preview: copy canonical role-markdown into the live Input,
	/// preserving cursor/scroll/folds, and focus it. This is the only place
	/// where we call set_value on the preview editor in the file->preview direction,
	/// and it only runs when the preview is becoming active (user clicked it),
	/// so it cannot steal focus from an active file editor.
	pub(crate) fn activate_text_preview(&self, window: &mut Window, cx: &mut Context<Self>) {
		let canonical = self.build_preview_markdown(cx);
		let current = self.preview_editor.read(cx).value().to_string();
		if current != canonical {
			let saved_scroll = self.preview_editor.read(cx).scroll_offset();
			let saved_cursor = self.preview_editor.read(cx).cursor_position();
			let saved_folds = self.preview_editor.read(cx).folded_ranges().to_vec();
			self.preview_syncing.set(true);
			self.preview_editor.update(cx, |e, cx| {
				e.set_value(SharedString::from(canonical), window, cx);
				let _ = e.set_cursor_position(saved_cursor, window, cx);
				e.set_scroll_offset(saved_scroll, cx);
				for f in saved_folds {
					e.set_folded(f.start_line, true, window, cx);
				}
				e.focus_handle(cx).tab_stop(false);
			});
			self.preview_syncing.set(false);
			self.preview_scroll.set(self.preview_editor.read(cx).scroll_offset());
		}
		// Mark active and clear file editing so file cards become divs (gray)
		self.preview_focused.set(true);
		self.chatml_focused.set(false);
		self.editor_focused.set(false);
	}

	pub(crate) fn activate_chatml_preview(&self, window: &mut Window, cx: &mut Context<Self>) {
		let canonical = self.exact_preview.clone();
		let current = self.chatml_editor.read(cx).value().to_string();
		if current != canonical {
			let saved_scroll = self.chatml_editor.read(cx).scroll_offset();
			let saved_cursor = self.chatml_editor.read(cx).cursor_position();
			self.preview_syncing.set(true);
			self.chatml_editor.update(cx, |e, cx| {
				e.set_value(SharedString::from(canonical.clone()), window, cx);
				let _ = e.set_cursor_position(saved_cursor, window, cx);
				e.set_scroll_offset(saved_scroll, cx);
				e.focus_handle(cx).tab_stop(false);
			});
			self.preview_syncing.set(false);
		}
		self.chatml_focused.set(true);
		self.preview_focused.set(false);
		self.editor_focused.set(false);
	}

	/// Write content into the appropriate editor (text or signatures) of the file with `id`, only if changed.
	pub(crate) fn set_file_content(
		&self,
		id: EntityId,
		content: &str,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		if let Some(file) = self.files.iter().find(|f| f.id == id) {
			let editor = if file.view_mode == FileViewMode::Signatures {
				&file.signature_editor
			} else {
				&file.editor
			};
			if editor.read(cx).value().to_string() != content {
				editor.update(cx, |e, cx| e.set_value(SharedString::from(content), window, cx));
			}
		}
	}

	/// Parse the single editable markdown buffer (Text mode) back into
	/// per-file contents and reconcile the result with the current blocks. This
	/// is the core of the bidirectional sync: an edit to the canonical
	/// `# @role` buffer flows back into `files`, so every mode always shows
	/// identical content.
	///
	/// The buffer is parsed into a `PreviewDoc` by `role_markdown_to_doc`
	/// (replacing the older `parse_preview_text` / `parse_preview_sections`
	/// heuristics): the ```` ```tree ```` preamble becomes `ascii_tree` (ignored
	/// here — `build_doc` regenerates it from the files), and each turn's fenced
	/// code blocks / loose prose become `DocBlock`s carrying the turn's role.
	/// Then, mirroring the reference behavior:
	///   1. for each parsed block, update the matching file's content (and apply
	///      its role), or create a new `Code` block (named → preview-only
	///      `from_markdown`; unnamed → "editor without recognized filename") or a
	///      `Loose` block;
	///   2. close only the leftover preview-only / unnamed blocks whose source
	///      vanished from the text — real on-disk files are never auto-closed,
	///      and no file is ever reordered.
	pub(crate) fn parse_preview_text_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		// While a one-shot LLM send is streaming tokens into the live
		// Think/Answer blocks, do NOT reconcile the preview back into the doc.
		// The stream writes directly to those editor blocks; a reconcile here
		// (triggered by blur / mode-switch) would mutate the in-flight answer
		// or close the transient output blocks. The stream clears
		// `llm_streaming` when it finishes, after which normal reconciliation
		// resumes.
		if self.llm_streaming {
			return;
		}
		// Only the single editable markdown buffer (Text mode) parses back. The
		// ChatML / Stat / Blocks views are read-only derivations (ChatML has its
		// own `parse_chatml_text_back`).
		if self.preview_mode != PreviewMode::Text {
			return;
		}
		// Folding the user's edit into the doc makes the buffer no longer
		// "user-edited"; a following `sync_preview_editors` may regenerate it.
		self.preview_text_edited.set(false);
		let text = self.preview_editor.read(cx).value().to_string();
		// Phase 4: route blur-sync through the slot-aware path (scoped slot
		// writes for the common edit, legacy full reconcile only for structural
		// changes). This keeps the blur path on the same write-direction flip as
		// the live per-keystroke path.
		self.live_sync_slots_from_preview(&text, false, window, cx);
	}

	/// Fold an active Text-preview keystroke into the canonical document and
	/// refresh the *other* preview modes, without regenerating the live Text
	/// buffer (which would clobber the caret). Used by the deferred per-frame
	/// sync scheduled from the Text editor's edit subscription.
	///
	/// Phase 4: this now routes the edit straight through the `SlotModel`
	/// (scoped `set_content`/`set_role` keyed by slot id) for the common,
	/// non-structural case — a keystroke that only changes the content or role
	/// of already-linked blocks. The expensive `reconcile_preview_blocks`
	/// create/close/unlink machinery (which re-parses the whole document and
	/// may open/close editor cards) only runs when the edit is *structural*
	/// (a new fence appears, or an existing block becomes unclaimed), preserving
	/// exact legacy behavior there via the slot-native path in
	/// `live_sync_slots_from_preview`.
	pub(crate) fn live_sync_exact_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		if self.preview_mode != PreviewMode::Text {
			return;
		}
		let text = self.preview_editor.read(cx).value().to_string();
		if text.trim().is_empty() {
			// The buffer is empty: unlink everything still linked (set
			// `include_in_preview = false` on both the file and its slot) so the
			// other modes reflect the deletion immediately. Supersedes the old
			// `unlink_removed_fences` pass.
			let mut changed = false;
			for f in &mut self.files {
				if f.path.is_none()
					|| self.from_markdown.contains(&f.id)
					|| !f.include_in_preview
					|| matches!(
						f.file_kind,
						FileKind::Image
							| FileKind::LlamaParams
							| FileKind::LlamaThink
							| FileKind::LlamaMeta
					)
				{
					continue;
				}
				f.include_in_preview = false;
				changed = true;
			}
			let mut model = self.slot_model.borrow_mut();
			for (eid, sid) in self.slot_ids.borrow().iter() {
				if let Some(f) = self.files.iter().find(|f| f.id == *eid) {
					if !f.include_in_preview {
						model.set_include_in_preview(*sid, false);
					}
				}
			}
			drop(model);
			if changed {
				self.invalidate_doc();
				self.ensure_exact_preview(window, cx);
				self.refresh_stat_tokens_if_active(window, cx);
				cx.notify();
			}
			return;
		}
		self.live_sync_slots_from_preview(&text, true, window, cx);
	}

	/// Parse the editable ChatML buffer (`PreviewMode::ChatML`) back into the
	/// canonical document, mirroring `parse_preview_text_back`. The ChatML text
	/// is the exact template render (`<|im_start|>role` … `<|im_end|>`), so we
	/// first strip the tags and turn each message into a `# @role` heading +
	/// body, then reuse the same reconcile path as the Text buffer. This is what
	/// makes an edit typed in the ChatML pane propagate to Text / Blocks / Stat.
	pub(crate) fn parse_chatml_text_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		if self.preview_mode != PreviewMode::ChatML {
			return;
		}
		self.chatml_text_edited.set(false);
		let text = self.chatml_editor.read(cx).value().to_string();
		let role_md = chatml_to_role_markdown(&text);
		// Phase 4: same slot-aware write flip as the live ChatML path; structural
		// edits still fall back to the legacy reconcile.
		self.live_sync_slots_from_preview(&role_md, false, window, cx);
	}

	/// Fold an active ChatML-preview keystroke into the canonical document and
	/// refresh the *other* preview modes, without regenerating the live ChatML
	/// buffer. Used by the deferred per-frame sync scheduled from the ChatML
	/// editor's edit subscription. Phase 4: same scoped slot-write fast path as
	/// `live_sync_exact_preview`, reached after converting ChatML → role-markdown.
	pub(crate) fn live_sync_from_chatml(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		if self.preview_mode != PreviewMode::ChatML {
			return;
		}
		let text = self.chatml_editor.read(cx).value().to_string();
		let role_md = chatml_to_role_markdown(&text);
		self.live_sync_slots_from_preview(&role_md, true, window, cx);
	}

	/// Phase 4 interactive write path: translate a parsed preview buffer into
	/// *direct* `SlotModel` mutations keyed by slot id, instead of re-parsing
	/// the whole document and running a separate reconciliation pass on every
	/// keystroke.
	///
	/// Every parsed block is classified by the pure `reconcile_preview_blocks`
	/// helper against the current file set:
	///   * `Claim` — the common case: write the content/role through to the
	///     targeted slot (scoped `set_content`/`set_role`) and the backing file
	///     editor, repainting only that card via `notify_slot`.
	///   * `Create` — a new fence/loose block appeared: push a preview-only
	///     `FileBlock` (which the next guarded mirror turns into a slot).
	///   * unclaimed linked block — its fence was deleted: unlink
	///     (`include_in_preview = false`), the file stays open.
	///   * unclaimed preview-only block — close it (`finish_close_file`), unless
	///     it has a promoted central-pane editor or is a streaming LLM output.
	///
	/// This is the slot-native write path end to end: no separate
	/// re-parse/reconcile pass.
	fn live_sync_slots_from_preview(
		&mut self,
		text: &str,
		keep_source_buffer: bool,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		if text.trim().is_empty() {
			return;
		}
		let doc = self.parse_role_markdown_to_doc(text);

		// Classify parsed blocks against the current file set (pure helper).
		let file_refs: Vec<PreviewFileRef> = self
			.files
			.iter()
			.map(|f| PreviewFileRef {
				id: f.id,
				path: f.path.as_ref().map(|p| p.to_string_lossy().to_string()),
				markdown_rel_path: f.markdown_rel_path.clone(),
				section_kind: f.section_kind,
				include_in_preview: f.include_in_preview,
			})
			.collect();
		let actions = reconcile_preview_blocks(&file_refs, &doc.blocks);

		// Track which existing blocks were claimed by a parsed block this pass,
		// so unclaimed preview-only / loose blocks can be closed afterwards.
		let mut claimed: HashSet<EntityId> = HashSet::new();

		for (block, action) in doc.blocks.iter().zip(actions.iter()) {
			match action {
				ReconcileAction::Claim { id, relink } => {
					let id = *id;
					let idx = match self.files.iter().position(|f| f.id == id) {
						Some(i) => i,
						None => continue,
					};
					// Content: write through to the slot (scoped) and the file editor.
					let current = self.files[idx].editor.read(cx).value().to_string();
					if current != block.content {
						self.set_file_content(id, &block.content, window, cx);
						self.files[idx].is_dirty = true;
						if let Some(sid) = self.slot_ids.borrow().get(&id).copied() {
							self.slot_model.borrow_mut().set_content(sid, &block.content);
							self.notify_slot(sid, cx);
						}
					}
					// Role: mutate only the role cell, no buffer rewrite.
					if let Some(role) = block.role {
						self.message_roles.insert(id, role);
						if let Some(sid) = self.slot_ids.borrow().get(&id).copied() {
							self.slot_model.borrow_mut().set_role(sid, Some(role));
						}
					}
					// Re-link: the fence is present again, so a real on-disk file
					// that was unlinked must rejoin the document.
					if *relink {
						self.files[idx].include_in_preview = true;
					}
					// Carry the turn grouping so a `# @role` turn that mixes this
					// block with others (e.g. loose text + a code block) stays
					// one chat message.
					self.files[idx].turn = block.turn;
					claimed.insert(id);
				}
				ReconcileAction::Create => {
					// A brand-new fence / loose block appeared: create a
					// preview-only `FileBlock`. `push_block` also creates the
					// editor + subscription; the next guarded mirror turns it
					// into a slot. Reproduces the former Create branch exactly.
					if block.section_kind == crate::types::SectionKind::Code {
						let path = &block.rel_path;
						if !path.is_empty() {
							self.push_block(
								window,
								cx,
								SharedString::from(path.clone()),
								None,
								FileKind::Text,
								Some(block.content.clone()),
								Some(path.clone()),
								crate::types::SectionKind::Code,
							);
						} else {
							self.push_block(
								window,
								cx,
								SharedString::from("editor without recognized filename"),
								None,
								FileKind::Text,
								Some(block.content.clone()),
								None,
								crate::types::SectionKind::Code,
							);
						}
					} else {
						self.push_block(
							window,
							cx,
							SharedString::from("(text)"),
							None,
							FileKind::Text,
							Some(block.content.clone()),
							None,
							crate::types::SectionKind::Loose,
						);
					}
					if let Some(id) = self.files.last().map(|f| f.id) {
						if let Some(f) = self.files.iter_mut().find(|f| f.id == id) {
							f.turn = block.turn;
						}
						claimed.insert(id);
					}
				}
			}
		}

		// Unlink (not close) deleted fences: `include_in_preview = false` but the
		// file stays open. Mirrors the legacy unlink pass.
		let to_unlink: Vec<EntityId> = self
			.files
			.iter()
			.filter(|f| {
				!claimed.contains(&f.id)
					&& f.path.is_some()
					&& !self.from_markdown.contains(&f.id)
					&& f.include_in_preview
					&& !matches!(
						f.file_kind,
						FileKind::Image
							| FileKind::LlamaParams
							| FileKind::LlamaThink
							| FileKind::LlamaMeta
					)
			})
			.map(|f| f.id)
			.collect();
		for id in to_unlink {
			if let Some(f) = self.files.iter_mut().find(|f| f.id == id) {
				f.include_in_preview = false;
			}
		}

		// Close unclaimed preview-only blocks; skip streaming LLM outputs
		// (Think/Answer/Meta) and any block with an open, promoted central-pane
		// editor (closing those would surprise the user).
		let promoted_ids: HashSet<EntityId> = self.input_promoted.clone();
		let to_remove: Vec<EntityId> = self
			.files
			.iter()
			.filter(|f| {
				if claimed.contains(&f.id) {
					return false;
				}
				if promoted_ids.contains(&f.id) && f.section_kind != crate::types::SectionKind::Loose {
					return false;
				}
				if f.path.is_some() && !self.from_markdown.contains(&f.id) {
					return false;
				}
				if matches!(
					f.file_kind,
					FileKind::LlamaThink | FileKind::LlamaAnswer | FileKind::LlamaMeta
				) {
					return false;
				}
				true
			})
			.map(|f| f.id)
			.collect();
		for id in to_remove {
			self.finish_close_file(id, cx);
		}

		self.invalidate_doc();
		if keep_source_buffer {
			// Live keystroke: the source buffer (the focused Input) shows the
			// typed characters natively on every keystroke, so we must NOT block
			// the main thread here. The scoped slot/card updates above already
			// ran, so the document is consistent. Only the *derived* views
			// (exact ChatML template render, stat tokens) are expensive to
			// rebuild, and they are not visible in the source pane — so we
			// schedule a single debounced regeneration instead of running it on
			// every frame of a key-repeat burst. This is what keeps held-key
			// input from starving (only a few chars rendering before stalling).
			cx.notify();
			self.schedule_derived_refresh(window, cx);
		} else {
			self.refresh_active_preview(window, cx);
		}
	}

	/// Write every preview-only markdown block to disk, relative to
	/// `last_root`. After a successful write the block is promoted to a real
	/// on-disk file (it leaves the `from_markdown` set and gains a `path`, so it
	/// shows up in the central editor column and the explorer). Existing files
	/// are left untouched unless `to_files_overwrite` is set.
	pub(crate) fn to_files_from_markdown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let root = match &self.last_root {
			Some(r) => r.clone(),
			None => {
				self.status = "No root selected (pick a folder in the explorer)".into();
				cx.notify();
				return;
			}
		};
		let overwrite = self.to_files_overwrite;
		let ids: Vec<EntityId> = self
			.files
			.iter()
			.filter(|f| self.from_markdown.contains(&f.id))
			.map(|f| f.id)
			.collect();
		let mut written = 0usize;
		let mut skipped = 0usize;
		for id in ids {
			let rel = match self
				.files
				.iter()
				.find(|f| f.id == id)
				.and_then(|f| f.markdown_rel_path.clone())
			{
				Some(r) => r,
				None => continue,
			};
			let rel_norm = rel.replace('\\', "/");
			let target = root.join(rel_norm);
			if target.exists() && !overwrite {
				skipped += 1;
				continue;
			}
			let content = match self.files.iter().find(|f| f.id == id) {
				Some(f) => f.editor.read(cx).value().to_string(),
				None => continue,
			};
			if let Some(parent) = target.parent() {
				let _ = fs::create_dir_all(parent);
			}
			match fs::write(&target, content) {
				Ok(()) => {
					if let Some(file) = self.files.iter_mut().find(|f| f.id == id) {
						file.path = Some(target.clone());
						file.is_dirty = false;
						// The block is no longer preview-only; clear the source
						// path so it isn't mistaken for a pasted block later.
						file.markdown_rel_path = None;
						file.label = target
							.file_name()
							.map(|n| n.to_string_lossy().to_string())
							.unwrap_or_else(|| rel.clone())
							.into();
					}
					self.from_markdown.remove(&id);
					written += 1;
				}
				Err(e) => {
					self.status = format!("Write failed for {}: {}", target.display(), e).into();
				}
			}
		}
		self.invalidate_doc();
		self.refresh_active_preview(window, cx);
		self.status = format!("Wrote {} file(s), skipped {}", written, skipped).into();
		cx.notify();
	}

	// ----- ASCII tree generation -----
	/// Build ascii tree from paths mentioned in the document (not internal file set).
	/// Unlinked/pasted `path=` blocks appear even before they exist on disk.
	pub(crate) fn generate_ascii_tree(&self, rel_paths: &[String]) -> Option<String> {
		if !self.show_ascii_tree {
			return None;
		}
		crate::services::tree::tree_from_mentioned_paths(rel_paths)
	}

	/// Render the canonical combined-text preview (`Blocks` copy / inactive
	/// `Blocks` div) directly from the `PreviewDoc`. Mirrors the former
	/// `services::preview::doc_to_combined_text` exactly, kept here now that the
	/// document is sourced from the `SlotModel` and the services helper is gone.
	pub(crate) fn render_combined_text(doc: &PreviewDoc) -> String {
		let mut out = String::new();
		if let Some(tree) = &doc.ascii_tree {
			out.push_str(tree);
			out.push_str("\n\n");
		}
		let mut first = true;
		for b in &doc.blocks {
			if !first {
				out.push('\n');
			}
			first = false;
			match b.section_kind {
				crate::types::SectionKind::Loose | crate::types::SectionKind::Raw => {
					out.push_str(&b.content);
				}
				crate::types::SectionKind::Code => {
					let named = !b.rel_path.is_empty() && looks_like_path(&b.rel_path);
					if named {
						out.push_str(&b.rel_path);
						out.push('\n');
					}
					out.push_str("```");
					out.push_str(&b.lang);
					out.push('\n');
					out.push_str(&b.content);
					if !b.content.ends_with('\n') {
						out.push('\n');
					}
					out.push_str("```\n");
				}
			}
		}
		out.trim_end().to_string()
	}

	/// Render the canonical `# @role` markdown buffer (Text mode) from the
	/// `PreviewDoc`. Mirrors the former `services::preview::doc_to_role_markdown`
	/// exactly, kept here now that the document is sourced from the `SlotModel`.
	pub(crate) fn render_role_markdown(doc: &PreviewDoc, merge_sequential: bool) -> String {
		let mut preamble = String::new();
		if let Some(tree) = &doc.ascii_tree {
			preamble.push_str("```tree\n");
			preamble.push_str(tree);
			if !tree.ends_with('\n') {
				preamble.push('\n');
			}
			preamble.push_str("```\n");
		}

		let mut grouped: Vec<(Role, Vec<String>)> = Vec::new();
		let mut turn_to_idx: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();

		for b in &doc.blocks {
			let role = b.role.unwrap_or(Role::User);
			let body = match b.section_kind {
				SectionKind::Loose => b.content.clone(),
				SectionKind::Raw => {
					let mut s = String::new();
					s.push_str("raw\n");
					if !b.rel_path.is_empty() && looks_like_path(&b.rel_path) {
						s.push_str(&b.rel_path);
						s.push('\n');
					}
					s.push_str("```\n");
					s.push_str(&b.content);
					if !b.content.ends_with('\n') {
						s.push('\n');
					}
					s.push_str("```\n");
					s
				}
				SectionKind::Code => {
					let mut s = String::new();
					if !b.rel_path.is_empty() && looks_like_path(&b.rel_path) {
						s.push_str(&b.rel_path);
						s.push('\n');
					}
					let mut fi = FenceInfo::default();
					if !b.lang.is_empty() {
						fi.lang = b.lang.clone();
					}
					let info = serialize_fence_info(&fi);
					s.push_str("```");
					if !info.is_empty() {
						s.push_str(&info);
					}
					s.push('\n');
					s.push_str(&b.content);
					if !b.content.ends_with('\n') {
						s.push('\n');
					}
					s.push_str("```\n");
					s
				}
			};

			match b.turn {
				Some(t) => {
					if let Some(&i) = turn_to_idx.get(&t) {
						let buf = &mut grouped[i].1;
						if !buf.is_empty() {
							buf.push(String::new());
						}
						buf.push(body);
					} else {
						let i = grouped.len();
						turn_to_idx.insert(t, i);
						grouped.push((role, vec![body]));
					}
				}
				None => {
					if merge_sequential {
						if let Some((r, buf)) = grouped.last_mut() {
							if *r == role {
								if !buf.is_empty() {
									buf.push(String::new());
								}
								buf.push(body);
								continue;
							}
						}
					}
					grouped.push((role, vec![body]));
				}
			}
		}

		let turns: Vec<crate::services::preview::chat_grammar::ChatTurn> = grouped
			.into_iter()
			.map(|(role, buf)| crate::services::preview::chat_grammar::ChatTurn {
				role,
				content: buf.join("\n"),
			})
			.collect();

		let chat_doc = crate::services::preview::chat_grammar::ChatDoc {
			preamble: preamble.trim_end_matches('\n').to_string(),
			turns,
		};
		crate::services::preview::chat_grammar::serialize_chat_doc(&chat_doc)
	}

	/// Parse the canonical `# @role` markdown buffer back into a `PreviewDoc`.
	/// Mirrors the former `services::preview::role_markdown_to_doc` exactly; kept
	/// here now that the write path is slot-native and the services helper is gone.
	/// Used by `live_sync_slots_from_preview` to classify the edited buffer.
	pub(crate) fn parse_role_markdown_to_doc(&self, text: &str) -> PreviewDoc {
		let chat_doc = parse_chat_doc(text);
		let (ascii_tree, preamble_rest) = extract_tree(&chat_doc.preamble);

		let mut blocks: Vec<DocBlock> = Vec::new();

		if !preamble_rest.trim().is_empty() {
			blocks.push(DocBlock {
				id: gpui::EntityId::from(0u64),
				rel_path: String::new(),
				lang: String::new(),
				content: preamble_rest.trim().to_string(),
				role: None,
				section_kind: SectionKind::Loose,
				turn: None,
			});
		}

		for (turn_idx, turn) in chat_doc.turns.iter().enumerate() {
			for sec in split_turn_sections(&turn.content) {
				let (lang, path, content, section_kind) = if sec.is_code {
					let fi = sec.info.unwrap_or_default();
					let is_raw = sec.raw || fi.lang == "raw" || fi.raw.unwrap_or(false);
					(
						if is_raw { String::new() } else { fi.lang },
						fi.path.clone().or(sec.caption.clone()),
						sec.content,
						if is_raw { SectionKind::Raw } else { SectionKind::Code },
					)
				} else {
					(String::new(), None, sec.content, SectionKind::Loose)
				};
				blocks.push(DocBlock {
					id: gpui::EntityId::from(0u64),
					rel_path: path.clone().unwrap_or_default(),
					lang,
					content,
					role: Some(turn.role),
					section_kind,
					turn: Some(turn_idx),
				});
			}
		}

		PreviewDoc { ascii_tree, blocks }
	}
}

// Pure, testable reconciliation logic: decide whether parsed buffer blocks Claim existing files or Create new ones.
 // Path-less blocks matched positionally by buffer order.

/// Minimal, serializable view of a file block used purely for reconciliation.
/// Holds no `gpui` editor state so the matcher is unit-testable.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PreviewFileRef {
	pub id: EntityId,
	/// On-disk path as a string (lossy), or `None` for preview-only text.
	pub path: Option<String>,
	/// Pasted `path=` relative path (preview-only, not yet on disk), or `None`.
	pub markdown_rel_path: Option<String>,
	pub section_kind: SectionKind,
	pub include_in_preview: bool,
}

/// What to do with one parsed preview block.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ReconcileAction {
	/// Update the existing file `id`. `relink` is true when the block's `path=`
	/// matches a real on-disk file, so the caller must flip `include_in_preview`
	/// back on (re-establishing a link broken by deleting its fence).
	Claim { id: EntityId, relink: bool },
	/// No existing file maps positionally; the caller pushes a new preview-only
	/// block for this buffer block.
	Create,
}

/// Pure reconciliation used by `parse_preview_text_back` (Slice C). Returns one
/// action per parsed `block`, in document order.
pub(crate) fn reconcile_preview_blocks(
	files: &[PreviewFileRef],
	blocks: &[DocBlock],
) -> Vec<ReconcileAction> {
// Path-less candidates: positionally matched by buffer order (the text *is* the order).
	let mut loose_queue: Vec<EntityId> = files
		.iter()
		.filter(|f| {
			f.section_kind == SectionKind::Loose && f.path.is_none() && f.markdown_rel_path.is_none()
		})
		.map(|f| f.id)
		.collect();
	let mut code_queue: Vec<EntityId> = files
		.iter()
		.filter(|f| {
			f.section_kind == SectionKind::Code && f.path.is_none() && f.markdown_rel_path.is_none()
		})
		.map(|f| f.id)
		.collect();

	let mut actions = Vec::with_capacity(blocks.len());
	for block in blocks {
		if block.section_kind == SectionKind::Code {
			let path = &block.rel_path;
			if !path.is_empty() {
				// path= fence links to real file (by path) or pasted block (by `markdown_rel_path`).
				let matched = files.iter().position(|f| {
					f.markdown_rel_path.as_deref() == Some(path.as_str())
						|| f.path
							.as_ref()
							.map(|p| p.ends_with(path))
							.unwrap_or(false)
				});
				match matched {
					Some(idx) => {
						// Real file -> relink, pasted block -> already preview-only.
						let relink = files[idx].path.is_some();
						actions.push(ReconcileAction::Claim {
							id: files[idx].id,
							relink,
						});
					}
					None => actions.push(ReconcileAction::Create),
				}
			} else {
				// Unnamed (path-less) code fence: pure preview-only text, paired
				// positionally with the next unclaimed code candidate.
				match code_queue.first().copied() {
					Some(id) => {
						code_queue.remove(0);
						actions.push(ReconcileAction::Claim { id, relink: false });
					}
					None => actions.push(ReconcileAction::Create),
				}
			}
		} else {
			// Loose text: pure preview-only, paired positionally.
			match loose_queue.first().copied() {
				Some(id) => {
					loose_queue.remove(0);
					actions.push(ReconcileAction::Claim { id, relink: false });
				}
				None => actions.push(ReconcileAction::Create),
			}
		}
	}
	actions
}

#[cfg(test)]
mod slice_c_tests {
	// Explicit imports: `use gpui::*` would shadow std's `#[test]` macro.
		use crate::common::llama_wrapper::Role;
	use crate::editor_app::preview::{reconcile_preview_blocks, PreviewFileRef, ReconcileAction};
	use crate::types::{DocBlock, SectionKind};
	use gpui::EntityId;

	fn file_ref(
		id: u64,
		path: Option<&str>,
		md: Option<&str>,
		kind: SectionKind,
		inc: bool,
	) -> PreviewFileRef {
		PreviewFileRef {
			id: EntityId::from(id),
			path: path.map(|s| s.to_string()),
			markdown_rel_path: md.map(|s| s.to_string()),
			section_kind: kind,
			include_in_preview: inc,
		}
	}

	fn code_block(rel: &str, content: &str) -> DocBlock {
		DocBlock {
			id: EntityId::from(0u64),
			rel_path: rel.to_string(),
			lang: String::new(),
			content: content.to_string(),
			role: None,
			section_kind: SectionKind::Code,
			turn: None,
		}
	}

	fn loose_block(content: &str) -> DocBlock {
		DocBlock {
			id: EntityId::from(0u64),
			rel_path: String::new(),
			lang: String::new(),
			content: content.to_string(),
			role: None,
			section_kind: SectionKind::Loose,
			turn: None,
		}
	}

	#[test]
	fn path_fence_relinks_previously_unlinked_real_file() {
		// A real on-disk file unlinked by deleting its fence (Slice B) is
		// re-linked when its `path=` fence reappears.
		let files = vec![file_ref(1, Some("/proj/src/foo.rs"), None, SectionKind::Code, false)];
		let blocks = vec![code_block("src/foo.rs", "let x = 1;")];
		let actions = reconcile_preview_blocks(&files, &blocks);
		assert_eq!(
			actions,
			vec![ReconcileAction::Claim {
				id: EntityId::from(1u64),
				relink: true
			}]
		);
	}

	#[test]
	fn path_fence_claims_real_file_with_relink() {
		// A `path=` fence matching a real on-disk file always re-affirms the
		// link (`relink: true`), whether it was already linked or previously
		// unlinked — a present fence means the file is in the document.
		let files = vec![file_ref(1, Some("/proj/src/foo.rs"), None, SectionKind::Code, true)];
		let blocks = vec![code_block("src/foo.rs", "let x = 1;")];
		let actions = reconcile_preview_blocks(&files, &blocks);
		assert_eq!(
			actions,
			vec![ReconcileAction::Claim {
				id: EntityId::from(1u64),
				relink: true
			}]
		);
	}

	#[test]
	fn path_fence_with_unknown_path_creates_new() {
		let files = vec![file_ref(1, Some("/proj/src/foo.rs"), None, SectionKind::Code, true)];
		let blocks = vec![code_block("src/other.rs", "new")];
		let actions = reconcile_preview_blocks(&files, &blocks);
		assert_eq!(actions, vec![ReconcileAction::Create]);
	}

	#[test]
	fn pasted_path_block_matches_by_markdown_rel_path_no_relink() {
		// A pasted `path=` block (preview-only, `markdown_rel_path` set, no
		// on-disk path) matches by `markdown_rel_path` and is not a real-file
		// relink.
		let files = vec![file_ref(2, None, Some("notes/a.md"), SectionKind::Code, true)];
		let blocks = vec![code_block("notes/a.md", "hi")];
		let actions = reconcile_preview_blocks(&files, &blocks);
		assert_eq!(
			actions,
			vec![ReconcileAction::Claim {
				id: EntityId::from(2u64),
				relink: false
			}]
		);
	}

	#[test]
	fn path_less_code_matched_positionally_not_by_content() {
		// Two path-less code blocks with identical content must still map
		// positionally (first parsed -> first file), not by content equality
		// (which would collapse them into one).
		let files = vec![
			file_ref(1, None, None, SectionKind::Code, true),
			file_ref(2, None, None, SectionKind::Code, true),
		];
		let blocks = vec![code_block("", "same content"), code_block("", "same content")];
		let actions = reconcile_preview_blocks(&files, &blocks);
		assert_eq!(
			actions,
			vec![
				ReconcileAction::Claim {
					id: EntityId::from(1u64),
					relink: false
				},
				ReconcileAction::Claim {
					id: EntityId::from(2u64),
					relink: false
				},
			]
		);
	}

	#[test]
	fn editing_path_less_content_does_not_create_duplicate() {
		// Editing the content of a path-less block re-claims the same file
		// (no spurious new block).
		let files = vec![file_ref(1, None, None, SectionKind::Code, true)];
		let blocks = vec![code_block("", "edited content")];
		let actions = reconcile_preview_blocks(&files, &blocks);
		assert_eq!(
			actions,
			vec![ReconcileAction::Claim {
				id: EntityId::from(1u64),
				relink: false
			}]
		);
	}

	#[test]
	fn path_less_blocks_pair_by_kind_independently() {
		let files = vec![
			file_ref(1, None, None, SectionKind::Loose, true),
			file_ref(2, None, None, SectionKind::Code, true),
		];
		let blocks = vec![loose_block("intro text"), code_block("", "code body")];
		let actions = reconcile_preview_blocks(&files, &blocks);
		assert_eq!(
			actions,
			vec![
				ReconcileAction::Claim {
					id: EntityId::from(1u64),
					relink: false
				},
				ReconcileAction::Claim {
					id: EntityId::from(2u64),
					relink: false
				},
			]
		);
	}

	#[test]
	fn extra_path_less_block_creates_new() {
		let files = vec![file_ref(1, None, None, SectionKind::Code, true)];
		let blocks = vec![code_block("", "a"), code_block("", "b")];
		let actions = reconcile_preview_blocks(&files, &blocks);
		assert_eq!(
			actions,
			vec![
				ReconcileAction::Claim {
					id: EntityId::from(1u64),
					relink: false
				},
				ReconcileAction::Create,
			]
		);
	}

	#[test]
	fn fewer_path_less_blocks_than_files_leaves_leftovers_for_closing() {
		// Three path-less code files but only two parsed blocks: only two are
		// claimed; the third is left unclaimed (the caller closes it).
		let files = vec![
			file_ref(1, None, None, SectionKind::Code, true),
			file_ref(2, None, None, SectionKind::Code, true),
			file_ref(3, None, None, SectionKind::Code, true),
		];
		let blocks = vec![code_block("", "a"), code_block("", "b")];
		let actions = reconcile_preview_blocks(&files, &blocks);
		assert_eq!(
			actions,
			vec![
				ReconcileAction::Claim {
					id: EntityId::from(1u64),
					relink: false
				},
				ReconcileAction::Claim {
					id: EntityId::from(2u64),
					relink: false
				},
			]
		);
	}

	#[test]
	fn mixed_real_and_path_less_blocks_reconcile_independently() {
		// A real file and a path-less block interleaved: the `path=` fence
		// re-affirms the real file's link (`relink: true`); the path-less block
		// claims the positional candidate.
		let files = vec![
			file_ref(1, Some("/proj/src/foo.rs"), None, SectionKind::Code, true),
			file_ref(2, None, None, SectionKind::Code, true),
		];
		let blocks = vec![code_block("src/foo.rs", "x"), code_block("", "y")];
		let actions = reconcile_preview_blocks(&files, &blocks);
		assert_eq!(
			actions,
			vec![
				ReconcileAction::Claim {
					id: EntityId::from(1u64),
					relink: true
				},
				ReconcileAction::Claim {
					id: EntityId::from(2u64),
					relink: false
				},
			]
		);
	}
}

