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
use crate::sync_doc::slot::{SlotId, SlotModel};
use crate::services::preview::{
	doc_to_chat, lang_for_ext, parse_filename_role, role_from_str,
};
use crate::services::tree::{build_tree, find_common_parent, render_tree};
use crate::types::{
	AppSettings, ExplorerNode, FileBlock, FileKind, FileViewMode, PreviewDoc, PreviewMode,
	EXPLORER_WIDTH, PREVIEW_WIDTH,
};
use crate::sync_doc::{Caret, RopeDoc, SyncPump};
use crate::ui::block::{BlockView, ParamsReadoutView};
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
use serde::{Deserialize, Serialize};
use clipboard_win::{Clipboard, formats, Getter, set_clipboard_string};

mod settings;
mod files;
mod explorer;
#[cfg(feature = "api-only")]
#[path = "api_agent.rs"]
mod llama_agent;
#[cfg(not(feature = "api-only"))]
mod llama_agent;
mod preview;

fn workspace_subdir(name: &str) -> Option<PathBuf> {
	let exe = std::env::current_exe().ok()?;
	let exe_dir = exe.parent()?.to_path_buf();

	let mut current = exe_dir.clone();
	let mut found = false;
	loop {
		if current.join("Cargo.toml").exists() {
			found = true;
			break;
		}
		match current.parent() {
			Some(parent) => current = parent.to_path_buf(),
			None => break,
		}
	}
	if !found {
		current = exe_dir;
	}

	let dir = current.join(name);
	let _ = fs::create_dir_all(&dir);
	Some(dir)
}

/// Resolve the persistent `_notes` folder (see `workspace_subdir`).
fn notes_root_dir() -> Option<PathBuf> {
	workspace_subdir("_notes")
}

/// Resolve the persistent `_models` folder. Individual `.gguf` models are linked
/// here as symlinks from wherever they live on disk.
fn models_root_dir() -> Option<PathBuf> {
	workspace_subdir("_models")
}

// =============================================================================
// Root application model
// =============================================================================

pub struct EditorApp {
	pub files: Vec<FileBlock>,
	/// Slot-based virtual document: the ordered, typed source of truth that the
	/// slot architecture migrates the editor onto. During the incremental
	/// migration it is kept mirrored from `self.files` (see `sync_slots_from_files`)
	/// and used by the preview renderers as a read path; writes will be routed
	/// through it in later phases.
	pub slot_model: RefCell<SlotModel>,
	/// Maps each `FileBlock` entity id to its slot in `slot_model`, so the
	/// mirror can update the right slot instead of recreating it every pass.
	pub slot_ids: RefCell<std::collections::HashMap<EntityId, SlotId>>,
	/// Ids of blocks created by pasting markdown. These are preview-only until written to disk.
	pub from_markdown: HashSet<EntityId>,
	/// Directory used as the base for relative paths produced by the "to files"
	/// action. Mirrors the most recently selected explorer root.
	pub last_root: Option<PathBuf>,
	/// Whether the "to files" action may overwrite existing files on disk.
	/// Defaults to `false` so a paste never silently clobbers a file.
	pub to_files_overwrite: bool,
	pub active_file_id: Option<EntityId>,
	/// The file whose body `Input` currently has focus. Only this file renders a
	/// live (editable) `Input`; all other expanded files render as cached static
	/// text. This keeps scrolling the editor list fast. NOTE: `gpui_component`'s
	/// `Input` does *not* repaint the whole document — its `TextElement`
	/// computes a visible range before laying out lines. The cost of scrolling
	/// large files should be profiled rather than attributed to full-document
	/// painting; the more likely culprits are `set_value`/replace churn,
	/// display-map invalidation, and whole-preview serialization.
	pub editing_file_id: Option<EntityId>,
	/// Which pane currently hosts the live, editable `Input` for
	/// `editing_file_id`. Only one pane mounts the live `Input` for a given
	/// file at a time, so a single `editor_entity` is never double-mounted
	/// across the editor and preview panes (which would lay out/prepaint it
	/// twice). Both panes stay editable — hovering a card activates editing in
	/// *that* pane — but only the active pane renders the live `Input`.
	pub editing_pane: Option<BlockView>,
	/// Files that have been focused at least once and were therefore promoted
	/// from a cheap static `div` to a real `Input`. Once promoted a file stays
	/// an `Input` for the rest of its life and only toggles between live
	/// (editable, when it is `editing_file_id` in the hovered `editing_pane`)
	/// and `disabled` (read-only). It must never fall back to a `div`, because
	/// swapping the element type steals focus and loses the caret/scroll — the
	/// "input turns back into a div" bug. New (never-focused) files still spawn
	/// as `div`s so a long list stays cheap.
	pub input_promoted: HashSet<EntityId>,
	pub pending_close_id: Option<EntityId>,
	pub status: SharedString,

