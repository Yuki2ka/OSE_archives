use crate::backend::{BackendKind, BackendStats, SyncBackend};
use crate::chatml_parser::{END, START};
use crate::command_menu::{build_models_list_submenu, MenuSession};
use crate::console_bridge::{ConsoleHub, Envelope, Message as ConsoleMessage};
use crate::history::{EditAction, History};
use crate::llm::{complete_blocking, complete_blocking_with_logprobs, discover_all_model_sources, discover_providers, LlmConfig, LlmMessage, LlmRequest, LlmRole, LlmUsage, LogitEntry, ModelSourceItem, ProviderDescriptor};
use crate::chat_document::MessageBackend;
use crate::piece_backend::PieceBackend;
use crate::scanner::{scan_structure, FencedBlock};
use crate::slot_backend::SlotBackend;
use crate::stress_scenario::{build_full_scenario, RefModel, StressOp, StressScenario};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub fn sample_text() -> String {
	format!("{START}system\nYou are a concise assistant.\n\nPolicy\n```text\nAnswer directly and safely.\n```\n{END}\n{START}user\nExplain how this editor works.\n\nExample\n```js\nconsole.log(\"One source; two editable projections.\");\n```\n{END}\n")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutMode {
	Source,
	Split,
	Blocks,
}

// New: visible panels for toggle UI (replaces SPLIT logic, keeps similar)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PanelDef {
	pub key: &'static str,
	pub label: &'static str,
}

/// Single source of truth for panel order. Frontends must render panel buttons
/// and workspaces by iterating this list instead of hand-authoring separate
/// orders.
pub const PANEL_ORDER: [PanelDef; 4] = [
	PanelDef { key: "explorer", label: "FILES" },
	PanelDef { key: "source", label: "TEXT" },
	PanelDef { key: "messages", label: "MSGS" },
	PanelDef { key: "blocks", label: "BLOCKS" },
];

#[derive(Clone, Debug)]
pub struct VisiblePanels {
	pub source: bool,
	pub messages: bool,
	pub blocks: bool,
	pub explorer: bool,
}
impl VisiblePanels {
	pub fn new() -> Self {
		Self {
			source: true,
			messages: true,
			blocks: true,
			explorer: true,
		}
	}
	pub fn count(&self) -> usize {
		[self.source, self.messages, self.blocks, self.explorer]
			.iter()
			.filter(|&&b| b)
			.count()
	}
	pub fn is_visible(&self, panel: &str) -> bool {
		match panel {
			"source" => self.source,
			"messages" => self.messages,
			"blocks" => self.blocks,
			"explorer" => self.explorer,
			_ => false,
		}
	}
	pub fn show_only(&mut self, panel: &str) {
		self.source = panel == "source";
		self.messages = panel == "messages";
		self.blocks = panel == "blocks";
		self.explorer = panel == "explorer";
	}
	pub fn ordered_visible_keys(&self) -> Vec<&'static str> {
		PANEL_ORDER
			.iter()
			.filter(|panel| self.is_visible(panel.key))
			.map(|panel| panel.key)
			.collect()
	}
	pub fn toggle(&mut self, panel: &str) {
		match panel {
			"source" => {
				if self.count() == 1 && self.source {
					return;
				}
				self.source = !self.source;
			}
			"messages" => {
				if self.count() == 1 && self.messages {
					return;
				}
				self.messages = !self.messages;
			}
			"blocks" => {
				if self.count() == 1 && self.blocks {
					return;
				}
				self.blocks = !self.blocks;
			}
			"explorer" => {
				if self.count() == 1 && self.explorer {
					return;
				}
				self.explorer = !self.explorer;
			}
			_ => {}
		}
	}
}

pub struct ScanRequest {
	pub revision: u64,
	pub text: String,
}

pub struct ScanResult {
	pub revision: u64,
	pub blocks: Vec<FencedBlock>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditOrigin {
	Source,
	Block(String),
	Undo,
	Redo,
	System(String),
}

impl EditOrigin {
	pub fn as_str(&self) -> &str {
		match self {
			EditOrigin::Source => "source",
			EditOrigin::Block(id) => id.as_str(),
			EditOrigin::Undo => "undo",
			EditOrigin::Redo => "redo",
			EditOrigin::System(s) => s.as_str(),
		}
	}
}

#[derive(Clone, Debug)]
pub struct ActiveGeneration {
	pub request_id: u64,
	pub assistant_message_id: String,
	pub assistant_len: usize,
	pub started_at: Instant,
	pub first_delta_at: Option<Instant>,
	pub received_chars: usize,
	pub prompt_chars: usize,
	pub provider_label: String,
	pub model_label: String,
	pub usage: Option<LlmUsage>,
	pub console_request: Option<String>,
}

#[derive(Clone, Debug)]
pub enum ProviderEvent {
	Started { request_id: u64 },
	Delta { request_id: u64, text: String },
	LogitDelta { request_id: u64, text: String, logits: Vec<LogitEntry> },
	Usage { request_id: u64, usage: LlmUsage },
	Finished { request_id: u64, content: String },
	Failed { request_id: u64, message: String },
}

/// Per-token logit frame stored during logit-mode generation.
/// Each frame records where the token appears in the assistant body and the
/// top-k alternatives that were available at that point.  Clicking an
/// alternative replaces the token and discards everything after it.
#[derive(Clone, Debug)]
pub struct LogitFrame {
	/// Byte offset relative to the assistant message body start.
	pub byte_offset: usize,
	/// Byte length of the actually-selected token.
	pub token_len: usize,
	/// Index of the selected logit (the one that was actually generated).
	pub selected: u8,
	/// Number of valid entries in `logits` (≤ 8).
	pub count: u8,
	pub logits: [LogitEntry; crate::llm::MAX_LOGITS],
}

#[derive(Debug, Clone, PartialEq)]
pub enum CompanionModelTarget {
	LocalFile(PathBuf),
	OnlineUrl(String),
	None,
}

/// A model settings TOML open in the editor-only strip. The content is
/// editable but — unless `include` is enabled — never attached to the chat
/// document, so it is not sent to the LLM / kept in chat history.
#[derive(Debug, Clone)]
pub struct SettingsEditorState {
	pub path: PathBuf,
	pub content: String,
	/// Explicitly include the settings content into the chat message
	/// (attaches it as a full-mode chunk of the active message).
	pub include: bool,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct RequestStatsRow {
	pub request_id: u64,
	pub provider: String,
	pub model: String,
	pub started_unix_ms: u128,
	pub wall_ms: u128,
	pub first_token_ms: Option<u128>,
	pub prompt_chars: usize,
	pub completion_chars: usize,
	pub prompt_tokens: Option<usize>,
	pub completion_tokens: Option<usize>,
	pub token_source: String,
	pub chars_per_second: f64,
	pub ok: bool,
	pub error: Option<String>,
}

pub struct SingleTextApp {
	pub backend: Box<dyn SyncBackend>,
	pub backend_kind: BackendKind,
	pub blocks: Vec<FencedBlock>,
	pub revision: u64,
	pub direct_patches: u64,
	pub layout_mode: LayoutMode,
	pub visible_panels: VisiblePanels,
	pub collapsed_messages: std::collections::HashSet<String>,
	/// Collapsed block-card bodies. Kept in core so GUI frontends can share the
	/// same collapse-all state.
	pub collapsed_blocks: std::collections::HashSet<String>,
	pub active_message_id: Option<String>,
	pub source_width_pct: f32,

	pub source_text: String,
	pub block_texts: HashMap<String, String>,

	pub cursor_status: String,
	pub save_status: String,
	pub buffer_status: String,
	pub scan_note: String,

	pub history: History,

	pub scan_tx: mpsc::Sender<ScanRequest>,
	pub scan_rx: mpsc::Receiver<ScanResult>,
	pub structure_pending: bool,
	pub scan_deadline: Option<Instant>,

	pub save_deadline: Option<Instant>,
	pub compact_deadline: Option<Instant>,
	pub pending_focus_last_block: bool,
	pub focus_target_id: Option<String>,

	pub toast: Option<(String, Instant)>,
	pub current_file_path: Option<PathBuf>,
	pub explorer_roots: Vec<PathBuf>,
	pub notes_root: Option<PathBuf>,
	pub models_root: Option<PathBuf>,
	pub force_sync_editors: bool,

	// LLM provider state
	/// KV-cache reuse tracker for the source panel highlight.  Owned by the
	/// app rather than the frontend so both frontends share one snapshot.
	pub kv_cache: crate::kv_cache::KvCacheTracker,
	pub llm_config: LlmConfig,
	pub llm_status: String,
	pub llm_busy: bool,
	pub llm_stream_preview: String,
	pub llm_rx: Option<mpsc::Receiver<ProviderEvent>>,
	pub active_generation: Option<ActiveGeneration>,
	pub next_request_id: u64,
	pub virtual_model_providers: Vec<ProviderDescriptor>,
	pub model_sources: Vec<ModelSourceItem>,
	pub draft_text: String,
	pub draft_role: String,
	pub draft_needs_clear: bool,
	/// Logit-mode frames for the current/last generation.  Each frame
	/// stores the top-8 alternatives at one generated token position.
	pub logit_frames: Vec<LogitFrame>,
	/// Running byte offset into the assistant body during streaming,
	/// used to build `LogitFrame` entries with correct offsets.
	logit_stream_offset: usize,
	/// Cached number of model sources, refreshed in the background by
	/// [`SingleTextApp::start_model_scan`] so the models menu can show
	/// "list models (N found)" without blocking the menu on discovery.
	pub model_count: usize,
	/// Whether a provider server has been enabled via the models menu
	/// (`enable server` ↔ `disable server`). Drives the menu item 3 label.
	pub server_enabled: bool,
	/// True while a background llama.cpp model load (started by clicking a
	/// `.gguf` row in the explorer) is still running. Cleared by `tick()` once
	/// `loaded_model_path()` reports the model resident.
	pub llm_loading: bool,
	/// Editor-only model settings file (opened via the explorer ⚙ / mode
	/// cell). Its content is editable in the settings strip but is NOT part of
	/// the ChatML document unless `include` is explicitly enabled — so by
	/// default it never reaches the chat history.
	pub settings_editor: Option<SettingsEditorState>,
	model_scan_rx: Option<mpsc::Receiver<(PathBuf, Vec<ModelSourceItem>)>>,
	provider_scan_rx: Option<mpsc::Receiver<Vec<ProviderDescriptor>>>,
	/// Set when a menu action blocked on a fetch (model scan wait / server
	/// discovery). The console uses this to discard stdin input typed while
	/// the fetch was running, so it never queues into the next screen.
	scan_wait_occurred: bool,
	pub request_stats: Vec<RequestStatsRow>,
	pub stats_status: String,
	pub stats_persisted_until: usize,

	pub cached_chatml: Option<crate::chatml_parser::Tree>,
	/// Hash of `source_text` as of the parse that produced `cached_chatml`.
	/// Lets panes detect mid-frame edits (source/blocks/explorer editors and
	/// message edits) and re-parse instead of reading stale body ranges.
	pub cached_chatml_hash: u64,

	pub pane_weights: Vec<f32>,

	// Console/terminal bridge state. Commands are drained by `tick()` and
	// translated into the same core actions used by GUI widgets.
	pub console_rx: mpsc::Receiver<Envelope>,
	pub console_status: String,

	// Interactive @@ command menu state. This is core-owned so console, eframe,
	// and GPUI all execute the same menu and side-effect path.
	pub command_menu: MenuSession,
	pub command_owner_message: Option<String>,
	pub command_last_input_len: usize,
	pub command_output_message_id: Option<String>,
	pub command_output_len: usize,

	// Benchmark panel UI state
	pub bench_panel_open: bool,
	pub bench_scenario: String,
	pub bench_tokens: usize,
	pub bench_output: String,
	pub bench_status: String,

	// GUI + system stress test state. Runs on the *currently selected* backend
	// so the user can pick any backend via the toggle and get comparable timings.
	pub stress_running: bool,
	pub stress_scenario: Option<StressScenario>,
	pub stress_op_idx: usize,
	pub stress_sub_idx: usize,
	pub stress_t0: Option<std::time::Instant>,
	pub stress_results: Vec<String>,
	pub stress_total_ms: f64,
}

impl SingleTextApp {
	pub fn new(initial_text: &str) -> Self {
		let backend: Box<dyn SyncBackend> = Box::new(MessageBackend::new(initial_text));
		let block_texts = HashMap::new();

		let (req_tx, req_rx) = mpsc::channel::<ScanRequest>();
		let (res_tx, res_rx) = mpsc::channel::<ScanResult>();

		std::thread::spawn(move || {
			while let Ok(req) = req_rx.recv() {
				let blocks = scan_structure(&req.text);
				let _ = res_tx.send(ScanResult {
					revision: req.revision,
					blocks,
				});
			}
		});

		let mut app = Self {
			backend,
			backend_kind: BackendKind::MessageStore,
			blocks: Vec::new(),
			revision: 0,
			direct_patches: 0,
			layout_mode: LayoutMode::Split,
			visible_panels: VisiblePanels::new(),
			collapsed_messages: std::collections::HashSet::new(),
			collapsed_blocks: std::collections::HashSet::new(),
			active_message_id: None,
			source_width_pct: 57.0,
			source_text: initial_text.to_string(),
			block_texts,
			cursor_status: "cursor 0".to_string(),
			save_status: "local".to_string(),
			buffer_status: "message store".to_string(),
			scan_note: "scan idle".to_string(),
			history: History::new(),
			scan_tx: req_tx,
			scan_rx: res_rx,
			structure_pending: false,
			scan_deadline: None,
			save_deadline: None,
			compact_deadline: None,
			pending_focus_last_block: false,
			focus_target_id: None,
			toast: None,
			current_file_path: None,
			explorer_roots: Vec::new(),
			notes_root: None,
			models_root: None,
			force_sync_editors: false,
			kv_cache: crate::kv_cache::KvCacheTracker::new(),
			llm_config: LlmConfig::default(),
			llm_status: "LLM idle".to_string(),
			llm_busy: false,
			llm_stream_preview: String::new(),
			llm_rx: None,
			active_generation: None,
			next_request_id: 1,
			virtual_model_providers: Vec::new(),
			model_sources: Vec::new(),
		draft_text: String::new(),
		draft_role: "user".to_string(),
		draft_needs_clear: false,
		logit_frames: Vec::new(),
		logit_stream_offset: 0,
			model_count: 0,
			server_enabled: false,
			llm_loading: false,
			settings_editor: None,
			model_scan_rx: None,
			provider_scan_rx: None,
			scan_wait_occurred: false,
			request_stats: Vec::new(),
			stats_status: "stats idle".to_string(),
			stats_persisted_until: 0,
			cached_chatml: None,
			cached_chatml_hash: 0,
			pane_weights: vec![1.0; 4],
			console_rx: ConsoleHub::global().subscribe_command(),
			console_status: "console hidden".to_string(),
			command_menu: MenuSession::default_tree(),
			command_owner_message: None,
			command_last_input_len: 0,
			command_output_message_id: None,
			command_output_len: 0,
			bench_panel_open: false,
			bench_scenario: "llm5".to_string(),
			bench_tokens: 1000,
			bench_output: "Pick a scenario and run.".to_string(),
			bench_status: "bench idle".to_string(),

			stress_running: false,
			stress_scenario: None,
			stress_op_idx: 0,
			stress_sub_idx: 0,
			stress_t0: None,
			stress_results: Vec::new(),
			stress_total_ms: 0.0,
		};
		app.blocks = app.backend.scan();
		app.sync_block_texts();
		app.init_persistent_roots();
		app
	}

	pub fn workspace_subdir(name: &str) -> Option<PathBuf> {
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
		let _ = std::fs::create_dir_all(&dir);
		Some(dir)
	}

	pub fn init_persistent_roots(&mut self) {
		self.explorer_roots.clear();
		self.notes_root = Self::workspace_subdir("_notes");
		self.models_root = Self::workspace_subdir("_models");
		if let Some(root) = self.notes_root.clone() {
			self.add_explorer_root(root);
		}
		if let Some(root) = self.models_root.clone() {
			self.add_explorer_root(root);
		}
		if let Ok(default_model) = std::env::var("LLAMA_MODEL_PATH") {
			let path = PathBuf::from(default_model.trim());
			if path.is_file() && Self::is_gguf_path(&path) {
				let linked = self.link_model_into_models(&path).unwrap_or(path);
				self.llm_config.model_path = linked.to_string_lossy().to_string();
			}
		}
	}

	pub fn add_explorer_root(&mut self, root: PathBuf) {
		let root = root.canonicalize().unwrap_or(root);
		if !self.explorer_roots.iter().any(|existing| existing == &root) {
			self.explorer_roots.push(root);
		}
	}

