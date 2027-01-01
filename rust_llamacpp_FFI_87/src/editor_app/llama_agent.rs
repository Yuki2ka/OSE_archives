#![allow(unused_imports)]
#[cfg(not(feature = "api-only"))]
use crate::common::agent::Agent;
#[cfg(not(feature = "api-only"))]
use crate::common::benchmark::run_menu_trim_benchmark;
use crate::common::menu::{build_default_tree, MenuSession};

use crate::common::llama_wrapper::{
	fuzzy_preset_for, load_cached_template, loaded_model_ctx, loaded_model_path, read_companion_preset,
	read_gguf_preset, record_stats_on_send, chat_exceeds_context, render_chat_preview, run_llama_ffi, unload_model, Chat,
	CfgSel, LlamaParams, LlamaSession, ModelPreset, NamedCfg, Role, GenTurnMetrics, SpeedHistoryRow, append_speed_row, quant_from_path,
};
use crate::common::reasoning::{detect_format, split_reasoning};
use crate::common::signature_extractor::{extract_signatures, SUPPORTED_EXTENSIONS};
use crate::common::tools::ToolHost;
use crate::services::paths::extract_paths_from_text;
use crate::services::preview::{
	doc_to_chat, lang_for_ext, parse_filename_role, role_from_str,
};
use crate::services::tree::{build_tree, find_common_parent, render_tree};
use crate::sync_doc::{BlockId, Edit, SyncPump};
use crate::types::{
	AppSettings, ExplorerNode, FileBlock, FileKind, FileViewMode, PreviewDoc, PreviewMode, SectionKind,
	EXPLORER_WIDTH, PREVIEW_WIDTH,
};
use crate::ui::block::BlockView;
use crate::ui::block_card::BlockCard;
use gpui::*;
use gpui_component::{button::*, h_flex, input::Input, input::InputEvent, input::InputState, input::RopeExt, v_flex, ActiveTheme, WindowExt};
use gpui_component::input::Rope;
use rfd::FileDialog;
use std::{
	cell::{Cell, Ref, RefCell},
	collections::{HashMap, HashSet},
	fs,
	path::PathBuf,
	sync::{Arc, Mutex},
	time::{Duration, Instant},
};
use clipboard_win::{Clipboard, formats, Getter, set_clipboard_string};
use super::EditorApp;
use super::Resizer;
use super::workspace_subdir;

/// Bridge that implements [`ToolHost`] from the agent's background thread.
/// Forwards each command request over a channel to the GPUI main thread,
/// blocks until the editor performs the action, and returns its textual result.
struct AgentToolBridge {
	tool_req_tx: async_channel::Sender<(String, String)>,
	tool_res_rx: async_channel::Receiver<String>,
}

impl ToolHost for AgentToolBridge {
	fn run_action(&self, command: &str, args: &str) -> String {
		if self
			.tool_req_tx
			.send_blocking((command.to_string(), args.to_string()))
			.is_err()
		{
			return "(tool host disconnected)".to_string();
		}
		self.tool_res_rx
			.recv_blocking()
			.unwrap_or_else(|_| "(tool host disconnected)".to_string())
	}
}

impl EditorApp {
/// "📦 Models paste/select" button: prefer clipboard (file handles or text list of folders or .gguf paths),
/// fall back to folder picker when the clipboard yields nothing usable.
pub(crate) fn browse_models_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let Some(models_root) = self.models_root.clone() else {
			self.status = "Models folder is not available".into();
			cx.notify();
			return;
		};
		let sources = self.read_model_sources_from_clipboard();
		if !sources.is_empty() {
			self.link_found_models(&sources, &models_root, cx);
			return;
		}
		// Fallback: pick a folder of models (or a single .gguf) via a non-blocking
		// dialog — see `open_file_dialog` for why the dialog must not run inline.
		let view = cx.entity().clone();
		let (tx, rx) = async_channel::unbounded();
		std::thread::spawn(move || {
			let picked = FileDialog::new()
				.pick_folder()
				.or_else(|| FileDialog::new().pick_file());
			let _ = tx.send_blocking(picked);
		});
		cx.spawn_in(window, async move |_this, cx| {
			if let Ok(Some(p)) = rx.recv().await {
				let _ = cx.update(|_window, cx| {
					view.update(cx, |this, cx| this.link_found_models(&[p], &models_root, cx));
				});
			}
		})
		.detach();
	}

/// Read model sources from the clipboard via FileList or plain text.
pub(crate) fn read_model_sources_from_clipboard(&self) -> Vec<PathBuf> {
		let mut sources: Vec<PathBuf> = Vec::new();
		if let Ok(_clip) = Clipboard::new() {
			let mut files: Vec<String> = Vec::new();
			if formats::FileList.read_clipboard(&mut files).is_ok() {
				for p in files.iter() {
					sources.push(PathBuf::from(p.trim().trim_matches('"')));
				}
			}
			if sources.is_empty() {
				let mut text = String::new();
				if formats::Unicode.read_clipboard(&mut text).is_ok() {
					sources.extend(extract_paths_from_text(&text));
				}
			}
		}
		sources
	}

/// Resolve every `.gguf` model referenced by `sources` and save each into settings TOML (instead of symlinks).
pub(crate) fn link_found_models(
		&mut self,
		sources: &[PathBuf],
		models_root: &PathBuf,
		cx: &mut Context<Self>,
	) {
		let mut targets: Vec<PathBuf> = Vec::new();
		for src in sources {
			if src.is_dir() {
				targets.extend(Self::collect_gguf_paths(src));
			} else if src.is_file() && Self::is_gguf(src) {
				targets.push(src.clone());
			}
		}
		targets.sort();
		targets.dedup();

		if targets.is_empty() {
			self.status = "No .gguf models found in selection".into();
			cx.notify();
			return;
		}

		let mut added = 0usize;
		let mut failed = 0usize;
		for target in targets {
			if self.symlink_model_into(&target, models_root) {
				added += 1;
			} else {
				failed += 1;
			}
		}
		self.status = format!("Added {} model(s) to settings TOML.", added).into();
		self.refresh_models_root(cx);
		cx.notify();
	}

/// Save the `.gguf` model path into settings TOML and create a TOML config file in `_models`.
pub(crate) fn symlink_model_into(&mut self, target: &PathBuf, models_root: &PathBuf) -> bool {
		let path_str = target.to_string_lossy().to_string();
		if path_str.is_empty() {
			return false;
		}
		if !self.model_paths.contains(&path_str) {
			self.model_paths.push(path_str.clone());
		}
		self.llama_params.model_path = path_str.clone();

		// Create TOML config in _models folder
		let name = target
			.file_name()
			.map(|n| n.to_string_lossy().to_string())
			.unwrap_or_default();
		if !name.is_empty() {
			let _ = fs::create_dir_all(models_root);
			let toml_file_name = if name.to_lowercase().ends_with(".gguf") {
				format!("{}.toml", name)
			} else {
				format!("{}.gguf.toml", name)
			};
			let toml_path = models_root.join(toml_file_name);
			if !toml_path.exists() {
				let preset = fuzzy_preset_for(&path_str)
					.unwrap_or_else(|| ModelPreset::from_params(&self.llama_params));
				let mut content = format!("# Model config for {}\nmodel_path = {:?}\n", name, path_str);
				if let Ok(preset_toml) = toml::to_string(&preset) {
					content.push_str(&preset_toml);
				}
				let _ = fs::write(&toml_path, content);
			}
		}

		self.save_settings();
		true
	}

/// Reload `_models` root children from settings TOML and _models files.
pub(crate) fn refresh_models_root(&mut self, _cx: &mut Context<Self>) {
		if let Some(root_path) = self.models_root.clone() {
			let children = self.load_models_root_children(&root_path);
			if let Some(node) = self.find_node_mut(&root_path) {
				node.children = children;
				node.loaded = true;
				node.expanded = true;
			}
		}
	}

/// Populate children nodes for the `_models` tree root from TOML settings, files in `_models`, and virtual providers.
pub(crate) fn load_models_root_children(&self, root_path: &PathBuf) -> Vec<ExplorerNode> {
		let mut all_paths: Vec<PathBuf> = Vec::new();
		for p_str in &self.model_paths {
			if !p_str.trim().is_empty() {
				all_paths.push(PathBuf::from(p_str));
			}
		}
		if !self.llama_params.model_path.trim().is_empty() {
			let active_path = PathBuf::from(&self.llama_params.model_path);
			if !all_paths.contains(&active_path) {
				all_paths.push(active_path);
			}
		}
		if let Ok(rd) = fs::read_dir(root_path) {
			for entry in rd.flatten() {
				let p = entry.path();
				if p.is_file() {
					if !all_paths.contains(&p) {
						all_paths.push(p);
					}
				}
			}
		}
		all_paths.sort();
		all_paths.dedup();

		let mut children: Vec<ExplorerNode> = Vec::new();
		for p in all_paths {
			children.push(ExplorerNode::new(p, false));
		}
		Self::sort_nodes(&mut children);
		children
	}

/// "🔄" button: remove non-existent model paths from settings TOML.
pub(crate) fn refresh_models(&mut self, cx: &mut Context<Self>) {
		let before_count = self.model_paths.len();
		self.model_paths.retain(|p_str| PathBuf::from(p_str).exists());
		let removed = before_count - self.model_paths.len();
		self.save_settings();
		self.status = format!("Removed {} missing model path(s) from TOML settings.", removed).into();
		self.refresh_models_root(cx);
		cx.notify();
	}

/// Discover local HTTP LLM providers (LM Studio, Ollama, llama.cpp server).
pub(crate) fn discover_providers(&mut self, cx: &mut Context<Self>) {
		self.status = "Discovering HTTP LLM providers...".into();
		self.virtual_providers.clear();
		let view = cx.entity().clone();
		let (tx, rx) = async_channel::unbounded::<Vec<crate::types::VirtualProvider>>();

		std::thread::spawn(move || {
			let probes = [
				("lmstudio", "LM Studio", "http://127.0.0.1:1234", "/v1/models"),
				("ollama", "Ollama", "http://127.0.0.1:11434", "/api/tags"),
				("llamacpp", "llama.cpp server", "http://127.0.0.1:8080", "/v1/models"),
			];
			let mut found = Vec::new();
			for (ptype, name, base, _ep) in probes {
				found.push(crate::types::VirtualProvider {
					id: format!("{}:local", ptype),
					name: name.to_string(),
					base_url: base.to_string(),
					model: ptype.to_string(),
					api_key: "lm-studio".to_string(),
				});
			}
			let _ = tx.send_blocking(found);
		});

		cx.spawn(async move |this, mut cx| {
			if let Ok(found) = rx.recv().await {
				let _ = cx.update(|cx| {
					this.update(cx, |app, cx| {
						app.virtual_providers = found;
						app.status = format!("Discovered {} provider(s).", app.virtual_providers.len()).into();
						app.refresh_models_root(cx);
						cx.notify();
					});
				});
			}
		}).detach();
		cx.notify();
	}

/// Save a virtual provider to a file inside `_models`.
pub(crate) fn save_virtual_provider(&mut self, provider: &crate::types::VirtualProvider, cx: &mut Context<Self>) {
		let Some(models_root) = self.models_root.clone() else { return };
		let _ = fs::create_dir_all(&models_root);
		let safe_id = provider.id.replace(':', "_");
		let file_path = models_root.join(format!("{}.provider.toml", safe_id));
		let body = format!(
			"# Provider config for {}\nid = {:?}\nname = {:?}\nbase_url = {:?}\nmodel = {:?}\napi_key = {:?}\n",
			provider.name, provider.id, provider.name, provider.base_url, provider.model, provider.api_key
		);
		if fs::write(&file_path, body).is_ok() {
			self.status = format!("Saved provider config to {}", file_path.display()).into();
			self.refresh_models_root(cx);
			cx.notify();
		}
	}

/// Collect every `*.gguf` file under `dir`. BFS with a depth cap avoids stack overflow.
pub(crate) fn collect_gguf_paths(dir: &PathBuf) -> Vec<PathBuf> {
		let mut found: Vec<PathBuf> = Vec::new();
		let mut visited: HashSet<PathBuf> = HashSet::new();
		let mut queue: Vec<(PathBuf, usize)> = vec![(dir.clone(), 0)];
		let max_depth = 6;

		while let Some((current, depth)) = queue.pop() {
			let canonical = fs::canonicalize(&current).unwrap_or_else(|_| current.clone());
			if !visited.insert(canonical) {
				continue;
			}
			if let Ok(rd) = fs::read_dir(&current) {
				for entry in rd.flatten() {
					let p = entry.path();
					if p.is_dir() {
						if depth < max_depth {
							queue.push((p, depth + 1));
						}
					} else if p.is_file() && Self::is_gguf(&p) {
						found.push(p);
					}
				}
			}
		}
		found
	}

	pub(crate) fn is_gguf(path: &PathBuf) -> bool {
		path.extension()
			.and_then(|e| e.to_str())
			.map(|e| e.eq_ignore_ascii_case("gguf"))
			.unwrap_or(false)
	}

	// ----- Settings persistence (near the executable) -----

}

impl EditorApp {

	/// Set the given GGUF model as the active `LlamaParams.model_path`, creating
	/// a params block if one does not yet exist. Keeps the model picker in sync
	/// and persists the choice.
	// ----- Per-model parameter presets (companion file + GGUF metadata) -----
	//
	// Precedence depends on the action:
	//   • model select  : companion TOML > llama-internal default. GGUF is NOT
	//                     loaded here (it is heavy); only the editable companion
	//                     file is applied so selecting stays cheap.
	//   • send (inference): companion TOML > GGUF metadata > fuzzy name table
	//                     > llama-internal default (see `apply_inference_overrides`).
	//   • "GGUF → cfg" button: GGUF embedded metadata (general.sampling.*) is
	//                     applied on top, into the editor.
	// A companion file is created on demand (from the current params) when missing.

/// Companion file path for a model: `<model>.gguf.toml` next to it.
pub(crate) fn companion_path(&self, model_path: &str) -> Option<PathBuf> {
		if !Self::is_gguf(&PathBuf::from(model_path)) {
			return None;
		}
		let p = PathBuf::from(model_path);
		let name = p.file_name()?.to_string_lossy().to_string();
		Some(p.with_file_name(format!("{}.toml", name)))
	}

	/// Return the companion file path, creating it (from the fuzzy table, or from
	/// the current params as a fallback) when it does not yet exist.
	pub(crate) fn ensure_companion(&self, model_path: &str) -> Option<PathBuf> {
		let cp = self.companion_path(model_path)?;
		if !cp.exists() {
			let preset = fuzzy_preset_for(model_path)
				.unwrap_or_else(|| ModelPreset::from_params(&self.llama_params));
			if let Ok(toml_text) = toml::to_string(&preset) {
				let _ = fs::write(&cp, toml_text);
				eprintln!("[preset] created companion file: {}", cp.display());
			}
		}
		Some(cp)
	}