	pub show_ascii_tree: bool,
	pub show_explorer: bool,
	pub show_editors: bool,
	pub show_preview: bool,
	/// Global expand/collapse state of all blocks, set by the mutually-exclusive
	/// "Collapse All" / "Expand All" toolbar toggles. `Mixed` when neither is
	/// engaged.
	pub blocks_expand: BlocksExpand,

	// Pixel widths of the explorer (left) and preview (right) panes. The editor
	// pane in the middle absorbs the remaining space, so only the two outer
	// panes need an explicit width. Persisted to `gpui_editor_settings.toml`.
	pub explorer_width: f32,
	pub preview_width: f32,
	// Active splitter drag, if any, plus the anchor used to compute the new
	// width from the pointer's horizontal delta.
	pub resizing: Option<Resizer>,
	pub resize_start_x: f32,
	pub resize_start_width: f32,

	// How the preview pane renders the shared `PreviewDoc`: a single combined
	// markdown text, one collapsible card per file, or the exact chat-template
	// (ChatML) sent to the model.
	pub preview_mode: PreviewMode,

	pub notes_root: Option<PathBuf>,
	// Persistent `_models` root. Model paths are stored in settings TOML
	// (created/added by the "📦 Models paste/select" button).
	pub models_root: Option<PathBuf>,
	// List of model paths stored in settings TOML.
	pub model_paths: Vec<String>,
	// Developer diagnostics toggle (🐞 toolbar button / `--verbose` /
	// `--debug`). Mirrored into the process-wide `llama_wrapper::set_verbose`.
	pub verbose: bool,
	// Discovered virtual API providers (not yet saved to file).
	pub virtual_providers: Vec<crate::types::VirtualProvider>,
	// The active LLM parameters (model path, samplers, ...). This is the
	// authoritative source of truth, kept in sync with the editable params
	// block and persisted to disk, so inference always uses the user's last
	// choice even after the params block is closed or the app restarts.
	pub llama_params: LlamaParams,
	// Subscription that mirrors edits to the params block back into `llama_params`.
	pub _params_subscription: Option<Subscription>,
	// Live, read-only readout (resolved ctx/ngl/VRAM/RAM + advice) shown above
	// the Llama params editor. One view per pane, each subscribing directly to
	// the params `InputState` so it re-renders per keystroke — independent of the
	// parent `EditorApp` render gating that otherwise only refreshes on blur.
	pub params_readout_views: RefCell<HashMap<BlockView, Entity<ParamsReadoutView>>>,
	// On-demand exact ChatML (chat-template) render. Populated when the user
	// selects the ChatML preview mode, and shown in that mode's pane.
	pub exact_preview: String,
	// Signature (active model path + role/content of every message) of the chat
	// last rendered into `exact_preview`, and the signature currently being
	// rendered. Used to auto-refresh the ChatML pane only when the content or
	// the active model actually changes.
	pub exact_preview_sig: String,
	pub exact_preview_pending: String,
	// Statistics view state: the token count of the ChatML text, computed with
	// the current model's tokenizer (the only source of truth for token cost).
	// Populated lazily when the Stat preview mode is active, or on demand via the
	// "Count tokens" button. `None` while uncomputed / model not yet resident.
	pub stat_tokens: Option<usize>,
	// Signature of the ChatML text the token count was computed for, plus the one
	// currently in flight. Used to re-count only when the content or active
	// model actually changes.
	pub stat_sig: String,
	pub stat_pending: String,
	// Monotonic generation guards mirroring the ChatML exact-render path, so a
	// fast burst of edits only keeps the latest token count in flight.
	pub stat_gen: Cell<u64>,
	pub stat_debounce_gen: Cell<u64>,
	// Monotonic generation for ChatML exact-renders. Each new render (and each
	// re-armed debounce) bumps it; a background render that resolves with a
	// stale generation is dropped, so only the latest request survives a fast
	// typing burst. See `render_exact_preview` / `ensure_exact_preview`.
	pub chatml_render_gen: Cell<u64>,
	// Cached ChatML signature keyed by `doc_revision` + active model path. It
	// stores the already-built `Chat` alongside the signature string so the
	// message body is formatted once per revision and reused by
	// `render_exact_preview` instead of being rebuilt a second time.
	pub chatml_sig_cache: RefCell<Option<(u64, String, String, Chat)>>,
	// The chat composition layer: which editor plays which role. Keyed by editor
	// id. This lives *outside* FileBlock — editors are pure content and know
	// nothing about roles. A role is either inferred from a `<name>.<role>.<ext>`
	// filename on load (the "sticky" hint) or set explicitly by the user.
	pub message_roles: HashMap<EntityId, Role>,
	// When false (default), every block becomes its own chat message / `# @role`
	// turn, so consecutive same-role blocks are NOT collapsed. Turn it on to
	// merge consecutive same-role messages into a single one (see
	// `doc_to_chat` / `doc_to_role_markdown`). Off by default because the merge
	// used to hide individual messages in ChatML mode when roles repeated.
	pub merge_sequential_roles: bool,
	pub tree: Vec<ExplorerNode>,

