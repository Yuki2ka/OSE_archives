#![allow(unused_imports)]
#[cfg(not(feature = "api-only"))]
use crate::common::agent::Agent;
#[cfg(not(feature = "api-only"))]
use crate::common::benchmark::run_menu_trim_benchmark;
use crate::common::menu::{build_default_tree, MenuSession};
use crate::common::llama_wrapper::{
	fuzzy_preset_for, load_cached_template, loaded_model_path, read_companion_preset,
	read_gguf_preset, render_chat_preview, run_llama_ffi, unload_model, Chat, LlamaParams,
	LlamaSession, ModelPreset, Role,
};
use crate::common::reasoning::{detect_format, split_reasoning};
use crate::common::signature_extractor::{extract_signatures, SUPPORTED_EXTENSIONS};
use crate::common::tools::ToolHost;
use crate::services::paths::extract_paths_from_text;
use crate::services::preview::{
	doc_to_chat, lang_for_ext, parse_filename_role, role_from_str,
};
use crate::services::tree::{build_tree, find_common_parent, render_tree};
use crate::types::{
	AppSettings, ExplorerNode, FileBlock, FileKind, FileViewMode, PreviewDoc, PreviewMode, SectionKind,
	EXPLORER_WIDTH, PREVIEW_WIDTH,
};
use crate::ui::block::BlockView;
use crate::ui::block_card::BlockCard;
use gpui::*;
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
use super::EditorApp;
use super::BlocksExpand;
use super::Resizer;

impl EditorApp {
	pub(crate) fn setup_dirty_subscription(
		&mut self,
		editor: &Entity<InputState>,
		block_id: EntityId,
		window: &mut Window,
		cx: &mut Context<Self>,
	) -> Subscription {
		cx.subscribe_in(
			editor,
			window,
			move |app: &mut EditorApp, source: &Entity<InputState>, event: &InputEvent, window: &mut Window, cx: &mut Context<EditorApp>| {
		// Focus/Blur fire on hover; only treat Change/PressEnter as edits.
	let menu_was_active = app.is_menu_active();
		match event {
			// Drive menu on Enter only.
			InputEvent::PressEnter { .. } => {
				app.process_assistant_commands(source.clone(), Some(block_id), window, cx);
				// Menu screen is transient UI - must NOT become part of canonical doc.
				if app.is_menu_active() || menu_was_active {
					return;
				}
			}
			InputEvent::Change => {
				if app.is_menu_active() {
					// Menu navigation inserts transient screen text; keep it
					// out of the canonical doc and out of preview sync.
					return;
				}
			}
			_ => return,
		}
		// Write the live text straight through to the backing slot. The slot
		// content is canonical in `build_doc` whenever a slot exists, so
		// without this a keystroke only bumped the doc revision while
		// `build_chat` kept transmitting the stale (usually empty) slot
		// content — i.e. "Send" sent an empty prompt. Scoped and silent: the
		// card being typed into repaints itself; the deferred preview sync
		// below refreshes the preview panes once per frame.
		if let Some(sid) = app.slot_ids.borrow().get(&block_id).copied() {
			let text = source.read(cx).value().to_string();
			let mut model = app.slot_model.borrow_mut();
			if !model.content_eq(sid, &text) {
				model.set_content(sid, &text);
			}
		}
		// Any edit to a file (or its signature) changes the document
		// content, so the cached `PreviewDoc` must be rebuilt.
			app.invalidate_doc();
			// Only the first edit flips the dirty flag (and thus the header
			// indicator), so only then does this card's chrome change.
			let mut became_dirty = false;
			if let Some(file) = app.files.iter_mut().find(|f| f.id == block_id) {
				if !file.is_dirty {
					file.is_dirty = true;
					became_dirty = true;
				}
			}
			// Coalesce preview sync to one per frame.
			let already_scheduled = app.preview_sync_scheduled.replace(true);
			if !already_scheduled {
				let view = cx.entity().clone();
				window.defer(cx, move |window, cx| {
					let _ = view.update(cx, |app, cx| {
						if !app.preview_sync_scheduled.get() {
							return;
						}
						app.preview_sync_scheduled.set(false);
					app.refresh_active_preview(window, cx);
					// A content edit can change the height of the preview static
					// card; re-measure both virtualized lists so stale cached
					// row heights (and the resulting scroll/overlap) are dropped.
					app.remeasure_lists();
					// Re-render `EditorApp` so the preview pane picks up the new
					// document. The editor cards are separate `View`s and are
					// retained (not repainted) unless explicitly notified.
					cx.notify();
				});
			});
			}
			// Previously this called `cx.notify()` on every keystroke, forcing a
			// full `EditorApp` re-render and repainting *every* card. Now we only
			// wake the single edited card (when its chrome actually changed). The
			// deferred `cx.notify()` above still refreshes the preview once per
			// frame; unchanged editor cards are skipped entirely.
			if became_dirty {
				app.notify_card(block_id, cx);
			}
		},
	)
	}

