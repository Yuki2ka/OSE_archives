use crate::editor_app::{BlocksExpand, EditorApp};
use gpui::*;
use gpui_component::{button::*, Disableable, h_flex};

/// Build a configured `Button` for the toolbar.
fn toolbar_button<F>(id: &'static str, label: &str, primary: bool, disabled: bool, on_click: F) -> Button
where
	F: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
{
	let mut b = Button::new(id).label(label);
	if primary {
		b = b.primary();
	}
	b = b.disabled(disabled);
	b.on_click(on_click)
}

/// Build an `on_click` handler that clones the view once per call and dispatches
/// to an `EditorApp` method. Cloning per-button avoids moving `view` away.
fn act<F>(view: Entity<EditorApp>, f: F) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static
where
	F: Fn(&mut EditorApp, &mut Window, &mut Context<EditorApp>) + 'static,
{
	move |_, window, cx| {
		let v = view.clone();
		v.update(cx, |this, cx| f(this, window, cx));
	}
}

impl EditorApp {
	pub(crate) fn render_toolbar(&self, _window: &mut Window, cx: &mut Context<Self>) -> Div {
		let view = cx.entity().clone();

		h_flex()
			.flex_wrap()
			.gap_2()
			.child(toolbar_button(
				"close_all",
				"Close All",
				false,
				self.files.is_empty(),
				act(view.clone(), |this, window, cx| this.close_all(window, cx)),
			))
			.child(toolbar_button(
				"paste_blocks",
				"Paste Blocks",
				false,
				false,
				act(view.clone(), |this, window, cx| this.paste_blocks(window, cx)),
			))
			.child(toolbar_button(
				"collapse_all",
				if self.blocks_expand == BlocksExpand::Collapsed {
					"☑ Collapse All"
				} else {
					"☐ Collapse All"
				},
				self.blocks_expand == BlocksExpand::Collapsed,
				self.files.is_empty(),
				act(view.clone(), |this, _window, cx| this.toggle_collapse_all(cx)),
			))
			.child(toolbar_button(
				"expand_all",
				if self.blocks_expand == BlocksExpand::Expanded {
					"☑ Expand All"
				} else {
					"☐ Expand All"
				},
				self.blocks_expand == BlocksExpand::Expanded,
				self.files.is_empty(),
				act(view.clone(), |this, _window, cx| this.toggle_expand_all(cx)),
			))
			.child(toolbar_button(
				"to_clipboard",
				"To Clipboard",
				true,
				self.files.is_empty(),
				act(view.clone(), |this, _, cx| this.copy_all_to_clipboard(cx)),
			))
			.child(toolbar_button(
				"save_all",
				"Save to Files",
				false,
				self.files.is_empty(),
				act(view.clone(), |this, window, cx| this.save_all(window, cx)),
			))
			.child(toolbar_button(
				"toggle_tree",
				if self.show_ascii_tree { "🌳 On" } else { "🌳 Off" },
				false,
				false,
				act(view.clone(), |this, window, cx| this.toggle_show_ascii_tree(window, cx)),
			))
			.child(toolbar_button(
				"llama_params",
				if cfg!(feature = "api-only") { "☁ API Settings" } else { "🦙 Params" },
				false,
				false,
				act(view.clone(), |this, window, cx| this.create_llama_params_block(window, cx)),
			))
			.child(toolbar_button(
				"models_folder",
				if cfg!(feature = "api-only") { "📦 API config" } else { "📦 Models paste/select" },
				false,
				false,
				act(view.clone(), |this, window, cx| this.browse_models_folder(window, cx)),
			))
			.child(toolbar_button(
				"refresh_models",
				"🔄",
				false,
				self.models_root.is_none(),
				act(view.clone(), |this, _window, cx| this.refresh_models(cx)),
			))
			.child(toolbar_button(
				"load_gguf",
				"🧬 GGUF → cfg",
				false,
				cfg!(feature = "api-only"),
				act(view.clone(), |this, window, cx| this.load_params_from_gguf(window, cx)),
			))
			.child(toolbar_button(
				"llama_send",
				if cfg!(feature = "api-only") { "Send to API" } else { "Send to 🦙" },
				true,
				self.active_file_id.is_none(),
				act(view.clone(), |this, window, cx| this.send_to_llama(window, cx)),
			))
			.child(toolbar_button(
				"plot_speed",
				"📊 Plot Speed",
				false,
				false,
				act(view.clone(), |this, _window, cx| {
					let _ = std::process::Command::new("python")
						.arg("_benchmarks/plot_speed_benchmark.py")
						.spawn();
				}),
			))
			.child(toolbar_button(
				"llama_unload",
				"⏏ Unload",
				false,
				cfg!(feature = "api-only"),
				act(view.clone(), |this, window, cx| this.unload_llama_model(window, cx)),
			))
			.child(toolbar_button(
				"agent_run",
				"🤖 Agent",
				true,
				cfg!(feature = "api-only") || self.active_file_id.is_none(),
				act(view.clone(), |this, window, cx| this.run_agent(window, cx)),
			))
			.child(toolbar_button(
				"bench_menu_trim",
				"📊 Bench",
				false,
				cfg!(feature = "api-only"),
				act(view.clone(), |this, window, cx| this.run_menu_trim_benchmark(window, cx)),
			))
			.child(toolbar_button(
				"toggle_explorer",
				if self.show_explorer { "◧ Explorer" } else { "◨ Explorer" },
				false,
				false,
				act(view.clone(), |this, window, cx| this.toggle_show_explorer(window, cx)),
			))
			.child(toolbar_button(
				"toggle_editors",
				if self.show_editors { "✎ Editors" } else { "✎ Editors" },
				false,
				false,
				act(view.clone(), |this, window, cx| this.toggle_show_editors(window, cx)),
			))
			.child(toolbar_button(
				"toggle_preview",
				if self.show_preview { "▤ Preview" } else { "▥ Preview" },
				false,
				false,
				act(view.clone(), |this, window, cx| this.toggle_show_preview(window, cx)),
			))
			.child(toolbar_button(
				"preview_llm",
				"Send Preview to LLM",
				false,
				self.files.is_empty(),
				act(view.clone(), |this, window, cx| this.send_preview_to_llm(window, cx)),
			))
			.child(toolbar_button(
				"toggle_console",
				if crate::console::is_console_visible() { "▼ Console" } else { "▲ Console" },
				false,
				false,
				act(view.clone(), |this, window, cx| this.toggle_console(window, cx)),
			))
			.child(toolbar_button(
				"toggle_verbose",
				if self.verbose { "🐞 Debug:on" } else { "🐞 Debug:off" },
				self.verbose,
				false,
				act(view.clone(), |this, window, cx| this.toggle_verbose(window, cx)),
			))
	}
}