	pub fn add_user_explorer_root(&mut self, root: PathBuf) {
		self.add_explorer_root(root.clone());
		self.current_file_path = Some(root.clone());
		self.show_toast(&format!("Explorer root: {}", Self::display_path(&root)));
	}

	pub fn root_label(&self, root: &Path) -> String {
		if self.notes_root.as_ref().map_or(false, |p| same_path(p, root)) {
			"_notes".to_string()
		} else if self.models_root.as_ref().map_or(false, |p| same_path(p, root)) {
			"_models".to_string()
		} else {
			root.file_name()
				.map(|n| n.to_string_lossy().to_string())
				.unwrap_or_else(|| Self::display_path(root))
		}
	}

	/// Pretty-print a path for UI display, stripping the Windows verbatim
	/// `\\?\` prefix that `canonicalize` adds on Windows (e.g. `\\?\Z:\...`).
	pub fn display_path(path: &Path) -> String {
		Self::strip_verbatim(&path.display().to_string())
	}

	/// Remove the Windows verbatim path prefix `\\?\` and `\\?\UNC\` so paths
	/// render as normal user-facing paths.
	fn strip_verbatim(path: &str) -> String {
		let stripped = path
			.strip_prefix("\\\\?\\UNC\\")
			.or_else(|| path.strip_prefix("\\\\?\\"))
			.unwrap_or(path);
		stripped.to_string()
	}

	pub fn path_is_notes(&self, path: &Path) -> bool {
		self.notes_root.as_ref().map_or(false, |root| path_under_or_same(path, root))
	}

	pub fn path_is_models(&self, path: &Path) -> bool {
		self.models_root.as_ref().map_or(false, |root| path_under_or_same(path, root))
	}

	pub fn is_gguf_path(path: &Path) -> bool {
		path.extension()
			.and_then(|e| e.to_str())
			.map(|e| e.eq_ignore_ascii_case("gguf"))
			.unwrap_or(false)
	}

	pub fn is_note_template_path(path: &Path) -> bool {
		path.extension()
			.and_then(|e| e.to_str())
			.map(|e| matches!(e.to_ascii_lowercase().as_str(), "txt" | "md" | "markdown"))
			.unwrap_or(false)
	}

	pub fn infer_role_from_note_path(path: &Path) -> &'static str {
		let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
		let stem = name
			.strip_suffix(".markdown")
			.or_else(|| name.strip_suffix(".md"))
			.or_else(|| name.strip_suffix(".txt"))
			.unwrap_or(&name);
		if stem.ends_with(".sys") || stem.ends_with(".system") {
			"system"
		} else if stem.ends_with(".assistant") {
			"assistant"
		} else if stem.ends_with(".tool") {
			"tool"
		} else if stem.ends_with(".user") {
			"user"
		} else {
			"user"
		}
	}

	pub fn add_note_template_to_chat(&mut self, path: &Path) {
		match std::fs::read_to_string(path) {
			Ok(content) => {
				let role = Self::infer_role_from_note_path(path);
				self.append_chat_message(role, &content, EditOrigin::System("note-template".to_string()));
				self.show_toast(&format!("Added {} as {} message", Self::display_path(&path), role));
			}
			Err(err) => self.show_toast(&format!("Cannot read note template: {err}")),
		}
	}

	/// Models-directory base (configurable `models_root`, else `_models`).
	fn models_base(&self) -> PathBuf {
		self.models_root
			.clone()
			.or_else(|| Self::workspace_subdir("_models"))
			.unwrap_or_else(|| PathBuf::from("_models"))
	}

	/// Kick off a background discovery of model sources. The result is drained
	/// by [`SingleTextApp::poll_model_scan`] (from `tick()` or the console
	/// loop), which updates `model_count`/`model_sources` and — if the models
	/// submenu is open — refreshes its "list models (N found)" label live.
	/// At most one scan runs at a time.
	pub fn start_model_scan(&mut self) {
		if self.model_scan_rx.is_some() {
			return;
		}
		let base = self.models_base();
		let (tx, rx) = mpsc::channel::<(PathBuf, Vec<ModelSourceItem>)>();
		std::thread::spawn(move || {
			let items = discover_all_model_sources(&base);
			let _ = tx.send((base, items));
		});
		self.model_scan_rx = Some(rx);
	}

	/// Whether the background model scan is still running (the models submenu
	/// shows "{scanning... wait for scan end}" in that case).
	pub fn model_scanning(&self) -> bool {
		self.model_scan_rx.is_some()
	}

	/// Block (with a timeout) until the background model scan finishes, so the
	/// models list is complete and its count is fresh. Returns true if a
	/// completed scan result was applied (or was already available).
	pub fn wait_for_model_scan(&mut self, timeout: Duration) -> bool {
		let Some(rx) = self.model_scan_rx.take() else {
			return !self.model_sources.is_empty();
		};
		match rx.recv_timeout(timeout) {
			Ok((base, items)) => {
				self.models_root = Some(base);
				self.model_sources = items;
				self.model_count = self.model_sources.len();
				if self.command_menu.is_open() {
					self.command_menu.refresh_models_menu(self.model_count, self.server_enabled, false);
				}
				true
			}
			Err(_) => {
				// Timed out (or the scanner thread died). The caller falls
				// back to a synchronous discovery so the list still appears.
				self.model_scan_rx = None;
				false
			}
		}
	}

	/// Detach from a running background scan without waiting (used by tests
	/// and shutdown; the scanner thread finishes harmlessly on its own).
	pub fn cancel_model_scan(&mut self) {
		self.model_scan_rx = None;
	}

	/// Drain a finished background model scan. Returns a human-readable notice
	/// when new sources arrived (printed by the console, ignored by the GUI
	/// which just repaints via `tick`).
	pub fn poll_model_scan(&mut self) -> Option<String> {
		let rx = self.model_scan_rx.take()?;
		let (base, items) = match rx.try_recv() {
			Ok(done) => done,
			Err(mpsc::TryRecvError::Empty) => {
				self.model_scan_rx = Some(rx);
				return None;
			}
			Err(mpsc::TryRecvError::Disconnected) => return None,
		};
		self.models_root = Some(base);
		self.model_sources = items;
		self.model_count = self.model_sources.len();
		if self.command_menu.is_open() {
			self.command_menu.refresh_models_menu(self.model_count, self.server_enabled, false);
		}
		self.llm_status = format!("{} model source(s) discovered", self.model_count);
		Some(self.llm_status.clone())
	}

	/// Full discovery (synchronous — used as a fallback when the background
	/// scan timed out, and by the `@@ discover_models` command) + explorer
	/// virtual-provider fill.
	pub fn refresh_model_sources(&mut self) -> String {
		let base = self.models_base();
		self.model_sources = discover_all_model_sources(&base);
		self.model_count = self.model_sources.len();
		self.models_root = Some(base);
		// Fill the explorer with virtual provider rows too, so the GUI can
		// show / select / save each discovered provider to a real file.
		self.discover_http_providers(true);
		if self.command_menu.is_open() {
			self.command_menu.refresh_models_menu(self.model_count, self.server_enabled, false);
		}
		self.llm_status = format!("{} model source(s) discovered", self.model_count);
		self.llm_status.clone()
	}

	pub fn sort_virtual_providers(&mut self) {
		let active_url = self.llm_config.base_url.clone();
		let active_model = self.llm_config.model.clone();
		self.virtual_model_providers.sort_by(|a, b| {
			let a_active = a.base_url == active_url && a.model == active_model;
			let b_active = b.base_url == active_url && b.model == active_model;
			if a_active != b_active {
				return b_active.cmp(&a_active); // active first
			}
			// local (online == false) first
			if a.online != b.online {
				return a.online.cmp(&b.online);
			}
			a.id.cmp(&b.id)
		});
	}

	pub fn add_or_update_providers(&mut self, new_providers: Vec<ProviderDescriptor>) {
		for new_p in new_providers {
			if let Some(idx) = self.virtual_model_providers.iter().position(|p| p.id == new_p.id) {
				self.virtual_model_providers[idx] = new_p;
			} else {
				self.virtual_model_providers.push(new_p);
			}
		}
		self.sort_virtual_providers();
	}

	pub fn action_local_api(&mut self) {
		let (tx, rx) = mpsc::channel();
		self.provider_scan_rx = Some(rx);
		self.llm_status = "Local API: scanning...".to_string();
		let status = self.llm_status.clone();
		self.show_toast(&status);
		
		std::thread::spawn(move || {
			let mut local_providers = discover_providers(false);
			for p in &mut local_providers {
				p.virtual_item = true;
			}
			let _ = tx.send(local_providers);
		});
		
		// Start background model sources scan as well, which is 100% non-blocking!
		self.start_model_scan();
	}

	pub fn action_online_api(&mut self) {
		let (tx, rx) = mpsc::channel();
		self.provider_scan_rx = Some(rx);
		self.llm_status = "Online API: fetching...".to_string();
		let status = self.llm_status.clone();
		self.show_toast(&status);
		
		std::thread::spawn(move || {
			let mut online_providers = discover_providers(true);
			online_providers.retain(|p| p.online);
			for p in &mut online_providers {
				p.virtual_item = true;
			}
			let _ = tx.send(online_providers);
		});
	}

	pub fn action_config_api(&mut self) {
		let base = self.models_base();
		let mut configs = Vec::new();
		if let Ok(entries) = std::fs::read_dir(&base) {
			for entry in entries.flatten() {
				let path = entry.path();
				let name_ok = path.file_name().and_then(|n| n.to_str()).map_or(false, |n| n.ends_with(".provider.json"));
				if !name_ok || !path.is_file() {
					continue;
				}
				if let Ok(text) = std::fs::read_to_string(&path) {
					if let Ok(mut saved) = serde_json::from_str::<ProviderDescriptor>(&text) {
						saved.virtual_item = false;
						configs.push(saved);
					}
				}
			}
		}
		self.add_or_update_providers(configs);

		// Also refresh model sources from folder
		let folder_sources = crate::llm::discover_models_from_folder(&base);
		for src in folder_sources {
			if !self.model_sources.iter().any(|s| s.source == src.source && s.endpoint == src.endpoint && s.detail == src.detail) {
				self.model_sources.push(src);
			}
		}
		self.model_count = self.model_sources.len();

		self.llm_status = format!("Config: re-read {} saved config(s) from _models", self.virtual_model_providers.iter().filter(|p| !p.virtual_item).count());
		let status = self.llm_status.clone();
		self.show_toast(&status);
	}

	pub fn action_clear_virtual_providers(&mut self) {
		self.virtual_model_providers.retain(|p| !p.virtual_item);
		self.sort_virtual_providers();
		self.llm_status = format!("Cleared virtual providers, kept {} saved config(s)", self.virtual_model_providers.len());
		let status = self.llm_status.clone();
		self.show_toast(&status);
	}

	pub fn poll_provider_scan(&mut self) -> bool {
		let Some(rx) = self.provider_scan_rx.take() else {
			return false;
		};
		match rx.try_recv() {
			Ok(providers) => {
				let is_online = providers.iter().any(|p| p.online);
				self.add_or_update_providers(providers);
				
				if is_online {
					self.llm_status = format!("Online API: {} provider(s) fetched", self.virtual_model_providers.iter().filter(|p| p.online).count());
				} else {
					self.llm_status = format!("Local API: {} provider(s) available", self.virtual_model_providers.iter().filter(|p| !p.online).count());
				}
				let status = self.llm_status.clone();
				self.show_toast(&status);
				true
			}
			Err(mpsc::TryRecvError::Empty) => {
				self.provider_scan_rx = Some(rx);
				false
			}
			Err(mpsc::TryRecvError::Disconnected) => {
				false
			}
		}
	}

	pub fn discover_http_providers(&mut self, include_online: bool) {
		let mut providers = discover_providers(include_online);
		let base = self.models_base();
		if let Ok(entries) = std::fs::read_dir(&base) {
			for entry in entries.flatten() {
				let path = entry.path();
				let name_ok = path.file_name().and_then(|n| n.to_str()).map_or(false, |n| n.ends_with(".provider.json"));
				if !name_ok || !path.is_file() {
					continue;
				}
				if let Ok(text) = std::fs::read_to_string(&path) {
					if let Ok(mut saved) = serde_json::from_str::<ProviderDescriptor>(&text) {
						saved.virtual_item = false;
						if !providers.iter().any(|p| p.id == saved.id) {
							providers.push(saved);
						}
					}
				}
			}
		}
		self.virtual_model_providers = providers;
		self.sort_virtual_providers();
		self.llm_status = format!("{} HTTP provider(s) discovered", self.virtual_model_providers.len());
		let status = self.llm_status.clone();
		self.show_toast(&status);
	}

	/// Rendered text of the currently-awaiting menu screen (used by the
	/// console to re-print the models submenu once the background count
	/// landed, so the label shows the real number instead of "scanning...").
	pub fn menu_screen(&self) -> String {
		self.command_menu.render_current_with_directive()
	}

	/// Consume the "a menu action blocked on a fetch" flag. The console checks
	/// it after `execute_command_line` to discard stdin lines typed while the
	/// fetch was running (they must not queue into the next menu screen).
	pub fn take_scan_wait(&mut self) -> bool {
		let v = self.scan_wait_occurred;
		self.scan_wait_occurred = false;
		v
	}

	pub fn provider_settings_path(&self, provider: &ProviderDescriptor) -> Option<PathBuf> {
		let root = self.models_root.clone().or_else(|| Self::workspace_subdir("_models"))?;
		Some(root.join(format!("{}.provider.json", safe_filename(&provider.id))))
	}

	pub fn save_provider_descriptor(&mut self, provider: &ProviderDescriptor) {
		let Some(path) = self.provider_settings_path(provider) else { return; };
		let mut saved = provider.clone();
		saved.virtual_item = false;
		// Never persist raw API keys. Persist only the environment-variable name.
		saved.api_key.clear();
		if saved.online && saved.api_key_env.is_none() {
			saved.api_key_env = Some("LLM_API_KEY".to_string());
		}
		if let Ok(text) = serde_json::to_string_pretty(&saved) {
			if let Some(parent) = path.parent() { let _ = std::fs::create_dir_all(parent); }
			if std::fs::write(&path, text).is_ok() {
				self.select_provider_descriptor(&saved);
				self.show_toast(&format!("Saved provider {}", Self::display_path(&path)));
			}
		}
	}

	pub fn select_provider_descriptor(&mut self, provider: &ProviderDescriptor) {
		self.persist_new_request_stats();
		self.llm_config = provider.to_config();
		self.llm_status = format!("HTTP provider: {}", provider.label());
	}

	pub fn select_provider_file(&mut self, path: &Path) {
		let provider = std::fs::read_to_string(path).ok().and_then(|text| {
			if path.extension().and_then(|e| e.to_str()).map_or(false, |e| e.eq_ignore_ascii_case("toml")) {
				parse_provider_toml(&text)
			} else {
				serde_json::from_str::<ProviderDescriptor>(&text).ok()
			}
		});
		match provider {
			Some(provider) => {
				self.select_provider_descriptor(&provider);
				self.show_toast(&format!("Selected provider {}", provider.label()));
			}
			None => self.show_toast("Could not load provider settings"),
		}
	}

	pub fn select_model_path(&mut self, path: PathBuf) {
		self.persist_new_request_stats();
		let ext = path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase());
		if !matches!(ext.as_deref(), Some("gguf") | Some("toml") | Some("json")) {
			self.show_toast("Choose a .gguf model, model .toml, or provider .json");
			return;
		}

		if ext.as_deref() == Some("json") {
			if let Ok(text) = std::fs::read_to_string(&path) {
				if let Some(provider) = serde_json::from_str::<ProviderDescriptor>(&text).ok() {
					self.select_provider_descriptor(&provider);
					self.show_toast(&format!("Selected provider {}", provider.label()));
					return;
				}
				if let Some(model_path) = serde_json::from_str::<serde_json::Value>(&text).ok()
					.and_then(|v| v.get("model_path").or_else(|| v.get("path")).and_then(|v| v.as_str()).map(str::to_string))
				{
					let model_path = PathBuf::from(model_path);
					if model_path.is_absolute() {
						self.select_model_path(model_path);
					} else if let Some(parent) = path.parent() {
						self.select_model_path(parent.join(model_path));
					} else {
						self.show_toast("Could not resolve model path from JSON descriptor");
					}
					return;
				}
			}
			self.show_toast("Could not load provider settings or model descriptor");
			return;
		}

		if ext.as_deref() == Some("toml") {
			match self.resolve_companion_target(&path) {
				CompanionModelTarget::LocalFile(gguf_path) => {
					self.set_llm_model_path(gguf_path.to_string_lossy().to_string());
					self.apply_model_companion(&path);
					if let Some(root) = self.models_root.clone() {
						self.add_explorer_root(root);
					}
					self.show_toast("LLM model selected from TOML");
				}
				CompanionModelTarget::OnlineUrl(url) => {
					self.set_llm_model_path(&url);
					self.llm_config.provider = crate::llm::LlmProviderKind::LlamaCpp;
					if let Some(root) = self.models_root.clone() {
						self.add_explorer_root(root);
					}
					self.show_toast(&format!("Online model selected: {}", url));
				}
				CompanionModelTarget::None => {
					self.show_toast("Could not resolve model path from TOML");
				}
			}
			return;
		}