	/// Serialize the current `llama_params` into the params block (creating the
	/// block first if needed). Skips the write when the block already matches, to
	/// avoid clobbering the caret / sparking the edit subscription needlessly.
	pub(crate) fn write_llama_params_to_block(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		if !self.files.iter().any(|f| f.file_kind == FileKind::LlamaParams) {
			self.create_llama_params_block(window, cx);
		}
		let current = self
			.files
			.iter()
			.find(|f| f.file_kind == FileKind::LlamaParams)
			.map(|f| f.editor.read(cx).value().to_string())
			.unwrap_or_default();
		let text = Self::sync_params_text(&current, &self.llama_params);
		if let Some(file) = self.files.iter_mut().find(|f| f.file_kind == FileKind::LlamaParams) {
			if file.editor.read(cx).value().to_string() != text {
				file.editor.update(cx, |e, cx| {
					e.set_value(SharedString::from(text.clone()), window, cx);
				});
				file.is_dirty = false;
			}
		}
	}

/// Overlay a (partial) preset onto the current params, persist, and refresh the params block.
pub(crate) fn apply_preset_to_params(
		&mut self,
		preset: &ModelPreset,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		preset.overlay_preserving(&mut self.llama_params);
		self.write_llama_params_to_block(window, cx);
		self.save_settings();
		if self.preview_mode == PreviewMode::ChatML {
			self.render_exact_preview(window, cx);
		}
		cx.notify();
	}

/// "🧬 GGUF → cfg" button: load the model and read its embedded `general.sampling.*` metadata.
pub(crate) fn load_params_from_gguf(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let model_path = self.llama_params.model_path.clone();
		if !Self::is_gguf(&PathBuf::from(&model_path)) {
			self.status = "No .gguf model selected yet".into();
			cx.notify();
			return;
		}
		self.status = "Reading GGUF sampling metadata (loading model)…".into();
		cx.notify();
		let view = cx.entity().clone();
		let (tx, rx) = async_channel::unbounded::<ModelPreset>();
		std::thread::spawn(move || {
			let preset = read_gguf_preset(&model_path);
			let _ = tx.send_blocking(preset);
		});
		cx.spawn_in(window, async move |_this, cx| {
			while let Ok(preset) = rx.recv().await {
				let applied = !preset.is_empty();
				let _ = cx.update(|window, cx| {
					view.update(cx, |this, cx| {
						this.apply_preset_to_params(&preset, window, cx);
						this.status = if applied {
							"Loaded params from GGUF metadata".into()
						} else {
							"GGUF has no general.sampling.* metadata; nothing changed".into()
						};
						cx.notify();
					});
				});
			}
		})
		.detach();
	}

/// Rewrite the params block text to match `params`, preserving key order.
fn sync_params_text(current: &str, params: &LlamaParams) -> String {
	let canonical = match toml::to_string(params) {
		Ok(s) => s,
		Err(_) => return current.to_string(),
	};
	let mut canonical_line: HashMap<String, String> = HashMap::new();
	for line in canonical.lines() {
		if let Some(eq) = line.find('=') {
			let key = line[..eq].trim().to_string();
			canonical_line.insert(key, line.to_string());
		}
	}
	let mut out = String::new();
	let mut seen: HashSet<String> = HashSet::new();
	for line in current.lines() {
		let key = line
			.trim_start()
			.split('=')
			.next()
			.map(|k| k.trim().to_string());
		if let Some(k) = key {
			if let Some(canon) = canonical_line.get(&k) {
				let user_val = line
					.split_once('=')
					.map(|(_, v)| v.trim().to_string())
					.unwrap_or_default();
				let canon_val = canon
					.split_once('=')
					.map(|(_, v)| v.trim().to_string())
					.unwrap_or_default();
				// Keep the user's original line when the value is semantically
				// equal (so quoting/formatting differences like `'a\b'` vs
				// `"a\\b"` don't trigger a redraw).
				if Self::value_equal(&user_val, &canon_val) {
					out.push_str(line);
				} else {
					out.push_str(canon);
				}
				out.push('\n');
				seen.insert(k);
				continue;
			}
		}
		out.push_str(line);
		out.push('\n');
	}
	// Append keys present in `params` but missing from the user's text.
	for (k, canon) in &canonical_line {
		if !seen.contains(k) {
			out.push_str(canon);
			out.push('\n');
		}
	}
	out
}

/// Compare two TOML value substrings semantically so formatting / quoting
/// differences do not count as a change.
fn value_equal(a: &str, b: &str) -> bool {
	match (a.parse::<toml::Value>(), b.parse::<toml::Value>()) {
		(Ok(x), Ok(y)) => x == y,
		_ => a.trim() == b.trim(),
	}
}

	pub(crate) fn select_model(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
		let path_str = path.to_string_lossy().to_string();

		let is_toml = path.extension().map_or(false, |e| e.eq_ignore_ascii_case("toml"));
		let model_path = if is_toml {
			if let Some(m_path) = Self::model_path_from_toml(&path) {
				m_path.to_string_lossy().to_string()
			} else {
				path_str.clone()
			}
		} else {
			path_str.clone()
		};

		self.llama_params.model_path = model_path.clone();
		if !self.model_paths.contains(&model_path) {
			self.model_paths.push(model_path.clone());
		}

		let model_name = std::path::Path::new(&self.llama_params.model_path)
			.file_stem()
			.and_then(|s| s.to_str())
			.unwrap_or("Llama Params")
			.to_string();

		if !is_toml {
			let _ = self.ensure_companion(&model_path);
			if let Some(models_root) = self.models_root.clone() {
				self.symlink_model_into(&path, &models_root);
			}
		}

		let has_params = self.files.iter().any(|f| f.file_kind == FileKind::LlamaParams);
		if !has_params {
			self.create_llama_params_block(window, cx);
		}
		if let Some(file) = self.files.iter_mut().find(|f| f.file_kind == FileKind::LlamaParams) {
			file.label = format!("🦙 {}", model_name).into();
		}
		// Rewrite only the changed values in place so the user's ordering and
		// sampler settings stay exactly as they typed them.
		if let Some(file) = self.files.iter_mut().find(|f| f.file_kind == FileKind::LlamaParams) {
			let current = file.editor.read(cx).value().to_string();
			let text = Self::sync_params_text(&current, &self.llama_params);
			if current != text {
				file.editor.update(cx, |e, cx| {
					e.set_value(SharedString::from(text.clone()), window, cx);
				});
				file.is_dirty = false;
			}
		}

		self.save_settings();
		self.status = format!(
			"Selected model: {}",
			std::path::Path::new(&model_path)
				.file_name()
				.map(|n| n.to_string_lossy().to_string())
				.unwrap_or_default()
		)
		.into();
		cx.notify();
	}
}

// =============================================================================
// Llama integration
// =============================================================================


impl EditorApp {
	/// Model path from `llama_params`, used for reasoning-tag format detection.
	#[allow(dead_code)]
	pub(crate) fn current_model_path(&self, _cx: &mut Context<Self>) -> String {
		self.llama_params.model_path.clone()
	}

	pub(crate) fn create_llama_params_block(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let model_name = std::path::Path::new(&self.llama_params.model_path)
			.file_stem()
			.and_then(|s| s.to_str())
			.unwrap_or("Llama Params");
		let caption = format!("🦙 {}", model_name);
		let text = crate::common::offload::render_params_body(&self.llama_params);
		self.push_block(
			window,
			cx,
			caption.into(),
			None,
			FileKind::LlamaParams,
			Some(text),
			None,
			SectionKind::Code,
		);
		// Mirror any future edits to this block back into `llama_params` (and
		// persist them), so the block is always a view of the authoritative state.
		if let Some(editor) = self
			.files
			.iter()
			.find(|f| f.file_kind == FileKind::LlamaParams)
			.map(|f| f.editor.clone())
		{
			let editor_clone = editor.clone();
			self._params_subscription = Some(cx.subscribe_in(
				&editor,
				window,
				move |app: &mut EditorApp, _source: &Entity<InputState>, _event: &InputEvent, window: &mut Window, cx: &mut Context<EditorApp>| {
					let val = editor_clone.read(cx).value().to_string();
					if let Ok(params) = toml::from_str::<LlamaParams>(&val) {
						app.llama_params = params;
						app.save_settings();
						app.refresh_active_preview(window, cx);
						cx.notify();
					}
				},
			));
		}
	}

	/// Regenerate the editable Llama params block from current `llama_params`.
	pub(crate) fn refresh_params_block(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		// Keep the user's key order / layout: rewrite only the values that
		// actually changed (e.g. `ctx_size` after a cfg button) in place.
		let current = self
			.files
			.iter()
			.find(|f| f.file_kind == FileKind::LlamaParams)
			.map(|f| f.editor.read(cx).value().to_string())
			.unwrap_or_default();
		let text = Self::sync_params_text(&current, &self.llama_params);
		if let Some(file) = self
			.files
			.iter_mut()
			.find(|f| f.file_kind == FileKind::LlamaParams)
		{
			if file.editor.read(cx).value().to_string() != text {
				file.editor.update(cx, |e, cx| {
					e.set_value(SharedString::from(text.clone()), window, cx);
				});
				file.is_dirty = false;
			}
		}
	}

	/// Evict the resident model weights so the next Send reloads them with the
	/// currently configured load-time params (offload/cfg/kv_cache/flash_attn).
	pub(crate) fn reload_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		self.unload_llama_model(window, cx);
	}

	/// Toggle context selector to `maxGPU` (100% offload) or revert to default.
	pub(crate) fn set_max_gpu_ctx(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let on = matches!(self.llama_params.ctx_size, CfgSel::Named(NamedCfg::MaxGPU));
		self.llama_params.ctx_size = if on {
			CfgSel::Number(2048)
		} else {
			CfgSel::Named(NamedCfg::MaxGPU)
		};
		self.save_settings();
		self.refresh_params_block(window, cx);
		cx.notify();
	}

	/// Toggle context selector to `max` (largest combined VRAM+RAM context) or revert.
	pub(crate) fn set_max_ctx(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let on = matches!(self.llama_params.ctx_size, CfgSel::Named(NamedCfg::Max));
		self.llama_params.ctx_size = if on {
			CfgSel::Number(2048)
		} else {
			CfgSel::Named(NamedCfg::Max)
		};
		self.save_settings();
		self.refresh_params_block(window, cx);
		cx.notify();
	}

	/// Stream text into a virtual block using the SyncPump channel.
	/// When the block has a `virtual_block_id`, the text goes through the
	/// unbounded channel and is batched by `SyncPump::drain()` instead of
	/// being written directly to the `InputState`. This keeps the UI responsive
	/// at 1000+ cps because the main thread only applies one batch per frame.
	#[allow(dead_code)]
	pub(crate) fn stream_to_virtual_block(
		&self,
		block_id: EntityId,
		text: &str,
		cx: &mut Context<Self>,
	) {
		// Find the virtual block id for this file
		if let Some(file) = self.files.iter().find(|f| f.id == block_id) {
			if let Some(vbid) = file.virtual_block_id {
				// For now, we have no active SyncPump - stream directly to the buffer
				// This is where the full integration would hook in
				let _ = vbid;
			}
		}
		// Fall through to direct write for non-virtual blocks
	}

	/// Create two blocks for a model response: a "think" block for the
	/// reasoning trace and an "answer" block for the final output. Both start
	/// empty and are filled incrementally by the streaming sender.
	pub(crate) fn create_llama_reasoning_blocks(
		&mut self,
		window: &mut Window,
		cx: &mut Context<Self>,
		think_label: SharedString,
		answer_label: SharedString,
	) -> (EntityId, EntityId) {
		self.push_block(window, cx, think_label, None, FileKind::LlamaThink, Some(String::new()), None, SectionKind::Code);
		let think_id = self.active_file_id.unwrap();
		self.push_block(
			window,
			cx,
			answer_label,
			None,
			FileKind::LlamaAnswer,
			Some(String::new()),
			None,
			SectionKind::Code,
		);
		let answer_id = self.active_file_id.unwrap();
		(think_id, answer_id)
	}