	pub(crate) fn push_block(
		&mut self,
		window: &mut Window,
		cx: &mut Context<Self>,
		label: SharedString,
		path: Option<PathBuf>,
		file_kind: FileKind,
		text: Option<String>,
		markdown_rel_path: Option<String>,
		section_kind: SectionKind,
	) {
		let editor = EditorApp::new_input(window, cx, "Type here...");
		let signature_editor = EditorApp::new_input(window, cx, "Signatures will appear here...");
		let id = editor.entity_id();
		let subscription = self.setup_dirty_subscription(&editor, id, window, cx);
		let sig_subscription = self.setup_dirty_subscription(&signature_editor, id, window, cx);

		        // Hover (not focus) toggles which file shows the live editable `Input`
        // (see `render_block`); no per-file focus subscriptions are needed.
        let focus_subs: Vec<Subscription> = Vec::new();


			if let Some(t) = text {
			editor.update(cx, |e, cx| e.set_value(SharedString::from(t), window, cx));
		}

		self.files.push(FileBlock {
			id,
			path,
			editor,
			signature_editor,
			// New blocks respect the current global "Collapse All" / "Expand All"
			// toggle so the persisted state applies to files opened later too.
			is_expanded: self.blocks_expand != BlocksExpand::Collapsed,
			is_dirty: false,
			label,
			view_mode: FileViewMode::Text,
			file_kind,
			signature_count: 0,
			include_in_preview: true,
			markdown_rel_path,
			section_kind,
			// No turn grouping until the block is part of a parsed `# @role`
			// buffer turn (set in `parse_preview_text_back`).
			turn: None,
			include_raw: false,
			virtual_block_id: None,
			_subscription: subscription,
			_sig_subscription: sig_subscription,
			_focus_subs: focus_subs,
		});
		// A block created from a pasted markdown relative path is preview-only:
		// it stays out of the central editor column until written to disk via
		// `to_files_from_markdown`.
		if self.files.last().unwrap().markdown_rel_path.is_some() {
			self.from_markdown.insert(id);
		}
		self.set_active_file(id, cx);
		// The virtualized editor/preview lists re-read `self.files.len()` and
		// re-`splice` only when the `EditorApp` itself is notified, so the new
		// item must wake the parent — `set_active_file` only marks the cards
		// dirty, not the list that holds them.
		cx.notify();
	}