		let selected = self.link_model_into_models(&path).unwrap_or(path.clone());
		self.set_llm_model_path(selected.to_string_lossy().to_string());
		self.apply_model_companion(&selected);
		if let Some(root) = self.models_root.clone() {
			self.add_explorer_root(root);
		}
		self.show_toast("LLM model selected");
	}

	/// Is `path` the row of the currently active model / provider? Matches a
	/// `.gguf` / companion `.toml` against `llm_config.model_path`, and a
	/// `.provider.json` against the active provider (base_url + model).
	pub fn config_row_is_active(&self, path: &Path) -> bool {
		if !self.llm_config.model_path.is_empty() && Self::model_row_matches(&self.llm_config.model_path, path) {
			return true;
		}
		if path.to_string_lossy().ends_with(".provider.json") {
			if let Ok(text) = std::fs::read_to_string(path) {
				if let Ok(provider) = serde_json::from_str::<ProviderDescriptor>(&text) {
					return self.llm_config.base_url == provider.base_url && self.llm_config.model == provider.model;
				}
			}
		}
		false
	}

	/// Does `row_path` (a `.gguf` or its companion `.toml`) refer to the same
	/// model as `model_path`? Compares exact paths, `.gguf` ↔ `.gguf.toml`
	/// pairs, and canonicalized paths (symlinked `_models` entries).
	pub fn model_row_matches(model_path: &str, row_path: &Path) -> bool {
		if model_path.is_empty() {
			return false;
		}
		let row_str = row_path.to_string_lossy();
		if row_str == model_path {
			return true;
		}
		if format!("{}.toml", model_path) == row_str.as_ref() {
			return true;
		}
		if model_path.ends_with(".toml") && row_str.as_ref() == &model_path[..model_path.len() - 5] {
			return true;
		}
		if row_str.ends_with(".toml") && &row_str[..row_str.len() - 5] == model_path {
			return true;
		}
		if let (Ok(a), Ok(b)) = (
			std::fs::canonicalize(row_path),
			std::fs::canonicalize(PathBuf::from(model_path)),
		) {
			return a == b;
		}
		false
	}

	/// Path of the model currently resident in the llama.cpp weight cache.
	/// `None` in builds without the `llama-cpp` feature (no FFI -> never
	/// green rows).
	pub fn llm_loaded_path(&self) -> Option<String> {
		crate::llm::loaded_model_path()
	}

	/// Explorer row click on a model: select it (blue) and — in FFI builds —
	/// load it in the background (blue → loading → green), or unload it when
	/// the row is already green. Returns a human-readable status.
	pub fn click_model_row(&mut self, path: PathBuf) -> String {
		let target = if path.extension().and_then(|e| e.to_str()).map_or(false, |e| e.eq_ignore_ascii_case("toml")) {
			match self.resolve_companion_target(&path) {
				CompanionModelTarget::LocalFile(p) => p,
				CompanionModelTarget::OnlineUrl(_) => path.clone(),
				CompanionModelTarget::None => path.clone(),
			}
		} else {
			path.clone()
		};
		let target_str = target.to_string_lossy().to_string();

		// Green row -> click unloads (back to blue: still selected).
		if let Some(loaded) = crate::llm::loaded_model_path() {
			if Self::model_row_matches(&loaded, &target) {
				crate::llm::unload_model();
				self.llm_loading = false;
				self.show_toast("LLM model unloaded");
				return "model unloaded".to_string();
			}
		}

		// Otherwise select (blue); in FFI builds also start loading.
		self.select_model_path(target.clone());
		if crate::llm::supports_gguf() {
			let config = self.llm_config.clone();
			self.llm_loading = true;
			self.llm_status = format!("loading LLM model {}", target_str);
			std::thread::spawn(move || {
				let result = crate::llm::load_model(&config);
				if let Err(err) = result {
					eprintln!("[llama] background load failed: {err}");
				}
			});
			"model selected; loading…".to_string()
		} else {
			"model selected".to_string()
		}
	}

	/// The companion settings TOML for a model file (`.gguf` or its settings
	/// `.toml`), creating it when missing.
	pub fn settings_toml_for(&mut self, path: &Path) -> PathBuf {
		let is_config = path.extension().and_then(|e| e.to_str()).map_or(false, |e| {
			e.eq_ignore_ascii_case("toml") || e.eq_ignore_ascii_case("json")
		});
		// A config file (.toml companion, .provider.json) is its own settings
		// file — open it directly. Only a raw `.gguf` gets a companion TOML.
		if is_config {
			return path.to_path_buf();
		}
		// Companion lives as `<name>.gguf.toml` next to the model; if the
		// model lives elsewhere, fall back to the models root.
		let mut c = path.with_extension("gguf.toml");
		if c.parent().map_or(true, |p| !p.exists()) {
			if let Some(root) = self.models_root.clone() {
				let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
				let stem = name.strip_suffix(".gguf").unwrap_or(&name);
				c = root.join(format!("{stem}.gguf.toml"));
			}
		}
		if !c.exists() {
			self.write_model_companion(path);
		}
		c
	}

	/// Whether the settings editor strip is currently open for `path`.
	pub fn settings_editor_open_for(&self, path: &Path) -> bool {
		self.settings_editor
			.as_ref()
			.map(|s| Self::model_row_matches(&s.path.to_string_lossy(), path))
			.unwrap_or(false)
	}

	/// Toggle the editor-only settings strip for a model row: show (open) or
	/// hide (close) the settings TOML editor. This never touches the chat
	/// document — inclusion is a separate, explicit `include` flag.
	pub fn toggle_settings_editor(&mut self, path: &Path) -> String {
		if self.settings_editor_open_for(path) {
			self.close_settings_editor();
			"settings editor hidden".to_string()
		} else {
			self.open_settings_for_model(path)
		}
	}

	/// Open the model's settings TOML in the editor-only strip. The content is
	/// editable but NOT attached to a message (include=false by default), so
	/// it is never included in chat unless the user enables the include
	/// checkbox in the strip caption. The main ChatML document is untouched.
	///
	/// `include` is initialised from the document when the file is already
	/// linked (so closing/reopening the editor keeps the checkbox in sync).
	pub fn open_settings_for_model(&mut self, path: &Path) -> String {
		let companion = self.settings_toml_for(path);
		let content = std::fs::read_to_string(&companion).unwrap_or_default();
		let include = if let Some(existing) = self.settings_editor.as_ref().filter(|s| s.path == companion) {
			existing.include
		} else {
			let message_id = self.settings_target_message();
			if message_id.is_empty() {
				false
			} else {
				let engine = self.settings_engine();
				engine.mode_for(&companion, &message_id) == crate::explorer::MODE_FULL
			}
		};
		self.settings_editor = Some(SettingsEditorState { path: companion.clone(), content, include });
		self.show_toast(&format!("Editing model settings {}", Self::display_path(&companion)));
		format!("opened settings {}", Self::display_path(&companion))
	}

	/// Close the settings editor strip. The include link (if any) stays in the
	/// document — closing the editor just hides it.
	pub fn close_settings_editor(&mut self) {
		self.settings_editor = None;
	}

	/// The settings editor content changed (the user typed). Persist to disk
	/// and, when the config is included in the chat, keep the linked chunk in
	/// sync so the message always matches the editor.
	pub fn settings_editor_edited(&mut self, new_content: String) {
		let Some(state) = self.settings_editor.clone() else { return; };
		if state.content == new_content {
			return;
		}
		let _ = std::fs::write(&state.path, &new_content);
		if let Some(editor) = self.settings_editor.as_mut() {
			editor.content = new_content.clone();
		}
		if self.settings_chunk_attached() {
			self.attach_or_sync_settings_chunk(&state.path, &new_content);
		}
	}

	/// Persist the edited settings content to disk and, when the content is
	/// included in the chat, refresh the attached chunk.
	pub fn save_settings_editor(&mut self) -> bool {
		let Some(state) = self.settings_editor.clone() else { return false; };
		if std::fs::write(&state.path, &state.content).is_err() {
			return false;
		}
		if state.include {
			self.attach_or_sync_settings_chunk(&state.path, &state.content);
		}
		true
	}

	/// Explicitly include / exclude the settings config from the chat message.
	/// Enabling attaches it as a full-mode chunk of the active message (so it
	/// appears in chat history and is sent to the LLM); disabling detaches it
	/// (the link is severed). The editor-only strip itself is untouched.
	pub fn set_settings_include(&mut self, include: bool) -> bool {
		let Some(state) = self.settings_editor.clone() else { return false; };
		// Persist current edits first so the attached chunk matches the editor.
		let _ = std::fs::write(&state.path, &state.content);
		if include {
			if self.settings_target_message().is_empty() {
				self.show_toast("include: no message to attach to — add a message first");
				return false;
			}
			self.attach_or_sync_settings_chunk(&state.path, &state.content);
		} else {
			self.detach_settings_chunk(&state.path);
		}
		// Sync the flag with the actual store state (the chunk may fail to
		// attach, or the doc-block checkbox may have detached it).
		let attached = self.settings_chunk_attached();
		if let Some(editor) = self.settings_editor.as_mut() {
			editor.include = attached;
		}
		true
	}

	fn settings_engine(&self) -> crate::explorer::ExplorerEngine {
		let root = self.models_base();
		let store = crate::explorer::store::AttachmentStore::new(Some(root.join(".state/attachments.json")));
		crate::explorer::ExplorerEngine::new(root, store)
	}

	/// The explorer root that contains `name` (a block display path), or the
	/// models root as a fallback. Used by the blocks-pane include checkbox so
	/// chunk records resolve against the right root's attachment store.
	fn explorer_root_for(&self, name: &str) -> PathBuf {
		let p = PathBuf::from(name);
		if p.is_absolute() {
			for root in &self.explorer_roots {
				if path_under_or_same(&p, root) {
					return root.clone();
				}
			}
			return p.parent().unwrap_or(Path::new(".")).to_path_buf();
		}
		for root in &self.explorer_roots {
			if root.join(&p).exists() {
				return root.clone();
			}
		}
		self.models_base()
	}

	fn engine_for_root(root: &Path) -> crate::explorer::ExplorerEngine {
		let store = crate::explorer::store::AttachmentStore::new(Some(root.join(".state/attachments.json")));
		crate::explorer::ExplorerEngine::new(root.to_path_buf(), store)
	}

	/// Absolute path for a block display path (`name`), resolved against the
	/// explorer root that contains it.
	fn abs_for_block(&self, name: &str) -> (PathBuf, PathBuf) {
		let root = self.explorer_root_for(name);
		let abs = if PathBuf::from(name).is_absolute() {
			PathBuf::from(name)
		} else {
			root.join(name)
		};
		(root, abs)
	}

	/// Is the settings editor's chunk currently attached in the document?
	pub fn settings_chunk_attached(&self) -> bool {
		let Some(state) = &self.settings_editor else { return false; };
		let message_id = self.settings_target_message();
		if message_id.is_empty() {
			return false;
		}
		let engine = self.settings_engine();
		engine.mode_for(&state.path, &message_id) == crate::explorer::MODE_FULL
	}

	/// The settings editor card is shown whenever the editor is open — it is
	/// a stable card that never swaps with a parsed block. While its chunk is
	/// attached, the blocks pane skips the parsed duplicate (the settings card
	/// IS the editor), so there is never a second card.
	pub fn settings_card_visible(&self) -> bool {
		self.settings_editor.is_some()
	}

	/// The display path of the open settings editor (e.g. `m.gguf.toml` or
	/// `_models/foo.provider.json`), used to skip the parsed block duplicate
	/// in the blocks pane while the editor is open.
	pub fn settings_display_path(&self) -> Option<String> {
		let state = self.settings_editor.as_ref()?;
		Some(self.settings_engine().display_path(&state.path))
	}

	/// Toggle a file-chunk block (blocks pane) between attached (full) and
	/// detached (none). Returns the resulting mode.
	pub fn toggle_file_chunk(&mut self, path: &Path) -> String {
		let message_id = self.settings_target_message();
		if message_id.is_empty() {
			return "no message to attach to".to_string();
		}
		let (root, abs) = self.abs_for_block(&path.to_string_lossy());
		let engine = Self::engine_for_root(&root);
		let current = engine.mode_for(&abs, &message_id);
		let target = if current == crate::explorer::MODE_NONE || current.is_empty() {
			"full"
		} else {
			"none"
		};
		let tree = crate::chatml_parser::parse(&self.backend.text(), None);
		let _ = engine.set_mode(self.backend.as_mut(), &abs, &tree, &message_id, target, None);
		self.after_backend_mutation();
		self.schedule_structure_scan(Duration::from_millis(0));
		target.to_string()
	}

	/// Is a parsed block (name = the path line above the fence) currently an
	/// attached file chunk in the target message?
	pub fn block_is_linked(&self, name: &str) -> bool {
		let name = name.trim();
		if name.is_empty() || name.starts_with("```") || name.starts_with("~~~") {
			return false;
		}
		let message_id = self.settings_target_message();
		if message_id.is_empty() {
			return false;
		}
		let (root, abs) = self.abs_for_block(name);
		let engine = Self::engine_for_root(&root);
		let mode = engine.mode_for(&abs, &message_id);
		mode != crate::explorer::MODE_NONE && !mode.is_empty()
	}

	/// A doc-block edit landed on the included settings chunk: keep the
	/// settings file on disk + editor state in sync with the block body.
	pub fn sync_settings_from_block(&mut self, name: &str, body: &str) {
		let Some(state) = self.settings_editor.clone() else { return; };
		if !self.settings_chunk_attached() {
			return;
		}
		let engine = self.settings_engine();
		let display = engine.display_path(&state.path);
		if display != name.trim() {
			return;
		}
		let _ = std::fs::write(&state.path, body);
		if let Some(editor) = self.settings_editor.as_mut() {
			editor.content = body.to_string();
		}
	}

	/// Active message id (first message, else last) used when attaching the
	/// settings chunk — matches what the explorer UI does.
	fn settings_target_message(&self) -> String {
		if let Some(id) = self.active_message_id.clone() {
			return id;
		}
		let text = self.backend.text();
		let tree = crate::chatml_parser::parse(&text, None);
		tree.messages
			.first()
			.map(|m| m.id.clone())
			.or_else(|| tree.messages.last().map(|m| m.id.clone()))
			.unwrap_or_default()
	}

	/// Attach the settings config to the target message (the "link"), or — if
	/// the chunk is already attached in full mode — update its body in place so
	/// the message stays in sync with the editor content.
	fn attach_or_sync_settings_chunk(&mut self, path: &Path, content: &str) {
		let message_id = self.settings_target_message();
		if message_id.is_empty() {
			return;
		}
		let engine = self.settings_engine();
		let display = engine.display_path(path);
		let already_linked = engine
			.store
			.get(&display, &message_id)
			.map(|r| r.mode == crate::explorer::MODE_FULL)
			.unwrap_or(false);
		let tree = crate::chatml_parser::parse(&self.backend.text(), None);
		if already_linked {
			engine.update_attached_body(self.backend.as_mut(), &tree, &message_id, &display, content);
		} else {
			let _ = engine.set_mode(self.backend.as_mut(), path, &tree, &message_id, "full", None);
		}
		self.after_backend_mutation();
	}

	fn detach_settings_chunk(&mut self, path: &Path) {
		let message_id = self.settings_target_message();
		if message_id.is_empty() {
			return;
		}
		let engine = self.settings_engine();
		let tree = crate::chatml_parser::parse(&self.backend.text(), None);
		let _ = engine.set_mode(self.backend.as_mut(), path, &tree, &message_id, "none", None);
		self.after_backend_mutation();
	}

	pub fn resolve_companion_target(&self, toml_path: &Path) -> CompanionModelTarget {
		let Ok(text) = std::fs::read_to_string(toml_path) else {
			return CompanionModelTarget::None;
		};
		for raw_line in text.lines() {
			let line = raw_line.split('#').next().unwrap_or("").trim();
			if line.is_empty() || line.starts_with('[') {
				continue;
			}
			let Some((k, v)) = line.split_once('=') else { continue; };
			if k.trim() == "model_path" {
				let val = v.trim().trim_matches('"').trim_matches('\'');
				if val.is_empty() {
					return CompanionModelTarget::None;
				}
				if val.starts_with("http://") || val.starts_with("https://") {
					return CompanionModelTarget::OnlineUrl(val.to_string());
				}
				let resolved = if Path::new(val).is_absolute() {
					PathBuf::from(val)
				} else {
					toml_path.parent().unwrap_or(Path::new("")).join(val)
				};
				return CompanionModelTarget::LocalFile(resolved);
			}
		}
		let toml_str = toml_path.to_string_lossy();
		if toml_str.ends_with(".gguf.toml") {
			let candidate = PathBuf::from(&toml_str[..toml_str.len() - 5]);
			if candidate.exists() {
				return CompanionModelTarget::LocalFile(candidate);
			}
		} else if toml_str.ends_with(".toml") {
			let candidate = PathBuf::from(format!("{}.gguf", &toml_str[..toml_str.len() - 5]));
			if candidate.exists() {
				return CompanionModelTarget::LocalFile(candidate);
			}
		}
		CompanionModelTarget::None
	}