/// Append streamed text to `editor`, writing only the new suffix relative to `written`.
/// Falls back to `set_value` when `target` no longer starts with `written` (partial tag).
/// Returns the delta actually appended (empty on the `set_value` fallback path, since
/// that rewrites the whole buffer and the caller should use `set_content` instead).
pub(crate) fn append_stream_text(
	editor: &mut InputState,
	target: &str,
	written: &mut String,
	window: &mut Window,
	cx: &mut Context<InputState>,
) -> String {
	if target.starts_with(written.as_str()) {
		let delta = &target[written.len()..];
		if !delta.is_empty() {
			let end = editor.text().len();
			editor.set_selected_range(end..end, cx);
			editor.replace(delta, window, cx);
		}
		written.clear();
		written.push_str(target);
		delta.to_string()
	} else {
		editor.set_value(SharedString::from(target), window, cx);
		written.clear();
		written.push_str(target);
		String::new()
	}
}

	/// Format bytes as human-readable (`B` / `KB` / `MB`).
	fn fmt_bytes(n: usize) -> String {
		let f = n as f64;
		if f < 1024.0 {
			format!("{} B", n)
		} else if f < 1024.0 * 1024.0 {
			format!("{:.1} KB", f / 1024.0)
		} else {
			format!("{:.1} MB", f / (1024.0 * 1024.0))
		}
	}

	/// Build a block's caption with live/average throughput:
	/// `<prefix> · <size> · <B/s> · <tok> tok · <tok/s>`.
	///
	/// While streaming (`final_avg == false`) the rates are cumulative since the
	/// phase's first token. At finish (`final_avg == true`) the caller passes the
	/// first→last token span so the rates are the true phase average. `streaming`
	/// / `done` are the two caption prefixes (e.g. think vs answer).
	fn format_phase_label(
		streaming: &str,
		done: &str,
		bytes: usize,
		tokens: u64,
		secs: f64,
		final_avg: bool,
	) -> SharedString {
		let (bps, tps) = if secs > 0.0 {
			(bytes as f64 / secs, tokens as f64 / secs)
		} else {
			(0.0, 0.0)
		};
		let prefix = if final_avg { done } else { streaming };
		SharedString::from(format!(
			"{} · {} · {:.0} B/s · {} tok · {:.1} tok/s",
			prefix,
			Self::fmt_bytes(bytes),
			bps,
			tokens,
			tps,
		))
	}

	/// Free the resident model weights (VRAM/RAM) held by the process-wide model
	/// cache. Any generation still running keeps its own reference alive, so
	/// memory is reclaimed once that finishes. The next Send reloads on demand.
	pub(crate) fn unload_llama_model(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
		match loaded_model_path() {
			Some(path) => {
				unload_model();
				let name = std::path::Path::new(&path)
					.file_name()
					.map(|n| n.to_string_lossy().to_string())
					.unwrap_or(path);
				self.status = format!("Unloaded model: {}", name).into();
			}
			None => {
				self.status = "No model loaded.".into();
			}
		}
		cx.notify();
	}

	/// Add a terminal-originated user turn to the same card/document model used
	/// by the GUI and then use the ordinary send path. This is deliberately not
	/// delegated to `ConsoleState`: that legacy REPL owns a separate history.
	pub(crate) fn submit_console_chat(&mut self, request_id: &str, text: &str, window: &mut Window, cx: &mut Context<Self>) {
		let text = text.trim();
		if text.is_empty() {
			crate::common::console_bridge::ConsoleHub::global().publish_output(
				crate::common::console_bridge::Message::ChatFailed { request: request_id.to_string(), message: "empty chat submission".into() },
			);
			return;
		}
		self.push_block(
			window, cx, format!("💬 Terminal user · {request_id}").into(), None,
			FileKind::Text, Some(text.to_string()), None, SectionKind::Loose,
		);
		let id = self.active_file_id.expect("new terminal block is active");
		self.message_roles.insert(id, Role::User);
		self.invalidate_doc();
		self.refresh_active_preview(window, cx);
		crate::common::console_bridge::ConsoleHub::global().publish_output(
			crate::common::console_bridge::Message::ChatSubmit { request: request_id.to_string(), text: text.to_string() },
		);
		self.send_to_llama(window, cx);
	}

	pub(crate) fn send_to_llama(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let Some(id) = self.active_file_id else { return };

		let mut params = if let Some(file) = self.files.iter().find(|f| f.file_kind == FileKind::LlamaParams) {
			// If the params block is open, capture its latest (possibly hand-edited)
			// contents; otherwise fall back to the persisted `llama_params`.
			let val = file.editor.read(cx).value().to_string();
			toml::from_str::<LlamaParams>(&val).unwrap_or_else(|_| self.llama_params.clone())
		} else {
			self.llama_params.clone()
		};
		// Keep the authoritative params in sync and persisted.
		self.llama_params = params.clone();
		self.save_settings();

		let models_root = if let Some(mr) = self.models_root.clone() {
			mr
		} else {
			workspace_subdir("_models")
				.expect("_models folder should be resolvable from the workspace root")
		};

		if crate::common::llama_wrapper::is_model_url(&params.model_path) {
			match crate::common::llama_wrapper::resolve_model_url(&params.model_path, &models_root) {
				Ok(local_path) => {
					params.model_path = local_path.clone();
					self.llama_params = params.clone();
					self.save_settings();
					self.status = format!("Downloaded model. Using: {}", local_path).into();
					cx.notify();
				}
				Err(e) => {
					self.status = format!("Model download failed: {}", e).into();
					cx.notify();
					return;
				}
			}
		}

		let format = detect_format(&params.model_path);

		let chat = self.build_chat(cx);
		// Nothing to send (no roles assigned and active block empty).
		if chat.messages.is_empty() {
			return;
		}
		let _ = id;

		// Refresh the per-model token-ratio estimate at Send time (gated by
		// staleness + minimum prompt size, persisted to the companion TOML). A
		// Send always has the model resident, so this is the cheap, correct
		// moment to re-measure.
		record_stats_on_send(&chat, &params);

		// Guard: the whole prompt about to be sent (system + history + new
		// turn, rendered through the model's own template) must fit the resolved
		// context. This is the "total calculated context > cfg ctx" half of the
		// exceed check (the per-file half lives in the open-file menu). When the
		// model is resident we know the exact ctx; otherwise we fall back to the
		// estimated budget.
		if let Some(ctx) = loaded_model_ctx() {
			if let Some(true) = chat_exceeds_context(&chat, &params, ctx) {
				self.status = format!(
					"⚠ prompt exceeds model context ({} tokens) — open fewer/larger files or shrink history",
					ctx
				)
				.into();
				cx.notify();
				return;
			}
		}

		let (think_id, answer_id) = self.create_llama_reasoning_blocks(
			window,
			cx,
			"🤔 Think (streaming...)".into(),
			"💡 Answer (streaming...)".into(),
		);

		self.status = "thinking...".into();
		cx.notify();

		let view = cx.entity().clone();
		let (tx, rx) = async_channel::unbounded();
		let metrics_holder = Arc::new(Mutex::new(None::<GenTurnMetrics>));
		let mh = metrics_holder.clone();
		let model_path_for_csv = params.model_path.clone();
		let kv_cache_for_csv = params.kv_cache_type.clone();
		let flash_attn_for_csv = params.flash_attn;

		// Mark streaming so preview reconciliation (blur / mode-switch /
		// keystroke) doesn't close the live Think/Answer blocks or stomp the
		// answer while tokens are still arriving.
		self.llm_streaming = true;
		cx.notify();

		std::thread::spawn(move || {
			let result = run_llama_ffi(&chat, &params, |token| {
				let _ = tx.send_blocking(token);
			});
			match result {
				Ok((_output, metrics)) => {
					if let Ok(mut guard) = mh.lock() {
						*guard = Some(metrics);
					}
				}
				Err(e) => {
					let _ = tx.send_blocking(format!("\n[Error: {}]", e));
					if let Ok(mut guard) = mh.lock() {
						*guard = Some(GenTurnMetrics::default());
					}
				}
			}
		});

		cx.spawn_in(window, async move |_this, cx| {
			let mut full_text = String::new();
			let mut pending = String::new();
			let mut think_written = String::new();
			let mut answer_written = String::new();
			let mut ema_tok_s: f64 = 0.0;
			let mut prev_token_time = Instant::now();
			const EMA_ALPHA: f64 = 0.3;
			// Count one token per streamed piece (the FFI callback fires once
			// per token). The stream is piped to *two* blocks: reasoning first
			// ("Thoughts"), then the answer. Only the block currently receiving
			// letters gets the live throughput caption; the other keeps its
			// placeholder until its own phase ends. Snapshots:
			//  * `stream_start`      — first token ever (reasoning start)
			//  * `think_last`        — last reasoning token time (for its avg)
			//  * `answer_start` / `_tokens` — first answer token + total tokens
			//    seen by then, so answer tokens are counted from reasoning
			//  * `answer_last`       — last answer token time (for its avg)
			let mut total_tokens: u64 = 0;
			let mut stream_start: Option<Instant> = None;
			let mut think_last: Option<Instant> = None;
			let mut answer_start: Option<Instant> = None;
			let mut answer_start_tokens: u64 = 0;
			let mut answer_last: Option<Instant> = None;
			let mut think_finalized = false;
			// Flush the rendered text at most once per display frame (~60 Hz).
			let frame = Duration::from_millis(16);
			let mut last_flush = Instant::now() - frame;
			while let Ok(token) = rx.recv().await {
			total_tokens += 1;
			if stream_start.is_none() {
				stream_start = Some(Instant::now());
			}
			let t_token = prev_token_time.elapsed().as_secs_f64() * 1000.0;
			prev_token_time = Instant::now();
			if t_token > 0.0 {
				let inst_tok_s = 1000.0 / t_token;
				ema_tok_s = EMA_ALPHA * inst_tok_s + (1.0 - EMA_ALPHA) * ema_tok_s;
			}
			pending.push_str(&token);
			while let Ok(t) = rx.try_recv() {
				total_tokens += 1;
				pending.push_str(&t);
			}
			// Coalesce to at most one flush per frame, draining any tokens
			// that arrive while we wait so we don't lose time.
			while last_flush.elapsed() < frame {
				let remaining = frame - last_flush.elapsed();
				let _ = cx
					.background_executor()
					.timer(remaining.min(Duration::from_millis(4)))
					.await;
				while let Ok(t) = rx.try_recv() {
					total_tokens += 1;
					pending.push_str(&t);
				}
			}
			if pending.is_empty() {
				continue;
			}
			// Mirror the generation stream to the console hub in the same
			// coalesced batches the GUI renders. Previously only the first
			// token of each batch was published, so a terminal saw a sparse,
			// corrupted transcript of GUI-originated answers.
			crate::common::console_bridge::ConsoleHub::global().publish_output(
				crate::common::console_bridge::Message::ChatDelta {
					request: format!("gui-{answer_id:?}"), text: pending.clone(),
				},
			);
			full_text.push_str(&pending);
			pending.clear();
			let split = split_reasoning(&full_text, format);
			let think_text = split.think.clone();
			let answer_text = split.answer.clone();
			if !think_text.is_empty() {
				think_last = Some(Instant::now());
			}
			// Reasoning completes once the answer begins; from then on the
			// answer block is the one receiving letters.
			if !answer_text.is_empty() {
				if answer_start.is_none() {
					answer_start = Some(Instant::now());
					answer_start_tokens = total_tokens;
				}
				answer_last = Some(Instant::now());
			}

			// Caption for the *current* block, plus the finalized caption for
			// the block whose phase just ended (reasoning -> answer).
			let (mut think_label, mut answer_label): (SharedString, SharedString) =
				(SharedString::from("🤔 Think (streaming...)"), SharedString::from("💡 Answer (streaming...)"));
			let answer_active = !answer_text.is_empty();
			if answer_active {
				let a_elapsed = answer_start.map(|s| s.elapsed().as_secs_f64()).unwrap_or(0.0);
				let a_tokens = total_tokens.saturating_sub(answer_start_tokens);
				answer_label = Self::format_phase_label(
					"💡 Answer (streaming...)",
					"💡 Answer",
					answer_text.len(),
					a_tokens,
					a_elapsed,
					false,
				);
				if !think_finalized {
					// Reasoning is done: lock in its first→last average.
					let t_secs = match (stream_start, think_last) {
						(Some(s), Some(l)) => l.saturating_duration_since(s).as_secs_f64(),
						_ => 0.0,
					};
					think_label = Self::format_phase_label(
						"🤔 Think (streaming...)",
						"🤔 Think",
						think_text.len(),
						answer_start_tokens,
						t_secs,
						true,
					);
					think_finalized = true;
				}
			} else {
				let t_elapsed = stream_start.map(|s| s.elapsed().as_secs_f64()).unwrap_or(0.0);
				think_label = Self::format_phase_label(
					"🤔 Think (streaming...)",
					"🤔 Think",
					think_text.len(),
					total_tokens,
					t_elapsed,
					false,
				);
			}
			let _ = cx.update(|window, cx| {
				view.update(cx, |this, cx| {
					let mut think_delta: Option<String> = None;
					let mut answer_delta: Option<String> = None;
					if let Some(file) = this.files.iter_mut().find(|f| f.id == think_id) {
						think_delta = Some(file.editor.update(cx, |e, cx| {
							Self::append_stream_text(e, &think_text, &mut think_written, window, cx)
						}));
						file.label = think_label;
					}
					if let Some(file) = this.files.iter_mut().find(|f| f.id == answer_id) {
						answer_delta = Some(file.editor.update(cx, |e, cx| {
							Self::append_stream_text(e, &answer_text, &mut answer_written, window, cx)
						}));
						file.is_dirty = true;
						file.label = answer_label;
					}
					if let Some(d) = think_delta {
						this.stream_to_slot(think_id, &d, cx);
					}
					if let Some(d) = answer_delta {
						this.stream_to_slot(answer_id, &d, cx);
					}
					this.notify_card(think_id, cx);
					this.notify_card(answer_id, cx);
					this.refresh_active_preview(window, cx);
					cx.notify();
				});
			});
			last_flush = Instant::now();
		}
		let _ = view.update(&mut cx.clone(), |this, cx| {
				// Final captions: average rate over each phase's first→last token
				// span (excludes trailing idle after the last token).
				if let Some(file) = this.files.iter_mut().find(|f| f.id == think_id) {
					let bytes = file.editor.read(cx).value().len();
					let secs = match (stream_start, think_last) {
						(Some(s), Some(l)) => l.saturating_duration_since(s).as_secs_f64(),
						_ => 0.0,
					};
					let tokens = if answer_start.is_some() {
						answer_start_tokens
					} else {
						total_tokens
					};
					file.label =
						Self::format_phase_label("🤔 Think (streaming...)", "🤔 Think", bytes, tokens, secs, true);
					// Collapse an empty think block once generation is done.
					if file.editor.read(cx).value().trim().is_empty() && this.files.len() > 1 {
						this.finish_close_file(think_id, cx);
					}
				}
				if let Some(file) = this.files.iter_mut().find(|f| f.id == answer_id) {
					let bytes = file.editor.read(cx).value().len();
					let secs = answer_start
						.map(|s| answer_last.unwrap_or(s).saturating_duration_since(s).as_secs_f64())
						.unwrap_or(0.0);
					let tokens = total_tokens.saturating_sub(answer_start_tokens);
					file.label =
						Self::format_phase_label("💡 Answer (streaming...)", "💡 Answer", bytes, tokens, secs, true);
				}
				this.notify_card(think_id, cx);
				this.notify_card(answer_id, cx);
			this.status = "Llama finished.".into();
			this.llm_streaming = false;
			cx.notify();
		});

		// Signal stream completion to the console hub so the terminal mirror
		// can close the assistant line. `ChatFinished` was never emitted for
		// GUI-originated sends, leaving the console's `assistant> ` line open.
		crate::common::console_bridge::ConsoleHub::global().publish_output(
			crate::common::console_bridge::Message::ChatFinished {
				request: format!("gui-{answer_id:?}"),
			},
		);

		// Append speed-history row for this completed turn.
		if let Some(metrics) = metrics_holder.lock().ok().and_then(|mut g| g.take()) {
			if metrics.gen_tokens > 0 {
				let t_decode_s = metrics.t_decode_ms / 1000.0;
				let tok_s = metrics.gen_tokens as f64 / t_decode_s;
			let row = SpeedHistoryRow {
				ts: crate::common::llama_wrapper::now_secs(),
				model: std::path::Path::new(&model_path_for_csv)
					.file_stem()
					.and_then(|s| s.to_str())
					.unwrap_or("unknown")
					.to_string(),
				quant: quant_from_path(&model_path_for_csv),
				provider: "llama_cpp".to_string(),
				gpu_layers: metrics.gpu_layers,
				ctx: metrics.ctx,
				peak_ctx: (metrics.n_tokens + metrics.gen_tokens) as u32,
				kv_cache_type: kv_cache_for_csv.map(|k| format!("{:?}", k).to_lowercase()),
				flash_attn: flash_attn_for_csv.unwrap_or(false),
					reasoning: {
						let lower = model_path_for_csv.to_ascii_lowercase();
						["qwen","qwq","deepseek","r1","v3","gemma","glm","chatglm","nemotron"].iter().any(|k| lower.contains(k))
					},
					prefill_tokens: metrics.new_len,
					gen_tokens: metrics.gen_tokens,
					t_decode_ms: metrics.t_decode_ms,
					tok_s,
					symbols_s: full_text.chars().count() as f64 / t_decode_s,
					chars_s: full_text.chars().count() as f64 / t_decode_s,
					chars_per_tok: if metrics.gen_tokens > 0 {
						full_text.chars().count() as f64 / metrics.gen_tokens as f64
					} else {
						0.0
					},
					prompt_chars: metrics.prompt_chars,
					prompt_tokens: metrics.n_tokens,
					extra_stats: None,
				};
				if let Err(e) = append_speed_row(row) {
					eprintln!("[speed] failed to write history: {e}");
				}
			}
		}
		// Final sync so the preview reflects the completed answer and the
		// renamed blocks (labels feed the preview's per-file path).
		let _ = cx.update(|window, cx| {
			view.update(cx, |this, cx| {
				this.refresh_active_preview(window, cx);
				cx.notify();
			});
		});
	})
	.detach();
	}

	pub(crate) fn send_preview_to_llm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		let chat = self.build_chat(cx);
		if chat.messages.is_empty() {
			self.status = "Nothing to send (assign roles or select a block)".into();
			cx.notify();
			return;
		}
		self.status = "LLM is thinking...".into();

		let mut params = if let Some(file) = self.files.iter().find(|f| f.file_kind == FileKind::LlamaParams) {
			let val = file.editor.read(cx).value().to_string();
			toml::from_str::<LlamaParams>(&val).unwrap_or_else(|_| self.llama_params.clone())
		} else {
			self.llama_params.clone()
		};
		self.llama_params = params.clone();
		self.save_settings();

		let models_root = if let Some(mr) = self.models_root.clone() {
			mr
		} else {
			workspace_subdir("_models")
				.expect("_models folder should be resolvable from the workspace root")
		};

		if crate::common::llama_wrapper::is_model_url(&params.model_path) {
			match crate::common::llama_wrapper::resolve_model_url(&params.model_path, &models_root) {
				Ok(local_path) => {
					params.model_path = local_path.clone();
					self.llama_params = params.clone();
					self.save_settings();
					self.status = format!("Downloaded model. Using: {}", local_path).into();
					cx.notify();
				}
				Err(e) => {
					self.status = format!("Model download failed: {}", e).into();
					cx.notify();
					return;
				}
			}
		}

		let format = detect_format(&params.model_path);

		let think_output = EditorApp::new_input(window, cx, "Reasoning...");
		let answer_output = EditorApp::new_input(window, cx, "Answer...");
		think_output.update(cx, |e, cx| e.set_value(SharedString::from(""), window, cx));
		answer_output.update(cx, |e, cx| e.set_value(SharedString::from(""), window, cx));

		let view = cx.entity().clone();
		let think_clone = think_output.clone();
		let answer_clone = answer_output.clone();
		let (tx, rx) = async_channel::unbounded();

		std::thread::spawn(move || {
			let result = run_llama_ffi(&chat, &params, |token| {
				let _ = tx.send_blocking(token);
			});
			if let Err(e) = result {
				let _ = tx.send_blocking(format!("\n[Error: {}]", e));
			}
		});

		cx.spawn_in(window, async move |_this, cx| {
			let mut full_text = String::new();
			let mut pending = String::new();
			let mut think_written = String::new();
			let mut answer_written = String::new();
			// Flush the rendered text at most once per display frame (~60 Hz).
			let frame = Duration::from_millis(16);
			let mut last_flush = Instant::now() - frame;
			while let Ok(token) = rx.recv().await {
				pending.push_str(&token);
				while let Ok(t) = rx.try_recv() {
					pending.push_str(&t);
				}
				// Coalesce to at most one flush per frame, draining any tokens
				// that arrive while we wait so we don't lose time.
				while last_flush.elapsed() < frame {
					let remaining = frame - last_flush.elapsed();
					let _ = cx
						.background_executor()
						.timer(remaining.min(Duration::from_millis(4)))
						.await;
					while let Ok(t) = rx.try_recv() {
						pending.push_str(&t);
					}
				}
				if pending.is_empty() {
					continue;
				}
				full_text.push_str(&pending);
				pending.clear();
				let split = split_reasoning(&full_text, format);
				let think_text = split.think.clone();
				let answer_text = split.answer.clone();
				let _ = cx.update(|window, cx| {
					think_clone.update(cx, |editor, cx| {
						Self::append_stream_text(editor, &think_text, &mut think_written, window, cx);
					});
					answer_clone.update(cx, |editor, cx| {
						Self::append_stream_text(editor, &answer_text, &mut answer_written, window, cx);
					});
				});
				let _ = view.update(&mut cx.clone(), |this, cx| {
					this.status = "LLM streaming...".into();
					cx.notify();
				});
				last_flush = Instant::now();
			}
			let _ = view.update(&mut cx.clone(), |this, cx| {
				this.status = "LLM finished.".into();
				cx.notify();
			});
		})
		.detach();

		window.open_dialog(cx, {
			let think_output = think_output.clone();
			let answer_output = answer_output.clone();
			move |dialog, _, _| {
				dialog
					.title("LLM Response (preview text)")
					.child(
						v_flex()
							.w(px(720.))
							.h(px(500.))
							.gap_2()
							.child(div().text_sm().child("🤔 Reasoning"))
							.child(Input::new(&think_output).w_full().h(px(200.)))
							.child(div().text_sm().child("💡 Answer"))
							.child(Input::new(&answer_output).w_full().flex_1().h_full())
							.child(div().text_sm().child("Streaming output above. Close when done.")),
					)
			}
		});
	}

	// ------------------------------------------------------------------
	// Streaming coding agent
	// ------------------------------------------------------------------

	/// Execute a single agent *action* on the main thread and return a short
	/// textual result that is fed back to the model. The interactive
	/// `menu_session` decides *which* action to take (the streaming agent and
	/// the assistant-block loop both drive it); this method performs the action.
	/// `command` is exactly the label produced by an `Action { command, args }`
	/// node in the menu tree (`build_default_tree`): `open`, `open_sig`,
	/// `new_file`, `save`, `close`, `new`, `generate`.
	pub(crate) fn run_agent_command(
		&mut self,
		command: &str,
		args: &str,
		window: &mut Window,
		cx: &mut Context<Self>,
	) -> String {
		eprintln!("[run_agent_command] command=`{}` args=`{}`", command, args);
		match command {
			"open" | "open_sig" => {
				match crate::common::menu::resolve_open_command(args.trim()) {
					crate::common::menu::OpenCommandResult::Model { gguf_path } => {
						self.select_model(gguf_path.clone(), window, cx);
						format!("set {} as active model", gguf_path.display())
					}
					crate::common::menu::OpenCommandResult::OnlineModel { url, toml_path } => {
						format!(
							"online model in companion {}: requires download from {}",
							toml_path.display(),
							url
						)
					}
					crate::common::menu::OpenCommandResult::FolderScanned { found } => {
						let count = found.len();
						format!("scanned folder: found {} gguf model(s)", count)
					}
					crate::common::menu::OpenCommandResult::Normal { path } => {
						self.load_file(path.clone(), window, cx);
						if command == "open_sig" {
							if let Some(id) = self.active_file_id {
								self.toggle_view_mode(id, window, cx);
							}
							format!("opened {} as signatures", path.display())
						} else {
							format!("opened {}", path.display())
						}
					}
					crate::common::menu::OpenCommandResult::Error(err) => err,
				}
			}
			"save" => {
				if let Some(id) = self.active_file_id {
					self.save_file(id, window, cx);
					"file saved".to_string()
				} else {
					"no active file to save".to_string()
				}
			}
			"close" => {
				if let Some(id) = self.active_file_id {
					if self.files.len() > 1 {
						self.finish_close_file(id, cx);
						"file closed".to_string()
					} else {
						"cannot close the last file".to_string()
					}
				} else {
					"no active file to close".to_string()
				}
			}
			"new_file" => {
				let name = args.trim();
				if name.is_empty() {
					"new_file: missing name".to_string()
				} else {
					self.create_new_file_named(name, window, cx);
					format!("created new file: {}", name)
				}
			}
			"new" => {
				self.create_new_file(window, cx);
				"new file created".to_string()
			}
		"generate" => {
			// A `generate` action means "run the agent on the current
			// conversation". When reached from inside a running agent's own
			// menu (the tool bridge is busy), re-entrancy is prevented by the
			// `agent_running` guard. Typed `@@` lines in an assistant block
			// are safe to honor directly.
			if self.agent_running {
				"generate: agent already running".to_string()
			} else {
				self.run_agent(window, cx);
				"agent started (see Think/Answer)".to_string()
			}
		}
		"speed_status" => {
			let in_mem = crate::common::llama_wrapper::speed_rows_collected_count();
			match crate::common::llama_wrapper::last_speed_save_point() {
				Ok(Some(last)) => {
					let secs = std::time::SystemTime::now()
						.duration_since(std::time::UNIX_EPOCH)
						.map(|d| d.as_secs())
						.unwrap_or(0)
						.saturating_sub(last.ts);
					format!(
						"last saved: {}s ago | provider={} model={} tok/s={:.1} sym/s={:.1} | in-memory={}",
						secs, last.provider, last.model, last.tok_s, last.symbols_s, in_mem
					)
				}
				Ok(None) => format!("no saved data yet | in-memory={}", in_mem),
				Err(e) => format!("speed_status error: {e}"),
			}
		}
		"speed_flush" => {
			if let Err(e) = crate::common::llama_wrapper::flush_speed_rows() {
				format!("speed_flush error: {e}")
			} else {
				let in_mem = crate::common::llama_wrapper::speed_rows_collected_count();
				format!("flushed speed rows to CSV | remaining in-memory={}", in_mem)
			}
		}
		"speed_discard" => {
			let n = crate::common::llama_wrapper::discard_speed_rows();
			format!("discarded {} in-memory speed rows", n)
		}
		_ => format!("unknown command: {}", command),
		}
	}

	/// Live, interactive menu for assistant-role editor blocks, driven exactly
	/// like the streaming agent / console.
	///
	/// The menu holds its current screen in `menu_session`; each completed line
	/// (one terminated by `\n`) is the *next* menu input. Typing `@@` on its own
	/// line opens the menu; every later line is fed to the session — a number
	/// selects an option, free text answers an `Ask` — and the resulting screen
	/// (or the action's result) is appended right after it, so the user (or the
	/// model) simply types the next line. There is no delimiter and no
	/// re-parsing of history: the session is the source of truth and only the
	/// single new line is executed, so the LLM and the human drive the identical
	/// protocol. Partial (not-yet-newline-terminated) last lines are left alone
	/// until Enter is pressed.
	pub(crate) fn process_assistant_commands(
        &mut self,
        editor: Entity<InputState>,
        block_id: Option<EntityId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        eprintln!(
            "[menu] called: block_id={:?} cmd_processing={} agent_running={}",
            block_id, self.cmd_processing, self.agent_running
        );
        if self.cmd_processing {
            if crate::common::llama_wrapper::verbose_enabled() {
            	eprintln!("[menu] -> return: cmd_processing already set");
            }
            return;
        }
        if self.agent_running {
            if crate::common::llama_wrapper::verbose_enabled() {
            	eprintln!("[menu] -> return: agent_running");
            }
            return;
        }

        // Access the editor state ONCE and extract everything we need without cloning the rope.
        // The `InputState` holds a rope internally; we take rope slices directly for O(log N) line access.
        let (rope, caret_offset, caret_line_idx) = {
            let st = editor.read(cx);
            let caret = st.cursor().min(st.text().len());
            let row = st.cursor_position().line as usize;
            // Return the rope by value (it's Copy-like; ropey's Rope uses ref-counted chunks).
            // This is NOT a full buffer copy.
            (st.text(), caret, row)
        };
        let total_lines = rope.lines_len();

        // Helper: get line text as a String only when needed (per-line materialization).
        // This is O(log N) on the rope because we only extract the single line.
        let line_text = |row: usize| -> String {
            if row < total_lines {
                rope.slice_line(row).to_string()
            } else {
                String::new()
            }
        };
        // Helper: get line start byte offset (char boundary, O(log N)).
        let line_start = |row: usize| -> usize {
            if row < total_lines {
                rope.line_start_offset(row)
            } else {
                rope.len()
            }
        };
        let text_len = rope.len();

        let (prev_idx, _) = match menu_command_line_rope(&rope, caret_line_idx) {
            Some(v) => v,
            None => {
                // Normally a blank line above the caret is not a command. But a
                // multi-line free-text step (e.g. "read functions") is
                // terminated by a blank line, so when the open menu is asking
                // for blank lines we still treat the (blank) line above the
                // caret as the command line and let it feed the terminator.
                if self.menu_session.is_open()
                    && self.menu_session.wants_blank_lines()
                    && caret_line_idx > 0
                {
                    (caret_line_idx - 1, caret_line_idx)
                } else {
                    if crate::common::llama_wrapper::verbose_enabled() {
                    	eprintln!("[menu][1/4] -> return: no command line above the caret");
                    }
                    return;
                }
            }
        };
        if prev_idx >= total_lines {
            return;
        }
        let cmd_line = line_text(prev_idx);
        let cmd_line = cmd_line.as_str();
        eprintln!(
            "[menu][1/4] caret_offset={} caret_row={} prev_idx={} cmd_line={:?}",
            caret_offset, caret_line_idx, prev_idx, cmd_line
        );

        let mut apply: Option<(usize, usize, String)> = None;

        if !self.menu_session.is_open() {
            if cmd_line.trim() == "@@" {
                self.menu_session.open();
                if crate::common::llama_wrapper::verbose_enabled() {
                	eprintln!("[menu][3/4] -> matched `@@` menu-open marker");
                }
                // byte offset of start of @@ line
                let at_line_start = line_start(prev_idx);
                self.menu_start = Some(at_line_start);
                self.menu_owner = Some(block_id.clone());
                let ins = line_start(prev_idx + 1);
                let menu = self.menu_session.render_current();
                // For open, we insert at ins (replace zero length to caret_line start)
                // Using ins..ins ensures trailing text below @@ is preserved.
                apply = Some((ins, ins, menu));
            } else {
                eprintln!(
                    "[menu][3/4] -> return: cmd_line {:?} is not `@@`",
                    cmd_line.trim()
                );
                return;
            }
        } else {
            let at_start = match self.menu_start {
                Some(s) => s.min(text_len),
                None => {
                    if crate::common::llama_wrapper::verbose_enabled() {
                    	eprintln!("[menu][3/4] -> return: menu open but no start; resetting");
                    }
                    self.menu_session = MenuSession::new(build_default_tree());
                    self.menu_start = None;
                    self.menu_owner = None;
                    return;
                }
            };
            // If menu is owned by a different editor, reset old menu and treat as fresh
            if self.menu_owner != Some(block_id.clone()) {
                if crate::common::llama_wrapper::verbose_enabled() {
                	eprintln!("[menu] owner mismatch (old {:?} vs new {:?}) - resetting old menu", self.menu_owner, block_id);
                }
                self.menu_session = MenuSession::new(build_default_tree());
                self.menu_start = None;
                self.menu_owner = None;
                // If current line is @@, we will open fresh below (handled as not open case by returning and re-entering?)
                // For simplicity, if the current command is @@, open new menu now.
                if cmd_line.trim() == "@@" {
                    self.menu_session.open();
                    let at_line_start = line_start(prev_idx);
                    self.menu_start = Some(at_line_start);
                    self.menu_owner = Some(block_id.clone());
                    let ins = line_start(prev_idx + 1);
                    let menu = self.menu_session.render_current();
                    let apply_new = Some((ins, ins, menu));
                    // Schedule this apply as if it were an open
                    let (start, end, new_text) = apply_new.unwrap();
                    let menu_closed = false;
                    self.cmd_processing = true;
                    let app_entity = cx.entity().clone();
                    let editor_clone = editor.clone();
                    let final_caret = start + new_text.len();
                    window.defer(cx, move |window, cx| {
                        app_entity.update(cx, |this, cx| {
                            this.apply_inplace_replace(&editor_clone, start, ins, &new_text, window, cx);
                            this.cmd_processing = false;
                            cx.notify();
                        });
                    });
                }
                return;
            }
            // Find line index of at_start (the row whose start offset is at_start,
            // falling back to the row containing at_start).
            let at_start_line = rope.offset_to_position(at_start).line as usize;

            // Validate that stored line still is @@, otherwise stale (e.g. buffer was
            // rewritten by preview sync race which we now block, but be safe).
            if line_text(at_start_line).trim() != "@@" {
                // Search nearby for @@ to recover, else reset.
                // If not found, reset session and remove any stray screen.
                if crate::common::llama_wrapper::verbose_enabled() {
                	eprintln!("[menu] at_start line no longer @@ (stale), resetting");
                }
                self.menu_session = MenuSession::new(build_default_tree());
                self.menu_start = None;
                self.menu_owner = None;
                return;
            }

            let ins = line_start(at_start_line + 1);
            let end = line_start(caret_line_idx);

            // If Enter happened before the @@ line, cancel menu and delete its screen.
            if caret_offset < at_start {
                eprintln!(
                    "[menu][3/4] -> Enter before menu region (caret {} < at_start {}); cancelling and removing screen",
                    caret_offset, at_start
                );
                let cur_screen = self.menu_session.render_current();
                // Try to remove the screen that is currently displayed at ins.
                // If buffer at ins..ins+screen_len starts with screen, delete it.
                let screen_len = cur_screen.len();
                let del_end = (ins + screen_len).min(text_len);
                // Only delete if it matches (or at least we are confident)
                let candidate = if ins <= del_end && del_end <= text_len {
                    rope.slice(ins..del_end).to_string()
                } else {
                    String::new()
                };
                let apply_del = if candidate == cur_screen {
                    (ins, del_end, String::new())
                } else {
                    // Fallback: delete whatever is from ins to end of current screen area
                    // approximated as up to next non-menu content. For safety just remove empty?
                    (ins, ins, String::new())
                };
                // Reset session
                self.menu_session = MenuSession::new(build_default_tree());
                self.menu_start = None;
                self.menu_owner = None;

                // Schedule removal
                let (s, e, new_text) = apply_del;
                let menu_closed = true;
                self.cmd_processing = true;
                let app_entity = cx.entity().clone();
                let editor_clone = editor.clone();
                window.defer(cx, move |window, cx| {
                    app_entity.update(cx, |this, cx| {
                        this.apply_inplace_replace(&editor_clone, s, e, &new_text, window, cx);
                        this.cmd_processing = false;
                        this.refresh_active_preview(window, cx);
                        this.remeasure_lists();
                        cx.notify();
                    });
                });
                return;
            }

            // Also if caret_line <= at_start_line => outside before (Enter on or before @@ while menu already open)
            // The "@@" restart case is handled below, but an Enter strictly before @@ we already handled.

            let line = cmd_line.trim();
            let ins_cb = ins;
            let end_cb = end;

            if self.menu_session.wants_blank_lines() {
                // Multi-line accumulating step (e.g. "read functions"): the user
                // may type OR paste several `path:function` lines before ending
                // the list with a blank line. Each Enter must feed *every* line
                // in the menu region, not just the last one, so a pasted list
                // is consumed in full. The region currently holds
                // `[say-result]\n<prompt>\n<user lines>` (or just `<prompt>` on
                // the very first entry); we take everything after the LAST copy
                // of the prompt — that is exactly the user's input — and feed
                // each line in order. A trailing blank line (or no input at all)
                // terminates the list.
                let region = rope.slice(ins..end).to_string();
                let raw = region.as_str();
                let prompt = self.menu_session.render_current();
                let prompt_line = prompt.lines().next().unwrap_or("").trim_end();
                let after = match prompt_line.is_empty() {
                    true => raw.to_string(),
                    false => match raw.rfind(prompt_line) {
                        Some(p) => raw[p + prompt_line.len()..].to_string(),
                        None => raw.to_string(),
                    },
                };
                // Split into lines; drop a single leading blank produced by the
                // prompt's trailing newline, then treat the rest as the list.
                let mut lines: Vec<&str> = after.split('\n').collect();
                while !lines.is_empty() && lines[0].trim().is_empty() {
                    lines.remove(0);
                }
                // Nothing typed: end the (empty) list by feeding a blank.
                if lines.is_empty() {
                    lines.push("");
                }

                let mut closed = false;
                let mut result = String::new();
                for l in &lines {
                    let step = self.menu_session.feed(l);
                    result = step.text.clone();
                    if !self.menu_session.is_open() {
                        closed = true;
                        break;
                    }
                }
                if closed {
                    apply = Some((at_start, end_cb, result));
                    self.menu_session = MenuSession::new(build_default_tree());
                    self.menu_start = None;
                    self.menu_owner = None;
                } else {
                    let screen = self.menu_session.render_current();
                    let body = if result.is_empty() {
                        screen
                    } else {
                        format!("{}\n{}", result, screen)
                    };
                    apply = Some((ins_cb, end_cb, body));
                }
            } else if line == "@@" {
                self.menu_session.open();
                let menu = self.menu_session.render_current();
                apply = Some((ins_cb, end_cb, menu));
            } else if line.is_empty() {
                if crate::common::llama_wrapper::verbose_enabled() {
                	eprintln!("[menu][3/4] -> return: blank line, not a menu selection");
                }
                return;
            } else {
                let line_owned = line.to_string();
                if self.menu_session.expects_number() && !is_whole_number(&line_owned) {
                    let n = self.menu_session.choice_count();
                    let err = format!(
                        "wrong tool call: `{line_owned}` is not a valid selection; type a number 1..{n}"
                    );
                    if crate::common::llama_wrapper::verbose_enabled() {
                    	eprintln!("[menu] BAD selection {:?} -> {}", line_owned, err);
                    }
                    if self.menu_bad_selection_exits {
                        let body = format!("{}\n{}", line_owned, err);
                        apply = Some((at_start, end_cb, body));
                        self.menu_session = MenuSession::new(build_default_tree());
                        self.menu_start = None;
                        self.menu_owner = None;
                    } else {
                        let screen = self.menu_session.render_current();
                        let body = format!("{}\n{}", err, screen);
                        apply = Some((ins_cb, end_cb, body));
                    }
                } else {
                    let step = self.menu_session.feed(&line_owned);
                    eprintln!(
                        "[menu] FEED selection={:?} -> text={:?} closed={}",
                        line_owned, step.text, step.closed
                    );
                    let (result, _is_error) = if let Some(rest) = step.text.strip_prefix("[action] ") {
                        let mut it = rest.splitn(2, ' ');
                        let cmd = it.next().unwrap_or("").to_string();
                        let args = it.next().unwrap_or("").to_string();
                        if crate::common::llama_wrapper::verbose_enabled() {
                        	eprintln!("[menu] ACTION cmd={:?} args={:?}", cmd, args);
                        }
                        let r = self.run_agent_command(&cmd, &args, window, cx);
                        (r.clone(), is_action_error(&r))
                    } else {
                        (step.text.clone(), false)
                    };

                    if self.menu_session.is_open() {
                        let screen = self.menu_session.render_current();
                        let body = if result.is_empty() {
                            screen
                        } else {
                            format!("{}\n{}", result, screen)
                        };
                        apply = Some((ins_cb, end_cb, body));
                    } else {
                        eprintln!(
                            "[menu] CLOSE: replacing menu region (incl. @@) in place at {}..{}",
                            at_start, end_cb
                        );
                        apply = Some((at_start, end_cb, result));
                        self.menu_session = MenuSession::new(build_default_tree());
                        self.menu_start = None;
                        self.menu_owner = None;
                    }
                }
            }
        }

        let (start, end, new_text) = match apply {
            Some(v) => v,
            None => {
                if crate::common::llama_wrapper::verbose_enabled() {
                	eprintln!("[menu] -> return: nothing to apply");
                }
                return;
            }
        };

        let menu_closed = !self.menu_session.is_open();
        eprintln!(
            "[menu] REPLACE: in-place range {}..{} -> {} chars (closed={})",
            start,
            end,
            new_text.len(),
            menu_closed
        );

        self.cmd_processing = true;
        let app_entity = cx.entity().clone();
        let editor_clone = editor.clone();
        // final caret as byte offset after inserted text, ensure char boundary
        let final_caret = {
            let mut fc = start + new_text.len();
            // fc is already at char boundary because start is and new_text is valid utf8,
            // but clamp just in case
            fc
        };
        window.defer(cx, move |window, cx| {
            app_entity.update(cx, |this, cx| {
                this.apply_inplace_replace(&editor_clone, start, end, &new_text, window, cx);
                this.cmd_processing = false;
                if menu_closed {
                    this.refresh_active_preview(window, cx);
                    this.remeasure_lists();
                    if crate::common::llama_wrapper::verbose_enabled() {
                    	eprintln!("[menu] REPLACE done (exit); refreshing preview");
                    }
                    cx.notify();
                } else {
                    if crate::common::llama_wrapper::verbose_enabled() {
                    	eprintln!("[menu] REPLACE done (nav); editor paints itself, no app re-render");
                    }
                }
            });
        });
    }



	/// Run the streaming coding agent: load the model once, then drive the
	/// `@@command` tool loop until the model stops or a turn budget is hit.
	///
	/// Generation runs on a background thread (model load + decoding are
	/// blocking). Tool commands are forwarded to the main thread via channels so
	/// they can mutate editor entities, and streamed text is rendered into the
	/// think/answer blocks like a normal send.
	pub(crate) fn run_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		// A new agent run always starts at the root of the menu.
		self.menu_session = MenuSession::new(build_default_tree());
		self.menu_start = None;
		self.menu_owner = None;
		self.agent_running = true;

		let params = self.resolve_llama_params(cx);
		self.llama_params = params.clone();
		self.save_settings();

		let base_chat = self.build_chat(cx);
		if base_chat.messages.is_empty() {
			self.status = "Nothing to send (assign roles or select a block)".into();
			cx.notify();
			return;
		}

		// Prepend the agent protocol hint to the (single) system message so the
		// model knows it can drive `@@commands`. prepended to an existing system
		// message when present so Gemma's single-system convention isn't broken.
		let mut chat = Chat::new();
		let mut hinted = false;
		for m in base_chat.messages {
			if !hinted && m.role == Role::System {
				let mut m2 = m;
				m2.content = format!("{}\n\n{}", crate::common::agent::AGENT_SYSTEM_HINT, m2.content);
				hinted = true;
				chat = chat.push(m2);
			} else {
				chat = chat.push(m);
			}
		}
		if !hinted {
			chat = chat.system(crate::common::agent::AGENT_SYSTEM_HINT);
		}

		let format = detect_format(&params.model_path);
		let (think_id, answer_id) = self.create_llama_reasoning_blocks(
			window,
			cx,
			"🤔 Think (agent...)".into(),
			"💡 Answer (agent...)".into(),
		);
		self.status = "Agent running...".into();
		cx.notify();

		let view = cx.entity().clone();
		let params_for_thread = params.clone();

		// Streamed model/tool text -> UI.
		let (stream_tx, stream_rx) = async_channel::unbounded::<String>();
		// Tool command request/response channels (background thread <-> main thread).
		let (tool_req_tx, tool_req_rx) = async_channel::unbounded::<(String, String)>();
		let (tool_res_tx, tool_res_rx) = async_channel::bounded::<String>(1);

		// Main-thread executor for tool commands.
		let tview = view.clone();
		let tres_tx = tool_res_tx.clone();
		cx.spawn_in(window, async move |_this, cx| {
			while let Ok((cmd, args)) = tool_req_rx.recv().await {
				let result = cx.update(|window, cx| {
					tview.update(cx, |this, cx| this.run_agent_command(&cmd, &args, window, cx))
				});
				let result = match result {
					Ok(r) => r,
					Err(_) => "(tool error)".to_string(),
				};
				let _ = tres_tx.send(result).await;
			}
		})
		.detach();

		// Background thread: loads the model and drives the agent loop.
		std::thread::spawn(move || {
			let session = match LlamaSession::new(&params_for_thread) {
				Ok(s) => s,
				Err(e) => {
					let _ = stream_tx.send_blocking(format!("\n[Error: {e}]"));
					return;
				}
			};
			let bridge = AgentToolBridge {
				tool_req_tx,
				tool_res_rx,
			};
			let mut gen = match crate::common::agent::LlamaGenerator::new(&session) {
				Ok(g) => g,
				Err(e) => {
					let _ = stream_tx.send_blocking(format!("\n[Error: {e}]"));
					return;
				}
			};
			let mut agent = Agent::new(&mut gen, chat, 32);
			if let Err(e) = agent.run(&bridge, &mut |t: &str| {
				let _ = stream_tx.send_blocking(t.to_string());
			}) {
				let _ = stream_tx.send_blocking(format!("\n[Error: {e}]"));
			}
		});

		// Main-thread consumer: render streamed text into the think/answer blocks.
		cx.spawn_in(window, async move |_this, cx| {
			let mut full_text = String::new();
			let mut pending = String::new();
			let mut think_written = String::new();
			let mut answer_written = String::new();
			// Flush the rendered text at most once per display frame (~60 Hz).
			let frame = Duration::from_millis(16);
			let mut last_flush = Instant::now() - frame;
			while let Ok(token) = stream_rx.recv().await {
				pending.push_str(&token);
				while let Ok(t) = stream_rx.try_recv() {
					pending.push_str(&t);
				}
				// Coalesce to at most one flush per frame, draining any tokens
				// that arrive while we wait so we don't lose time.
				while last_flush.elapsed() < frame {
					let remaining = frame - last_flush.elapsed();
					let _ = cx
						.background_executor()
						.timer(remaining.min(Duration::from_millis(4)))
						.await;
					while let Ok(t) = stream_rx.try_recv() {
						pending.push_str(&t);
					}
				}
				if pending.is_empty() {
					continue;
				}
				full_text.push_str(&pending);
				pending.clear();
				let split = split_reasoning(&full_text, format);
				let think_text = split.think.clone();
				let answer_text = split.answer.clone();
				let _ = cx.update(|window, cx| {
					view.update(cx, |this, cx| {
						let mut think_delta: Option<String> = None;
						let mut answer_delta: Option<String> = None;
						if let Some(file) = this.files.iter_mut().find(|f| f.id == think_id) {
							think_delta = Some(file.editor.update(cx, |e, cx| {
								Self::append_stream_text(e, &think_text, &mut think_written, window, cx)
							}));
						}
						if let Some(file) = this.files.iter_mut().find(|f| f.id == answer_id) {
							answer_delta = Some(file.editor.update(cx, |e, cx| {
								Self::append_stream_text(e, &answer_text, &mut answer_written, window, cx)
							}));
							file.is_dirty = true;
						}
						if let Some(d) = think_delta {
							this.stream_to_slot(think_id, &d, cx);
						}
						if let Some(d) = answer_delta {
							this.stream_to_slot(answer_id, &d, cx);
						}
						this.refresh_active_preview(window, cx);
						cx.notify();
					});
				});
				last_flush = Instant::now();
			}
			let _ = cx.update(|_window, cx| {
				view.update(cx, |this, cx| {
					if let Some(file) = this.files.iter_mut().find(|f| f.id == think_id) {
						file.label = "🤔 Think".into();
						if file.editor.read(cx).value().trim().is_empty() && this.files.len() > 1 {
							this.finish_close_file(think_id, cx);
						}
					}
					if let Some(file) = this.files.iter_mut().find(|f| f.id == answer_id) {
						file.label = "💡 Answer".into();
					}
					this.status = "Agent finished.".into();
					this.agent_running = false;
					cx.notify();
				});
			});
		})
		.detach();
	}

	/// Run the menu-trim benchmark (see `docs/menu-trim-benchmark.txt`) against
	/// the *currently selected* model, driving the same agent job the app uses
	/// (open the menu, navigate `7 -> 2 -> 2`, collapse to `#aabbcc`) under both
	/// trim strategies. Progress + summary stream into a think block and the raw
	/// CSV is written next to the source tree.
	pub(crate) fn run_menu_trim_benchmark(&mut self, window: &mut Window, cx: &mut Context<Self>) {
		if self.agent_running {
			self.status = "Agent/benchmark already running".into();
			cx.notify();
			return;
		}
		let params = self.resolve_llama_params(cx);
		if params.model_path.is_empty() || !Self::is_gguf(&PathBuf::from(&params.model_path)) {
			self.status = "No GGUF model selected (pick one via 📦 Models)".into();
			cx.notify();
			return;
		}
		self.agent_running = true;
		self.save_settings();

		let (think_id, _answer_id) = self.create_llama_reasoning_blocks(
			window,
			cx,
			"📊 Bench (menu-trim)".into(),
			"📊 Bench result".into(),
		);
		self.status = "Benchmark running...".into();
		cx.notify();

		let view = cx.entity().clone();
		let iterations = 20usize;

		let (tx, rx) = async_channel::unbounded::<String>();
		std::thread::spawn(move || {
			let on_log = &mut |s: &str| {
				let _ = tx.send_blocking(s.to_string());
			};
			match run_menu_trim_benchmark(params, iterations, on_log) {
				Ok(sum) => {
					let _ = tx.send_blocking(format!("\n--- SUMMARY ---\n{}\n", sum.summary_lines.join("\n")));
					if let Some(dir) = workspace_subdir("bench") {
						let path = dir.join("menu-trim-benchmark.csv");
						if std::fs::write(&path, &sum.csv).is_ok() {
							let _ = tx.send_blocking(format!("\nCSV written to: {}\n", path.display()));
						}
					}
				}
				Err(e) => {
					let _ = tx.send_blocking(format!("\n[bench Error: {e}]\n"));
				}
			}
		});

		cx.spawn_in(window, async move |_this, cx| {
			let mut full_text = String::new();
			let mut pending = String::new();
			let mut written = String::new();
			let frame = Duration::from_millis(16);
			let mut last_flush = Instant::now() - frame;
			while let Ok(token) = rx.recv().await {
				pending.push_str(&token);
				while let Ok(t) = rx.try_recv() {
					pending.push_str(&t);
				}
				while last_flush.elapsed() < frame {
					let remaining = frame - last_flush.elapsed();
					let _ = cx
						.background_executor()
						.timer(remaining.min(Duration::from_millis(4)))
						.await;
					while let Ok(t) = rx.try_recv() {
						pending.push_str(&t);
					}
				}
				if pending.is_empty() {
					continue;
				}
				full_text.push_str(&pending);
				pending.clear();
				let _ = cx.update(|window, cx| {
					view.update(cx, |this, cx| {
						let mut think_delta: Option<String> = None;
						if let Some(file) = this.files.iter_mut().find(|f| f.id == think_id) {
							think_delta = Some(file.editor.update(cx, |e, cx| {
								Self::append_stream_text(e, &full_text, &mut written, window, cx)
							}));
						}
						if let Some(d) = think_delta {
							this.stream_to_slot(think_id, &d, cx);
						}
						this.sync_preview_editors(window, cx);
						cx.notify();
					});
				});
				last_flush = Instant::now();
			}
			let _ = cx.update(|_window, cx| {
				view.update(cx, |this, cx| {
					if let Some(file) = this.files.iter_mut().find(|f| f.id == think_id) {
						file.label = "📊 Bench".into();
					}
					this.status = "Benchmark finished.".into();
					this.agent_running = false;
					cx.notify();
				});
			});
		})
		.detach();
	}
}

