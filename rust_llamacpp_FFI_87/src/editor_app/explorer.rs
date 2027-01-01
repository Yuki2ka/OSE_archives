#![allow(unused_imports)]
#[cfg(not(feature = "api-only"))]
use crate::common::agent::Agent;
#[cfg(not(feature = "api-only"))]
use crate::common::benchmark::run_menu_trim_benchmark;
use crate::common::menu::{build_default_tree, MenuSession};
use crate::common::llama_wrapper::{
	fuzzy_preset_for, load_cached_template, load_model_now, loaded_model_path, read_companion_preset,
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
	AppSettings, ExplorerNode, FileBlock, FileKind, FileViewMode, PreviewDoc, PreviewMode,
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
use super::Resizer;

impl EditorApp {
	pub(crate) fn is_supported_file(path: &PathBuf) -> bool {
		if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
			let ext = ext.to_lowercase();
			matches!(
				ext.as_str(),
				"txt" | "md" | "rs" | "toml" | "json" | "py" | "js" | "ts" | "html" | "css"
					| "c" | "cpp" | "h" | "java" | "go" | "rb" | "yml" | "yaml" | "xml"
					| "sh" | "bash" | "zsh" | "fish" | "ps1" | "bat" | "cfg" | "ini"
					| "gitignore" | "env" | "lock" | "gradle" | "properties"
			)
		} else {
			false
		}
	}

	pub(crate) fn collect_files_under(dir: &PathBuf) -> Vec<PathBuf> {
		let mut results = Vec::new();
		let mut visited: HashSet<PathBuf> = HashSet::new();
		Self::collect_files_under_inner(dir, &mut results, &mut visited);
		results
	}

	pub(crate) fn collect_files_under_inner(
		dir: &PathBuf,
		results: &mut Vec<PathBuf>,
		visited: &mut HashSet<PathBuf>,
	) {
		// Skip directory cycles (e.g. symlinks) to prevent infinite recursion.
		let canonical = fs::canonicalize(dir).unwrap_or_else(|_| dir.clone());
		if !visited.insert(canonical) {
			return;
		}
		if let Ok(rd) = fs::read_dir(dir) {
			for entry in rd.flatten() {
				let p = entry.path();
				if p.is_dir() {
					Self::collect_files_under_inner(&p, results, visited);
				} else if p.is_file() && Self::is_supported_file(&p) {
					results.push(p);
				}
			}
		}
	}

	pub(crate) fn is_selected(&self, path: &PathBuf) -> bool {
		self.files.iter().any(|f| f.path.as_ref() == Some(path))
	}

	/// Preview state of a loaded file: whether included and its view mode.
	pub(crate) fn file_preview_state(&self, path: &PathBuf) -> Option<(bool, FileViewMode)> {
		self.files
			.iter()
			.find(|f| f.path.as_ref() == Some(path))
			.map(|f| (f.include_in_preview, f.view_mode))
	}

	/// Preview state of a directory's selected subtree: whether any signature-capable file lives under it.
	pub(crate) fn subtree_preview_state(&self, dir: &PathBuf) -> Option<(bool, FileViewMode)> {
		let mut any = false;
		let mut all_signatures = true;
		for f in &self.files {
			if let Some(p) = f.path.as_ref() {
				if p.starts_with(dir) && Self::is_signature_supported(p) {
					any = true;
					if f.view_mode != FileViewMode::Signatures {
						all_signatures = false;
					}
				}
			}
		}
		if any {
			Some((true, if all_signatures { FileViewMode::Signatures } else { FileViewMode::Text }))
		} else {
			None
		}
	}

	/// Check if file extension is handled by signature extractor.
	pub(crate) fn is_signature_supported(path: &PathBuf) -> bool {
		path.extension()
			.and_then(|e| e.to_str())
			.map(|e| SUPPORTED_EXTENSIONS.contains(&e.to_lowercase().as_str()))
			.unwrap_or(false)
	}

	pub(crate) fn is_model_toml(path: &PathBuf) -> bool {
		if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
			if ext.eq_ignore_ascii_case("toml") {
				let path_str = path.to_string_lossy();
				if path_str.ends_with(".gguf.toml") {
					return true;
				}
				if path_str.contains("_models") {
					return true;
				}
				let without_toml = PathBuf::from(&path_str[..path_str.len() - 5]);
				if Self::is_gguf(&without_toml) || without_toml.exists() {
					return true;
				}
			}
		}
		false
	}

	pub(crate) fn model_path_from_toml(path: &PathBuf) -> Option<PathBuf> {
		let path_str = path.to_string_lossy().to_string();
		if path_str.ends_with(".toml") {
			let without_toml = PathBuf::from(&path_str[..path_str.len() - 5]);
			if Self::is_gguf(&without_toml) || without_toml.exists() {
				return Some(without_toml);
			}
			let gguf_candidate = PathBuf::from(format!("{}.gguf", &path_str[..path_str.len() - 5]));
			if gguf_candidate.exists() {
				return Some(gguf_candidate);
			}
			return Some(without_toml);
		}
		None
	}

	/// Toggle signature mode for a file/folder; unsupported fall back to normal selection.
	pub(crate) fn toggle_signature_extractor(
		&mut self,
		path: &PathBuf,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		if Self::is_gguf(path) {
			self.select_model(path.clone(), window, cx);
			return;
		}
		if Self::is_model_toml(path) {
			#[cfg(feature = "api-only")]
			{ self.select_model(path.clone(), window, cx); return; }
			#[cfg(not(feature = "api-only"))]
			if let Some(m_path) = Self::model_path_from_toml(path) {
				self.select_model(m_path, window, cx);
				return;
			}
		}
		if Self::is_signature_supported(path) {
			if !self.is_selected(path) {
				self.load_file(path.clone(), window, cx);
			}
			if let Some(file) = self.files.iter().find(|f| f.path.as_ref() == Some(path)) {
				let id = file.id;
				self.toggle_view_mode(id, window, cx);
			}
			return;
		}
		if path.is_dir() {
			self.toggle_signature_extractor_subtree(path, window, cx);
		} else {
			self.toggle_select(path, window, cx);
		}
	}

	/// Toggle signature mode for files already selected under a directory.
	pub(crate) fn toggle_signature_extractor_subtree(
		&mut self,
		dir: &PathBuf,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		let targets: Vec<EntityId> = self
			.files
			.iter()
			.filter(|f| {
				f.path
					.as_ref()
					.map(|p| p.starts_with(dir) && Self::is_signature_supported(p))
					.unwrap_or(false)
			})
			.map(|f| f.id)
			.collect();
		if targets.is_empty() {
			return;
		}

		let all_signatures = targets.iter().all(|id| {
			self.files
				.iter()
				.any(|f| &f.id == id && f.view_mode == FileViewMode::Signatures)
		});
		let target = if all_signatures {
			FileViewMode::Text
		} else {
			FileViewMode::Signatures
		};

		for id in targets {
			if let Some(file) = self.files.iter_mut().find(|f| f.id == id) {
				match target {
					FileViewMode::Signatures => {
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
					FileViewMode::Text => {
						file.view_mode = FileViewMode::Text;
					}
				}
			}
		}
		cx.notify();
	}

	/// Explorer row click on a model (`.gguf` or its companion `.toml`):
	/// - green (resident) row -> unload -> back to blue (selected, not loaded);
	/// - otherwise select the model (blue) and, in FFI builds, start loading it
	///   in the background; the row turns green as soon as the weights are
	///   resident (`loaded_model_path` is polled by the renderer every frame).
	pub(crate) fn toggle_model_row(
		&mut self,
		path: PathBuf,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		let is_toml = path.extension().map_or(false, |e| e.eq_ignore_ascii_case("toml"));
		let model_path = if is_toml {
			Self::model_path_from_toml(&path).unwrap_or_else(|| path.clone())
		} else {
			path.clone()
		};

		// Green row -> click unloads (model stays selected = blue).
		if let Some(loaded) = loaded_model_path() {
			if Self::path_matches_model(&model_path, &loaded) {
				unload_model();
				self.status = "Model unloaded (still selected)".into();
				cx.notify();
				return;
			}
		}

		self.select_model(model_path.clone(), window, cx);

		#[cfg(not(feature = "api-only"))]
		{
			let (tx, rx) = async_channel::bounded(1);
			let path_str = model_path.to_string_lossy().to_string();
			let n_gpu = self.llama_params.n_gpu_layers;
			std::thread::spawn(move || {
				let result = load_model_now(&path_str, n_gpu);
				let _ = tx.send_blocking(result);
			});
			let view = cx.entity().clone();
			cx.spawn_in(window, async move |_this, cx| {
				if let Ok(result) = rx.recv().await {
					let _ = cx.update(|window, cx| {
						view.update(cx, |this, cx| {
							match result {
								Ok(()) => this.status = format!("Model loaded: {}", path_str).into(),
								Err(e) => this.status = format!("Model load failed: {e}").into(),
							}
							cx.notify();
						});
					});
				}
			})
			.detach();
			self.status = format!("Loading model: {} …", path_str).into();
		}
		cx.notify();
	}

	/// Open a model's settings TOML in the editor as an *editor-only* file:
	/// the block is editable but marked `include_in_preview = false`, so its
	/// content is never included in the chat message. Creates the companion
	/// TOML when missing.
	pub(crate) fn open_model_settings(
		&mut self,
		path: &PathBuf,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		let is_toml = path.extension().map_or(false, |e| e.eq_ignore_ascii_case("toml"));
		let toml_path = if is_toml {
			path.clone()
		} else {
			let mut companion = path.with_extension("gguf.toml");
			if companion.parent().map_or(true, |p| !p.exists()) {
				if let Some(root) = self.models_root.clone() {
					let name = path
						.file_name()
						.map(|n| n.to_string_lossy().to_string())
						.unwrap_or_default();
					let stem = name.strip_suffix(".gguf").unwrap_or(&name);
					companion = root.join(format!("{stem}.gguf.toml"));
				}
			}
			if !companion.exists() {
				let _ = std::fs::create_dir_all(companion.parent().unwrap_or(std::path::Path::new(".")));
				let preset = fuzzy_preset_for(&path.to_string_lossy()).unwrap_or_default();
				let mut body = format!(
					"# Model config for {}\nmodel_path = {:?}\n",
					path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
					path.to_string_lossy().to_string(),
				);
				if let Ok(preset_toml) = toml::to_string(&preset) {
					body.push_str(&preset_toml);
				}
				let _ = std::fs::write(&companion, body);
			}
			companion
		};

		self.load_file(toml_path.clone(), window, cx);
		if let Some(idx) = self.files.iter().position(|f| f.path.as_ref() == Some(&toml_path)) {
			self.files[idx].include_in_preview = false;
		}
		self.status = format!(
			"Editing model settings {} (not included in chat)",
			toml_path.display()
		)
		.into();
		cx.notify();
	}
	/// Toggle the editor-only settings block for a model row: if the settings
	/// TOML block is already open, close it (HIDE); otherwise open it (EDIT).
	/// Inclusion stays false by default — the caption's include checkbox is the
	/// only way to add the config to the chat message.
	pub(crate) fn toggle_model_settings(
		&mut self,
		path: &PathBuf,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		let toml_path = if path.extension().map_or(false, |e| e.eq_ignore_ascii_case("toml")) {
			path.clone()
		} else {
			path.with_extension("gguf.toml")
		};
		if let Some(id) = self.files.iter().find(|f| f.path.as_ref() == Some(&toml_path)).map(|f| f.id) {
			self.close_file(id, window, cx);
		} else {
			self.open_model_settings(path, window, cx);
		}
		cx.notify();
	}

	/// Whether the settings block for this model row is currently open.
	pub(crate) fn model_settings_open(&self, path: &PathBuf) -> bool {
		let toml_path = if path.extension().map_or(false, |e| e.eq_ignore_ascii_case("toml")) {
			path.clone()
		} else {
			path.with_extension("gguf.toml")
		};
		self.files.iter().any(|f| f.path.as_ref() == Some(&toml_path))
	}

	pub(crate) fn browse_new_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		// Run file dialog off main thread to avoid re-entering borrowed `App`.
		let view = cx.entity().clone();
		let (tx, rx) = async_channel::unbounded();
		std::thread::spawn(move || {
			let _ = tx.send_blocking(FileDialog::new().pick_folder());
		});
		cx.spawn_in(window, async move |_this, cx| {
			if let Ok(Some(dir)) = rx.recv().await {
				let _ = cx.update(|window, cx| {
					view.update(cx, |this, cx| this.add_root(dir, window, cx));
				});
			}
		})
		.detach();
	}

	pub(crate) fn browse_replace_root(
		&mut self,
		old_path: PathBuf,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		let view = cx.entity().clone();
		let (tx, rx) = async_channel::unbounded();
		std::thread::spawn(move || {
			let _ = tx.send_blocking(FileDialog::new().pick_folder());
		});
		cx.spawn_in(window, async move |_this, cx| {
			if let Ok(Some(dir)) = rx.recv().await {
				let _ = cx.update(|window, cx| {
					view.update(cx, |this, cx| this.replace_root(&old_path, dir, window, cx));
				});
			}
		})
		.detach();
	}

	/// Add a top-level root node.
	pub(crate) fn add_root(&mut self, dir: PathBuf, _window: &mut Window, cx: &mut Context<Self>) {
		let mut root = ExplorerNode::new(dir.clone(), true);
		root.children = Self::load_top_level(&dir);
		root.loaded = true;
		root.expanded = true;
		self.tree.push(root);
		self.last_root = Some(dir.clone());
		self.status = format!("Root: {}", dir.display()).into();
		cx.notify();
	}

	/// Replace a top-level root node.
	pub(crate) fn replace_root(
		&mut self,
		old_path: &PathBuf,
		dir: PathBuf,
		_window: &mut Window,
		cx: &mut Context<Self>,
	) {
		if let Some(idx) = self.tree.iter().position(|n| &n.path == old_path) {
			let mut root = ExplorerNode::new(dir.clone(), true);
			root.children = Self::load_top_level(&dir);
			root.loaded = true;
			root.expanded = true;
			self.tree[idx] = root;
			self.last_root = Some(dir.clone());
			self.status = format!("Root: {}", dir.display()).into();
		}
		cx.notify();
	}

	/// Remove a top-level root node. `_notes` and `_models` cannot be removed.
	pub(crate) fn remove_root(&mut self, path: &PathBuf, cx: &mut Context<Self>) {
		if self.notes_root.as_ref() == Some(path) {
			return;
		}
		if self.models_root.as_ref() == Some(path) {
			return;
		}
		self.tree.retain(|n| &n.path != path);
		self.status = format!("Removed root: {}", path.display()).into();
		cx.notify();
	}

	pub(crate) fn load_top_level(dir: &PathBuf) -> Vec<ExplorerNode> {
		let mut entries: Vec<ExplorerNode> = Vec::new();
		let self_canon = fs::canonicalize(dir).ok();
		if let Ok(rd) = fs::read_dir(dir) {
			for entry in rd.flatten() {
				let p = entry.path();
				let is_dir = p.is_dir();
				// Skip directory cycles (e.g. junctions pointing back at root).
				if is_dir {
					if let (Some(sc), Ok(cc)) = (&self_canon, fs::canonicalize(&p)) {
						if cc == *sc || sc.starts_with(&cc) {
							continue;
						}
					}
				}
				entries.push(ExplorerNode::new(p, is_dir));
			}
		}
		Self::sort_nodes(&mut entries);
		entries
	}

	pub(crate) fn sort_nodes(nodes: &mut [ExplorerNode]) {
		nodes.sort_by(|a, b| {
			(b.is_dir, a.name.to_lowercase()).cmp(&(a.is_dir, b.name.to_lowercase()))
		});
	}

	pub(crate) fn load_children(node: &mut ExplorerNode) {
		if node.loaded || !node.is_dir {
			return;
		}
		let self_canon = fs::canonicalize(&node.path).ok();
		let mut children = Vec::new();
		if let Ok(rd) = fs::read_dir(&node.path) {
			for entry in rd.flatten() {
				let p = entry.path();
				let is_dir = p.is_dir();
				// Skip entries that would create a directory cycle.
				if is_dir {
					let cc = fs::canonicalize(&p).ok();
					let skip = match (&self_canon, &cc) {
						(Some(sc), Some(cc)) => *cc == *sc || sc.starts_with(cc),
						_ => {
							// Canonicalization failed; fall back to raw prefix comparison.
							&p == &node.path || node.path.starts_with(&p)
						}
					};
					if skip {
						continue;
					}
				}
				children.push(ExplorerNode::new(p, is_dir));
			}
		}
		Self::sort_nodes(&mut children);
		node.children = children;
		node.loaded = true;
	}

	pub(crate) fn find_node_mut(&mut self, target: &PathBuf) -> Option<&mut ExplorerNode> {
		for node in &mut self.tree {
			if &node.path == target {
				return Some(node);
			}
			if node.is_dir {
				let mut stack: Vec<&mut ExplorerNode> = vec![node];
				while let Some(n) = stack.pop() {
					if &n.path == target {
						return Some(n);
					}
					for c in &mut n.children {
						stack.push(c);
					}
				}
			}
		}
		None
	}

	pub(crate) fn toggle_explorer_expand(&mut self, path: &PathBuf, cx: &mut Context<Self>) {
		// Track last selected root for "to files" action.
		let is_root = self.tree.iter().any(|n| &n.path == path);
		// Mutate the node first (this holds a mutable borrow of `self.tree`),
		// then release it before touching the explorer's other `self` fields.
		let (changed, expanding) = 		if let Some(node) = self.find_node_mut(path) {
			let expanded_before = node.expanded;
			// How many descendant rows will appear/disappear, computed against
			// the state that is *currently* visible (pre-toggle) for a collapse,
			// and against the new (post-toggle) state for an expand.
			let descendant_count = if expanded_before {
				Self::count_visible_descendants(node)
			} else {
				0
			};
			node.expanded = !node.expanded;
			if node.expanded {
				Self::load_children(node);
			}
			let child_count = if expanded_before {
				0
			} else {
				Self::count_visible_descendants(node)
			};
			let changed = if expanded_before {
				descendant_count
			} else {
				child_count
			};
			(changed, !expanded_before)
		} else {
			return;
		};

		// Targeted splice preserves scroll offset; full-range splice would jump viewport.
		let toggle_ix = self
			.explorer_rows_cache
			.borrow()
			.iter()
			.position(|p| p == path);
		if let (Some(toggle_ix), true) = (toggle_ix, changed > 0) {
			let (range, count) = Self::explorer_toggle_splice(toggle_ix, changed, expanding);
			self.explorer_list.splice(range, count);
		}

		// Record last selected root.
		if is_root {
			self.last_root = Some(path.clone());
		}

		cx.notify();
	}

	/// Count visible descendants (recursing only through expanded folders).
	pub(crate) fn count_visible_descendants(node: &ExplorerNode) -> usize {
		let mut count = 0;
		let mut stack: Vec<&ExplorerNode> = Vec::new();
		for c in &node.children {
			stack.push(c);
		}
		while let Some(n) = stack.pop() {
			count += 1;
			if n.is_dir && n.expanded {
				for c in &n.children {
					stack.push(c);
				}
			}
		}
		count
	}

	/// Compute splice range for folder expand/collapse. On expand: children go below folder.
	pub(crate) fn explorer_toggle_splice(
		toggle_ix: usize,
		changed: usize,
		expanding: bool,
	) -> (std::ops::Range<usize>, usize) {
		if expanding {
			(toggle_ix + 1..toggle_ix + 1, changed)
		} else {
			(toggle_ix + 1..toggle_ix + 1 + changed, 0)
		}
	}

	pub(crate) fn toggle_select(
		&mut self,
		path: &PathBuf,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		// .gguf file or model companion TOML sets active model.
		if Self::is_gguf(path) {
			self.select_model(path.clone(), window, cx);
			return;
		}
		if Self::is_model_toml(path) {
			#[cfg(feature = "api-only")]
			{ self.select_model(path.clone(), window, cx); return; }
			#[cfg(not(feature = "api-only"))]
			if let Some(m_path) = Self::model_path_from_toml(path) {
				self.select_model(m_path, window, cx);
				return;
			}
		}
		if self.is_selected(path) {
			if let Some(idx) = self.files.iter().position(|f| f.path.as_ref() == Some(path)) {
				let id = self.files[idx].id;
				self.finish_close_file(id, cx);
			}
		} else {
			self.load_file(path.clone(), window, cx);
		}
	}

	pub(crate) fn toggle_select_subtree(
		&mut self,
		dir: &PathBuf,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		let mut files = Self::collect_files_under(dir);
		if files.is_empty() {
			return;
		}
		if files.len() > crate::types::MAX_AUTOLOAD_FILES {
			self.status = format!(
				"Too many files ({}); loaded first {}.",
				files.len(),
				crate::types::MAX_AUTOLOAD_FILES
			)
			.into();
			files.truncate(crate::types::MAX_AUTOLOAD_FILES);
		}
		let all_selected = files.iter().all(|f| self.is_selected(f));
		if all_selected {
			for f in &files {
				if let Some(idx) = self.files.iter().position(|s| s.path.as_ref() == Some(f)) {
					let id = self.files[idx].id;
					self.finish_close_file(id, cx);
				}
			}
		} else {
			for f in &files {
				if !self.is_selected(f) {
					self.load_file(f.clone(), window, cx);
				}
			}
		}
	}

	pub(crate) fn toggle_show_explorer(&mut self, _: &mut Window, cx: &mut Context<Self>) {
		self.show_explorer = !self.show_explorer;
		self.save_settings();
		cx.notify();
	}

	pub(crate) fn toggle_show_editors(&mut self, _: &mut Window, cx: &mut Context<Self>) {
		self.show_editors = !self.show_editors;
		self.save_settings();
		cx.notify();
	}

	pub(crate) fn toggle_show_preview(&mut self, _: &mut Window, cx: &mut Context<Self>) {
		self.show_preview = !self.show_preview;
		self.save_settings();
		cx.notify();
	}

	pub(crate) fn toggle_console(&mut self, _: &mut Window, cx: &mut Context<Self>) {
		crate::console::toggle_console();
		cx.notify();
	}

	/// Toggle developer diagnostics (`dbg_log!`, `[menu]` / `[resolve]`
	/// traces) at runtime and persist the choice. Equivalent to the
	/// `--verbose` / `--debug` CLI flags, but flippable from the toolbar.
	pub(crate) fn toggle_verbose(&mut self, _: &mut Window, cx: &mut Context<Self>) {
		self.verbose = !self.verbose;
		crate::common::llama_wrapper::set_verbose(self.verbose);
		self.status = if self.verbose {
			"Debug logging: ON".into()
		} else {
			"Debug logging: OFF".into()
		};
		self.save_settings();
		cx.notify();
	}

	// ----- Splitter drag (movable explorer | editors | preview separators) -----

	/// Begin splitter drag: capture separator and pointer start position.
	pub(crate) fn begin_resize(&mut self, side: Resizer, x: f32) {
		self.resizing = Some(side);
		self.resize_start_x = x;
		self.resize_start_width = match side {
			Resizer::Explorer => self.explorer_width,
			Resizer::Preview => self.preview_width,
		};
	}

	/// Handle splitter drag move. Delta grows left pane (Explorer) or shrinks right (Preview).
	pub(crate) fn handle_resize_move(&mut self, x: f32, cx: &mut Context<Self>) {
		let Some(side) = self.resizing else {
			return;
		};
		let delta = x - self.resize_start_x;
		let new_w = match side {
			// Explorer is the left fixed pane: drag right widens it.
			Resizer::Explorer => self.resize_start_width + delta,
			// Preview is the right fixed pane: drag right narrows it.
			Resizer::Preview => self.resize_start_width - delta,
		};
		let clamped = new_w.clamp(120.0, 1000.0);
		match side {
			Resizer::Explorer => self.explorer_width = clamped,
			Resizer::Preview => self.preview_width = clamped,
		}
		cx.notify();
	}

	/// End splitter drag: clear separator and persist widths.
	pub(crate) fn handle_resize_end(&mut self, cx: &mut Context<Self>) {
		if self.resizing.take().is_some() {
			self.save_settings();
			cx.notify();
		}
	}

	/// Render one movable separator (a thin, col-resize-cursor hit strip).
	pub(crate) fn render_resizer(
		&self,
		side: Resizer,
		view: &Entity<Self>,
		_window: &mut Window,
		cx: &mut Context<Self>,
	) -> AnyElement {
		let active = self.resizing == Some(side);
		let theme = cx.theme().clone();
		let view = view.clone();
		div()
			.id(match side {
				Resizer::Explorer => "resizer-explorer",
				Resizer::Preview => "resizer-preview",
			})
			.w(px(6.))
			.h_full()
			.cursor(CursorStyle::ResizeLeftRight)
			.bg(if active { theme.accent } else { theme.border })
			.on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, _window: &mut Window, cx: &mut App| {
				let x = f32::from(event.position.x);
				view.update(cx, |this, cx| {
					this.begin_resize(side, x);
					cx.notify();
				});
			})
			.into_any_element()
	}

	pub(crate) fn set_preview_mode(
		&mut self,
		mode: PreviewMode,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		if self.preview_mode == mode {
			return;
		}
		if !self.llm_streaming {
			match self.preview_mode {
				PreviewMode::Text if self.preview_text_edited.get() && self.preview_focused.get() => self.parse_preview_text_back(window, cx),
				PreviewMode::ChatML if self.chatml_text_edited.get() && self.chatml_focused.get() => self.parse_chatml_text_back(window, cx),
				_ => {}
			}
		}
		self.preview_mode = mode;
		// Switching mode clears preview focus (user must click to activate new pane)
		self.preview_focused.set(false);
		self.chatml_focused.set(false);
		self.preview_text_edited.set(false);
		self.chatml_text_edited.set(false);
		if mode == PreviewMode::ChatML || mode == PreviewMode::Stat {
			self.ensure_exact_preview(window, cx);
			if mode == PreviewMode::Stat {
				self.refresh_stat_tokens_if_active(window, cx);
			}
		}
		self.ensure_preview_role_cache(cx);
		cx.notify();
	}

	pub(crate) fn toggle_show_ascii_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		self.show_ascii_tree = !self.show_ascii_tree;
		self.invalidate_doc();
		self.status = if self.show_ascii_tree {
			"Tree view enabled".into()
		} else {
			"Tree view disabled".into()
		};
		// The tree is part of the canonical `PreviewDoc` and is rendered into the
		// editable Text buffer as a ```tree block. Toggling it changes the doc,
		// so the Text buffer must be regenerated from that same doc (force) to
		// stay identical to ChatML/Stat — otherwise Text mode shows a stale tree.
		self.refresh_active_preview(window, cx);
		cx.notify();
	}
}