	// Interactive menu state for the agent (and for `@@` typed directly into
	// assistant blocks). The menu is just TEXT inserted at a cursor offset —
	// exactly like the user typing or the LLM streaming an answer. We remember
	// only `menu_start`: the absolute byte offset in the block's buffer where
	// the menu text begins (right after the `@@` line's terminating newline).
	// The end of the region we own is always the caret at the moment of an
	// Enter (i.e. from `menu_start` up to and including the selection line the
	// user just typed), so each step deletes exactly `[menu_start, caret)` and
	// re-inserts the new screen at the same offset. On finish we delete
	// `[menu_start, caret)` and insert the result there. The region is never
	// recomputed from anything but the caret, so every edit is a precise
	// in-place replace at the cursor: no whole-buffer rewrite, no stray
	// newlines, and the caret lands right after the inserted text.
	pub menu_session: MenuSession,
	/// Byte offset in the block's buffer where the current menu text begins
	/// (right after the `@@` line that opened it). `None` when no live menu
	/// is open in that block.
	pub menu_start: Option<usize>,
	/// Which editor currently owns the live menu (None = preview editor,
	/// Some(id) = file block). Used to avoid cross-editor interference.
	pub menu_owner: Option<Option<EntityId>>,
	/// When a numbered-choice screen gets a non-number selection
	/// (e.g. `a1`), the default is to show the error and repeat
	/// the *same* selector so the LLM/user can pick a proper number.
	/// When this is `true`, the menu instead exits and keeps the
	/// bad input as leftover context (mirrors a "wrong tool call").
	pub menu_bad_selection_exits: bool,
	// Re-entrancy guard: true while a streaming agent run is in flight. Prevents
	// the menu's `generate` action (dispatched from inside the running agent's
	// own tool bridge) from spawning a second concurrent run.
	pub agent_running: bool,
	// True while a one-shot LLM send (`send_to_llama`) is streaming tokens into
	// the live Think/Answer blocks. Used to suppress preview reconciliation
	// (blur / mode-switch / keystroke) that would otherwise stomp the streaming
	// answer or close the transient output blocks.
	pub llm_streaming: bool,
	// Re-entrancy guard while a live command is mutating an editor from inside
	// its own change subscription.
	pub cmd_processing: bool,

	// Editable preview panes (Text = combined markdown, ChatML = exact template).
	// NEW ARCHITECTURE: only the *active* pane hosts a live Input. Inactive previews
	// are rendered as plain divs showing the canonical text, so set_value on a
	// hidden Input never runs while typing and cannot steal focus. This mirrors
	// the central column where only the focused file is a live Input.
	pub preview_editor: Entity<InputState>,
	pub preview_scroll: Cell<Point<Pixels>>,
	pub chatml_editor: Entity<InputState>,
	pub chatml_scroll: Cell<Point<Pixels>>,
	pub preview_syncing: Cell<bool>,
	pub editor_focused: Cell<bool>,
	pub editor_focus_sub: Option<Subscription>,
	pub _preview_sub: Option<Subscription>,
	pub _chatml_sub: Option<Subscription>,
	// NEW: focus tracking for preview panes — only one of editor/preview/chatml
	// should be focused at a time. When a file is focused we clear preview focus,
	// and vice-versa. This makes inactive panes render as divs (grayed).
	pub preview_focused: Cell<bool>,
	pub chatml_focused: Cell<bool>,
	pub preview_focus_sub: Option<Subscription>,
	pub chatml_focus_sub: Option<Subscription>,

	/// Subscription that routes [`SlotEvent`]s emitted by `slot_model` back to
	/// the affected card(s) via `notify_card`. Set up once the `EditorApp`
	/// entity exists (the construction-time mirror could not subscribe because
	/// `cx` / the entity were not available yet — see `setup_slot_subscription`).
	/// Holds the subscriber handle returned by `SlotModel::subscribe`.
	pub slot_subscription: Option<usize>,

	/// Guard that marks the `slot_model` mirror as stale. `sync_slots_from_files`
	/// only re-mirrors when this is set; the per-frame `refresh_active_preview`
	/// no longer re-mirrors on every call (Phase 4: slots are the source of
	/// truth for edits, so full re-mirrors are the exception, not the rule).
	pub slot_mirror_dirty: Cell<bool>,

	// --- Cached canonical preview document -------------------------------
	pub doc_revision: Cell<u64>,
	pub preview_doc_cache: RefCell<Option<PreviewDoc>>,
	pub preview_doc_rev: Cell<u64>,
	pub preview_combined_cache: RefCell<Option<String>>,
	pub preview_combined_rev: Cell<u64>,
	// Cached role-markdown (Text preview) — same idea as combined cache.
	pub preview_role_cache: RefCell<Option<String>>,
	pub preview_role_rev: Cell<u64>,