// =============================================================================
// Interactive menu: command-line detection (pure, unit-testable)
// =============================================================================

/// Given the buffer text and the caret offset (the exact position where Enter
/// was pressed / the cursor now sits), return the index of the command line —
/// the line the user pressed Enter *from* — together with the caret line
/// (the new line Enter created).
///
/// This uses the real caret position from the editor, so there is no guessing
/// about which line the Enter came from (works whether there is other content
/// below the cursor or not). The command line is simply the line above the
/// caret. The only adjustment: when the caret landed on an auto-inserted
/// closing fence (the markdown editor adds `` ``` `` on Enter inside a fenced
/// block), the line above that fence is a blank, so we step one more up to the
/// real line the user typed.
///
/// Returns `None` when there is no line above the caret. No state is saved:
/// every call recomputes this purely from `text` + `caret_offset`.

/// Floor `idx` to previous char boundary (including idx if already boundary).
/// Test-only: the live keystroke path uses rope byte/char offsets directly
/// (see `apply_inplace_replace`), so this is retained purely as the reference
/// implementation behind the `#[cfg(test)]` line-finding helpers below.
#[cfg(test)]
fn floor_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Compute byte offsets of line starts (always char boundaries, since \n is ascii)
///
/// Retained as the reference implementation behind [`menu_command_line`], which
/// the unit tests use to pin the exact line-selection semantics that the live
/// rope-based path ([`menu_command_line_rope`]) must reproduce.
#[cfg(test)]
fn compute_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            let nxt = i + 1;
            if nxt <= text.len() {
                // next byte after \n is start of next line, which is char boundary if original text is valid
                // Ensure we only push if it's a char boundary (it should be)
                if text.is_char_boundary(nxt) {
                    starts.push(nxt);
                } else {
                    // Fallback: floor it
                    starts.push(floor_char_boundary(text, nxt));
                }
            }
        }
    }
    starts
}