	pub fn link_model_into_models(&mut self, target: &Path) -> Option<PathBuf> {
		let root = self.models_root.clone().or_else(|| Self::workspace_subdir("_models"))?;
		self.models_root = Some(root.clone());
		let _ = std::fs::create_dir_all(&root);
		let path_str = target.to_string_lossy().to_string();
		self.set_llm_model_path(&path_str);

		// Create TOML config in _models folder
		let file_name = target.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
		if !file_name.is_empty() {
			let toml_file_name = if file_name.to_lowercase().ends_with(".gguf") {
				format!("{}.toml", file_name)
			} else {
				format!("{}.gguf.toml", file_name)
			};
			let toml_path = root.join(toml_file_name);
			if !toml_path.exists() {
				self.write_model_companion_at(&toml_path, target);
			}
		}

		Some(target.to_path_buf())
	}

	pub fn scan_folder_for_gguf(&mut self, dir: &Path) -> Vec<PathBuf> {
		let mut found = Vec::new();
		let mut stack = vec![dir.to_path_buf()];
		while let Some(current) = stack.pop() {
			if let Ok(entries) = std::fs::read_dir(&current) {
				for entry in entries.flatten() {
					let path = entry.path();
					if path.is_dir() {
						stack.push(path);
					} else if Self::is_gguf_path(&path) {
						let _ = self.link_model_into_models(&path);
						found.push(path);
					}
				}
			}
		}
		found
	}

	pub fn write_model_companion_at(&self, companion_path: &Path, target: &Path) {
		let body = format!(
			"# Per-model settings for {}\nmodel_path = {:?}\nctx_size = {}\nn_predict = {}\nn_gpu_layers = {}\ntop_k = {}\ntop_p = {}\ntemperature = {}\nrepeat_penalty = {}\n",
			target.file_name().and_then(|n| n.to_str()).unwrap_or("model"),
			target.to_string_lossy().to_string(),
			self.llm_config.ctx_size,
			self.llm_config.n_predict,
			self.llm_config.n_gpu_layers,
			self.llm_config.top_k,
			self.llm_config.top_p,
			self.llm_config.temperature,
			self.llm_config.repeat_penalty,
		);
		let _ = std::fs::write(companion_path, body);
	}

	pub fn apply_model_companion(&mut self, model_path: &Path) {
		let companion = model_path.with_extension("gguf.toml");
		let Ok(text) = std::fs::read_to_string(companion) else {
			return;
		};
		for raw_line in text.lines() {
			let line = raw_line.split('#').next().unwrap_or("").trim();
			if line.is_empty() || line.starts_with('[') {
				continue;
			}
			let Some((key, value)) = line.split_once('=') else {
				continue;
			};
			let key = key.trim();
			let value = value.trim().trim_matches('"').trim_matches('\'');
			match key {
				"n_predict" => {
					if let Ok(v) = value.parse() { self.llm_config.n_predict = v; }
				}
				"ctx_size" => {
					if let Ok(v) = value.parse() { self.llm_config.ctx_size = v; }
				}
				"n_gpu_layers" | "ngl" => {
					if let Ok(v) = value.parse() { self.llm_config.n_gpu_layers = v; }
				}
				"top_k" => {
					if let Ok(v) = value.parse() { self.llm_config.top_k = v; }
				}
				"top_p" => {
					if let Ok(v) = value.parse() { self.llm_config.top_p = v; }
				}
				"temp" | "temperature" => {
					if let Ok(v) = value.parse() { self.llm_config.temperature = v; }
				}
				"repeat_penalty" => {
					if let Ok(v) = value.parse() { self.llm_config.repeat_penalty = v; }
				}
				_ => {}
			}
		}
	}

	pub fn write_model_companion(&self, model_path: &Path) {
		let companion = model_path.with_extension("gguf.toml");
		if companion.exists() {
			return;
		}
		let body = format!(
			"# Per-model settings for {}\nmodel_path = {:?}\nctx_size = {}\nn_predict = {}\nn_gpu_layers = {}\ntop_k = {}\ntop_p = {}\ntemperature = {}\nrepeat_penalty = {}\n",
			model_path.file_name().and_then(|n| n.to_str()).unwrap_or("model"),
			model_path.to_string_lossy().to_string(),
			self.llm_config.ctx_size,
			self.llm_config.n_predict,
			self.llm_config.n_gpu_layers,
			self.llm_config.top_k,
			self.llm_config.top_p,
			self.llm_config.temperature,
			self.llm_config.repeat_penalty,
		);
		let _ = std::fs::write(companion, body);
	}

	pub fn switch_backend(&mut self, kind: BackendKind) {
		if self.backend_kind == kind {
			return;
		}
		self.backend.drain_pump();
		let cur_text = self.backend.text();
		self.backend = match kind {
			BackendKind::MessageStore => Box::new(MessageBackend::new(&cur_text)),
			BackendKind::PieceTable => Box::new(PieceBackend::new(&cur_text)),
			BackendKind::SyncPump => {
				let mut backend = SlotBackend::new();
				backend.reset(&cur_text);
				Box::new(backend)
			}
		};
		self.backend_kind = kind;
		self.blocks = self.backend.scan();
		self.sync_block_texts();
		self.source_text = cur_text;
		self.buffer_status = match kind {
			BackendKind::MessageStore => "message store".to_string(),
			BackendKind::PieceTable => "piece buffer".to_string(),
			BackendKind::SyncPump => "slot pump".to_string(),
		};
		self.force_sync_editors = true;
		self.show_toast(&format!("Backend → {}", kind.name()));
	}

	pub fn sync_block_texts(&mut self) {
		let text = self.backend.text();
		self.source_text = text.clone();
		let mut new_texts = HashMap::new();
		for block in &self.blocks {
			let end = block.body_end.min(text.len());
			let start = block.body_start.min(end);
			if start <= text.len() && end <= text.len() {
				new_texts.insert(block.id.clone(), text[start..end].to_string());
			}
		}
		self.block_texts = new_texts;
	}

	/// Ensure `cached_chatml` matches the current `source_text`.
	///
	/// Reuses the previous tree for message-ID stability, and only re-parses
	/// when the text actually changed (so an idle frame costs one hash, not a
	/// full parse). Every pane that reads the cached tree MUST call this right
	/// before use: editors in other panes mutate `source_text` mid-frame, and
	/// reading the frame-start tree against the newer text slices message
	/// bodies at shifted offsets — one frame of garbled text ("blinking"), and
	/// wrong absolute offsets if an edit lands in that state.
	pub fn sync_chatml_cache(&mut self) {
		use std::hash::{Hash, Hasher};
		let mut hasher = std::collections::hash_map::DefaultHasher::new();
		self.source_text.hash(&mut hasher);
		let text_hash = hasher.finish();
		if self.cached_chatml.is_none() || text_hash != self.cached_chatml_hash {
			let tree =
				crate::chatml_parser::parse(&self.source_text, self.cached_chatml.as_ref());
			self.cached_chatml = Some(tree);
			self.cached_chatml_hash = text_hash;
		}
	}

	pub fn doc_length(&self) -> usize {
		self.backend.length()
	}

	pub fn stats(&self) -> BackendStats {
		self.backend.stats()
	}

	pub fn load_initial_text(saved: Option<&str>) -> String {
		if let Some(saved) = saved {
			if !saved.is_empty() {
				return saved.to_string();
			}
		}
		if let Ok(file_content) = std::fs::read_to_string("singletext_backup.md") {
			return file_content;
		}
		sample_text()
	}

	pub fn serialize_document(&self) -> String {
		self.backend.text()
	}

	pub fn show_toast(&mut self, msg: &str) {
		self.toast = Some((
			msg.to_string(),
			Instant::now() + Duration::from_millis(1800),
		));
	}

	pub fn apply_console_startup_mode(visible: bool) {
		crate::console_control::apply_console_startup_mode(visible);
	}

	pub fn panel_visible(&self, panel: &str) -> bool {
		self.visible_panels.is_visible(panel)
	}

	pub fn toggle_panel(&mut self, panel: &str) {
		self.visible_panels.toggle(panel);
	}

	pub fn show_only_panel(&mut self, panel: &str) {
		self.visible_panels.show_only(panel);
	}