	// --- List virtualization state -----------------------------------------
	// Persisted `ListState` for the editor / preview / explorer panes. Keeping
	// the state across frames preserves scroll position and the per-item height
	// cache; we only `splice` (item count changes) or `remeasure` (a
	// card's height changed: expand/collapse, reorder, live edit) so the
	// list re-lays out only the items that actually changed. This is what
	// makes the editor/preview/explorer scroll fast with thousands of items.
	pub editor_list: ListState,
	pub preview_list: ListState,
	pub explorer_list: ListState,

	/// Flat path order of the rows rendered in the explorer on the last frame.
	/// Used to re-anchor the explorer scroll position (by path) when the tree
	/// is structurally changed by a folder expand/collapse, so the viewport
	/// doesn't jump to the top.
	pub explorer_rows_cache: RefCell<Vec<PathBuf>>,

	// Per-card `View`s, keyed by `(file_id, pane)`. A card only re-renders when
	// its view is explicitly notified (see `notify_card`), so a full
	// `EditorApp` re-render — e.g. a keystroke rebuilding the preview document
	// — no longer repaints unchanged cards. Created lazily by `card_view`.
	pub card_views: RefCell<HashMap<(EntityId, BlockView), Entity<BlockCard>>>,

	// Coalescing flag for the preview resync from a *file* editor edit
	// (file → preview direction). A burst of keystrokes in a file editor defers
	// `refresh_active_preview` to one update per frame; the heavy work there is
	// the *guarded* slot mirror, which is a cheap no-op when the file set is
	// stable, so this stays per-frame (unlike the preview → file live sync,
	// which is throttled separately by `live_sync_gen`).
	pub preview_sync_scheduled: Cell<bool>,

	// Coalescing flag for the expensive derived-view refresh (exact ChatML
	// template render + stat tokens) during live typing. A key-repeat burst
	// (holding a key) fires `live_sync_exact_preview` every frame; regenerating
	// the whole ChatML document on *every* one of those frames blocks the main
	// thread and starves input (only a few chars render, then it stalls until
	// key-up). This flag collapses that per-frame work into a single debounced
	// pass that runs only after typing settles (see `schedule_derived_refresh`).
	pub derived_preview_scheduled: Cell<bool>,

	// Generation guard for the throttled live-sync timer. The per-keystroke live
	// sync (`live_sync_exact_preview` / `live_sync_from_chatml`) reparses the
	// whole preview buffer and rewrites every slot on each run; running it on
	// every frame of a key-repeat burst blocks the main thread and starves
	// input (only a few chars render, then it stalls until key-up, and the
	// other editors don't catch up until then). We therefore throttle it to a
	// timer (~10/sec) so the heavy work is spread out while the focused Input
	// keeps rendering keystrokes and the other editors stay live.
	pub live_sync_gen: Cell<u64>,

	// True while the user is actively editing the Text preview buffer (a
	// keystroke set it; folding the edit back into the doc clears it). While
	// true, `sync_preview_editors` leaves the buffer untouched so live typing is
	// never clobbered — but any document change funnels through
	// `refresh_active_preview`, which first folds the edit back in (so the new
	// buffer is generated from the *merged* doc, never discarding keystrokes).
	pub preview_text_edited: Cell<bool>,

	// Mirror of `preview_text_edited` for the ChatML preview pane. While true,
	// `sync_chatml_editor` leaves the buffer untouched (it is already skipped
	// while focused, but this also gates the live doc fold-in) and the edit is
	// folded back into the canonical document (and thus every other preview
	// mode) on blur, so an edit typed in ChatML propagates to Text / Blocks /
	// Stat exactly like an edit typed in Text.
	pub chatml_text_edited: Cell<bool>,

}

/// Which splitter is currently being dragged (or would be, for hit-testing).
/// `Explorer` sits between the explorer and editor panes; `Preview` sits
/// between the editor and preview panes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Resizer {
	Explorer,
	Preview,
}

/// Global expand/collapse state of every block, driven by the two exclusive
/// "Collapse All" / "Expand All" toolbar toggles. `Mixed` means neither toggle
/// is engaged (the individual blocks may be in any combination of states).
#[derive(Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BlocksExpand {
	#[default]
	Mixed,
	Collapsed,
	Expanded,
}

impl EditorApp {
	// ------------------------------------------------------------------
	// Construction
	// ------------------------------------------------------------------
	/// True while a live interactive `@@` menu is *navigating* (open and not yet
	/// collapsed to a result). Used to defer the heavy preview resync during
	/// menu stepping: the appended screen text is transient scaffolding, so the
	/// preview/blocks don't need to track every navigation step — only the final
	/// exit result. Skipping the per-step refresh is what stops the preview from
	/// blinking on every menu selection.
	pub fn is_menu_active(&self) -> bool {
		self.menu_session.is_open()
	}

		pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
		let preview_editor = EditorApp::new_markdown_input(window, cx, "Combined preview — edits sync back to the files…");
		preview_editor.read(cx).focus_handle(cx).tab_stop(false);
		let chatml_editor = EditorApp::new_chatml_input(window, cx);
		chatml_editor.read(cx).focus_handle(cx).tab_stop(false);
		let mut app = 		Self {
			files: Vec::new(),
			slot_model: RefCell::new(SlotModel::new()),
			slot_ids: RefCell::new(std::collections::HashMap::new()),
			from_markdown: HashSet::new(),
			last_root: None,
			to_files_overwrite: false,
			active_file_id: None,
			editing_file_id: None,
			editing_pane: None,
			input_promoted: HashSet::new(),
			pending_close_id: None,
			status: "Ready. Open files or pick a folder to explore.".into(),
			show_ascii_tree: true,
			show_explorer: true,
			show_editors: true,
			show_preview: true,
			blocks_expand: BlocksExpand::Mixed,
			explorer_width: EXPLORER_WIDTH,
			preview_width: PREVIEW_WIDTH,
			resizing: None,
			resize_start_x: 0.0,
			resize_start_width: 0.0,
			preview_mode: PreviewMode::Blocks,
			notes_root: None,
			models_root: None,
			model_paths: Vec::new(),
			verbose: false,
			virtual_providers: Vec::new(),
			llama_params: LlamaParams::default(),
			_params_subscription: None,
			params_readout_views: RefCell::new(HashMap::new()),
			exact_preview: String::new(),
			exact_preview_sig: String::new(),
			exact_preview_pending: String::new(),
			stat_tokens: None,
			stat_sig: String::new(),
			stat_pending: String::new(),
			stat_gen: Cell::new(0),
			stat_debounce_gen: Cell::new(0),
			chatml_render_gen: Cell::new(0),
			chatml_sig_cache: RefCell::new(None),
			message_roles: HashMap::new(),
			merge_sequential_roles: false,
			tree: Vec::new(),
			menu_session: MenuSession::new(build_default_tree()),
			menu_start: None,
			menu_owner: None,
			menu_bad_selection_exits: false,
			agent_running: false,
			llm_streaming: false,
			cmd_processing: false,
			preview_editor: preview_editor.clone(),
			preview_scroll: Cell::new(gpui::Point::new(px(0.), px(0.))),
			chatml_editor: chatml_editor.clone(),
			chatml_scroll: Cell::new(gpui::Point::new(px(0.), px(0.))),
			preview_syncing: Cell::new(false),
			editor_focused: Cell::new(false),
			editor_focus_sub: None,
			_preview_sub: None,
			_chatml_sub: None,
			preview_focused: Cell::new(false),
			chatml_focused: Cell::new(false),
			preview_focus_sub: None,
			chatml_focus_sub: None,
			slot_subscription: None,
			slot_mirror_dirty: Cell::new(true),
			doc_revision: Cell::new(0),
			preview_doc_cache: RefCell::new(None),
			preview_doc_rev: Cell::new(0),
			preview_combined_cache: RefCell::new(None),
			preview_combined_rev: Cell::new(0),
			preview_role_cache: RefCell::new(None),
			preview_role_rev: Cell::new(0),
			preview_sync_scheduled: Cell::new(false),
			derived_preview_scheduled: Cell::new(false),
			live_sync_gen: Cell::new(0),
			preview_text_edited: Cell::new(false),
			chatml_text_edited: Cell::new(false),
			card_views: RefCell::new(HashMap::new()),
			editor_list: ListState::new(0, ListAlignment::Top, px(300.))
				.with_uniform_item_height(px(120.)),
			preview_list: ListState::new(0, ListAlignment::Top, px(300.))
				.with_uniform_item_height(px(120.)),
			explorer_list: ListState::new(0, ListAlignment::Top, px(300.))
				.with_uniform_item_height(px(28.)),
			explorer_rows_cache: RefCell::new(Vec::new()),
		};
		if let Some(settings) = EditorApp::load_settings() {
			app.show_explorer = settings.show_explorer;
			app.show_editors = settings.show_editors;
			app.show_preview = settings.show_preview;
			app.explorer_width = settings.explorer_width.clamp(120.0, 1000.0);
			app.preview_width = settings.preview_width.clamp(120.0, 1000.0);
			app.llama_params = settings.llama_params;
			app.blocks_expand = settings.blocks_expand;
			app.model_paths = settings.model_paths;
			app.verbose = settings.verbose;
		}
		// Mirror the persisted toggle into the process-wide diagnostic gate.
		// CLI `--verbose` / `--debug` only ever forces diagnostics ON and the
		// settings file likewise never turns them off here; the button state
		// is reconciled with the effective process-wide value either way.
		app.verbose = app.verbose || crate::common::llama_wrapper::verbose_enabled();
		if app.verbose {
			crate::common::llama_wrapper::set_verbose(true);
		}
		if !app.llama_params.model_path.is_empty() && !app.model_paths.contains(&app.llama_params.model_path) {
			app.model_paths.push(app.llama_params.model_path.clone());
		}
		if let Ok(arg_model) = std::env::var("LLAMA_MODEL_PATH") {
			if !arg_model.trim().is_empty() {
				app.llama_params.model_path = arg_model.trim().to_string();
				if !app.model_paths.contains(&app.llama_params.model_path) {
					app.model_paths.push(app.llama_params.model_path.clone());
				}
			}
		}
		app.create_new_file(window, cx);
		if let Some(notes) = notes_root_dir() {
			app.notes_root = Some(notes.clone());
			let mut root = ExplorerNode::new(notes.clone(), true);
			root.children = Self::load_top_level(&notes);
			root.loaded = true;
			root.expanded = true;
			app.tree.push(root);
			app.status = format!("Root: {}", notes.display()).into();
		}
		if let Some(models) = models_root_dir() {
			app.models_root = Some(models.clone());
			let mut root = ExplorerNode::new(models.clone(), true);
			root.children = app.load_models_root_children(&models);
			root.loaded = true;
			root.expanded = true;
			app.tree.push(root);
		}
		if let Ok(default_model) = std::env::var("LLAMA_MODEL_PATH") {
			let p = PathBuf::from(&default_model);
			if p.is_file() && Self::is_gguf(&p) {
				let p_str = p.to_string_lossy().to_string();
				if !app.model_paths.contains(&p_str) {
					app.model_paths.push(p_str);
					app.save_settings();
				}
			}
		}
		app.refresh_models_root(cx);
		app.last_root = app
			.notes_root
			.clone()
			.or_else(|| app.tree.first().map(|n| n.path.clone()));