	pub(crate) fn create_new_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let label = format!("Untitled {}", self.files.len() + 1);
		self.push_block(window, cx, SharedString::from(label), None, FileKind::Text, None, None, SectionKind::Code);
	}

	/// Create a new, empty, untitled file block named `name` (e.g. `new file.txt`),
	/// open it as the active block, and add it to the preview. Used by the
	/// interactive menu's `open` flow when the requested path does not yet exist
	/// on disk — so "open file" works for both existing and to-be-created files.
	pub(crate) fn create_new_file_named(
		&mut self,
		name: &str,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		let label = if name.is_empty() {
			format!("Untitled {}", self.files.len() + 1)
		} else {
			name.to_string()
		};
		self.push_block(
			window,
			cx,
			SharedString::from(label.clone()),
			None,
			FileKind::Text,
			None,
			None,
			SectionKind::Code,
		);
		// A brand-new file must appear in the editable preview immediately.
		self.preview_text_edited.set(false);
		self.invalidate_doc();
		self.refresh_active_preview(window, cx);
		self.status = format!("New file: {}", label).into();
		cx.notify();
	}

	// ------------------------------------------------------------------
	// Opening / loading files
	// ------------------------------------------------------------------
	#[allow(dead_code)]
	pub(crate) fn open_file_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		// `FileDialog` is a blocking modal dialog. Opening it from inside an
		// `update` (which holds the `App` `RefCell`) re-enters the borrowed `App`
		// when the dialog pumps messages and gpui runs async tasks (e.g. the
		// blink cursor) — panicking with "RefCell already borrowed". Run the
		// dialog on a background thread and apply the result back on the main
		// thread where the `App` is free.
		let view = cx.entity().clone();
		let (tx, rx) = async_channel::unbounded();
		std::thread::spawn(move || {
			let _ = tx.send_blocking(FileDialog::new().pick_file());
		});
		cx.spawn_in(window, async move |_this, cx| {
			if let Ok(Some(path)) = rx.recv().await {
				let _ = cx.update(|window, cx| {
					view.update(cx, |this, cx| this.load_file(path, window, cx));
				});
			}
		})
		.detach();
	}

	pub(crate) fn load_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
		if let Some(idx) = self.files.iter().position(|f| f.path.as_ref() == Some(&path)) {
			self.files[idx].is_expanded = self.blocks_expand != BlocksExpand::Collapsed;
			self.set_active_file(self.files[idx].id, cx);
			self.status = format!("Focused {}", path.display()).into();
			cx.notify();
			return;
		}

		let file_name = path
			.file_name()
			.map(|n| n.to_string_lossy().to_string())
			.unwrap_or_else(|| "Unknown".to_string());
		let (label, parsed_role) = parse_filename_role(&file_name);

		let file_kind = if crate::types::IMAGE_EXTENSIONS.contains(
			&path
				.extension()
				.and_then(|e| e.to_str())
				.unwrap_or("")
				.to_lowercase()
				.as_str(),
		) {
			FileKind::Image
		} else {
			FileKind::Text
		};

		let content = if file_kind == FileKind::Text {
			match fs::read_to_string(&path) {
				Ok(text) => {
					self.status = format!("Opened: {}", label).into();
					Some(text)
				}
				Err(e) => {
					self.status = format!("Failed to read {}: {}", path.display(), e).into();
					None
				}
			}
		} else {
			self.status = format!("Opened image: {}", label).into();
			None
		};

		let path_clone = path.clone();
		self.push_block(window, cx, SharedString::from(label), Some(path_clone), file_kind, content, None, SectionKind::Code);
		// Inferred role from `<name>.<role>.<ext>` is recorded in the message
		// layer (not on the editor). Editors stay role-agnostic; the filename is
		// the only "sticky" bridge and is re-derived on every load.
		let role = parsed_role.unwrap_or(Role::User);
		if let Some(f) = self.files.iter().find(|f| f.path.as_ref() == Some(&path)) {
			self.message_roles.insert(f.id, role);
		}
		// A freshly (re)loaded file must reappear in the editable preview,
		// so drop any stale "user is mid-edit" flag that would otherwise
		// freeze the buffer and stop the per-turn toolboxes from
		// respawning for the reconnected file.
		self.preview_text_edited.set(false);
		self.invalidate_doc();
		self.refresh_active_preview(window, cx);
		cx.notify();
	}

	// ------------------------------------------------------------------
	// Saving
	// ------------------------------------------------------------------
	pub(crate) fn save_file(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
		let known_path = self
			.files
			.iter()
			.find(|f| f.id == id)
			.and_then(|f| f.path.clone());
		let path = match known_path {
			Some(p) => p,
			None => {
				// Unsaved file: ask for a path via a non-blocking dialog (see
				// `open_file_dialog` for why the dialog must not run inline).
				let name = format!(
					"{}.txt",
					self.files
						.iter()
						.find(|f| f.id == id)
						.map(|f| f.label.to_string())
						.unwrap_or_else(|| "Untitled".into())
				);
				let view = cx.entity().clone();
				let (tx, rx) = async_channel::unbounded();
				std::thread::spawn(move || {
					let _ = tx.send_blocking(FileDialog::new().set_file_name(&name).save_file());
				});
				cx.spawn_in(window, async move |_this, cx| {
					if let Ok(Some(p)) = rx.recv().await {
						let _ = cx.update(|window, cx| {
							view.update(cx, |this, cx| this.do_save_file(id, p, window, cx));
						});
					}
				})
				.detach();
				return;
			}
		};
		self.do_save_file(id, path, window, cx);
	}

    pub(crate) fn do_save_file(&mut self, id: EntityId, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
		let Some(file) = self.files.iter_mut().find(|f| f.id == id) else {
			return;
		};

		let text = file.editor.read(cx).value().to_string();
		match fs::write(&path, text) {
			Ok(()) => {
				file.path = Some(path.clone());
				file.is_dirty = false;
				file.markdown_rel_path = None;
				file.label = path
					.file_name()
					.map(|n| n.to_string_lossy().to_string())
					.unwrap_or_else(|| "Untitled".into())
					.into();
				self.status = format!("Saved {}", file.label).into();
				// No longer preview-only - remove from from_markdown set
				self.from_markdown.remove(&id);
				self.invalidate_doc();
				// Make new name appear in all preview modes immediately
				self.preview_text_edited.set(false);
				self.refresh_active_preview(window, cx);
				self.notify_card(id, cx);
				cx.notify();
			}
			Err(e) => {
				self.status = format!("Save failed: {}", e).into();
				cx.notify();
			}
		}
	}

	pub(crate) fn save_all(&mut self, _: &mut Window, cx: &mut Context<Self>) {
		if self.files.is_empty() {
			self.status = "No files selected".into();
			cx.notify();
			return;
		}
		let mut saved = 0usize;
		let ids: Vec<EntityId> = self.files.iter().map(|f| f.id).collect();
		for id in ids {
			let Some(file) = self.files.iter().find(|f| f.id == id) else {
				continue;
			};
			if file.file_kind == FileKind::Image
				|| file.file_kind == FileKind::LlamaParams
				|| file.file_kind == FileKind::LlamaThink
				|| file.file_kind == FileKind::LlamaAnswer
				|| file.file_kind == FileKind::LlamaMeta
				|| file.file_kind == FileKind::Tool
			{
				continue;
			}
			let Some(path) = file.path.clone() else {
				continue;
			};
			let text = file.editor.read(cx).value().to_string();
			if fs::write(&path, text).is_ok() {
				saved += 1;
				if let Some(f) = self.files.iter_mut().find(|f| f.id == id) {
					f.is_dirty = false;
					f.markdown_rel_path = None;
				}
				self.notify_card(id, cx);
			}
		}
		self.status = format!("Saved {} files", saved).into();
		cx.notify();
	}

	// ------------------------------------------------------------------
	// Closing
	// ------------------------------------------------------------------
	pub(crate) fn close_file(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
		if self.files.len() <= 1 {
			self.status = "Cannot close the last file".into();
			cx.notify();
			return;
		}
		if let Some(file) = self.files.iter().find(|f| f.id == id) {
			if file.is_dirty {
				self.pending_close_id = Some(id);
				self.show_confirm_dialog(window, cx);
				return;
			}
		}
		// Drop the message-layer role assignment for the closed editor.
		self.message_roles.remove(&id);
		self.drop_card_views(id);
		self.finish_close_file(id, cx);
	}

	pub(crate) fn close_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		// A preview-pane edit also counts as unsaved: the editable Text buffer
		// is the live source of truth while the user types there, but it never
		// flips a file's `is_dirty` until blurred/folded back into blocks.
		let preview_dirty =
			self.preview_text_edited.get() && self.preview_mode == PreviewMode::Text;
		if self.files.iter().any(|f| f.is_dirty) || preview_dirty {
			self.show_close_all_dialog(window, cx);
			return;
		}
		self.do_close_all(cx);
	}

	/// Unconditionally drop every open file and reset editor/preview state to a
	/// clean slate. Shared by the no-dirty fast path and the confirmed
	/// "Discard All" / "Save All" dialog actions.
	fn do_close_all(&mut self, cx: &mut Context<Self>) {
		self.files.clear();
		self.card_views.borrow_mut().clear();
		self.input_promoted.clear();
		self.editing_file_id = None;
		self.editing_pane = None;
		self.editor_focused.set(false);
		self.invalidate_doc();
		self.active_file_id = None;
		// Clear the "user owns the buffer" flag so the next `sync_preview_editors`
		// (triggered by the re-render below) rewrites the preview from the now
		// empty document instead of leaving the stale edited text on screen.
		self.preview_text_edited.set(false);
		self.status = "All files closed".into();
		cx.notify();
	}

	/// Confirmation shown by "Close All" when at least one file is dirty. A
	/// single prompt offers "Discard All" / "Save All" / "Cancel" so the user
	/// is never asked once per file.
	pub(crate) fn show_close_all_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let count = self.files.iter().filter(|f| f.is_dirty).count();
		let message = if count > 0 {
			format!(
				"{} file{} have unsaved changes. Discard all and close?",
				count,
				if count == 1 { "" } else { "s" }
			)
		} else {
			"The preview has unsaved changes. Discard all and close?".to_string()
		};
		let view = cx.entity().clone();
		window.open_dialog(cx, {
			let view = view.clone();
			move |dialog, _, _| {
				dialog
					.title("Unsaved Changes")
					.child(message.clone())
					.overlay_closable(false)
					.keyboard(false)
					.footer(
						h_flex()
							.gap_2()
							.justify_end()
							.child(
								Button::new("discard_all")
									.outline()
									.label("Discard All")
									.on_click({
										let view = view.clone();
										move |_, window, cx| {
											window.close_dialog(cx);
											view.update(cx, |this, cx| {
												this.do_close_all(cx);
											});
										}
									}),
							)
							.child(
								Button::new("save_all")
									.primary()
									.label("Save All")
									.on_click({
										let view = view.clone();
										move |_, window, cx| {
											window.close_dialog(cx);
											view.update(cx, |this, cx| {
												// Fold any live preview-pane edits back
												// into the file editors before saving,
												// otherwise those edits would be lost.
												if this.preview_text_edited.get()
													&& this.preview_mode == PreviewMode::Text
												{
													this.parse_preview_text_back(window, cx);
												}
												this.save_all(window, cx);
												this.do_close_all(cx);
											});
										}
									}),
							)
							.child(
								Button::new("cancel_all")
									.label("Cancel")
									.on_click(move |_, window, cx| {
										window.close_dialog(cx);
									}),
							),
					)
			}
		});
	}

	pub(crate) fn finish_close_file(&mut self, id: EntityId, cx: &mut Context<Self>) {
		let Some(index) = self.files.iter().position(|f| f.id == id) else {
			return;
		};
		let new_active = if self.files.len() <= 1 {
			None
		} else if Some(id) == self.active_file_id {
			Some(self.files[index.min(self.files.len() - 2)].id)
		} else {
			self.active_file_id
		};

		self.files.remove(index);
		self.message_roles.remove(&id);
		self.input_promoted.remove(&id);
		if self.editing_file_id == Some(id) {
			self.editing_file_id = None;
			self.editing_pane = None;
			// The live editor was just closed; clear the focus flag so
			// preview sync can resume writing to the preview Inputs.
			self.editor_focused.set(false);
		}
		self.drop_card_views(id);
		self.invalidate_doc();
		// Closing changes the document, so let the preview buffer resync
		// (a stale "user is mid-edit" flag would otherwise freeze it and
		// hide the per-turn toolboxes).
		self.preview_text_edited.set(false);
		let new_active = if self.files.is_empty() { None } else { new_active };
		if self.active_file_id != new_active {
			self.active_file_id = new_active;
			if let Some(a) = new_active {
				self.notify_card(a, cx);
			}
		}
		self.pending_close_id = None;
		self.status = "File closed".into();
		cx.notify();
	}

	pub(crate) fn show_confirm_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let Some(id) = self.pending_close_id else { return };
		let label = self
			.files
			.iter()
			.find(|f| f.id == id)
			.map(|f| f.label.to_string())
			.unwrap_or_default();
		let view = cx.entity().clone();
		window.open_dialog(cx, {
			let view = view.clone();
			move |dialog, _, _| {
				dialog
					.title("Unsaved Changes")
					.child(format!("{} has unsaved changes. Save before closing?", label))
					.overlay_closable(false)
					.keyboard(false)
					.footer(
						h_flex()
							.gap_2()
							.justify_end()
							.child(
								Button::new("discard")
									.outline()
									.label("Discard")
									.on_click({
										let view = view.clone();
										move |_, window, cx| {
											window.close_dialog(cx);
											view.update(cx, |this, cx| {
												if let Some(id) = this.pending_close_id.take() {
													this.finish_close_file(id, cx);
												}
											});
										}
									}),
							)
							.child(
								Button::new("save")
									.primary()
									.label("Save")
									.on_click({
										let view = view.clone();
										move |_, window, cx| {
											window.close_dialog(cx);
											view.update(cx, |this, cx| {
												if let Some(id) = this.pending_close_id.take() {
													this.save_file(id, window, cx);
													this.finish_close_file(id, cx);
												}
											});
										}
									}),
							)
							.child(
								Button::new("cancel")
									.label("Cancel")
									.on_click({
										let view = view.clone();
										move |_, window, cx| {
											window.close_dialog(cx);
											view.update(cx, |this, _| this.pending_close_id = None);
										}
									}),
							),
					)
			}
		});
	}

	// ------------------------------------------------------------------
	// Block ordering / expand
	// ------------------------------------------------------------------
	pub(crate) fn move_up(&mut self, id: EntityId, cx: &mut Context<Self>) {
		if let Some(pos) = self.files.iter().position(|f| f.id == id) {
			if pos > 0 {
			self.files.swap(pos, pos - 1);
			self.invalidate_doc();
			self.remeasure_lists();
			self.notify_card(id, cx);
			cx.notify();
			}
		}
	}

	pub(crate) fn move_down(&mut self, id: EntityId, cx: &mut Context<Self>) {
		if let Some(pos) = self.files.iter().position(|f| f.id == id) {
			if pos < self.files.len() - 1 {
			self.files.swap(pos, pos + 1);
			self.invalidate_doc();
			self.remeasure_lists();
			self.notify_card(id, cx);
			cx.notify();
			}
		}
	}

	pub(crate) fn toggle_expand(&mut self, id: EntityId, _: &mut Window, cx: &mut Context<Self>) {
		if let Some(pos) = self.files.iter().position(|f| f.id == id) {
			if let Some(file) = self.files.iter_mut().find(|f| f.id == id) {
				file.is_expanded = !file.is_expanded;
			}
			self.set_active_file(id, cx);
			// The card's height just changed (collapsed header <-> expanded
			// body); tell the list to re-measure just that row so the
			// scroll position and the preview pane stay correct.
			self.editor_list.remeasure_items(pos..pos + 1);
			self.remeasure_lists();
			self.notify_card(id, cx);
			// An individual toggle may have broken the uniform all-expanded /
			// all-collapsed assumption the global toggle buttons rely on, so
			// recompute the global state (and thus the toolbar button state).
			self.recompute_blocks_expand();
			cx.notify();
		}
	}

	/// Recompute the global `blocks_expand` state from the current per-block
	/// states. Called after any per-block expand toggle; if every block shares
	/// the same expand state the matching global toggle reads as engaged, else
	/// it falls back to `Mixed`.
	fn recompute_blocks_expand(&mut self) {
		if self.files.is_empty() {
			self.blocks_expand = BlocksExpand::Mixed;
			return;
		}
		let all_expanded = self.files.iter().all(|f| f.is_expanded);
		let all_collapsed = self.files.iter().all(|f| !f.is_expanded);
		self.blocks_expand = if all_expanded {
			BlocksExpand::Expanded
		} else if all_collapsed {
			BlocksExpand::Collapsed
		} else {
			BlocksExpand::Mixed
		};
	}

	/// Apply a uniform expand state to every block and switch the global toggle
	/// state accordingly. Wakes each affected card and re-measures the lists so
	/// the editor and preview panes stay in sync.
	fn set_all_expanded(&mut self, expand: bool, cx: &mut Context<Self>) {
		for file in &mut self.files {
			file.is_expanded = expand;
		}
		self.blocks_expand = if expand {
			BlocksExpand::Expanded
		} else {
			BlocksExpand::Collapsed
		};
		self.invalidate_doc();
		self.remeasure_lists();
		for id in self.files.iter().map(|f| f.id).collect::<Vec<_>>() {
			self.notify_card(id, cx);
		}
	}

	/// Exclusive "Collapse All" toggle. When disengaged (Mixed or Expanded) it
	/// collapses every block and engages the Collapsed state; when already
	/// Collapsed it disengages (back to Mixed) without changing the blocks.
	pub(crate) fn toggle_collapse_all(&mut self, cx: &mut Context<Self>) {
		if self.blocks_expand == BlocksExpand::Collapsed {
			self.blocks_expand = BlocksExpand::Mixed;
		} else {
			self.set_all_expanded(false, cx);
		}
		cx.notify();
	}

	/// Exclusive "Expand All" toggle. See `toggle_collapse_all` (mirrored).
	pub(crate) fn toggle_expand_all(&mut self, cx: &mut Context<Self>) {
		if self.blocks_expand == BlocksExpand::Expanded {
			self.blocks_expand = BlocksExpand::Mixed;
		} else {
			self.set_all_expanded(true, cx);
		}
		cx.notify();
	}

	/// Mark the virtualized editor/preview lists for re-measurement. Call this
	/// whenever a card's rendered height can change without the item *count*
	/// changing (reorder, view-mode switch, live edit) so the list doesn't
	/// keep a stale cached height for an item.
	pub(crate) fn remeasure_lists(&self) {
		self.editor_list.remeasure();
		self.preview_list.remeasure();
	}

	/// Toggle whether a block's text is embedded in the preview / prompt. When
	/// off, the block is skipped by `build_doc` (so it disappears from every
	/// preview rendering) but remains fully editable in the editor pane.
	pub(crate) fn toggle_include_in_preview(
		&mut self,
		id: EntityId,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		if let Some(file) = self.files.iter_mut().find(|f| f.id == id) {
			file.include_in_preview = !file.include_in_preview;
			self.invalidate_doc();
			self.refresh_active_preview(window, cx);
			self.notify_card(id, cx);
			cx.notify();
		}
	}

	/// Toggle whether a code block's content is sent raw (without path/fence) in
	/// the chat output. When on, only the raw content is included, useful for
	/// system prompts or content that should not include markdown metadata.
	pub(crate) fn toggle_include_raw(
		&mut self,
		id: EntityId,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		if let Some(file) = self.files.iter_mut().find(|f| f.id == id) {
			file.include_raw = !file.include_raw;
			self.invalidate_doc();
			self.refresh_active_preview(window, cx);
			self.notify_card(id, cx);
			cx.notify();
		}
	}

	// ------------------------------------------------------------------
	// Signatures
	// ------------------------------------------------------------------
	pub(crate) fn toggle_view_mode(
		&mut self,
		id: EntityId,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		if let Some(file) = self.files.iter_mut().find(|f| f.id == id) {
			match file.view_mode {
				FileViewMode::Text => {
					if file.signature_editor.read(cx).value().is_empty() {
						let content = file.editor.read(cx).value().to_string();
						let ext = file
							.path
							.as_ref()
							.and_then(|p| p.extension())
							.and_then(|e| e.to_str())
							.unwrap_or("");
						let (sig, count) = extract_signatures(&content, ext);
						file.signature_editor
							.update(cx, |e, cx| e.set_value(SharedString::from(sig), window, cx));
						file.signature_count = count;
					}
					file.view_mode = FileViewMode::Signatures;
				}
				FileViewMode::Signatures => {
					file.view_mode = FileViewMode::Text;
				}
			}
			self.set_active_file(id, cx);
			self.invalidate_doc();
			// Switching a file between full-text and signatures changes the
			// content baked into the Text buffer, so regenerate it from the
			// canonical doc (force) to stay identical to ChatML/Stat.
			self.refresh_active_preview(window, cx);
			self.remeasure_lists();
			self.notify_card(id, cx);
			cx.notify();
		}
	}

	pub(crate) fn refresh_signatures(
		&mut self,
		id: EntityId,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		if let Some(file) = self.files.iter_mut().find(|f| f.id == id) {
			let content = file.editor.read(cx).value().to_string();
			let ext = file
				.path
				.as_ref()
				.and_then(|p| p.extension())
				.and_then(|e| e.to_str())
				.unwrap_or("");
			let (sig, count) = extract_signatures(&content, ext);
			file.signature_editor
				.update(cx, |e, cx| e.set_value(SharedString::from(sig), window, cx));
			file.signature_count = count;
			self.notify_card(id, cx);
			cx.notify();
		}
	}
}