	pub fn ordered_visible_panel_keys(&self) -> Vec<&'static str> {
		self.visible_panels.ordered_visible_keys()
	}

	pub fn toggle_console(&mut self) {
		crate::console_control::toggle_console();
		self.console_status = if crate::console_control::is_console_visible() {
			"console visible".to_string()
		} else {
			"console hidden".to_string()
		};
		self.show_toast(&self.console_status.clone());
	}

	pub fn console_button_label(&self) -> &'static str {
		if crate::console_control::is_console_visible() { "▼ Console" } else { "▲ Console" }
	}

	fn poll_console_commands(&mut self) -> bool {
		let mut repaint = false;
		let mut drained = 0usize;
		loop {
			match self.console_rx.try_recv() {
				Ok(envelope) => {
					drained += 1;
					repaint = true;
					self.handle_console_envelope(envelope);
					if drained >= 16 { break; }
				}
				Err(mpsc::TryRecvError::Empty) => break,
				Err(mpsc::TryRecvError::Disconnected) => break,
			}
		}
		repaint
	}

	fn handle_console_envelope(&mut self, envelope: Envelope) {
		match envelope.message {
			ConsoleMessage::ChatSubmit { request, text } => {
				if self.command_menu.is_open() {
					let result = self.execute_command_line(&text);
					ConsoleHub::global().publish_output(ConsoleMessage::GuiResult {
						id: request,
						ok: !result.starts_with("error:"),
						result,
					});
					ConsoleHub::global().publish_output(ConsoleMessage::MenuState { open: self.command_menu.is_open() });
					return;
				}
				if self.llm_busy {
					ConsoleHub::global().publish_output(ConsoleMessage::ChatFailed {
						request,
						message: "LLM generation is already running".to_string(),
					});
					return;
				}
				self.append_chat_message("user", &text, EditOrigin::System("console".to_string()));
				self.start_llm_chat_with_console_request(Some(request));
				self.console_status = "console user message submitted".to_string();
			}
			ConsoleMessage::GuiCommand { id, command, args } => {
				let line = if self.command_menu.is_open() && !command.trim_start().starts_with("@@") {
					// While a menu is open, raw console/editor input is the
					// next menu answer (`7`, `1`, path text, etc.), not a new
					// direct `@@command`.
					command
				} else if command.trim_start().starts_with("@@") {
					command
				} else if let Some(path) = args.get("path").or_else(|| args.get("args")).and_then(|v| v.as_str()) {
					format!("@@ {} {}", command, path)
				} else {
					format!("@@ {command}")
				};
				let result = self.execute_command_line(&line);
				ConsoleHub::global().publish_output(ConsoleMessage::GuiResult {
					id,
					ok: !result.starts_with("error:"),
					result,
				});
				ConsoleHub::global().publish_output(ConsoleMessage::MenuState { open: self.command_menu.is_open() });
			}
			ConsoleMessage::ChatDelta { .. }
			| ConsoleMessage::ChatFinished { .. }
			| ConsoleMessage::ChatFailed { .. }
			| ConsoleMessage::GuiResult { .. }
			| ConsoleMessage::MenuState { .. } => {}
		}
	}

	fn set_command_output(&mut self, text: &str, closed: bool) {
		if text.trim().is_empty() {
			return;
		}
		if let Some(id) = self.command_output_message_id.clone() {
			let old_len = self.command_output_len;
			self.apply_message_body_edit(&id, 0, old_len, text, false);
			self.command_output_len = text.len();
		} else {
			let id = self.append_chat_message_with_id(
				"tool",
				text,
				EditOrigin::System("command-menu".to_string()),
			);
			self.command_output_message_id = Some(id);
			self.command_output_len = text.len();
		}
		if closed {
			// The final result remains in the single tool message. Clear the
			// anchor so the next @@ session gets a fresh result message.
			self.command_output_message_id = None;
			self.command_output_len = 0;
			self.command_owner_message = None;
		}
	}

	pub fn execute_command_line(&mut self, line: &str) -> String {
		let trimmed = line.trim();
		if trimmed == "@@" {
			let text = self.open_command_menu(None);
			self.set_command_output(&text, false);
			return text;
		}
		if self.command_menu.is_open() && !trimmed.starts_with("@@") {
			let (text, closed) = self.feed_command_menu_line_with_state(trimmed);
			self.set_command_output(&text, closed);
			return text;
		}
		// Backward-compatible one-line form: `@@ open path`, `@@ mock`, etc.
		let command = trimmed.strip_prefix("@@").unwrap_or(trimmed).trim();
		let result = self.execute_direct_command(command);
		self.append_chat_message("tool", &result, EditOrigin::System("command".to_string()));
		result
	}

	pub fn open_command_menu(&mut self, owner_message_id: Option<String>) -> String {
		// Rebuild the tree with the live model-menu state (cached count +
		// server toggle) and start a background model scan so "list models
		// (N found)" updates without blocking the menu on discovery. While the
		// scan runs the label shows "{scanning... wait for scan end}".
		self.command_menu = MenuSession::tree_for(self.model_count, self.server_enabled, true);
		self.command_menu.open();
		self.command_owner_message = owner_message_id;
		self.command_output_message_id = None;
		self.command_output_len = 0;
		self.start_model_scan();
		self.command_menu.render_current_with_directive()
	}

	pub fn feed_command_menu_line(&mut self, line: &str) -> String {
		self.feed_command_menu_line_with_state(line).0
	}

	pub fn feed_command_menu_line_with_state(&mut self, line: &str) -> (String, bool) {
		let line = line.trim();
		// Blank lines are normally ignored, EXCEPT on any-key-fallback menus
		// ("[*] ..."): there Enter selects the default option.
		if line.is_empty() && !self.command_menu.wants_blank_lines() && !self.command_menu.any_key_fallback() {
			return (String::new(), false);
		}
		let step = self.command_menu.feed(line);
		let mut out = String::new();
		if let Some(rest) = step.text.strip_prefix("[action] ") {
			let mut parts = rest.splitn(2, ' ');
			let command = parts.next().unwrap_or_default();
			let args = parts.next().unwrap_or_default();
			out.push_str(&self.execute_menu_action(command, args));
		} else if !step.text.is_empty() {
			out.push_str(&step.text);
		}
		// The menu counts as closed only if it is no longer awaiting input.
		// Actions may re-open a *new* screen (e.g. "list models" swaps in the
		// selectable models submenu), which stays open and gets rendered here.
		let closed = !self.command_menu.is_open();
		if self.command_menu.is_open() {
			if !out.is_empty() {
				out.push('\n');
			}
			out.push_str(&self.command_menu.render_current_with_directive());
		}
		(out, closed)
	}

	pub fn handle_editor_command_input(&mut self, message_id: &str, body: &str) -> Option<String> {
		// Only committed logical lines drive the menu. The frontends call this
		// after body edits; we consume the newly appended suffix and ignore
		// partial last lines until Enter/newline commits them.
		let owner_matches = self.command_owner_message.as_deref() == Some(message_id);
		if self.command_menu.is_open() && owner_matches {
			let start = self.command_last_input_len.min(body.len());
			let suffix = &body[start..];
			if suffix.is_empty() {
				return None;
			}
			let mut combined = String::new();
			for raw in suffix.split_inclusive('\n') {
				if !raw.ends_with('\n') {
					continue;
				}
				let line = raw.trim_end_matches(|c| c == '\r' || c == '\n');
				let (part, closed) = self.feed_command_menu_line_with_state(line);
				if !part.trim().is_empty() {
					self.set_command_output(&part, closed);
					if !combined.is_empty() { combined.push('\n'); }
					combined.push_str(&part);
				}
			}
			self.command_last_input_len = body.len();
			return if combined.trim().is_empty() { None } else { Some(combined) };
		}

		// Open only when a newly committed line is exactly `@@`.
		let start = if owner_matches { self.command_last_input_len.min(body.len()) } else { 0 };
		let suffix = &body[start..];
		for raw in suffix.split_inclusive('\n') {
			if !raw.ends_with('\n') {
				continue;
			}
			let line = raw.trim_end_matches(|c| c == '\r' || c == '\n').trim();
			if line == "@@" {
				self.command_last_input_len = body.len();
				let text = self.open_command_menu(Some(message_id.to_string()));
				self.set_command_output(&text, false);
				return Some(text);
			}
		}
		if owner_matches {
			self.command_last_input_len = body.len();
		}
		None
	}

	fn execute_menu_action(&mut self, command: &str, args: &str) -> String {
		match command {
			"open" => {
				let path = args.trim();
				if path.ends_with(".provider.json") || path.ends_with(".provider.toml") {
					self.select_provider_file(Path::new(path));
					format!("selected provider {path}")
				} else if path.ends_with(".gguf") || path.ends_with(".gguf.toml") || path.ends_with(".toml") {
					self.select_model_path(PathBuf::from(path));
					format!("selected model {path}")
				} else {
					self.execute_direct_command(&format!("open {path}"))
				}
			}
			"new_file" => {
				let path = args.trim();
				match std::fs::write(path, "") {
					Ok(_) => {
						self.open_file(Path::new(path));
						format!("created and opened {path}")
					}
					Err(err) => format!("error creating {path}: {err}"),
				}
			}
			"close" => {
				self.reset_document();
				"closed document".to_string()
			}
			"save" => {
				self.save_now();
				"saved".to_string()
			}
			"generate" => {
				self.start_llm_chat();
				"generation started".to_string()
			}
		"provider" => self.execute_direct_command(&format!("provider {args}")),
		"model" => self.execute_direct_command(&format!("model {args}")),
		"mock" => self.execute_direct_command("mock"),
		// Models menu item [*]: BLOCK until the background scan finishes (or a
		// timeout), then swap in the selectable, sectioned models submenu.
		// The old "N found, too late" notice is gone — the count is part of
		// the submenu header and the wait happens here, up front.
		"list_models" => {
			// The fetch may take seconds: mark it so the console can discard
			// any stdin typed meanwhile (input must not queue into the list).
			self.scan_wait_occurred = true;
			let waited = self.wait_for_model_scan(Duration::from_secs(12));
			if !waited || self.model_sources.is_empty() {
				// Scan timed out or produced nothing: fall back to a
				// synchronous discovery so the user still gets a list.
				self.refresh_model_sources();
			}
			if self.virtual_model_providers.is_empty() {
				self.discover_http_providers(true);
			}
			let node = build_models_list_submenu(&self.model_sources);
			self.command_menu.replace_current(node);
			String::new()
		}
		// Models list entry (local server / gateway): activate a provider
		// descriptor built from its base URL + model, and persist it to a
		// real _models/*.provider.json file so it survives restarts.
		"select_source" => {
			let (base, model) = args.split_once('\n').unwrap_or((args, ""));
			let base = base.trim();
			let model = model.trim();
			if base.is_empty() || model.is_empty() {
				return "select_source: missing endpoint/model".to_string();
			}
			let lower = base.to_ascii_lowercase();
			let (name, ptype, online) = if lower.contains("kilo.ai") {
				("Kilo Gateway".to_string(), "kilo".to_string(), true)
			} else if lower.contains("11434") {
				("Ollama".to_string(), "ollama".to_string(), false)
			} else if lower.contains("1234") {
				("LM Studio".to_string(), "lmstudio".to_string(), false)
			} else if lower.contains("8080") {
				("llama.cpp server".to_string(), "llamacpp".to_string(), false)
			} else if lower.contains("1232") {
				("gpui server".to_string(), "rust_server".to_string(), false)
			} else {
				("HTTP API".to_string(), "openai".to_string(), false)
			};
			let descriptor = ProviderDescriptor {
				id: format!("{ptype}:{model}"),
				provider_type: ptype.clone(),
				name,
				base_url: base.to_string(),
				model: model.to_string(),
				// Match the LM Studio convention used by the Python frontend. This
				// placeholder is not a secret; it is needed by local servers that
				// validate the Authorization header syntax.
				api_key: if ptype == "lmstudio" { "lm-studio".to_string() } else { String::new() },
				api_key_env: if online { Some("KILO_API_KEY".to_string()) } else { None },
				online,
				stream: true,
				virtual_item: false,
			};
			self.select_provider_descriptor(&descriptor);
			self.save_provider_descriptor(&descriptor);
			format!("activated provider {} / {}", base, model)
		}
		// Models menu item [3]: enable the local/remote provider server.
		// Discovery blocks on the network; mark it so the console discards
		// stdin typed while it ran.
		"enable_server" => {
			self.scan_wait_occurred = true;
			self.discover_http_providers(true);
			self.server_enabled = true;
			if self.command_menu.is_open() {
				self.command_menu.refresh_models_menu(self.model_count, self.server_enabled, false);
			}
			format!("server enabled: {} provider(s) discovered", self.virtual_model_providers.len())
		}
		// Models menu item [3] (flipped): disable the server (mock provider).
		"disable_server" => {
			self.llm_config.provider = crate::llm::LlmProviderKind::Mock;
			self.llm_status = "server disabled (mock provider selected)".to_string();
			self.server_enabled = false;
			if self.command_menu.is_open() {
				self.command_menu.refresh_models_menu(self.model_count, self.server_enabled, false);
			}
			"server disabled (mock provider selected)".to_string()
		}
		"discover_providers" => {
			self.discover_http_providers(true);
			format!("{} provider(s) discovered", self.virtual_model_providers.len())
		}
			"discover_models" => {
				let base = self.models_root.clone().or_else(|| Self::workspace_subdir("_models")).unwrap_or_default();
				self.model_sources = discover_all_model_sources(&base);
				if args.trim() == "list" {
					let mut out = String::new();
					for (i, source) in self.model_sources.iter().enumerate() {
						out.push_str(&format!("  {}. [{}] {} — {}\n", i + 1, source.source, source.name, source.detail));
					}
					if out.is_empty() {
						out = "no model sources found".to_string();
					}
					self.llm_status = format!("{} model source(s) discovered", self.model_sources.len());
					out
				} else {
					self.llm_status = format!("{} model source(s) discovered", self.model_sources.len());
					self.show_toast(&self.llm_status.clone());
					format!("{} model source(s) discovered", self.model_sources.len())
				}
			}
			"speed_status" => format!("status: {}; backend: {}; llm: {}", self.save_status, self.buffer_status, self.llm_status),
			"speed_flush" => "speed flush: no persisted statistics sink in rust_80 yet".to_string(),
			"speed_discard" => "speed discard: no pending statistics sink in rust_80 yet".to_string(),
			other => format!("error: unknown action `{other}`"),
		}
	}

	fn execute_direct_command(&mut self, command: &str) -> String {
		let command = command.trim();
		let mut parts = command.split_whitespace();
		let verb = parts.next().unwrap_or("help").to_ascii_lowercase();
		match verb.as_str() {
			"help" | "?" => "@@ commands: type exactly @@ to open the numbered interactive menu; direct forms: @@ open PATH, @@ save PATH, @@ note PATH, @@ model PATH, @@ provider PATH, @@ mock, @@ stats [PATH], @@ discover_models [list], @@ list models, @@ enable server, @@ disable server".to_string(),
			"open" => {
				let rest = command[verb.len()..].trim();
				if rest.is_empty() {
					"error: open needs a path".to_string()
				} else {
					match std::fs::read_to_string(rest) {
						Ok(text) => {
							self.backend.reset(&text);
							self.after_backend_mutation();
							self.current_file_path = Some(PathBuf::from(rest));
							format!("opened {rest}")
						}
						Err(err) => format!("error opening {rest}: {err}"),
					}
				}
			}
			"save" => {
				let rest = command[verb.len()..].trim();
				let target = if rest.is_empty() { self.current_file_path.clone() } else { Some(PathBuf::from(rest)) };
				match target {
					Some(path) => match std::fs::write(&path, self.serialize_document()) {
						Ok(_) => { self.current_file_path = Some(path.clone()); format!("saved {}", Self::display_path(&path)) }
						Err(err) => format!("error saving {}: {err}", Self::display_path(&path)),
					},
					None => "error: save needs a path".to_string(),
				}
			}
			"note" => {
				let rest = command[verb.len()..].trim();
				if rest.is_empty() { "error: note needs a path".to_string() } else { self.add_note_template_to_chat(Path::new(rest)); format!("added note {rest}") }
			}
			"model" => {
				let rest = command[verb.len()..].trim();
				if rest.is_empty() { "error: model needs a .gguf or .gguf.toml path".to_string() } else { self.select_model_path(PathBuf::from(rest)); format!("selected model {rest}") }
			}
			"provider" => {
				let rest = command[verb.len()..].trim();
				if rest.is_empty() { "error: provider needs a .provider.json/.provider.toml path".to_string() } else { self.select_provider_file(Path::new(rest)); format!("selected provider {rest}") }
			}
			"mock" => {
				self.llm_config.provider = crate::llm::LlmProviderKind::Mock;
				self.llm_status = "mock provider selected".to_string();
				"selected mock provider".to_string()
			}
			"list" => {
				let rest = command[verb.len()..].trim();
				if rest.starts_with("models") || rest.starts_with("model") {
					self.execute_direct_command(&format!("discover_models {}", rest.trim_start_matches("models").trim()))
				} else {
					format!("error: unknown @@ command `{verb}`")
				}
			}
			"enable" => {
				let rest = command[verb.len()..].trim();
				if rest.starts_with("server") {
					self.execute_menu_action("enable_server", "")
				} else {
					format!("error: unknown @@ command `{verb}`")
				}
			}
			"disable" => {
				let rest = command[verb.len()..].trim();
				if rest.starts_with("server") {
					self.execute_menu_action("disable_server", "")
				} else {
					format!("error: unknown @@ command `{verb}`")
				}
			}
			"stats" => {
				let rest = command[verb.len()..].trim();
				if rest.is_empty() {
					format!("{} request stat row(s). {}", self.request_stats.len(), self.stats_status)
				} else {
					match self.flush_request_stats_jsonl(Path::new(rest)) {
						Ok(n) => format!("flushed {n} request stat row(s) to {rest}"),
						Err(err) => format!("stats flush error: {err}"),
					}
				}
			}
			"discover_models" => {
				let base = self.models_root.clone().or_else(|| Self::workspace_subdir("_models")).unwrap_or_default();
				self.model_sources = discover_all_model_sources(&base);
				let rest = command[verb.len()..].trim();
				if rest == "list" {
					let mut out = String::new();
					for (i, source) in self.model_sources.iter().enumerate() {
						out.push_str(&format!("  {}. [{}] {} — {}\n", i + 1, source.source, source.name, source.detail));
					}
					if out.is_empty() {
						out = "no model sources found".to_string();
					}
					self.llm_status = format!("{} model source(s) discovered", self.model_sources.len());
					out
				} else {
					self.llm_status = format!("{} model source(s) discovered", self.model_sources.len());
					self.show_toast(&self.llm_status.clone());
					format!("{} model source(s) discovered", self.model_sources.len())
				}
			}
			_ => format!("error: unknown @@ command `{verb}`"),
		}
	}

	pub fn set_llm_model_path(&mut self, path: impl Into<String>) {
		self.persist_new_request_stats();
		self.llm_config.model_path = path.into();
		self.llm_config.provider = crate::llm::LlmProviderKind::LlamaCpp;
		self.llm_status = if self.llm_config.model_path.trim().is_empty() {
			"LLM model path is empty".to_string()
		} else {
			format!("LLM model: {}", self.llm_config.model_path)
		};
	}

	pub fn current_chat_for_llm(&self) -> LlmRequest {
		let text = self.backend.text();
		let tree = crate::chatml_parser::parse(&text, None);
		let mut messages = Vec::new();
		for msg in tree.messages {
			let body = text
				.get(msg.body_start..msg.body_end)
				.unwrap_or_default()
				.to_string();
			if body.trim().is_empty() && msg.role == "assistant" {
				continue;
			}
			messages.push(LlmMessage::new(LlmRole::from_chatml_role(&msg.role), body));
		}
		LlmRequest { messages }
	}

	pub fn start_llm_chat(&mut self) {
		self.start_llm_chat_with_console_request(None);
	}

	fn start_llm_chat_with_console_request(&mut self, console_request: Option<String>) {
		if self.llm_busy {
			self.show_toast("LLM generation is already running");
			if let Some(request) = console_request {
				ConsoleHub::global().publish_output(ConsoleMessage::ChatFailed {
					request,
					message: "LLM generation is already running".to_string(),
				});
			}
			return;
		}
		let request = self.current_chat_for_llm();
		if request.messages.is_empty() {
			self.show_toast("No ChatML messages to send");
			return;
		}
		let prompt_chars = request.messages.iter().map(|m| m.content.len()).sum::<usize>();

		let request_id = self.next_request_id;
		self.next_request_id = self.next_request_id.saturating_add(1);
		let assistant_message_id = self.append_chat_message_with_id(
			"assistant",
			"",
			EditOrigin::System("llm-start".to_string()),
		);
		let config = self.llm_config.clone();
		let (tx, rx) = mpsc::channel::<ProviderEvent>();
		self.llm_rx = Some(rx);
		self.active_generation = Some(ActiveGeneration {
			request_id,
			assistant_message_id,
			assistant_len: 0,
			started_at: Instant::now(),
			first_delta_at: None,
			received_chars: 0,
			prompt_chars,
			provider_label: provider_label(&config),
			model_label: model_label(&config),
			usage: None,
			console_request,
		});
		self.llm_busy = true;
		self.llm_stream_preview.clear();
		self.logit_frames.clear();
		self.logit_stream_offset = 0;
		eprintln!("[logit-start] request={} logit_mode={} provider={:?} model={}", request_id, self.llm_config.logit_mode, self.llm_config.provider, self.llm_config.model);
		self.llm_status = format!("LLM request {request_id} running…");
		std::thread::spawn(move || {
			let _ = tx.send(ProviderEvent::Started { request_id });
			let tx_tokens = tx.clone();
			let tx_logit = tx.clone();
			let logit_mode = config.logit_mode;
			eprintln!("[logit-start] thread spawned, logit_mode={}", logit_mode);
			let result = if logit_mode {
				complete_blocking_with_logprobs(&config, &request, |token| {
					let _ = tx_tokens.send(ProviderEvent::Delta { request_id, text: token.to_string() });
				}, |token, logits| {
					let _ = tx_logit.send(ProviderEvent::LogitDelta {
						request_id,
						text: token.to_string(),
						logits: logits.to_vec(),
					});
				})
			} else {
				complete_blocking(&config, &request, |token| {
					let _ = tx_tokens.send(ProviderEvent::Delta { request_id, text: token.to_string() });
				})
			};
			match result {
				Ok(response) => {
					if let Some(usage) = response.usage.clone() {
						let _ = tx.send(ProviderEvent::Usage { request_id, usage });
					}
					let _ = tx.send(ProviderEvent::Finished { request_id, content: response.content });
				}
				Err(err) => {
					let _ = tx.send(ProviderEvent::Failed { request_id, message: err.to_string() });
				}
			}
		});
	}

	fn poll_llm_events(&mut self) -> bool {
		const MAX_EVENTS_PER_TICK: usize = 64;
		const MAX_BYTES_PER_TICK: usize = 32 * 1024;

		let mut repaint = false;
		let mut finished = false;
		let mut drained_events = 0usize;
		let mut drained_bytes = 0usize;
		let mut pending_delta = String::new();
		let mut pending_request_id = 0u64;

		if let Some(rx) = self.llm_rx.take() {
			loop {
				match rx.try_recv() {
					Ok(event) => {
						repaint = true;
						drained_events += 1;
						match event {
							ProviderEvent::Started { request_id } => {
								self.llm_status = format!("LLM request {request_id} started");
							}
						ProviderEvent::Delta { request_id, text } => {
							drained_bytes += text.len();
							if pending_request_id == 0 || pending_request_id == request_id {
								pending_request_id = request_id;
								pending_delta.push_str(&text);
							} else {
								self.apply_generation_delta(pending_request_id, &pending_delta);
								pending_delta.clear();
								pending_request_id = request_id;
								pending_delta.push_str(&text);
							}
						}
						ProviderEvent::LogitDelta { request_id: _lid, text, logits } => {
							drained_bytes += text.len();
							// Store logit frame with the running stream offset.
							// Text application is handled by the companion Delta event.
							if self.llm_config.logit_mode {
								let mut logits_arr: [LogitEntry; crate::llm::MAX_LOGITS] = Default::default();
								let count = logits.len().min(crate::llm::MAX_LOGITS);
								for i in 0..count { logits_arr[i] = logits[i].clone(); }
								eprintln!("[logit-store] frame#{} offset={} token={:?} count={} top={:?}({:.1}%)",
									self.logit_frames.len(), self.logit_stream_offset, text, count,
									if count > 0 { &logits[0].token } else { "?" },
									if count > 0 { logits[0].prob * 100.0 } else { 0.0 });
								self.logit_frames.push(LogitFrame {
									byte_offset: self.logit_stream_offset,
									token_len: text.len(),
									selected: 0, // the generated token is always index 0
									count: count as u8,
									logits: logits_arr,
								});
								self.logit_stream_offset += text.len();
							}
							// Delta event handles text application — no duplicate here.
							let _ = _lid;
						}
							ProviderEvent::Usage { request_id, usage } => {
								if let Some(active) = self.active_generation.as_mut().filter(|g| g.request_id == request_id) {
									active.usage = Some(usage.clone());
								}
								self.llm_status = format!(
									"LLM request {request_id} usage: prompt={:?}, completion={:?}",
									usage.prompt_tokens, usage.completion_tokens
								);
							}
							ProviderEvent::Finished { request_id, content } => {
								if !pending_delta.is_empty() {
									self.apply_generation_delta(pending_request_id, &pending_delta);
									pending_delta.clear();
								}
								if self.active_generation.as_ref().map_or(false, |g| g.request_id == request_id && g.received_chars == 0) && !content.is_empty() {
									self.apply_generation_delta(request_id, &content);
								}
								self.llm_busy = false;
								self.llm_status = format!("LLM done: {} chars", self.llm_stream_preview.len());
								self.blocks = self.backend.scan();
								self.sync_block_texts();
								self.kv_mark_inferred();
								self.finish_request_stats(request_id, true, None);
								let console_request = self.console_request_for(request_id);
								ConsoleHub::global().publish_output(ConsoleMessage::ChatFinished { request: console_request });
								self.active_generation = None;
								finished = true;
							}
							ProviderEvent::Failed { request_id, message } => {
								if !pending_delta.is_empty() {
									self.apply_generation_delta(pending_request_id, &pending_delta);
									pending_delta.clear();
								}
								let visible = format!("\n[LLM error: {message}]\n");
								self.apply_generation_delta(request_id, &visible);
								self.llm_busy = false;
								self.llm_status = format!("LLM error: {message}");
								self.blocks = self.backend.scan();
								self.sync_block_texts();
								self.finish_request_stats(request_id, false, Some(message.clone()));
								let console_request = self.console_request_for(request_id);
								ConsoleHub::global().publish_output(ConsoleMessage::ChatFailed { request: console_request, message: message.clone() });
								self.show_toast(&format!("LLM error: {message}"));
								self.active_generation = None;
								finished = true;
							}
						}
					}
					Err(mpsc::TryRecvError::Empty) => break,
					Err(mpsc::TryRecvError::Disconnected) => {
						if self.llm_busy {
							if !pending_delta.is_empty() {
								self.apply_generation_delta(pending_request_id, &pending_delta);
								pending_delta.clear();
							}
							let console_request = self.active_generation.as_ref()
								.and_then(|g| g.console_request.clone())
								.unwrap_or_else(|| "gui-disconnected".to_string());
							if let Some(request_id) = self.active_generation.as_ref().map(|g| g.request_id) {
								self.finish_request_stats(request_id, false, Some("LLM worker disconnected".to_string()));
							}
							self.llm_busy = false;
							self.llm_status = "LLM worker disconnected".to_string();
							ConsoleHub::global().publish_output(ConsoleMessage::ChatFailed {
								request: console_request,
								message: "LLM worker disconnected".to_string(),
							});
							self.active_generation = None;
							repaint = true;
						}
						finished = true;
						break;
					}
				}
				if finished || drained_events >= MAX_EVENTS_PER_TICK || drained_bytes >= MAX_BYTES_PER_TICK {
					break;
				}
			}
			if !pending_delta.is_empty() {
				self.apply_generation_delta(pending_request_id, &pending_delta);
			}
			if !finished {
				self.llm_rx = Some(rx);
			}
		}
		repaint || finished
	}

	fn apply_generation_delta(&mut self, request_id: u64, text: &str) {
		if text.is_empty() {
			return;
		}
		let (message_id, start, started_at) = {
			let Some(active) = self.active_generation.as_ref() else { return; };
			if active.request_id != request_id {
				return;
			}
			(active.assistant_message_id.clone(), active.assistant_len, active.started_at)
		};
		if self.backend.edit_message_content(&message_id, start, start, text).is_some() {
			// Streaming appends cannot create or remove ChatML message
			// boundaries. Avoid the full structure scan on every token batch;
			// the final tick/save path can rescan later if needed.
			self.after_generation_body_append();
		} else {
			self.apply_message_body_edit(&message_id, start, start, text, false);
		}
		let mut rate = 0.0;
		if let Some(active) = self.active_generation.as_mut() {
			if active.first_delta_at.is_none() {
				active.first_delta_at = Some(Instant::now());
			}
			active.assistant_len += text.len();
			active.received_chars += text.chars().count();
			self.llm_stream_preview.push_str(text);

			// Always track live speed stats (visible even if collapsed)
			let elapsed = started_at.elapsed().as_secs_f64().max(0.001);
			rate = self.llm_stream_preview.len() as f64 / elapsed;
			self.llm_status = format!("LLM streaming… {} chars {:.0} ch/s", self.llm_stream_preview.len(), rate);
		} else {
			self.llm_stream_preview.push_str(text);
		}

		let console_request = self.console_request_for(request_id);
		ConsoleHub::global().publish_output(ConsoleMessage::ChatDelta {
			request: console_request,
			text: text.to_string(),
		});
		self.force_sync_editors = true;
	}

	fn console_request_for(&self, request_id: u64) -> String {
		self.active_generation
			.as_ref()
			.and_then(|g| g.console_request.clone())
			.unwrap_or_else(|| format!("gui-{request_id}"))
	}

	fn finish_request_stats(&mut self, request_id: u64, ok: bool, error: Option<String>) {
		let Some(active) = self.active_generation.as_ref().filter(|g| g.request_id == request_id).cloned() else {
			return;
		};
		let wall = active.started_at.elapsed();
		let completion_chars = self.llm_stream_preview.len();
		let usage = active.usage.clone().unwrap_or_else(|| estimated_usage(active.prompt_chars, completion_chars));
		let wall_secs = wall.as_secs_f64().max(0.001);
		let row = RequestStatsRow {
			request_id,
			provider: active.provider_label,
			model: active.model_label,
			started_unix_ms: std::time::SystemTime::now()
				.duration_since(std::time::UNIX_EPOCH)
				.map(|d| d.as_millis().saturating_sub(wall.as_millis()))
				.unwrap_or(0),
			wall_ms: wall.as_millis(),
			first_token_ms: active.first_delta_at.map(|t| t.duration_since(active.started_at).as_millis()),
			prompt_chars: active.prompt_chars,
			completion_chars,
			prompt_tokens: usage.prompt_tokens,
			completion_tokens: usage.completion_tokens,
			token_source: usage.source,
			chars_per_second: completion_chars as f64 / wall_secs,
			ok,
			error,
		};
		self.stats_status = format!(
			"last request: {} chars in {} ms ({:.1} chars/s, {})",
			row.completion_chars, row.wall_ms, row.chars_per_second, row.token_source
		);
		self.request_stats.push(row);
	}

	pub fn request_stats_jsonl(&self) -> String {
		let mut out = String::new();
		for row in &self.request_stats {
			if let Ok(line) = serde_json::to_string(row) {
				out.push_str(&line);
				out.push('\n');
			}
		}
		out
	}

	pub fn flush_request_stats_jsonl(&mut self, path: &Path) -> Result<usize, String> {
		let body = self.request_stats_jsonl();
		std::fs::write(path, body).map_err(|e| e.to_string())?;
		Ok(self.request_stats.len())
	}

	pub fn persist_new_request_stats(&mut self) {
		if self.stats_persisted_until >= self.request_stats.len() {
			return;
		}
		let rows: Vec<RequestStatsRow> = self.request_stats[self.stats_persisted_until..].to_vec();
		if rows.is_empty() {
			return;
		}
		let _ = self.append_request_stats_csv(&rows);
		let _ = self.update_current_model_stats_toml(&rows);
		self.stats_persisted_until = self.request_stats.len();
	}

	fn append_request_stats_csv(&self, rows: &[RequestStatsRow]) -> Result<(), String> {
		let root = self.models_root.clone().or_else(|| Self::workspace_subdir("_models")).unwrap_or_else(|| PathBuf::from("_models"));
		let _ = std::fs::create_dir_all(&root);
		let path = root.join("request_stats.csv");
		let exists = path.exists();
		let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&path).map_err(|e| e.to_string())?;
		use std::io::Write;
		if !exists {
			writeln!(file, "request_id,provider,model,started_unix_ms,wall_ms,first_token_ms,prompt_chars,completion_chars,prompt_tokens,completion_tokens,token_source,chars_per_second,ok,error").map_err(|e| e.to_string())?;
		}
		for row in rows {
			writeln!(
				file,
				"{},{},{},{},{},{},{},{},{},{},{},{:.3},{},{}",
				row.request_id,
				csv_cell(&row.provider),
				csv_cell(&row.model),
				row.started_unix_ms,
				row.wall_ms,
				row.first_token_ms.map(|v| v.to_string()).unwrap_or_default(),
				row.prompt_chars,
				row.completion_chars,
				row.prompt_tokens.map(|v| v.to_string()).unwrap_or_default(),
				row.completion_tokens.map(|v| v.to_string()).unwrap_or_default(),
				row.token_source,
				row.chars_per_second,
				row.ok,
				csv_cell(row.error.as_deref().unwrap_or_default()),
			).map_err(|e| e.to_string())?;
		}
		Ok(())
	}

	fn update_current_model_stats_toml(&mut self, rows: &[RequestStatsRow]) -> Result<(), String> {
		let relevant: Vec<&RequestStatsRow> = rows.iter().filter(|r| r.ok && r.completion_chars > 0).collect();
		if relevant.is_empty() {
			return Ok(());
		}
		let Some(path) = self.current_stats_toml_path() else { return Ok(()); };
		if let Some(parent) = path.parent() { let _ = std::fs::create_dir_all(parent); }
		let existing = std::fs::read_to_string(&path).unwrap_or_default();
		let old_samples = toml_usize(&existing, "samples").unwrap_or(0);
		let mut ema_tok_s = toml_f64(&existing, "ema_tok_s").unwrap_or(0.0);
		let mut ema_chars_s = toml_f64(&existing, "ema_chars_s").unwrap_or(0.0);
		let mut ema_chars_per_token = toml_f64(&existing, "ema_chars_per_token").unwrap_or(0.0);
		let alpha = 0.25;
		let mut samples = old_samples;
		let mut last_tok_s = 0.0;
		let mut last_chars_s = 0.0;
		let mut last_cpt = 0.0;
		for row in relevant {
			let completion_tokens = row.completion_tokens.unwrap_or_else(|| ((row.completion_chars + 3) / 4).max(1));
			let seconds = (row.wall_ms as f64 / 1000.0).max(0.001);
			let tok_s = completion_tokens as f64 / seconds;
			let chars_s = row.completion_chars as f64 / seconds;
			let cpt = row.completion_chars as f64 / completion_tokens.max(1) as f64;
			if samples == 0 || ema_tok_s <= 0.0 {
				ema_tok_s = tok_s;
				ema_chars_s = chars_s;
				ema_chars_per_token = cpt;
			} else {
				ema_tok_s = alpha * tok_s + (1.0 - alpha) * ema_tok_s;
				ema_chars_s = alpha * chars_s + (1.0 - alpha) * ema_chars_s;
				ema_chars_per_token = alpha * cpt + (1.0 - alpha) * ema_chars_per_token;
			}
			samples += 1;
			last_tok_s = tok_s;
			last_chars_s = chars_s;
			last_cpt = cpt;
		}
		let table = format!(
			"[speed_stats]\nsamples = {}\nema_tok_s = {:.3}\nema_chars_s = {:.3}\nema_chars_per_token = {:.3}\nlast_tok_s = {:.3}\nlast_chars_s = {:.3}\nlast_chars_per_token = {:.3}\nlast_update_unix_ms = {}\nprovider = {:?}\nmodel = {:?}\n",
			samples, ema_tok_s, ema_chars_s, ema_chars_per_token, last_tok_s, last_chars_s, last_cpt, unix_ms_now(), provider_label(&self.llm_config), model_label(&self.llm_config),
		);
		let updated = replace_toml_table(&existing, "speed_stats", &table);
		std::fs::write(&path, updated).map_err(|e| e.to_string())?;
		self.stats_status = format!("stats EMA: {:.1}t/s, {:.2} chars/t → {}", ema_tok_s, ema_chars_per_token, Self::display_path(&path));
		Ok(())
	}

	fn current_stats_toml_path(&self) -> Option<PathBuf> {
		if !self.llm_config.model_path.trim().is_empty() {
			let p = PathBuf::from(&self.llm_config.model_path);
			if p.extension().and_then(|e| e.to_str()).map_or(false, |e| e.eq_ignore_ascii_case("toml")) {
				return Some(p);
			}
			return Some(p.with_extension("gguf.toml"));
		}
		let root = self.models_root.clone().or_else(|| Self::workspace_subdir("_models"))?;
		Some(root.join(format!("{}.provider.toml", safe_filename(&format!("{}-{}", provider_label(&self.llm_config), model_label(&self.llm_config))))))
	}

	pub fn model_stats_label_for_path(&self, path: &Path) -> Option<String> {
		let toml = if path.extension().and_then(|e| e.to_str()).map_or(false, |e| e.eq_ignore_ascii_case("toml")) { path.to_path_buf() } else { path.with_extension("gguf.toml") };
		let text = std::fs::read_to_string(toml).ok()?;
		let tok_s = toml_f64(&text, "ema_tok_s")?;
		let cpt = toml_f64(&text, "ema_chars_per_token").unwrap_or(0.0);
		Some(format!("{:.1}t/s, {:.2} ch/t", tok_s, cpt))
	}

	fn after_generation_body_append(&mut self) {
		self.revision += 1;
		self.direct_patches += 1;
		let _ = self.backend.drain_pump();
		self.source_text = self.backend.text();
		self.schedule_save();
	}

	pub fn append_chat_message(&mut self, role: &str, content: &str, origin: EditOrigin) {
		let _ = self.append_chat_message_with_id(role, content, origin);
	}

	pub fn append_chat_message_with_id(&mut self, role: &str, content: &str, origin: EditOrigin) -> String {
		let source = self.backend.text();
		let mut addition = String::new();
		if !source.is_empty() && !source.ends_with('\n') {
			addition.push('\n');
		}
		addition.push_str(START);
		addition.push_str(role);
		addition.push('\n');
		addition.push_str(content);
		if !content.is_empty() && !content.ends_with('\n') {
			addition.push('\n');
		}
		addition.push_str(END);
		addition.push('\n');
		let len = self.backend.length();
		self.apply_transaction(len, len, &addition, origin, true);
		self.force_sync_editors = true;
		self.last_message_id_for_role(role).unwrap_or_else(|| format!("m:{role}:unknown"))
	}

	fn last_message_id_for_role(&self, role: &str) -> Option<String> {
		let text = self.backend.text();
		let tree = crate::chatml_parser::parse(&text, None);
		tree.messages
			.iter()
			.rev()
			.find(|m| m.role == role)
			.map(|m| m.id.clone())
	}

	pub fn tick(&mut self, now: Instant) -> bool {
		let mut repaint = self.poll_console_commands();
		repaint |= self.poll_llm_events();
		// Background model discovery (models menu count refresh).
		repaint |= self.poll_model_scan().is_some();
		repaint |= self.poll_provider_scan();
		// A background llama.cpp model load finished: clear the loading flag
		// so the explorer can paint the row green.
		if self.llm_loading {
			if crate::llm::loaded_model_path().is_some() {
				self.llm_loading = false;
				self.llm_status = "LLM model loaded".to_string();
				repaint = true;
			}
		}

		// Drain any deferred pump operations (critical for slot backend)
		if self.backend.drain_pump() > 0 {
			self.blocks = self.backend.scan();
			self.sync_block_texts();
			repaint = true;
		}

		if let Some(deadline) = self.scan_deadline {
			if now >= deadline {
				self.run_structure_scan();
			} else {
				repaint = true;
			}
		}

		while let Ok(res) = self.scan_rx.try_recv() {
			self.accept_structure_scan(res.revision, res.blocks);
			repaint = true;
		}

		if let Some(deadline) = self.save_deadline {
			if now >= deadline {
				self.save_now();
			} else {
				repaint = true;
			}
		}

		if let Some(deadline) = self.compact_deadline {
			if now >= deadline {
				self.compact_now();
			} else {
				repaint = true;
			}
		}

		repaint
	}

	pub fn fallback_diff(old_val: &str, new_val: &str) -> (usize, usize, String) {
		let old_bytes = old_val.as_bytes();
		let new_bytes = new_val.as_bytes();
		let min_len = old_bytes.len().min(new_bytes.len());
		let mut start = 0;
		while start < min_len && old_bytes[start] == new_bytes[start] {
			start += 1;
		}
		while start > 0 && (!old_val.is_char_boundary(start) || !new_val.is_char_boundary(start)) {
			start -= 1;
		}
		let mut old_end = old_bytes.len();
		let mut new_end = new_bytes.len();
		while old_end > start && new_end > start && old_bytes[old_end - 1] == new_bytes[new_end - 1]
		{
			old_end -= 1;
			new_end -= 1;
		}
		while old_end > start && !old_val.is_char_boundary(old_end) {
			old_end += 1;
		}
		while new_end > start && !new_val.is_char_boundary(new_end) {
			new_end += 1;
		}
		(start, old_end, new_val[start..new_end].to_string())
	}

	pub fn apply_message_body_edit(
		&mut self,
		message_id: &str,
		start: usize,
		end: usize,
		inserted: &str,
		record_history: bool,
	) {
		if let Some(result) = self.backend.edit_message_content(message_id, start, end, inserted) {
			if record_history && result.removed != inserted {
				self.history.record(EditAction {
					start: result.start,
					removed: result.removed.clone(),
					inserted: result.inserted.clone(),
					origin: format!("message:{message_id}"),
					time: Instant::now(),
				});
			}
			self.after_backend_mutation();
			return;
		}

		// Fallback for text-only backends. Map the stable message id to the
		// current ChatML body range and edit through the normal transaction
		// path; providers still never receive a mutable text buffer.
		let text = self.backend.text();
		let tree = crate::chatml_parser::parse(&text, None);
		let Some(msg) = tree.messages.iter().find(|m| m.id == message_id) else { return; };
		let body_len = msg.body_end.saturating_sub(msg.body_start);
		let rel_start = start.min(body_len);
		let rel_end = end.clamp(rel_start, body_len);
		self.apply_transaction(
			msg.body_start + rel_start,
			msg.body_start + rel_end,
			inserted,
			EditOrigin::System(format!("message:{message_id}")),
			record_history,
		);
	}

	pub fn apply_block_body_edit(
		&mut self,
		block_id: &str,
		start: usize,
		end: usize,
		inserted: &str,
		record_history: bool,
	) -> bool {
		if let Some(result) = self.backend.edit_block_body(block_id, start, end, inserted) {
			if record_history && result.removed != inserted {
				self.history.record(EditAction {
					start: result.start,
					removed: result.removed.clone(),
					inserted: result.inserted.clone(),
					origin: format!("block:{block_id}"),
					time: Instant::now(),
				});
			}
			self.after_backend_mutation();
			true
		} else {
			false
		}
	}

	fn after_backend_mutation(&mut self) {
		self.revision += 1;
		self.direct_patches += 1;
		self.backend.drain_pump();
		// Keep the canonical `source_text` in lockstep with the backend — this
		// is the single choke point for every non-source edit (block editor,
		// settings card, explorer attach/detach). Without this, the messages
		// pane (which reads `source_text`) would show stale text after an
		// include-link / block edit.
		self.source_text = self.backend.text();
		self.blocks = self.backend.scan();
		self.sync_block_texts();
		self.schedule_save();
	}

	/// Backend-agnostic transaction. Delegates to whatever backend is active.
	pub fn apply_transaction(
		&mut self,
		start: usize,
		end: usize,
		inserted: &str,
		origin: EditOrigin,
		record_history: bool,
	) {
		let len = self.backend.length();
		let start = start.clamp(0, len);
		let end = end.clamp(start, len);
		let removed = self.backend.slice(start, end);

		if record_history && removed != inserted {
			self.history.record(EditAction {
				start,
				removed: removed.clone(),
				inserted: inserted.to_string(),
				origin: origin.as_str().to_string(),
				time: Instant::now(),
			});
		}

		let _result = self.backend.apply_edit(start, end, inserted);
		self.after_backend_mutation();
	}

	pub fn move_message(&mut self, message_id: &str, direction: isize) {
		if self.backend.move_message(message_id, direction) {
			self.after_backend_mutation();
			return;
		}
		let text = self.backend.text();
		let tree = crate::chatml_parser::parse(&text, None);
		let index = match tree.messages.iter().position(|m| m.id == message_id) {
			Some(idx) => idx,
			None => return,
		};
		let other = (index as isize + direction) as usize;
		if other >= tree.messages.len() {
			return;
		}
		let first = if direction < 0 { &tree.messages[other] } else { &tree.messages[index] };
		let second = if direction < 0 { &tree.messages[index] } else { &tree.messages[other] };

		let a_start = first.open_start;
		let a_end = if first.closed { first.close_end.unwrap_or(first.body_end) } else { first.body_end };
		let b_start = second.open_start;
		let b_end = if second.closed { second.close_end.unwrap_or(second.body_end) } else { second.body_end };

		if a_end > b_start {
			return;
		}
		let between = &text[a_end..b_start];
		let swapped = format!("{}{}{}", &text[b_start..b_end], between, &text[a_start..a_end]);
		self.apply_transaction(a_start, b_end, &swapped, EditOrigin::Source, true);
	}

	pub fn delete_message(&mut self, message_id: &str) {
		if self.backend.delete_message(message_id) {
			self.after_backend_mutation();
			return;
		}
		let text = self.backend.text();
		let tree = crate::chatml_parser::parse(&text, None);
		let msg = match tree.messages.iter().find(|m| m.id == message_id) {
			Some(m) => m,
			None => return,
		};
		let start = msg.open_start;
		let mut end = if msg.closed { msg.close_end.unwrap_or(msg.body_end) } else { msg.body_end };
		while end < text.len() && text.as_bytes()[end] == b'\n' {
			end += 1;
		}
		self.apply_transaction(start, end, "", EditOrigin::Source, true);
	}

	pub fn cycle_message_role(&mut self, message_id: &str) {
		let text = self.backend.text();
		let tree = crate::chatml_parser::parse(&text, None);
		let msg = match tree.messages.iter().find(|m| m.id == message_id) {
			Some(m) => m,
			None => return,
		};
		let current = &msg.role;
		let roles = ["system", "user", "assistant"];
		let idx = roles.iter().position(|r| r == current).unwrap_or(0);
		let new_role = roles[(idx + 1) % roles.len()];
		if self.backend.set_message_role(message_id, new_role) {
			self.after_backend_mutation();
			return;
		}

		let open_start = msg.open_start;
		let open_end = msg.open_end;
		let line = &text[open_start..open_end];
		let after = START.len();
		
		let (role_start, role_end) = if !current.is_empty() && current != "unnamed" {
			match line.find(current) {
				Some(found) => (open_start + found, open_start + found + current.len()),
				None => return,
			}
		} else {
			(open_start + after, open_start + after)
		};
		self.apply_transaction(role_start, role_end, new_role, EditOrigin::Source, true);
	}

	pub fn schedule_structure_scan(&mut self, delay: Duration) {
		self.structure_pending = true;
		self.scan_note = if delay.as_millis() > 0 {
			format!("scan in {}ms", delay.as_millis())
		} else {
			"scan queued".to_string()
		};
		self.scan_deadline = Some(Instant::now() + delay);
	}

	pub fn run_structure_scan(&mut self) {
		self.scan_deadline = None;
		self.scan_note = "worker scanning".to_string();
		let req = ScanRequest {
			revision: self.revision,
			text: self.backend.text(),
		};
		let _ = self.scan_tx.send(req);
	}

	pub fn accept_structure_scan(&mut self, scan_revision: u64, next_blocks: Vec<FencedBlock>) {
		if scan_revision != self.revision {
			if self.structure_pending {
				self.schedule_structure_scan(Duration::from_millis(500));
			}
			return;
		}
		self.blocks = next_blocks;
		self.sync_block_texts();
		self.structure_pending = false;
		self.scan_note = "scan idle".to_string();
		self.buffer_status = match self.backend_kind {
			BackendKind::MessageStore => "message store".to_string(),
			BackendKind::PieceTable => "piece buffer".to_string(),
			BackendKind::SyncPump => "slot pump".to_string(),
		};
		if self.pending_focus_last_block && !self.blocks.is_empty() {
			self.pending_focus_last_block = false;
			let last_id = self.blocks.last().unwrap().id.clone();
			self.visible_panels.blocks = true;
			self.focus_target_id = Some(last_id);
		}
	}

	pub fn schedule_save(&mut self) {
		self.save_status = "modified".to_string();
		self.save_deadline = Some(Instant::now() + Duration::from_millis(1200));
	}

	pub fn save_now(&mut self) -> String {
		self.save_deadline = None;
		let text = self.backend.text();
		if let Some(ref path) = self.current_file_path {
			if std::fs::write(path, &text).is_ok() {
				self.save_status = format!(
					"saved {}",
					path.file_name().unwrap_or_default().to_string_lossy()
				);
				return self.save_status.clone();
			}
		}
		let _ = std::fs::write("singletext_backup.md", &text);
		self.save_status = "saved local".to_string();
		self.save_status.clone()
	}

	pub fn schedule_compaction(&mut self) {
		self.compact_deadline = Some(Instant::now() + Duration::from_millis(1600));
	}

	pub fn compact_now(&mut self) {
		self.compact_deadline = None;
		let text = self.backend.text();
		self.backend.reset(&text);
		self.blocks = self.backend.scan();
		self.sync_block_texts();
		self.buffer_status = "buffer compacted".to_string();
	}

	pub fn append_block(&mut self) {
		let source = self.backend.text();
		let separator = if source.is_empty() {
			""
		} else if source.ends_with("\n\n") {
			""
		} else if source.ends_with('\n') {
			"\n"
		} else {
			"\n\n"
		};
		let addition = format!("{}```\n\n```\n", separator);
		let len = self.backend.length();
		self.pending_focus_last_block = true;
		self.apply_transaction(
			len,
			len,
			&addition,
			EditOrigin::System("new-block".to_string()),
			true,
		);
		self.schedule_structure_scan(Duration::from_millis(0));
	}

	/// Select an alternative logit at a given frame index.
	///
	/// Replaces the token at that frame with the chosen alternative and
	/// discards all text (and subsequent logit frames) after it.  The
	/// assistant message is truncated accordingly.
	pub fn select_alternative_logit(&mut self, frame_idx: usize, logit_idx: usize) {
		if frame_idx >= self.logit_frames.len() { return; }
		let frame = &self.logit_frames[frame_idx];
		if logit_idx >= frame.count as usize { return; }
		let alt_token = frame.logits[logit_idx].token.clone();
		let alt_len = alt_token.len();

		// Find the assistant message body boundaries
		let text = self.backend.text();
		let tree = crate::chatml_parser::parse(&text, None);
		let assistant_msg = tree.messages.iter().rev().find(|m| m.role == "assistant");
		let Some(msg) = assistant_msg else { return; };
		let body_start = msg.body_start;
		let body_end = msg.body_end;

		// Absolute offsets
		let token_abs_start = body_start + frame.byte_offset;
		let token_abs_end = body_start + frame.byte_offset + frame.token_len;
		// Discard everything from token_abs_start to body_end, insert alt_token
		let discard_end = body_end;
		let inserted = alt_token.clone();

		// Apply: replace [token_abs_start..discard_end] with alt_token
		self.apply_transaction(
			token_abs_start,
			discard_end,
			&inserted,
			EditOrigin::System("logit-select".to_string()),
			true,
		);

		// Truncate logit_frames to this point and update the selected frame
		self.logit_frames.truncate(frame_idx + 1);
		if let Some(f) = self.logit_frames.last_mut() {
			f.selected = logit_idx as u8;
			f.token_len = alt_len;
		}

		self.blocks = self.backend.scan();
		self.sync_block_texts();
		self.force_sync_editors = true;
		self.show_toast(&format!("Selected alternative: {:?}", alt_token));
	}

	/// Snapshot the current text as fully KV-cached.
	///
	/// Called both when a real LLM reply finishes and by the IMAGINE KV CACHED
	/// button, so the button exercises the production path rather than a mock.
	pub fn kv_mark_inferred(&mut self) {
		let text = self.backend.text();
		let chars = self.kv_cache.mark_inferred(&text);
		self.show_toast(&format!("KV cache: {chars} chars marked cached"));
	}

	/// Where KV reuse stops for the current document, or `None` when no
	/// inference has happened yet and nothing should be highlighted.
	pub fn kv_boundary(&mut self) -> Option<crate::kv_cache::KvBoundary> {
		let text = self.backend.text();
		let revision = self.revision;
		self.kv_cache.boundary(&text, Some(revision))
	}

	pub fn reset_document(&mut self) {
		let len = self.backend.length();
		self.apply_transaction(
			0,
			len,
			&sample_text(),
			EditOrigin::System("reset".to_string()),
			true,
		);
		self.history.clear();
		// A fresh document has nothing cached on the server.
		self.kv_cache.clear();
		self.schedule_structure_scan(Duration::from_millis(0));
		self.force_sync_editors = true;
		self.show_toast("Demo document restored");
	}

	pub fn undo(&mut self) {
		if let Some(action) = self.history.pop_undo() {
			self.apply_transaction(
				action.start,
				action.start + action.inserted.len(),
				&action.removed,
				EditOrigin::Undo,
				false,
			);
			self.force_sync_editors = true;
			self.show_toast("Undo applied");
		}
	}

	pub fn redo(&mut self) {
		if let Some(action) = self.history.pop_redo() {
			self.apply_transaction(
				action.start,
				action.start + action.removed.len(),
				&action.inserted,
				EditOrigin::Redo,
				false,
			);
			self.force_sync_editors = true;
			self.show_toast("Redo applied");
		}
	}

	pub fn open_file(&mut self, path: &Path) {
		if let Ok(content) = std::fs::read_to_string(path) {
			self.current_file_path = Some(path.to_path_buf());
			let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
			let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");

			let is_doc = content.contains("```") || content.contains("<|im_start|>");
			let full_text = if is_doc {
				content
			} else {
				format!("{}\n```{}\n{}\n```\n", file_name, ext, content)
			};

			let len = self.backend.length();
			self.apply_transaction(
				0,
				len,
				&full_text,
				EditOrigin::System("open-file".to_string()),
				true,
			);
			self.history.clear();
			self.run_structure_scan();
			self.blocks = self.backend.scan();
			self.sync_block_texts();
			self.force_sync_editors = true;
			self.visible_panels.blocks = true;
			self.show_toast(&format!(
				"Opened {}",
				path.file_name().unwrap_or_default().to_string_lossy()
			));
		}
	}

	pub fn save_to_file(&mut self, path: &Path) {
		self.current_file_path = Some(path.to_path_buf());
		self.save_now();
		self.show_toast(&format!(
			"Saved as {}",
			path.file_name().unwrap_or_default().to_string_lossy()
		));
	}

	/// Start the GUI + system stress test on the *currently selected* backend.
	///
	/// Runs a scripted scenario of typical activities (big-markdown paste,
	/// LLM-style streaming, message/block edits, reorder, delete) through the
	/// app's real edit methods so wall-time includes system + GUI work. The
	/// scenario is backend- and GUI-independent: pick any backend via the toggle,
	/// run, and compare. `scale` (1–5) controls volume.
	pub fn start_stress_test(&mut self, scale: usize) {
		self.backend.drain_pump();
		let scenario = build_full_scenario(scale.max(1).min(5));
		self.stress_scenario = Some(scenario.clone());
		self.stress_op_idx = 0;
		self.stress_sub_idx = 0;
		self.stress_t0 = Some(std::time::Instant::now());
		self.stress_running = true;
		self.stress_results.clear();
		self.stress_total_ms = 0.0;
		self.bench_output = format!(
			"Full GUI+system stress — backend: {} — scenario: {}\n",
			self.backend_kind.name(),
			scenario.label
		);
		self.bench_status = "stress: starting…".to_string();
		self.bench_panel_open = true;
		self.force_sync_editors = true;
	}

	/// Advance the stress scenario. Called from the GUI update loop each frame;
	/// processes a bounded number of edits per tick so the GUI repaints between
	/// them (wall-time therefore includes real system + rendering cost).
	/// Returns true if the caller should request a repaint.
	pub fn stress_tick(&mut self, _now: std::time::Instant) -> bool {
		if !self.stress_running {
			return false;
		}
		let scenario = match self.stress_scenario.clone() {
			Some(s) => s,
			None => {
				self.stress_running = false;
				return false;
			}
		};

		const MAX_EDITS_PER_TICK: usize = 8;
		let mut edits_done = 0usize;

		while edits_done < MAX_EDITS_PER_TICK && self.stress_op_idx < scenario.ops.len() {
			match scenario.ops[self.stress_op_idx].clone() {
				StressOp::StreamIntoLast { chunks } => {
					let budget = MAX_EDITS_PER_TICK - edits_done;
					let start = self.stress_sub_idx;
					let end = (start + budget).min(chunks.len());
					self.stress_stream_append(&chunks[start..end]);
					edits_done += end - start;
					self.stress_sub_idx = end;
					if self.stress_sub_idx >= chunks.len() {
						self.stress_op_idx += 1;
						self.stress_sub_idx = 0;
					}
				}
				other => {
					self.execute_stress_op(&other);
					self.stress_op_idx += 1;
					edits_done += 1;
				}
			}
		}

		if self.stress_op_idx >= scenario.ops.len() {
			self.finish_stress(&scenario);
		} else {
			let elapsed = self.stress_t0.map(|t| t.elapsed().as_millis()).unwrap_or(0);
			self.bench_status = format!(
				"stress: op {}/{} — {:.1}ms elapsed",
				self.stress_op_idx + 1,
				scenario.ops.len(),
				elapsed
			);
		}
		true
	}

	/// Execute a single non-streaming stress op through the app's real edit paths.
	fn execute_stress_op(&mut self, op: &StressOp) {
		match op {
			StressOp::Load(text) => {
				self.backend.reset(text);
				self.after_backend_mutation();
			}
			StressOp::AppendMessage { role, content } => {
				self.append_chat_message(role, content, EditOrigin::System("stress".to_string()));
			}
			StressOp::StreamIntoLast { .. } => unreachable!("handled by stress_tick"),
			StressOp::EditMessage { index, at, text } => {
				let full = self.backend.text();
				let tree = crate::chatml_parser::parse(&full, None);
				let Some(msg) = tree.messages.get(*index).cloned() else {
					return;
				};
				let body = full.get(msg.body_start..msg.body_end).unwrap_or_default();
				let at = (*at).min(body.len());
				self.apply_message_body_edit(&msg.id, at, at, text, false);
			}
			StressOp::EditBlockBody { index, at, text } => {
				// Refresh block offsets (they may be stale after streaming).
				self.blocks = self.backend.scan();
				let Some(block) = self.blocks.get(*index).cloned() else {
					return;
				};
				let body_len = block.body_end.saturating_sub(block.body_start);
				let at = (*at).min(body_len);
				let abs = block.body_start + at;
				self.apply_transaction(
					abs,
					abs,
					text,
					EditOrigin::System("stress".to_string()),
					false,
				);
			}
			StressOp::MoveMessage { index, by } => {
				let full = self.backend.text();
				let tree = crate::chatml_parser::parse(&full, None);
				if let Some(msg) = tree.messages.get(*index) {
					self.move_message(&msg.id.clone(), *by);
				}
			}
			StressOp::DeleteMessage { index } => {
				let full = self.backend.text();
				let tree = crate::chatml_parser::parse(&full, None);
				if let Some(msg) = tree.messages.get(*index) {
					self.delete_message(&msg.id.clone());
				}
			}
		}
	}

	/// Append streamed chunks to the LAST message body, exactly like LLM
	/// inference does (`apply_generation_delta`'s core path). Offsets are
	/// message-relative (relative to the body start), matching the
	/// `edit_message_content` / `apply_message_body_edit` contract.
	/// Append streamed chunks to the LAST message body, exactly like LLM
	/// inference does. All chunks in the batch are applied with the *minimum*
	/// per-chunk overhead (no full-document serialization per chunk), then a
	/// single GUI refresh happens at the end of the batch — matching ~1 refresh
	/// per frame/tick. This avoids the O(chunks × doc) blow-up that made large
	/// scenarios superlinearly slow.
	fn stress_stream_append(&mut self, chunks: &[String]) {
		if chunks.is_empty() {
			return;
		}
		let full = self.backend.text();
		let tree = crate::chatml_parser::parse(&full, None);
		let Some(msg) = tree.messages.last().cloned() else {
			return;
		};

		if self.backend_kind == BackendKind::MessageStore {
			// Message-native fast path: message-relative splice, no refresh.
			let id = msg.id;
			let mut rel_at = msg.body_end.saturating_sub(msg.body_start);
			for chunk in chunks {
				self.backend.edit_message_content(&id, rel_at, rel_at, chunk);
				rel_at += chunk.len();
			}
		} else {
			// Text-based backends (piece/slot): absolute inserts at the message
			// body end, tracking growth. No per-chunk refresh.
			let mut abs_at = msg.body_end;
			for chunk in chunks {
				self.backend.apply_edit(abs_at, abs_at, chunk);
				abs_at += chunk.len();
			}
		}
		// One lightweight GUI refresh for the whole batch.
		self.after_generation_body_append();
	}

	/// Record results: recompute the reference model, verify end-to-end text,
	/// and print total wall time.
	fn finish_stress(&mut self, scenario: &StressScenario) {
		let wall_ms = self
			.stress_t0
			.map(|t| t.elapsed().as_secs_f64() * 1000.0)
			.unwrap_or(0.0);
		self.stress_total_ms = wall_ms;

		let mut ref_model = RefModel::new();
		for op in &scenario.ops {
			ref_model.apply(op);
		}
		let expected = ref_model.serialize();
		let actual = self.backend.text();
		let ok = expected == actual;
		let expected_tree = crate::chatml_parser::parse(&expected, None);
		let actual_tree = crate::chatml_parser::parse(&actual, None);

		let mut out = format!(
			"\n[Stress — {}]\n  backend : {}\n  edits   : {}\n  wall    : {:.2} ms\n  correctness : {}\n",
			scenario.label,
			self.backend_kind.name(),
			scenario.total_edits(),
			wall_ms,
			if ok { "✓ PASS" } else { "✗ FAIL" },
		);
		if !ok {
			let max = expected.len().min(actual.len());
			let mut d = 0;
			while d < max && expected.as_bytes()[d] == actual.as_bytes()[d] {
				d += 1;
			}
			let snip = |s: &str| s.get(d..(d + 100).min(s.len())).unwrap_or_default().to_string();
			out.push_str(&format!(
				"  failure details:\n  mismatch at byte {d}\n  expected chars/messages/blocks: {}/{}/{}\n  actual chars/messages/blocks: {}/{}/{}\n  expected: {:?}\n  actual  : {:?}\n",
				expected.len(),
				expected_tree.messages.len(),
				expected_tree.blocks.len(),
				actual.len(),
				actual_tree.messages.len(),
				actual_tree.blocks.len(),
				snip(&expected),
				snip(&actual)
			));
			if !actual_tree.diagnostics.is_empty() {
				out.push_str(&format!("  diagnostics: {:?}\n", actual_tree.diagnostics));
			}
		}
		self.bench_output.push_str(&out);
		self.stress_results.push(out);
		self.stress_running = false;
		self.stress_scenario = None;
		self.bench_status = format!("stress done in {:.1} ms", wall_ms);
		self.bench_panel_open = true;
		self.force_sync_editors = true;
	}

	/// Run a benchmark scenario and return (name, wall_ms, stats).
	///
	/// Measures the *real* hot workloads rather than a stale fixed offset:
	/// - `typing` / default: per-keystroke inserts advanced through a message body.
	/// - `llm1` / `llm5` / `firehose` / `swap`: LLM-style streaming appends into
	///   the last message (a moving cursor), which is exactly where the
	///   MessageStore gap-buffer fast path is expected to win.
	fn run_bench_scenario(
		kind: BackendKind,
		scenario: &str,
		token_count: usize,
	) -> (String, f64, BackendStats) {
		let mut backend: Box<dyn SyncBackend> = match kind {
			BackendKind::MessageStore => Box::new(MessageBackend::new(&sample_text())),
			BackendKind::PieceTable => Box::new(PieceBackend::new(&sample_text())),
			BackendKind::SyncPump => {
				let mut b = SlotBackend::new();
				b.reset(&sample_text());
				Box::new(b)
			}
		};

		let snippets = [
			"  console.log(\"Processing batch chunk...\");\n",
			"  const status = await db.save();\n",
			"  if (!status.ok) throw new Error(\"Sync failed\");\n",
			"  // stream token update inside buffer\n",
			"  let revised = model.serialize();\n",
			"  return revised;\n",
		];
		let mut tokens = Vec::with_capacity(token_count);
		let mut si = 0;
		while tokens.len() < token_count {
			for ch in snippets[si % snippets.len()].chars() {
				if tokens.len() >= token_count {
					break;
				}
				tokens.push(ch);
			}
			si += 1;
		}

		// Untimed setup: find the logical cursor inside the last (or first)
		// message body so all backends append at the same location.
		let setup_text = backend.text();
		let tree = crate::chatml_parser::parse(&setup_text, None);
		let streaming = matches!(
			scenario,
			"llm1" | "llm5" | "firehose" | "swap" | "stream"
		);
		let start_at = if streaming {
			tree.messages
				.last()
				.map(|m| m.body_end)
				.unwrap_or(setup_text.len())
		} else {
			// typing: just inside the first message body
			tree.messages
				.first()
				.map(|m| m.body_start + 1)
				.unwrap_or(0)
		};

		let t0 = std::time::Instant::now();
		let mut pos = start_at;
		for i in 0..tokens.len() {
			let mut buf = [0u8; 4];
			let ch_str = tokens[i].encode_utf8(&mut buf);
			backend.apply_edit(pos, pos, ch_str);
			pos += ch_str.len();
		}
		let mut g = 0;
		while backend.drain_pump() > 0 && g < 10000 {
			g += 1;
		}
		let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;

		(kind.name().to_string(), wall_ms, backend.stats())
	}

	pub fn run_visual_benchmark(&mut self, scenario: &str, token_count: usize) {
		self.bench_status = "bench running".to_string();
		self.bench_output = format!(
			"Running \"{}\" with {} tokens on all backends...\n",
			scenario, token_count
		);

		let message_res = Self::run_bench_scenario(BackendKind::MessageStore, scenario, token_count);
		self.bench_output.push_str(&format_bench_result(&message_res));

		let piece_res = Self::run_bench_scenario(BackendKind::PieceTable, scenario, token_count);
		self.bench_output.push_str(&format_bench_result(&piece_res));

		let slot_res = Self::run_bench_scenario(BackendKind::SyncPump, scenario, token_count);
		self.bench_output.push_str(&format_bench_result(&slot_res));

		let results = [message_res, piece_res, slot_res];
		let fastest = results.iter().min_by(|a, b| a.1.partial_cmp(&b.1).unwrap()).unwrap();
		let slowest = results.iter().max_by(|a, b| a.1.partial_cmp(&b.1).unwrap()).unwrap();
		let ratio = slowest.1 / fastest.1.max(1e-6);
		self.bench_output.push_str(&format!(
			"\n==> faster wall : {} ({:.2}x vs slowest)\n",
			fastest.0, ratio
		));
		self.bench_status = "bench done".to_string();
		self.bench_panel_open = true;
	}
}

