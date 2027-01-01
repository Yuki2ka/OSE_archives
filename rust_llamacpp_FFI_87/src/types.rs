use crate::common::llama_wrapper::{LlamaParams, Role};
use crate::editor_app::BlocksExpand;
use gpui::{Entity, EntityId, SharedString, Subscription};
use gpui_component::input::InputState;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

// =============================================================================
// Layout constants (definite sizes avoid the classic gpui zero-width bug:
// an element with `flex_1()` + a fraction `max_size` against an indefinite
// parent resolves its size to 0, collapsing the text area).
// =============================================================================
pub const EXPLORER_WIDTH: f32 = 300.0;
pub const PREVIEW_WIDTH: f32 = 420.0;
pub const BLOCK_BODY_HEIGHT: f32 = 320.0;

pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "bmp", "ico", "webp", "svg"];

// Maximum number of files loaded at once when selecting a directory or pasting,
// to keep the rendered element tree small enough to avoid stack overflow in layout.
pub const MAX_AUTOLOAD_FILES: usize = 100;

// =============================================================================
// Enums
// =============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FileViewMode {
	Text,
	Signatures,
}

/// Which representation the preview pane renders. All three are derived from the
/// same `PreviewDoc`, so switching is purely a view change.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PreviewMode {
	/// Single combined markdown text (tree + each file fenced).
	Text,
	/// One collapsible card per recognized (code) block (+ the ascii tree).
	/// Loose markdown text is excluded — only recognized blocks are shown.
	Blocks,
	/// Exact chat-template (ChatML) text sent to the model.
	ChatML,
	/// Statistics view: byte / symbol / token count of the ChatML text.
	Stat,
}

/// How a piece of the preview source is structured. The Text preview is just
/// markdown; the source is split into top-level sections so Blocks can fold it
/// and ChatML can wrap it — without adding or removing any text.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SectionKind {
	/// Loose markdown text between fenced code blocks (no ``` delimiters).
	Loose,
	/// A fenced code block, optionally carrying a filename as its caption.
	Code,
	/// A code block in "raw" mode: content is sent without path/fence wrapper
	/// in chat output, and is displayed without fences in the Text preview.
	Raw,
}

#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
	Text,
	Image,
	LlamaParams,
	LlamaThink,
	LlamaAnswer,
	/// Read-only view of a model's embedded `general.sampling.*` GGUF metadata,
	/// dumped by the "🧬 GGUF → cfg" button. Excluded from the chat document and
	/// from saving (it is derived, not user content).
	LlamaMeta,
	/// A tool-role message block: the visible result of an executed `@@command`
	/// (menu prompt/options or a leaf value). Rendered as a `tool` role message
	/// in the conversation; never saved to disk and never role-assignable.
	Tool,
}

// =============================================================================
// Persisted settings (saved next to the executable)
// =============================================================================