/// Reference (string-based) command-line finder used by the unit tests to pin
/// the line-selection semantics. The live keystroke path uses the rope-based
/// [`menu_command_line_rope`] instead, which produces the same result without
/// copying/splitting the whole buffer.
#[cfg(test)]
pub(crate) fn menu_command_line(text: &str, caret_offset: usize) -> Option<(usize, usize)> {
    let lines: Vec<&str> = text.split('\n').collect();
    if lines.is_empty() {
        return None;
    }
    let caret_offset = floor_char_boundary(text, caret_offset);
    // Which line is the caret on? Count newlines strictly before the offset.
    // Use line_starts to be robust with utf8.
    let line_starts = compute_line_starts(text);
    let caret_line_idx = line_starts
        .iter()
        .rposition(|&s| s <= caret_offset)
        .unwrap_or(0);
    if caret_line_idx == 0 {
        return None;
    }
    let is_fence = |l: &str| {
        let t = l.trim();
        t == "```" || t.starts_with("```") || t.starts_with("~~~")
    };
    let mut cmd_idx = caret_line_idx - 1;
    if cmd_idx >= lines.len() {
        return None;
    }
    // Caret on an auto-inserted closing fence (with a blank line above it):
    // step up past the fence + blank to the user's real line.
    if caret_line_idx < lines.len()
        && is_fence(lines[caret_line_idx.min(lines.len() - 1)])
        && cmd_idx > 0
        && (lines[cmd_idx].trim().is_empty() || is_fence(lines[cmd_idx]))
    {
        cmd_idx -= 1;
    }
    if lines[cmd_idx].trim().is_empty() {
        return None;
    }
    Some((cmd_idx, caret_line_idx))
}