impl EditorApp {
	pub(crate) fn paste_blocks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let mut paths: Vec<PathBuf> = Vec::new();

		if let Ok(_clip) = Clipboard::new() {
			let mut files: Vec<String> = Vec::new();
			if formats::FileList.read_clipboard(&mut files).is_ok() {
				for p in files.iter().map(PathBuf::from) {
					if p.is_dir() {
						paths.extend(Self::collect_files_under(&p));
					} else if p.is_file() && Self::is_supported_file(&p) {
						paths.push(p);
					}
				}
			}

			if paths.is_empty() {
				let mut text = String::new();
				if formats::Unicode.read_clipboard(&mut text).is_ok() {
					for token in text.split_whitespace() {
						let p = PathBuf::from(token.trim_matches('\"'));
						if p.is_dir() {
							paths.extend(Self::collect_files_under(&p));
						} else if p.is_file() && Self::is_supported_file(&p) {
							paths.push(p);
						}
					}
				}
			}
		}

		if paths.is_empty() {
			self.status = "No supported files found in clipboard".into();
			cx.notify();
			return;
		}

		// Deduplicate and cap so pasting a huge directory tree doesn't build an
		// element tree big enough to overflow the stack during layout.
		paths.sort();
		paths.dedup();
		if paths.len() > crate::types::MAX_AUTOLOAD_FILES {
			self.status = format!(
				"Too many files ({}); loaded first {}.",
				paths.len(),
				crate::types::MAX_AUTOLOAD_FILES
			)
			.into();
			paths.truncate(crate::types::MAX_AUTOLOAD_FILES);
		}

		let mut loaded = 0usize;
		for path in paths {
			self.load_file(path, window, cx);
			loaded += 1;
		}
		self.status = format!("Pasted {} files", loaded).into();
		cx.notify();
	}
}