		// --- NEW SYNC ARCHITECTURE -------------------------------------------------
		// Focus subscriptions: mutual exclusivity between central file editors and
		// the two preview panes. Only the focused pane is live (Input). Inactive
		// panes are rendered as plain divs, so set_value on a hidden Input never
		// runs while typing elsewhere — fixing focus-steal and freeze.
		let preview_editor_for_menu = preview_editor.clone();
		let preview_editor_for_focus = preview_editor.clone();
		let chatml_editor_for_focus = chatml_editor.clone();

		// Text preview: Change / Enter handling (still syncs back to files when active)
		app._preview_sub = Some(cx.subscribe_in(
			&preview_editor,
			window,
			move |app: &mut EditorApp, _src: &Entity<InputState>, ev: &InputEvent, window: &mut Window, cx: &mut Context<EditorApp>| {
				if app.preview_syncing.get() {
					return;
				}
				if app.llm_streaming {
					return;
				}
				if app.is_menu_active() {
					if matches!(ev, InputEvent::PressEnter { .. }) && app.preview_mode == PreviewMode::Text {
						app.process_assistant_commands(preview_editor_for_menu.clone(), None, window, cx);
					}
					return;
				}
				match ev {
					InputEvent::Focus => {
						// Becoming active: this pane is now source of truth.
						app.preview_focused.set(true);
						app.chatml_focused.set(false);
						app.editor_focused.set(false);
						app.editing_file_id = None;
						app.editing_pane = None;
						cx.notify();
					}
					InputEvent::Blur => {
						// Parse back on blur so files catch up.
						if app.preview_mode == PreviewMode::Text {
							if app.preview_text_edited.get() {
								app.parse_preview_text_back(window, cx);
							}
						}
						app.preview_focused.set(false);
						cx.notify();
					}
					InputEvent::Change | InputEvent::PressEnter { .. } if app.preview_mode == PreviewMode::Text => {
						if !app.preview_focused.get() {
							return;
						}
						app.preview_text_edited.set(true);
						// Throttle the heavy live sync to a timer instead of
						// `window.defer`-ing every frame: a held key would
						// otherwise flood the main thread and stall input.
						app.schedule_live_sync(window, cx, false);
						if matches!(ev, InputEvent::PressEnter { .. }) {
							app.process_assistant_commands(preview_editor_for_menu.clone(), None, window, cx);
							if app.is_menu_active() {
								return;
							}
						}
					}
					_ => {}
				}
			},
		));