// =============================================================================
// Unit tests
// =============================================================================
#[cfg(test)]
mod tests {
	use crate::editor_app::EditorApp;
	use crate::types::ExplorerNode;

	/// On expand, the folder's children must be inserted immediately *below*
	/// the folder (at `toggle_ix + 1`), and the item count must grow by the
	/// number of inserted descendant rows.
	#[test]
	fn expand_inserts_below_folder() {
		let (range, count) = EditorApp::explorer_toggle_splice(5, 3, true);
		assert_eq!(range, 6..6);
		assert_eq!(count, 3);
	}

	/// On collapse, the currently-visible descendants occupying
	/// `toggle_ix + 1 .. toggle_ix + 1 + changed` must be removed (count 0).
	#[test]
	fn collapse_removes_below_folder() {
		let (range, count) = EditorApp::explorer_toggle_splice(5, 3, false);
		assert_eq!(range, 6..9);
		assert_eq!(count, 0);
	}

	/// Because the splice is targeted at `toggle_ix + 1`, a row *above* the
	/// toggle keeps its flat index, while a row *below* it shifts by exactly the
	/// number of inserted/removed descendant rows. This is the invariant that
	/// lets gpui preserve the scroll offset (and thus keep the clicked folder
	/// visually fixed).
	#[test]
	fn toggle_preserves_scroll_invariant() {
		let toggle_ix = 5;
		let changed = 3;
		// Row above the toggle: unchanged.
		assert_eq!(row_index_after_toggle(2, toggle_ix, changed, true), 2);
		assert_eq!(row_index_after_toggle(2, toggle_ix, changed, false), 2);
		// Row below the toggle: shifts down on expand, up on collapse.
		assert_eq!(row_index_after_toggle(10, toggle_ix, changed, true), 13);
		assert_eq!(row_index_after_toggle(10, toggle_ix, changed, false), 7);
		// The toggle row itself is never moved.
		assert_eq!(row_index_after_toggle(toggle_ix, toggle_ix, changed, true), toggle_ix);
		assert_eq!(row_index_after_toggle(toggle_ix, toggle_ix, changed, false), toggle_ix);
	}