fn parse_provider_toml(text: &str) -> Option<ProviderDescriptor> {
	let mut provider_type = "openai".to_string();
	let mut name = "HTTP Provider".to_string();
	let mut base_url = String::new();
	let mut model = String::new();
	let mut api_key_env: Option<String> = None;
	let mut online = false;
	let mut stream = true;
	for raw in text.lines() {
		let line = raw.split('#').next().unwrap_or("").trim();
		if line.is_empty() || line.starts_with('[') {
			continue;
		}
		let Some((key, value)) = line.split_once('=') else { continue; };
		let key = key.trim();
		let value = value.trim().trim_matches('"').trim_matches('\'').to_string();
		match key {
			"kind" | "provider" | "provider_kind" | "provider_type" => provider_type = value,
			"name" | "label" | "display_label" => name = value,
			"base_url" | "baseURL" | "url" => base_url = value,
			"model" | "model_id" | "modelID" => model = value,
			"api_key_env" | "secret_env" | "api_key_env_var" => {
				if !value.trim().is_empty() { api_key_env = Some(value); }
			}
			"online" => online = matches!(value.to_ascii_lowercase().as_str(), "true" | "1" | "yes" | "on"),
			"stream" => stream = !matches!(value.to_ascii_lowercase().as_str(), "false" | "0" | "no" | "off"),
			_ => {}
		}
	}
	if base_url.is_empty() || model.is_empty() {
		return None;
	}
	let id = format!("{}:{}", provider_type, model);
	Some(ProviderDescriptor {
		id,
		provider_type,
		name,
		base_url,
		model,
		api_key: String::new(),
		api_key_env,
		online,
		stream,
		virtual_item: false,
	})
}