		let chatml_editor_for_menu = chatml_editor.clone();
		app._chatml_sub = Some(cx.subscribe_in(
			&chatml_editor,
			window,
			move |app: &mut EditorApp, _src: &Entity<InputState>, ev: &InputEvent, window: &mut Window, cx: &mut Context<EditorApp>| {
				if app.preview_syncing.get() {
					return;
				}
				if app.llm_streaming {
					return;
				}
				if app.is_menu_active() {
					if matches!(ev, InputEvent::PressEnter { .. }) && app.preview_mode == PreviewMode::ChatML {
						app.process_assistant_commands(chatml_editor_for_menu.clone(), None, window, cx);
					}
					return;
				}
				match ev {
					InputEvent::Focus => {
						app.chatml_focused.set(true);
						app.preview_focused.set(false);
						app.editor_focused.set(false);
						app.editing_file_id = None;
						app.editing_pane = None;
						cx.notify();
					}
					InputEvent::Blur => {
						if app.preview_mode == PreviewMode::ChatML && app.chatml_text_edited.get() {
							app.parse_chatml_text_back(window, cx);
						}
						app.chatml_focused.set(false);
						cx.notify();
					}
					InputEvent::Change | InputEvent::PressEnter { .. } if app.preview_mode == PreviewMode::ChatML => {
						if !app.chatml_focused.get() {
							return;
						}
						app.chatml_text_edited.set(true);
						if matches!(ev, InputEvent::PressEnter { .. }) {
							app.process_assistant_commands(chatml_editor_for_menu.clone(), None, window, cx);
							if app.is_menu_active() {
								return;
							}
						}
						// Throttle the heavy live sync to a timer (see Text path).
						app.schedule_live_sync(window, cx, true);
					}
					_ => {}
				}
			},
		));

		app.preview_focus_sub = None;
		app.chatml_focus_sub = None;

		app.ensure_preview_role_cache(cx);
		app.ensure_exact_preview(window, cx);

		// Slot architecture: mirror the initial file set into the slot model so
		// the preview renderers (Phase 1 read path) can consume slots.
		app.sync_slots_from_files(cx);
		// The initial mirror is complete; subsequent changes flow through slot
		// ops, so the per-frame re-mirror is disabled until something marks the
		// mirror stale (e.g. a structural file change).
		app.slot_mirror_dirty.set(false);
		// Phase 4: route SlotModel events to the affected cards instead of
		// repainting every card on a global notify. The entity exists now, so
		// the subscription can capture it.
		app.setup_slot_subscription(cx);
		app.install_console_command_bridge(window, cx);