#[derive(Serialize, Deserialize, Default)]
pub struct AppSettings {
	// The last-used LLM parameters (model path, samplers, ...). Persisted so
	// inference uses the user's selection even after the params block closes or
	// the app restarts.
	#[serde(default)]
	pub llama_params: LlamaParams,
	// Panel visibility toggles. Default to visible so an older settings file
	// (which lacked these fields) doesn't accidentally hide panels.
	#[serde(default = "default_true")]
	pub show_explorer: bool,
	#[serde(default = "default_true")]
	pub show_editors: bool,
	#[serde(default = "default_true")]
	pub show_preview: bool,
	// Width of the explorer (left) pane in pixels. Persisted so the user's
	// splitter drag survives restarts. Defaults to `EXPLORER_WIDTH`.
	#[serde(default = "default_explorer_width")]
	pub explorer_width: f32,
	// Width of the preview (right) pane in pixels. Persisted so the user's
	// splitter drag survives restarts. Defaults to `PREVIEW_WIDTH`.
	#[serde(default = "default_preview_width")]
	pub preview_width: f32,
	// Global block expand/collapse state, driven by the "Collapse All" /
	// "Expand All" toolbar toggles. Persisted so the toggles survive restarts.
	// Defaults to `Mixed` (neither engaged) for older settings files.
	#[serde(default)]
	pub blocks_expand: BlocksExpand,
	// List of model paths stored directly in settings TOML (instead of symlinks).
	#[serde(default)]
	pub model_paths: Vec<String>,
	// Developer diagnostics (`dbg_log!`, `[menu]` and `[resolve]` traces).
	// Off by default; toggled by the 🐞 toolbar button or `--verbose` /
	// `--debug` CLI flags. Persisted so the choice survives restarts.
	#[serde(default)]
	pub verbose: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct VirtualProvider {
	pub id: String,
	pub name: String,
	pub base_url: String,
	pub model: String,
	pub api_key: String,
}

pub fn default_true() -> bool {
	true
}

pub fn default_explorer_width() -> f32 {
	EXPLORER_WIDTH
}

pub fn default_preview_width() -> f32 {
	PREVIEW_WIDTH
}

// =============================================================================
// Explorer tree (left pane)
// =============================================================================

pub struct ExplorerNode {
	pub path: PathBuf,
	pub is_dir: bool,
	pub name: String,
	pub children: Vec<ExplorerNode>,
	pub expanded: bool,
	pub loaded: bool,
}

impl ExplorerNode {
	pub fn new(path: PathBuf, is_dir: bool) -> Self {
		let name = path
			.file_name()
			.map(|n| n.to_string_lossy().to_string())
			.unwrap_or_default();
		Self {
			path,
			is_dir,
			name,
			children: Vec::new(),
			expanded: false,
			loaded: false,
		}
	}
}

// =============================================================================
// A single editor "block" = one selected file shown as a card.
// =============================================================================

pub struct FileBlock {
	pub id: EntityId,
	pub path: Option<PathBuf>,
	pub editor: Entity<InputState>,
	pub signature_editor: Entity<InputState>,
	pub is_expanded: bool,
	pub is_dirty: bool,
	pub label: SharedString,
	pub view_mode: FileViewMode,
	pub file_kind: FileKind,
	pub signature_count: usize,
	/// Whether this block's text is embedded in the preview / prompt. Blocks
	/// unchecked here are skipped by `build_doc` (and thus all three preview
	/// renderings), but stay fully editable in the editor pane. Defaults to
	/// `true` so existing behavior is unchanged.
	pub include_in_preview: bool,
	/// When `Some`, this block was created by pasting markdown into the preview
	/// (its `InfoString` was a relative file path). The value is that relative
	/// path, used to (a) match the block back to its source line on re-parse and
	/// (b) resolve the on-disk target of the "to files" action. Blocks with this
	/// set are kept out of the central editor column until they are written to
	/// disk (after which the field is cleared).
	pub markdown_rel_path: Option<String>,
	/// Whether this block is loose markdown text or a fenced code block in the
	/// source. Drives how it is rendered (combined text / ChatML) and whether it
	/// appears as an editable file in the central column.
	pub section_kind: SectionKind,
	/// Turn (message) grouping. Blocks that share a `Some` id belong to the same
	/// `# @role` turn and must stay in a single chat message — this is how a turn
	/// that mixes loose text and a code block keeps both together. `None` means
	/// "no grouping hint" (e.g. a file loaded outside the text buffer), in which
	/// case the legacy role/merge rules decide grouping. Assigned from the
	/// canonical text buffer in `role_markdown_to_doc` and carried through
	/// `build_doc`; values are local per buffer-parse and never collide because
	/// unclaimed files are excluded from the document.
	pub turn: Option<usize>,
	/// When true, the block's content is sent raw (no path/fence wrapper) in
	/// the chat output. Defaults to false so existing behavior is unchanged.
	pub include_raw: bool,
	/// Virtual block identifier. When set, this block's content lives in the
	/// `VirtualBlockStore` and the Markdown rope stores only a fence reference
	/// (#blk_xxxx) instead of inline text. This isolates large code bodies from
	/// Markdown edits — editing a 5,000-line virtual block shifts NO Markdown
	/// offsets. None for regular blocks (content embedded directly in the editor).
	pub virtual_block_id: Option<crate::sync_doc::BlockId>,
	pub _subscription: Subscription,
	pub _sig_subscription: Subscription,
	/// Focus listeners (on_focus / on_blur) for the body `Input`s. Only the
	/// focused file renders a live `Input`; all others render cached static
	/// text, so scrolling the list stays fast. See `render_block`.
	pub _focus_subs: Vec<Subscription>,
}

// =============================================================================
// Canonical preview document
//
// All staged content is gathered ONCE into `PreviewDoc`. The three rendered
// views — combined text, blocks, and ChatML — are pure renderers of this same
// document, so they can never drift apart: same text, different representation.
// The ascii tree and every file therefore appear identically everywhere.
// =============================================================================

pub struct PreviewDoc {
	/// Directory / file-structure overview (the "ascii tree"), if enabled.
	pub ascii_tree: Option<String>,
	/// Files in display order. Role-agnostic: `role` is only set when the user
	/// assigned one (filename `<role>` tag or the role button).
	pub blocks: Vec<DocBlock>,
}

pub struct DocBlock {
	pub id: EntityId,
	/// Path shown in the preview, relative to the common parent. For a loose
	/// (non-fenced) section this is empty.
	pub rel_path: String,
	/// Markdown language hint for the code fence.
	pub lang: String,
	/// Raw file content (the editable source text).
	pub content: String,
	/// Assigned chat role, if any.
	pub role: Option<Role>,
	/// Whether this document block is loose text or a fenced code block.
	pub section_kind: SectionKind,
	/// Turn (message) grouping copied from the source `FileBlock`. See the note
	/// on `FileBlock::turn` — `Some(id)` blocks of the same id stay in one chat
	/// message; `None` falls back to role/merge rules.
	pub turn: Option<usize>,
}