	/// Mirror of `explorer_toggle_splice`'s effect on a single row's flat index.
	fn row_index_after_toggle(old_ix: usize, toggle_ix: usize, changed: usize, expanding: bool) -> usize {
		if old_ix <= toggle_ix {
			old_ix
		} else if expanding {
			old_ix + changed
		} else {
			old_ix - changed
		}
	}

	/// `count_visible_descendants` counts every currently-visible descendant
	/// (recursing only through expanded folders).
	#[test]
	fn counts_visible_descendants() {
		// root (expanded)
		//   ├─ a (file)
		//   ├─ b (dir, expanded)
		//   │    ├─ b1 (file)
		//   │    └─ b2 (dir, collapsed)
		//   │         └─ b2x (file)   <- hidden (b2 collapsed)
		//   └─ c (dir, collapsed)
		//        └─ c1 (file)         <- hidden (c collapsed)
		let mut root = ExplorerNode::new(std::path::PathBuf::from("/root"), true);
		root.expanded = true;
		root.children.push(ExplorerNode::new(std::path::PathBuf::from("/root/a"), false));

		let mut b = ExplorerNode::new(std::path::PathBuf::from("/root/b"), true);
		b.expanded = true;
		b.children
			.push(ExplorerNode::new(std::path::PathBuf::from("/root/b/b1"), false));
		let mut b2 = ExplorerNode::new(std::path::PathBuf::from("/root/b/b2"), true);
		b2.expanded = false; // collapsed -> its child hidden
		b2.children
			.push(ExplorerNode::new(std::path::PathBuf::from("/root/b/b2/b2x"), false));
		b.children.push(b2);
		root.children.push(b);

		let mut c = ExplorerNode::new(std::path::PathBuf::from("/root/c"), true);
		c.expanded = false; // collapsed -> its child hidden
		c.children
			.push(ExplorerNode::new(std::path::PathBuf::from("/root/c/c1"), false));
		root.children.push(c);

		// Visible descendants of root: a, b, b1, b2, c  => 5
		// (b2x is hidden because b2 is collapsed; c1 is hidden because c is
		// collapsed — but b2 and c themselves are visible).
		assert_eq!(EditorApp::count_visible_descendants(&root), 5);
	}
}

// =============================================================================
// Clipboard / paste blocks
// =============================================================================