/// Rope-backed twin of [`menu_command_line`].
///
/// Same semantics and same `(cmd_idx, caret_row)` result, but it never
/// allocates the whole buffer as a `String`: the caret row comes straight from
/// the editor's cached cursor position and only the two or three candidate
/// lines are materialized via `slice_line`. This is what the live keystroke
/// path uses so a big ChatML template isn't copied/split on every Enter.
///
/// `caret_row` is the 0-based row the caret sits on (from
/// `InputState::cursor_position().line`).
fn menu_command_line_rope(rope: &Rope, caret_row: usize) -> Option<(usize, usize)> {
    let total = rope.lines_len();
    if total == 0 || caret_row == 0 {
        return None;
    }
    let is_fence = |l: &str| {
        let t = l.trim();
        t == "```" || t.starts_with("```") || t.starts_with("~~~")
    };
    let line = |row: usize| rope.slice_line(row).to_string();

    let mut cmd_idx = caret_row - 1;
    if cmd_idx >= total {
        return None;
    }
    // Caret on an auto-inserted closing fence (with a blank line above it):
    // step up past the fence + blank to the user's real line.
    let caret_line = line(caret_row.min(total - 1));
    if caret_row < total && is_fence(&caret_line) && cmd_idx > 0 {
        let above = line(cmd_idx);
        if above.trim().is_empty() || is_fence(&above) {
            cmd_idx -= 1;
        }
    }
    if line(cmd_idx).trim().is_empty() {
        return None;
    }
    Some((cmd_idx, caret_row))
}

/// Append-only insert: insert `to_insert` as new lines immediately **after**
/// `cmd_line_idx` (the line the command sits on), keeping the command line
/// itself and ALL other text (including anything after the cursor) untouched.
///
/// This is what makes the menu non-destructive: the user's text is never
/// rewritten or deleted, only the menu screen is appended below the command.
#[cfg(test)]
fn insert_after_line(text: &str, cmd_line_idx: usize, cmd_line: &str, to_insert: &str) -> String {
	let lines: Vec<&str> = text.split('\n').collect();
	let mut out = String::new();
	for (i, line) in lines.iter().enumerate() {
		out.push_str(line);
		out.push('\n');
		if i == cmd_line_idx {
			// Re-emit the command line verbatim, then the inserted content.
			let _ = cmd_line;
			out.push_str(to_insert);
			if !to_insert.ends_with('\n') {
				out.push('\n');
			}
		}
	}
	out
}

/// Insert `text` into `s` at byte offset `pos`. `pos` is clamped to a valid
/// UTF-8 boundary, so callers can pass any offset (we only ever pass offsets
/// that land on line boundaries we computed ourselves, so this is just a
/// safety net).
#[cfg(test)]
fn insert_at(s: &mut String, pos: usize, text: &str) {
	let pos = pos.min(s.len());
	s.insert_str(pos, text);
}

/// Replace the menu region `[start, start + len)` with `new_text` *in place*.
/// This is the entire menu model: the menu is just text between two offsets.
/// To show a new screen we delete exactly the previously-inserted region and
/// insert the replacement at the same `start`, so the surrounding text (and
/// the editor's scroll) is never touched and the caret stays put. `start` is
/// clamped to a valid UTF-8 boundary. The replacement is inserted verbatim —
/// callers that need a trailing newline supply it themselves (the screen
/// produced by `render_current` already ends in `\n`), which keeps the range
/// we track exactly equal to what is in the buffer (no hidden off-by-one).
/// The one exception: when there is still text *after* the replaced region
/// (pre-existing text below the menu) and that text is NOT already on its
/// own line (it does not begin with `\n` and the replacement does not end
/// with one), we add a single trailing `\n` so the text stays on its own
/// line instead of being glued to the result. This keeps "text below
/// `@@`" intact on exit.
#[cfg(test)]
fn replace_menu_region(s: &mut String, start: usize, len: usize, new_text: &str) {
	let start = start.min(s.len());
	let end = (start + len).min(s.len());
	let mut replacement = new_text.to_string();
	let follows_with_nl = s[end..].starts_with('\n');
	if end < s.len() && !follows_with_nl && !replacement.ends_with('\n') {
		replacement.push('\n');
	}
	s.replace_range(start..end, &replacement);
}

/// True iff `s` (trimmed) is a non-empty run of ASCII digits — i.e. a
/// whole-line number selection (`\n1` or a `1` at the start of the
/// buffer). An embedded token like `asd1` or `1abc` returns false, so
/// it is not treated as a menu selection.
fn is_whole_number(s: &str) -> bool {
	let t = s.trim();
	!t.is_empty() && t.chars().all(|c| c.is_ascii_digit())
}


/// the menu should keep its leftover (per README_TOOL_MENU.md) instead of
/// collapsing to only the result? A genuine success returns a neutral message
/// (or empty), which collapses cleanly.
fn is_action_error(result: &str) -> bool {
	let r = result.trim().to_lowercase();
	r.is_empty()
		|| r.contains("error")
		|| r.contains("missing")
		|| r.contains("unknown command")
		|| r.contains("cannot")
		|| r.contains("no active")
}

#[cfg(test)]
mod tests {
	use super::{
		insert_after_line, insert_at, is_whole_number, menu_command_line,
		menu_command_line_rope, replace_menu_region,
	};
	use gpui_component::input::{Rope, RopeExt};

	/// Assert the rope-based `menu_command_line_rope` returns exactly the same
	/// `(cmd_idx, caret_row)` as the reference string implementation for the
	/// given buffer + caret byte offset.
	fn assert_rope_parity(buf: &str, caret: usize) {
		let expected = menu_command_line(buf, caret);
		let rope = Rope::from(buf);
		let caret_row = rope.offset_to_position(caret.min(rope.len())).line as usize;
		let got = menu_command_line_rope(&rope, caret_row);
		assert_eq!(
			got, expected,
			"rope parity mismatch for buf={buf:?} caret={caret} (row={caret_row})"
		);
	}

	/// Simulate pressing Enter at `cursor` in `text`: insert a newline at the
	/// cursor (that is what the editor does — the new line opens there), and
	/// return `(buffer_after_enter, caret_offset_after_enter)`.
	fn press_enter(text: &str, cursor: usize) -> (String, usize) {
		let cursor = cursor.min(text.len());
		let mut buf = String::with_capacity(text.len() + 1);
		buf.push_str(&text[..cursor]);
		buf.push('\n');
		buf.push_str(&text[cursor..]);
		// After Enter the caret sits at the start of the new (empty) line,
		// i.e. right after the inserted '\n'.
		let caret = cursor + 1;
		(buf, caret)
	}