impl Drop for SingleTextApp {
	fn drop(&mut self) {
		self.persist_new_request_stats();
	}
}

fn csv_cell(value: &str) -> String {
	let escaped = value.replace('"', "\"\"");
	format!("\"{}\"", escaped)
}

fn unix_ms_now() -> u128 {
	std::time::SystemTime::now()
		.duration_since(std::time::UNIX_EPOCH)
		.map(|d| d.as_millis())
		.unwrap_or(0)
}

fn toml_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
	for raw in text.lines() {
		let line = raw.split('#').next().unwrap_or("").trim();
		let Some((k, v)) = line.split_once('=') else { continue; };
		if k.trim() == key {
			return Some(v.trim().trim_matches('"').trim_matches('\''));
		}
	}
	None
}

fn toml_f64(text: &str, key: &str) -> Option<f64> {
	toml_value(text, key)?.parse().ok()
}

fn toml_usize(text: &str, key: &str) -> Option<usize> {
	toml_value(text, key)?.parse().ok()
}

fn replace_toml_table(existing: &str, table: &str, replacement: &str) -> String {
	let header = format!("[{table}]");
	let lines: Vec<&str> = existing.lines().collect();
	let Some(start) = lines.iter().position(|line| line.trim() == header) else {
		let mut out = existing.trim_end().to_string();
		if !out.is_empty() { out.push_str("\n\n"); }
		out.push_str(replacement.trim_end());
		out.push('\n');
		return out;
	};
	let end = lines.iter().enumerate().skip(start + 1)
		.find(|(_, line)| line.trim_start().starts_with('[') && line.trim_end().ends_with(']'))
		.map(|(i, _)| i)
		.unwrap_or(lines.len());
	let mut out = String::new();
	for line in &lines[..start] {
		out.push_str(line);
		out.push('\n');
	}
	out.push_str(replacement.trim_end());
	out.push('\n');
	for line in &lines[end..] {
		out.push_str(line);
		out.push('\n');
	}
	out
}