		app
	}

	/// Marshal `@gpui` terminal commands onto the GPUI executor. The reader is
	/// deliberately a background std thread because the console hub uses a
	/// blocking receiver; no terminal I/O can stall UI rendering.
	fn install_console_command_bridge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let input = crate::common::console_bridge::ConsoleHub::global().subscribe_command();
		let (tx, rx) = async_channel::unbounded();
		std::thread::spawn(move || {
			while let Ok(command) = input.recv() {
				if tx.send_blocking(command).is_err() { break; }
			}
		});
		let view = cx.entity().clone();
		cx.spawn_in(window, async move |_this, cx| {
			while let Ok(envelope) = rx.recv().await {
				match envelope.message {
					crate::common::console_bridge::Message::ChatSubmit { request, text } => {
						let _ = cx.update(|window, cx| {
							view.update(cx, |app, cx| app.submit_console_chat(&request, &text, window, cx))
						});
					}
					crate::common::console_bridge::Message::GuiCommand { id, command, args } => {
						let args = args.get("path").or_else(|| args.get("args"))
							.and_then(|v| v.as_str()).unwrap_or_default().to_string();
						let command_for_result = command.clone();
						let result = cx.update(|window, cx| {
							view.update(cx, |app, cx| app.run_agent_command(&command, &args, window, cx))
						});
						let (ok, result) = match result {
							Ok(text) => (true, text),
							Err(_) => (false, format!("GUI command `{command_for_result}` could not be dispatched")),
						};
						crate::common::console_bridge::ConsoleHub::global().publish_output(
							crate::common::console_bridge::Message::GuiResult { id, ok, result },
						);
					}
					_ => {}
				}
			}
		}).detach();
	}

	/// Plain multi-line `Input` factory (kept for callers needing a bare editor).
	#[allow(dead_code)]
	pub(crate) fn new_input(
		window: &mut Window,
		cx: &mut Context<Self>,
		placeholder: &str,
	) -> Entity<InputState> {
		cx.new(|cx| {
			InputState::new(window, cx)
				.multi_line(true)
				.soft_wrap(true)
				.searchable(true)
				.placeholder(placeholder)
		})
	}

	/// The Text-preview `Input`, built as a markdown **code editor** so it gets
	/// syntax highlighting plus tree-sitter fold candidates. Folding is a pure
	/// *display-map* operation (it hides display rows; the buffer text is never
	/// mutated), which is exactly what lets a single editable buffer stay the
	/// canonical source while still collapsing `# @role` turns and ``` fences as
	/// a view. `line_number(true)` and `folding(true)` are the code-editor
	/// gutters; `soft_wrap(true)` keeps long prose readable. Requires the
	/// `tree-sitter-markdown` feature on `gpui-component` (see `Cargo.toml`).
	pub(crate) fn new_markdown_input(
		window: &mut Window,
		cx: &mut Context<Self>,
		placeholder: &str,
	) -> Entity<InputState> {
		cx.new(|cx| {
			InputState::new(window, cx)
				.code_editor("markdown")
				.folding(true)
				.line_number(true)
				// No soft-wrap: each buffer line maps 1:1 to one display row, so
				// the floating per-turn toolbars can be anchored with the exact
				// formula `line_index * line_height + scroll_offset.y`.
				.soft_wrap(false)
				.placeholder(placeholder)
		})
	}

	/// Build the read-only `Input` that displays the exact ChatML template text
	/// in `PreviewMode::ChatML`. `code_editor("markdown")` puts the `Input` into
	/// multi-line mode (required before `soft_wrap`), and `soft_wrap(false)`
	/// makes every buffer line map 1:1 to a single display row, so the per-turn
	/// toolboxes can be anchored with the exact `line_index * line_height +
	/// scroll_offset.y` formula. Line numbers and folding are disabled — the
	/// ChatML text is a derived, non-editable view.
	pub(crate) fn new_chatml_input(
		window: &mut Window,
		cx: &mut Context<Self>,
	) -> Entity<InputState> {
		cx.new(|cx| {
			InputState::new(window, cx)
				.code_editor("markdown")
				.soft_wrap(false)
				.line_number(false)
				.folding(false)
				.placeholder("ChatML exact template preview…")
		})
	}

	// =============================================================================
	// Rope-backed incremental edits (sync_doc integration)
	//
	// These replace the "read the whole buffer, re-floor offsets, then set_value"
	// pattern that the `@@`-command path used on every Enter. The offsets the
	// command logic already computed (`start`/`end` via `line_start_offset`,
	// which are char/byte boundaries on the rope) are applied directly to the
	// `InputState` selection — no `e.text().to_string()` whole-buffer read, no
	// `set_value` fallback. This is the same byte/char-offset discipline the
	// `sync_doc` module uses, now surfaced for the live editor.
	// =============================================================================

	/// Replace `[start, end)` of `editor` with `new_text` at the *known* rope
	/// offsets, moving the caret to the end of the inserted text. Does **not**
	/// re-read the buffer. Safe because `cmd_processing` already serializes
	/// against concurrent edits, so the offsets computed pre-defer are still
	/// valid when the defer runs.
	pub(crate) fn apply_inplace_replace(
		&self,
		editor: &Entity<InputState>,
		start: usize,
		end: usize,
		new_text: &str,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		editor.update(cx, |e, cx| {
			let s = start.min(e.text().len());
			let en = end.min(e.text().len()).max(s);
			e.set_selected_range(s..en, cx);
			e.replace(new_text, window, cx);
			let fc = (start + new_text.len()).min(e.text().len());
			let _ = e.set_selected_range(fc..fc, cx);
		});
	}

	/// Append text at the end of `editor` (an LLM stream tail) using a
	/// byte-offset `replace` at the known end position — the same path
	/// `append_stream_text` takes. No whole-buffer clone: the caret is taken
	/// directly from the `InputState` cursor, not from a `text().clone()`.
	#[allow(dead_code)] // Integration surface for the streaming LLM path.
	pub(crate) fn append_edit(&self, editor: &Entity<InputState>, text: &str, window: &mut Window, cx: &mut Context<Self>) {
		editor.update(cx, |e, cx| {
			let end = e.text().len();
			e.set_selected_range(end..end, cx);
			e.replace(text, window, cx);
		});
	}

	/// Build a [`SyncPump`] over a fresh [`RopeDoc`] for an LLM/generator
	/// producer to stream into, decoupled from the UI. The UI drains it once per
	/// frame instead of `window.defer`-ing per token.
	#[allow(dead_code)] // Integration surface: decoupled streaming architecture.
	pub(crate) fn new_sync_pump(markdown: &str, capacity: usize) -> SyncPump {
		SyncPump::new(RopeDoc::new(markdown), capacity)
	}

	/// Convenience: byte-offset insert used by the menu's per-step screen swap
	/// and by command substitution. Mirrors `sync_doc::insert_at` but targets a
	/// live `InputState`.
	#[allow(dead_code)] // Integration surface for the `@@` menu navigation path.
	pub(crate) fn insert_at_caret(
		&self,
		editor: &Entity<InputState>,
		caret: Caret,
		text: &str,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		editor.update(cx, |e, cx| {
			let off = caret.byte.min(e.text().len());
			e.set_selected_range(off..off, cx);
			e.replace(text, window, cx);
		});
	}

	/// Auto-save settings (panel visibility) when the app is dropped / exits.
	pub(crate) fn save_settings_on_exit(&self) {
		self.save_settings();
	}

}

impl Drop for EditorApp {
	fn drop(&mut self) {
		self.save_settings_on_exit();
	}
}

// =============================================================================
// Explorer (left pane): selection <-> editor list
// =============================================================================