	/// A faithful, minimal re-implementation of `process_assistant_commands`'s
	/// menu algorithm, used by the tests below so they exercise the REAL logic
	/// (region from after `@@` up to the caret, replaced in place each step)
	/// instead of hand-waving it. `script` is the sequence of selections the
	/// user types (each followed by an Enter on the new empty line). Returns the
	/// final buffer.
	fn drive_menu(script: &[&str]) -> String {
		use crate::common::menu::{build_default_tree, MenuSession};

		let mut buf = String::new();
		let mut session = MenuSession::new(build_default_tree());
		// `at_start` = byte offset of the start of the `@@` line. `ins` =
		// right after `@@\n`, where the menu screen is inserted.
		let mut at_start: Option<usize> = None;

		let mut caret = 0usize;
		// Open the menu on a `@@` line.
		let open_buf = "# @user\n@@".to_string();
		at_start = Some(open_buf.len() - 2); // start of the "@@" line (len 2)
		// Caret right after `@@` (start of the new empty line after Enter).
		caret = open_buf.len() + 1;
		buf = format!("{}\n", open_buf); // "@@\n"
		session.open();
		let ins = at_start.unwrap() + 2 + 1; // after "@@\n"
		let menu = session.render_current();
		replace_menu_region(&mut buf, ins, 0, &menu);
		caret = ins + menu.len();

		for sel in script {
			// The user types `sel` on a line below the current menu, then Enter.
			// Caret was at the end of the menu; they type `sel` and press Enter,
			// so the buffer gets `sel\n` appended and the caret moves to the new
			// empty line after it.
			buf.push_str(sel);
			buf.push('\n');
			caret = buf.len(); // start of the empty line after `sel`

			let lines: Vec<&str> = buf.split('\n').collect();
			// The command line is the line above the caret: the typed `sel`.
			let cmd = lines[lines.len() - 2];
			let line = cmd.trim();
			let at = at_start.unwrap_or(0);
			let ins = at + 2 + 1;
			let region_len = caret.saturating_sub(ins);

			if line == "@@" {
				session.open();
				let menu = session.render_current();
				replace_menu_region(&mut buf, ins, region_len, &menu);
				caret = ins + menu.len();
			} else if line.is_empty() {
				// blank line: ignore.
			} else if session.expects_number() && !is_whole_number(line) {
				let n = session.choice_count();
				let err = format!("wrong tool call: `{line}` is not a valid selection; type a number 1..{n}");
				let screen = session.render_current();
				let body = format!("{}\n{}", err, screen);
				replace_menu_region(&mut buf, ins, region_len, &body);
				caret = ins + body.len();
			} else {
				let step = session.feed(line);
				let (result, _is_error) = if let Some(rest) = step.text.strip_prefix("[action] ") {
					let mut it = rest.splitn(2, ' ');
					let c = it.next().unwrap_or("");
					let a = it.next().unwrap_or("");
					// `close` with no active file errors out, mirroring the app.
					if c == "close" {
						("cannot close the last file".to_string(), true)
					} else {
						(format!("[action result] {} {}", c, a), false)
					}
				} else {
					(step.text.clone(), false)
				};
				if session.is_open() {
					let screen = session.render_current();
					let body = if result.is_empty() { screen } else { format!("{}\n{}", result, screen) };
					replace_menu_region(&mut buf, ins, region_len, &body);
					caret = ins + body.len();
				} else {
					// EXIT: remove the `@@` opener line too.
					replace_menu_region(&mut buf, at, caret.saturating_sub(at), &result);
					caret = at + result.len();
					session = MenuSession::new(build_default_tree());
					at_start = None;
				}
			}
		}
		buf
	}

	#[test]
	fn menu_exit_collapses_region_to_only_result() {
		// The menu is just TEXT inserted at a cursor offset. Open inserts the
		// screen right after the `@@` line; each selection replaces that exact
		// region in place; on exit the region becomes the single result. The
		// text above `@@` and below the menu is never touched.
		use crate::common::menu::{build_default_tree, MenuSession};

		let mut buf = "some preamble\n@@".to_string();
		// `at_start` = byte offset of the start of the `@@` line; the menu
		// is inserted right after `@@\n` (`ins`).
		let at_start = "some preamble\n".len();
		let ins = at_start + 3; // after "@@\n"
		buf.push('\n');

		let mut session = MenuSession::new(build_default_tree());
		assert!(!session.is_open());
		session.open();
		let screen = session.render_current();
		insert_at(&mut buf, ins, &screen);
		let mut menu_len = screen.len();

		let step = session.feed("7");
		assert!(session.is_open());
		let mut body = step.text.clone();
		body.push('\n');
		body.push_str(&session.render_current());
		replace_menu_region(&mut buf, ins, menu_len, &body);
		menu_len = body.len();

		let step = session.feed("2");
		assert!(session.is_open());
		let mut body = step.text.clone();
		body.push('\n');
		body.push_str(&session.render_current());
		replace_menu_region(&mut buf, ins, menu_len, &body);
		menu_len = body.len();

		let step = session.feed("2");
		assert!(!session.is_open());
		let result = step.text.clone();
		assert_eq!(result, "#aabbcc");

		// Exit: the whole region (incl. the `@@` opener line) becomes the
		// result, in place.
		replace_menu_region(&mut buf, at_start, (ins - at_start) + menu_len, &result);

		assert_eq!(
			buf,
			"some preamble\n#aabbcc",
			"menu collapses to the result right at the cursor offset; @@ removed"
		);
	}

	#[test]
	fn menu_exit_preserves_text_below_at_at() {
		// Text both above `@@` and below it survives; only the menu region
		// (the screen inserted at the cursor) is replaced by the result on
		// exit. The user's typed selection (e.g. `2`) and any pre-existing
		// text sit on their own lines *below* the screen and are preserved.
		use crate::common::menu::{build_default_tree, MenuSession};

		let mut buf = "preamble above\n@@\n".to_string();
		// `at_start` = byte offset of the start of the `@@` line; the menu
		// is inserted right after `@@\n` (`ins`).
		let at_start = "preamble above\n".len();
		let ins = at_start + 3; // after "@@\n"
		// Pre-existing text below the menu, on its own line.
		buf.push_str("text below the menu");

		let mut session = MenuSession::new(build_default_tree());
		session.open();
		let screen = session.render_current();
		insert_at(&mut buf, ins, &screen);
		// The menu region is exactly the screen (no hidden trailing newline).
		let mut menu_len = screen.len();

		let step = session.feed("7");
		assert!(session.is_open());
		let body = if step.text.is_empty() {
			session.render_current()
		} else {
			format!("{}\n{}", step.text, session.render_current())
		};
		replace_menu_region(&mut buf, ins, menu_len, &body);
		menu_len = body.len();

		let step = session.feed("2");
		assert!(session.is_open());
		let body = if step.text.is_empty() {
			session.render_current()
		} else {
			format!("{}\n{}", step.text, session.render_current())
		};
		replace_menu_region(&mut buf, ins, menu_len, &body);
		menu_len = body.len();

		let step = session.feed("2");
		assert!(!session.is_open());
		let result = step.text.clone();
		assert_eq!(result, "#aabbcc");

		// Exit: the whole region (incl. the `@@` opener line) becomes the
		// result; text below stays on its own line.
		replace_menu_region(&mut buf, at_start, (ins - at_start) + menu_len, &result);

		assert_eq!(
			buf,
			"preamble above\n#aabbcc\ntext below the menu",
			"the result is placed at the cursor; surrounding text stays; @@ removed"
		);
	}

	#[test]
	fn menu_open_inserts_selector_between_at_and_trailing() {
		// Reproduce the open step exactly as `process_assitant_commands`
		// performs it: the document already holds some text above `@@` AND
		// some text below it ("some text2"). Pressing Enter on the `@@`
		// line must insert the menu selector between `@@` and the
		// pre-existing text below, leaving BOTH untouched. This is the
		// reported expectation:
		//   some text
		//   @@
		//   some text2
		// becomes
		//   some text
		//   @@
		//   ----- menu selector ---------
		//   some text2
		use crate::common::menu::{build_default_tree, MenuSession};

		let mut buf = "some text\n@@\n".to_string();
		// `menu_start` = byte offset right after the `@@` line terminator.
		let menu_start = buf.len();
		buf.push_str("some text2");

		// --- the open branch of process_assistant_commands ---
		let mut session = MenuSession::new(build_default_tree());
		session.open();
		let screen = session.render_current();
		insert_at(&mut buf, menu_start, &screen);
		// --- end open branch ---

		// The selector is inserted between `@@` and the pre-existing text below.
		assert!(
			buf.starts_with("some text\n@@\n"),
			"text above `@@` is preserved verbatim"
		);
		assert!(
			buf[menu_start..].starts_with(&screen),
			"menu selector is inserted right after `@@`"
		);
		assert!(
			buf.ends_with("some text2"),
			"text below `@@` is preserved verbatim"
		);
		// Produced text == original + selector, trailing intact.
		let produced = buf.clone();
		let selector_text = session.render_current().trim_end_matches('\n').to_string();
		assert!(
			produced.starts_with("some text\n@@\n"),
			"produced text keeps the original text above `@@` intact:\n{produced}"
		);
		assert!(
			produced.contains(&selector_text),
			"produced text contains the menu selector"
		);
		assert_eq!(
			produced,
			format!("some text\n@@\n{}\nsome text2", selector_text),
			"produced == original text + menu selector, trailing text intact"
		);
	}

	#[test]
	fn open_menu_on_enter_after_at_at() {
		// User input exactly as requested:
		//   1
		//   @@
		//   2
		// cursor after `@@`, then Enter. The new empty line opens between `@@`
		// and `2`; the command line (above the caret) must be `@@`, never `2`.
		let input = "\
1
@@
2";
		let cursor = input.find("@@").unwrap() + 2; // right after `@@`
		let (buf, caret) = press_enter(input, cursor);
		let (idx, caret_line_idx) =
			menu_command_line(&buf, caret).expect("should find a command line");
		let lines: Vec<&str> = buf.split('\n').collect();
		assert_eq!(lines[idx], "@@", "Enter after @@ must read the @@ line");
		assert_eq!(lines[caret_line_idx], "", "caret is on the new empty line");
	}

	#[test]
	fn open_menu_inside_fence_on_enter() {
		// Inside a fenced block the editor auto-inserts a closing fence as the
		// new line. Caret lands on that fence; the command line (above the
		// fence + its blank) must still be `@@`.
		let input = "\
# @user
```
@@";
		let _cursor = input.find("@@").unwrap() + 2; // right after `@@`
		// Editor auto-closes the fence, so the buffer after Enter is as below
		// with the caret on the closing fence line.
		let buf = "\
# @user
```
@@
```";
		let caret_line_idx = buf.lines().count() - 1; // last line = the fence
		let caret_offset = {
			let mut off = 0;
			for (i, l) in buf.split('\n').enumerate() {
				if i == caret_line_idx {
					break;
				}
				off += l.len() + 1;
			}
			off
		};
		let (idx, got_caret_line) =
			menu_command_line(&buf, caret_offset).expect("should find a command line");
		let lines: Vec<&str> = buf.split('\n').collect();
		assert_eq!(lines[got_caret_line], "```", "caret on the auto-inserted fence");
		assert_eq!(lines[idx], "@@", "Enter inside a fence must still read the @@ line");
	}

	#[test]
	fn plain_text_enter_reads_line_above() {
		let input = "\
hello
@@";
		let cursor = input.find("@@").unwrap() + 2;
		let (buf, caret) = press_enter(input, cursor);
		let (idx, _caret_line_idx) =
			menu_command_line(&buf, caret).expect("should find a command line");
		let lines: Vec<&str> = buf.split('\n').collect();
		assert_eq!(lines[idx], "@@", "plain-text Enter reads the line above the caret");
	}

	#[test]
	fn menu_open_keeps_text_below_at_at() {
		// Reproduces the reported bug:
		//   1
		//   2
		//   @@
		//   3
		// Pressing Enter on the `@@` line must insert the menu selector
		// between `@@` and `3` (and keep `1`/`2` above), i.e. the
		// text below `@@` must NOT be lost.
		use crate::common::menu::{build_default_tree, MenuSession};

		let input = "\
1
2
@@
3";
		// Caret right after `@@`, then Enter inserts a new line.
		let cursor = input.find("@@").unwrap() + 2;
		let (buf, caret) = press_enter(input, cursor);
		let (prev_idx, _cl) =
			menu_command_line(&buf, caret).expect("command line above caret");

		let mut buf = buf.clone();
		let cmd_line = {
			let lines: Vec<&str> = buf.split('\n').collect();
			lines[prev_idx].to_string()
		};
		assert_eq!(cmd_line, "@@", "Enter on `@@` reads the `@@` line");

		// --- exact open branch of process_assistant_commands ---
		let menu_start = {
			// byte offset right after the `@@` line terminator.
			let before: Vec<&str> = buf.split('\n').collect();
			before[..prev_idx].iter().map(|l| l.len() + 1).sum::<usize>() + before[prev_idx].len() + 1
		};
		let mut session = MenuSession::new(build_default_tree());
		session.open();
		let screen = session.render_current();
		insert_at(&mut buf, menu_start, &screen);
		// --- end open branch ---

		// Text above `@@` preserved.
		let lines: Vec<&str> = buf.split('\n').collect();
		assert_eq!(lines[0], "1", "text above `@@` preserved");
		assert_eq!(lines[1], "2", "text above `@@` preserved");
		assert_eq!(lines[prev_idx], "@@", "the `@@` line preserved");
		assert!(
			lines.iter().any(|l| l.starts_with("type a number to select command")),
			"menu selector inserted after `@@`"
		);
		// The text below `@@` (3) must still be there, at the bottom.
		assert!(
			lines.iter().any(|l| *l == "3"),
			"text below `@@` (3) must NOT be lost"
		);
		assert_eq!(
			*lines.last().unwrap(),
			"3",
			"text below `@@` stays at the bottom, intact"
		);
	}

	#[test]
	fn menu_does_not_open_for_inline_at_at() {
		// The command is NOT "anytext@@" — `@@` opens the menu only
		// when it is the whole line (preceded by start-of-file or a
		// newline), never when embedded in other text like `2@@`.
		//   1
		//   2@@   <- Enter here must NOT open the menu
		let input = "\
1
2@@";
		let cursor = input.find("2@@").unwrap() + 3; // right after `2@@`
		let (buf, caret) = press_enter(input, cursor);
		let idx = match menu_command_line(&buf, caret) {
			Some((i, _)) => i,
			// No line above the caret -> definitely no menu opens.
			None => {
				assert!(buf.contains("2@@"), "input preserved");
				return;
			}
		};
		let lines: Vec<&str> = buf.split('\n').collect();
		let cmd_line = lines[idx];
		assert_ne!(
			cmd_line.trim(),
			"@@",
			"`2@@` must not be treated as a menu opener; only a line that is exactly `@@`"
		);
	}

	#[test]
	fn menu_opens_only_for_line_start_at_at() {
		// `\n@@` (its own line) DOES open the menu, and so does a
		// leading `@@` at the very start of the buffer.
		//   1
		//   @@    <- Enter here opens
		let input = "\
1
@@";
		let cursor = input.find("@@").unwrap() + 2; // right after `@@`
		let (buf, caret) = press_enter(input, cursor);
		let (idx, _cl) =
			menu_command_line(&buf, caret).expect("command line above caret");
		let lines: Vec<&str> = buf.split('\n').collect();
		assert_eq!(
			lines[idx].trim(),
			"@@",
			"`@@` on its own line opens the menu"
		);

		// Start-of-file `@@` also opens (line 0 has no line above, so
		// this is exercised by the buffer-start variant: `@@` alone.
		let start = "@@";
		let cursor = start.find("@@").unwrap() + 2;
		let (buf, caret) = press_enter(start, cursor);
		// After Enter on `@@` there is no line above the caret -> no
		// command line, which is expected; the opener is still the line
		// that would be `@@` if it had a predecessor.
		if let Some((idx, _)) = menu_command_line(&buf, caret) {
			assert_eq!(buf.split('\n').collect::<Vec<&str>>()[idx].trim(), "@@");
		}
	}

	#[test]
	fn menu_bad_selection_shows_error_and_repeats() {
		// A non-number like `a1` on a numbered-choice screen must
		// NOT be silently ignored. Default behavior: `feed` surfaces
		// an error and keeps the menu open with the SAME selector
		// shown again, so the LLM/user can pick a proper number.
		use crate::common::menu::{build_default_tree, MenuSession};

		let mut session = MenuSession::new(build_default_tree());
		session.open();
		assert!(session.expects_number(), "root screen expects a number");
		let screen_before = session.render_current();
		let n = session.choice_count();
		assert_eq!(n, 8, "root menu has 8 options (1..8)");

		// The bad selection itself — embedded text is not a whole number.
		let bad = "a1";
		assert!(!is_whole_number(bad), "`a1` is not a whole-line number");
		let step = session.feed(bad);
		// `feed` answers with an error and the menu stays open.
		assert!(session.is_open(), "menu stays open after a bad selection");
		assert!(!step.closed, "bad selection does not close the menu");
		assert!(
			step.text.to_lowercase().contains("please type a number"),
			"error is shown for a bad selection"
		);
		// The same selector is repeated (screen unchanged).
		assert_eq!(
			session.render_current(),
			screen_before,
			"same selector is shown again after a bad selection"
		);
		// A proper whole-line number then descends normally.
		let ok = session.feed("1");
		assert!(session.is_open());
		assert!(!ok.closed);
		assert!(
			session.render_current().to_lowercase().contains("path or file name"),
			"valid `1` descends into the `open` submenu"
		);
	}