fn provider_label(config: &LlmConfig) -> String {
	match &config.provider {
		crate::llm::LlmProviderKind::LlamaCpp => "llama-cpp".to_string(),
		crate::llm::LlmProviderKind::OpenAiCompat => "openai-compatible".to_string(),
		crate::llm::LlmProviderKind::Mock => "mock".to_string(),
		crate::llm::LlmProviderKind::OnlineApi(name) => format!("online:{name}"),
	}
}

fn model_label(config: &LlmConfig) -> String {
	if !config.model.trim().is_empty() {
		config.model.clone()
	} else if !config.model_path.trim().is_empty() {
		Path::new(&config.model_path)
			.file_name()
			.and_then(|n| n.to_str())
			.unwrap_or(&config.model_path)
			.to_string()
	} else {
		"unknown".to_string()
	}
}

fn estimated_usage(prompt_chars: usize, completion_chars: usize) -> LlmUsage {
	// Provider-neutral fallback. It is intentionally explicit and cheap; API
	// providers overwrite this with provider_reported usage when available,
	// and llama-cpp can later replace it with exact local tokenizer counts.
	LlmUsage {
		prompt_tokens: Some((prompt_chars + 3) / 4),
		completion_tokens: Some((completion_chars + 3) / 4),
		total_tokens: Some((prompt_chars + completion_chars + 3) / 4),
		source: "estimated".to_string(),
	}
}

fn safe_filename(value: &str) -> String {
	let mut out = String::new();
	for ch in value.chars() {
		if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.') {
			out.push(ch);
		} else {
			out.push('_');
		}
	}
	let trimmed = out.trim_matches('_').to_string();
	if trimmed.is_empty() { "provider".to_string() } else { trimmed }
}

fn path_under_or_same(path: &Path, root: &Path) -> bool {
	match (path.canonicalize(), root.canonicalize()) {
		(Ok(path), Ok(root)) => path == root || path.starts_with(&root),
		_ => path == root || path.starts_with(root),
	}
}

fn same_path(a: &Path, b: &Path) -> bool {
	match (a.canonicalize(), b.canonicalize()) {
		(Ok(a), Ok(b)) => a == b,
		_ => a == b,
	}
}

fn create_file_symlink(target: &Path, link: &Path) -> bool {
	#[cfg(windows)]
	{
		std::os::windows::fs::symlink_file(target, link).is_ok()
	}
	#[cfg(not(windows))]
	{
		std::os::unix::fs::symlink(target, link).is_ok()
	}
}

fn format_bench_result(r: &(String, f64, BackendStats)) -> String {
	format!(
		"\n[{}]\n  wall: {:.2} ms\n  ops: {}\n  applied: {}\n  dropped: {}\n  coalesced: {}\n",
		r.0, r.1, r.2.ops, r.2.applied, r.2.dropped, r.2.coalesced
	)
}
