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
	/// Path to the settings file stored next to the running executable.
	pub(crate) fn settings_path() -> Option<PathBuf> {
		let exe = std::env::current_exe().ok()?;
		exe.parent().map(|p| p.join("gpui_editor_settings.toml"))
	}

	pub(crate) fn load_settings() -> Option<AppSettings> {
		let path = Self::settings_path()?;
		let text = fs::read_to_string(&path).ok()?;
		toml::from_str(&text).ok()
	}

	pub(crate) fn save_settings(&self) {
		let Some(path) = Self::settings_path() else { return };
		let settings = AppSettings {
			llama_params: self.llama_params.clone(),
			show_explorer: self.show_explorer,
			show_editors: self.show_editors,
			show_preview: self.show_preview,
			explorer_width: self.explorer_width,
			preview_width: self.preview_width,
			blocks_expand: self.blocks_expand,
			model_paths: self.model_paths.clone(),
			verbose: self.verbose,
		};
		if let Ok(toml_text) = toml::to_string(&settings) {
			let _ = fs::write(&path, toml_text);
		}
	}
}