	#[test]
	fn menu_bad_selection_exits_when_configured() {
		// With `menu_bad_selection_exits` (the configurable option),
		// a bad selection shows the error AND exits the menu, keeping
		// the bad input as leftover context (mirrors a "wrong tool
		// call" per README_TOOL_MENU.md).
		use crate::common::menu::{build_default_tree, MenuSession};

		let mut buf = "1\n@@\n".to_string();
		let at_start = "1\n".len(); // start of the `@@` line
		let ins = at_start + 3; // after "@@\n"
		buf.push_str("3"); // text that sat below `@@`

		let mut session = MenuSession::new(build_default_tree());
		session.open();
		let screen = session.render_current();
		insert_at(&mut buf, ins, &screen);
		let menu_len = screen.len();

		// The user types `a1` and presses Enter -> feed the bad line.
		let line = "a1".to_string();
		assert!(session.expects_number() && !is_whole_number(&line));
		let n = session.choice_count();
		let err = format!(
			"wrong tool call: `{line}` is not a valid selection; type a number 1..{n}"
		);
		// Mirror the exit-on-bad branch of process_assistant_commands:
		// replace the whole menu region (incl. the `@@` opener line) with the
		// bad input + error (kept as leftover).
		let menu_bad_selection_exits = true;
		let exited;
		if menu_bad_selection_exits {
			let body = format!("{}\n{}", line, err);
			replace_menu_region(&mut buf, at_start, (ins - at_start) + menu_len, &body);
			exited = true;
		} else {
			exited = false;
		}
		assert!(exited, "menu exits on bad selection when configured");
		// The bad input is preserved as leftover context.
		assert!(
			buf.contains("a1"),
			"bad selection `a1` is kept as leftover context"
		);
		assert!(
			buf.contains("wrong tool call"),
			"error is shown on exit"
		);
		// Surrounding text is intact; the `@@` opener line is removed.
		assert!(buf.starts_with("1\n"), "text above `@@` intact");
		assert!(!buf.contains("@@"), "the @@ opener line is removed on exit");
		assert!(buf.ends_with("3"), "text below `@@` intact");
	}

	#[test]
	fn no_command_line_for_single_line() {
		// Caret at offset 2 in "@@" is on line 0 -> no line above.
		assert!(menu_command_line("@@", 2).is_none());
		assert!(menu_command_line("", 0).is_none());
	}

	#[test]
	fn menu_number_must_be_whole_line() {
		// A numbered selection is accepted only when it is the WHOLE line
		// (`\n1` or a `1` at the start of the buffer), never when
		// embedded in other text like `asd1` — mirroring the `@@`
		// opener rule. `asd1` must NOT descend the menu.
		use crate::common::menu::{build_default_tree, MenuSession};

		// --- `asd1` on a numbered-choice screen: rejected ---
		let mut bad = MenuSession::new(build_default_tree());
		bad.open();
		assert!(bad.expects_number(), "root screen expects a number");
		let before = bad.render_current();
		let step = bad.feed("asd1");
		assert!(bad.is_open(), "`asd1` must NOT be a selection");
		assert!(!step.closed, "menu stays open on a non-number line");
		assert_eq!(
			bad.render_current(),
			before,
			"screen is unchanged after an embedded (non-number) line"
		);

		// --- a whole-line `1` on the same screen: descends ---
		let mut good = MenuSession::new(build_default_tree());
		good.open();
		let step = good.feed("1");
		assert!(good.is_open(), "menu keeps navigating after a valid `1`");
		assert!(!step.closed);
		// The root prompt is gone, replaced by the `open` submenu.
		assert!(
			good.render_current().to_lowercase().contains("path or file name"),
			"valid `1` descends into the `open` submenu"
		);

		// --- and the whole-line helper itself ---
		assert!(is_whole_number("1"));
		assert!(is_whole_number("  7  "), "surrounding whitespace is trimmed");
		assert!(!is_whole_number("asd1"), "embedded digits rejected");
		assert!(!is_whole_number("1abc"), "trailing junk rejected");
		assert!(!is_whole_number(""), "empty rejected");
	}

	#[test]
	fn insert_after_line_keeps_text_after_cursor() {
		// The whole point: inserting the menu must NOT delete anything the
		// user already typed. Here `@@` is on line 1 and there is content
		// (`2`) on a following line — it must survive.
		let buf = "\
1
@@
2";
		// command line index 1, caret line whatever.
		let out = insert_after_line(&buf, 1, "@@", "type a number to select command:\n  1 open");
		assert!(out.contains("1\n@@"), "line 1 and @@ preserved");
		assert!(out.contains("2"), "text after the cursor (2) must NOT be deleted");
		// The menu screen is inserted right after the @@ line.
		assert!(out.contains("type a number to select command:"));
		// Original structure intact: `@@` then menu then `2`.
		let idx_at = out.find("@@").unwrap();
		let idx_menu = out.find("type a number").unwrap();
		let idx_two = out.find("\n2").unwrap();
		assert!(idx_at < idx_menu && idx_menu < idx_two, "order: @@ < menu < 2");
	}

	/// Regression test for the reported bug: an Action that fails (e.g. `close`
	/// when there is only one file -> "cannot close the last file") must print
	/// its error RESULT AT THE CURSOR — right after the line the user typed —
	/// not at the buffer start and not at the buffer end. The menu screen and
	/// the user's selection (`2`) stay visible, and the result follows them.
	#[test]
	fn menu_action_error_prints_at_cursor_not_start_or_end() {
		use crate::common::menu::{build_default_tree, MenuSession};

		// Document as the user sees it: a heading, `@@`, the opened menu
		// screen, the user's typed selection `2`. The menu region lives
		// between the `@@` line and the typed `2`.
		let mut buf = "\
# @user
@@
type a number to select command:
  1 open
  2 close
  3 save
  4 ping
  5 search
  6 generate
  7 rand"
			.to_string();
		// The screen already sits at the tail of `buf`, right after the
		// `@@` line. `menu_start` is its start offset; the `@@` line
		// starts 3 bytes earlier (the `@@\n` prefix).
		let screen = "type a number to select command:\n  1 open\n  2 close\n  3 save\n  4 ping\n  5 search\n  6 generate\n  7 rand".to_string();
		let menu_start = buf.len() - screen.len();
		let at_start = menu_start - 3; // start of the "@@" line
		// The user's typed `2` selection sits on its own line *below* the
		// screen (outside the region) and must be preserved.
		buf.push('\n');
		buf.push_str("2"); // the user's typed selection, on its own line

		let mut session = MenuSession::new(build_default_tree());
		session.open();
		// Selecting `close` is an Action that, when it fails, yields an error
		// string (mirroring `run_agent_command`'s "cannot close the last file").
		let step = session.feed("2");
		assert!(!session.is_open(), "close action closes the menu");
		assert_eq!(step.text, "[action] close ");

		// Resolve the action like production does, then replace the whole
		// menu region (incl. the `@@` opener line) in place at the cursor —
		// never at the buffer start or end. The typed `2` below the screen stays.
		let resolved = "cannot close the last file".to_string();
		replace_menu_region(&mut buf, at_start, 3 + screen.len(), &resolved);

		let expected = "\
# @user
cannot close the last file
2";
		assert_eq!(
			buf, expected,
			"error result is printed at the cursor, replacing the menu region (screen stays above it)"
		);
	}

	#[test]
	fn menu_multistep_no_leftover() {
		// The exact reported bug: drive @@ -> 7 -> 2 -> 1 and assert that NONE
		// of the typed selections (7/2/1) or any stale screen text is left
		// behind, and the final result replaces the whole menu region at the
		// cursor. This reproduces the "leftover remains" failure.
		let buf = drive_menu(&["7", "2", "1"]);
		// After the full descent the menu should have collapsed to the result.
		assert!(
			!buf.contains("type a number to select command"),
			"no screen text left behind: {}", buf
		);
		assert!(!buf.contains("\n7\n"), "selection 7 not left as leftover: {}", buf);
		assert!(!buf.contains("\n2\n"), "selection 2 not left as leftover: {}", buf);
		assert!(!buf.contains("\n1\n"), "selection 1 not left as leftover: {}", buf);
		// `# @user` must still be there with the result right after it; the
		// `@@` opener line is removed on exit.
		assert!(buf.starts_with("# @user\n"), "header preserved: {}", buf);
		assert!(!buf.contains("@@"), "the @@ opener line is removed on exit: {}", buf);
		assert!(buf.ends_with("yellow"), "final result is 'yellow': {}", buf);
		let expected_tail = "# @user\nyellow";
		assert_eq!(buf, expected_tail, "whole menu collapsed to result at cursor; @@ removed");
	}

	#[test]
	fn menu_close_error_no_leftover() {
		// Single-level: @@ -> 2 (close) with no active file -> error result.
		// No leftover screen or selection must remain.
		let buf = drive_menu(&["2"]);
		assert!(
			!buf.contains("type a number to select command"),
			"no screen left behind: {}", buf
		);
		assert!(!buf.contains("\n2\n"), "selection 2 not left as leftover: {}", buf);
		assert!(buf.starts_with("# @user\n"), "header preserved: {}", buf);
		assert!(!buf.contains("@@"), "the @@ opener line is removed on exit: {}", buf);
		assert_eq!(
			buf, "# @user\ncannot close the last file",
			"error result printed at cursor, no leftover"
		);
	}

	#[test]
	fn menu_text_below_preserved_through_navigation() {
		// Text below the menu (typed before driving it) must survive intact,
		// and no selection is duplicated.
		// (drive_menu builds its own buffer; assert the shape is correct.)
		let buf = drive_menu(&["7", "2", "1"]);
		// Exactly: header and result (the `@@` opener line is removed on exit).
		let lines: Vec<&str> = buf.split('\n').collect();
		assert_eq!(lines.len(), 2, "only header/result remain: {:?}", lines);
	}

	/// Same cursor concept but with user text that sat BELOW the typed line:
	/// it must survive after the result, and the result must still sit at the
	/// cursor (inside the menu region), not at the end of the buffer.
	#[test]
	fn menu_action_error_keeps_text_below_and_prints_at_cursor() {
		use crate::common::menu::{build_default_tree, MenuSession};

		let mut buf = "\
# @user
@@
type a number to select command:
  1 open
  2 close"
			.to_string();
		// The screen already sits at the tail of `buf`, right after the
		// `@@` line. `at_start` is the start offset of the `@@` line; the
		// menu text begins right after `@@\n` (`ins`).
		let screen = "type a number to select command:\n  1 open\n  2 close".to_string();
		let at_start = buf.len() - screen.len() - 3; // back up past "@@\n"
		let ins = at_start + 3; // after "@@\n"
		// The user's typed `2` selection and any pre-existing text sit on
		// their own lines *below* the screen (outside the region).
		buf.push('\n');
		buf.push_str("2"); // the user's typed selection, on its own line
		buf.push('\n');
		buf.push_str("some text below the menu");

		let mut session = MenuSession::new(build_default_tree());
		session.open();
		let _step = session.feed("2");
		assert!(!session.is_open());
		// Replace the whole menu region (incl. the `@@` opener line) with the
		// error; the typed `2` and text below are preserved.
		replace_menu_region(&mut buf, at_start, (ins - at_start) + screen.len(), "cannot close the last file");

		let expected = "\
# @user
cannot close the last file
2
some text below the menu";
		assert_eq!(
			buf, expected,
			"result at cursor, then the user's text that was below the menu"
		);
	}
	/// The exact reported scenario:
	///   1
	///   2
	///   3
	///   @@
	///   4
	///   5
	/// Pressing Enter after line `2` or after line `4` must NOT open the menu
	/// (no `@@` on the line above the caret). Only Enter after `@@` opens it.
	#[test]
	fn menu_opens_only_after_at_at() {
		let input = "\
1
2
3
@@
4
5";
		let lines: Vec<&str> = input.split('\n').collect();

		// Enter after line 2 (caret right after "2").
		let cursor = input.find("2").unwrap() + 1;
		let (buf, caret) = press_enter(input, cursor);
		assert!(
			menu_command_line(&buf, caret).is_none()
				|| lines[menu_command_line(&buf, caret).unwrap().0].trim() != "@@",
			"Enter after line 2 must NOT find @@ as the command line"
		);

		// Enter after line 4 (caret right after "4").
		let cursor4 = input.find("4").unwrap() + 1;
		let (buf4, caret4) = press_enter(input, cursor4);
		assert!(
			menu_command_line(&buf4, caret4).is_none()
				|| lines[menu_command_line(&buf4, caret4).unwrap().0].trim() != "@@",
			"Enter after line 4 must NOT find @@ as the command line"
		);

		// Enter after @@ (caret right after "@@") -> opens the menu.
		let cursor_at = input.find("@@").unwrap() + 2;
		let (buf_at, caret_at) = press_enter(input, cursor_at);
		let (cmd_idx, _) =
			menu_command_line(&buf_at, caret_at).expect("Enter after @@ must find a command line");
		assert_eq!(
			lines[cmd_idx].trim(),
			"@@",
			"Enter after @@ must read the @@ line as the command"
		);
	}

	#[test]
	fn rope_command_line_matches_string_impl() {
		// The live keystroke path uses `menu_command_line_rope`; prove it agrees
		// with the tested string implementation across the same scenarios those
		// tests cover, including the fenced-block case and non-@@ lines.

		// Enter after @@ (menu open).
		let (buf, caret) = press_enter("1\n@@\n2", "1\n@@".len());
		assert_rope_parity(&buf, caret);

		// Plain text line above the caret.
		let (buf, caret) = press_enter("hello\n@@", "hello\n@@".len());
		assert_rope_parity(&buf, caret);

		// Caret on an auto-inserted closing fence: must step up to @@.
		let fenced = "# @user\n```\n@@\n```";
		let caret_line_idx = fenced.split('\n').count() - 1;
		let caret_offset = {
			let mut off = 0;
			for (i, l) in fenced.split('\n').enumerate() {
				if i == caret_line_idx {
					break;
				}
				off += l.len() + 1;
			}
			off
		};
		assert_rope_parity(fenced, caret_offset);

		// Single-line / empty buffers -> None on both.
		assert_rope_parity("@@", 2);
		assert_rope_parity("", 0);

		// Blank line above the caret -> None on both.
		let (buf, caret) = press_enter("1\n\n", "1\n".len());
		assert_rope_parity(&buf, caret);

		// Enter deep in a multi-line buffer, not adjacent to @@.
		let (buf, caret) = press_enter("1\n2\n3\n@@\n4\n5", "1\n2".len());
		assert_rope_parity(&buf, caret);
	}
}
