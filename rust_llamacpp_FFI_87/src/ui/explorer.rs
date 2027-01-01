use crate::common::llama_wrapper::loaded_model_path;
use crate::editor_app::EditorApp;
use crate::types::{ExplorerNode, FileViewMode};
use gpui::*;
use gpui::prelude::FluentBuilder;
use gpui_component::scroll::{Scrollbar, ScrollbarShow};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, button::*, h_flex, v_flex};
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

/// Lightweight, fully-owned description of one visible explorer row. We flatten
/// the tree into a `Vec<ExplorerRowMeta>` each frame (cheap — only
/// `PathBuf`/bool clones, no UI elements) and let the `list` element
/// render only the rows that are actually on screen.
#[derive(Clone)]
struct ExplorerRowMeta {
	path: PathBuf,
	name: String,
	is_dir: bool,
	expanded: bool,
	depth: usize,
	is_top: bool,
	is_notes: bool,
	is_models: bool,
	/// This `.gguf` is the model selected in settings (`llama_params.model_path`),
	/// i.e. the one the next Send will load.
	is_settings_model: bool,
	/// This `.gguf` is the model currently resident in the weight cache (VRAM/RAM).
	is_loaded_model: bool,
}

	impl EditorApp {
		/// Compare a node path (e.g. a symlink inside `_models`) with a model
		/// path (e.g. the real `LLAMA_MODEL_PATH` set by the build-and-run-*.bat
		/// scripts). The `_models` tree shows symlinks whose names match the real
		/// file, but whose literal path differs from the model path; resolving
		/// both sides through `fs::canonicalize` (which follows symlinks) makes
		/// the selected model light up even when launched via the bat.
		fn path_matches_model(node_path: &PathBuf, model_path: &str) -> bool {
			if model_path.is_empty() {
				return false;
			}
			let node_str = node_path.to_string_lossy();
			if node_str == model_path {
				return true;
			}
			if node_str.as_ref() == format!("{}.toml", model_path) {
				return true;
			}
			if model_path.ends_with(".toml") && node_str.as_ref() == &model_path[..model_path.len() - 5] {
				return true;
			}
			if node_str.ends_with(".toml") && &node_str[..node_str.len() - 5] == model_path {
				return true;
			}
			if let (Ok(a), Ok(b)) = (fs::canonicalize(node_path), fs::canonicalize(PathBuf::from(model_path))) {
				a == b
			} else {
				false
			}
		}

		/// Flatten the current tree into the ordered list of *visible* explorer
		/// rows. Cheap — only `PathBuf`/bool clones, no UI elements. The order
		/// here is the same order the `list` element renders rows in, so the
		/// index of a path in the returned `Vec` is its flat row index.
		fn explorer_flat_rows(
		&self,
		notes_path: &Option<PathBuf>,
		models_path: &Option<PathBuf>,
		settings_model: &str,
		loaded_model: &Option<String>,
	) -> Vec<ExplorerRowMeta> {
		let mut rows: Vec<ExplorerRowMeta> = Vec::new();
		let mut stack: Vec<(&ExplorerNode, usize, bool, bool, bool)> = Vec::new();
		let mut visited: HashSet<*const ExplorerNode> = HashSet::new();

		for n in self.tree.iter().rev() {
			let is_notes = notes_path.as_ref() == Some(&n.path);
			let is_models = models_path.as_ref() == Some(&n.path);
			stack.push((n, 0, true, is_notes, is_models));
		}

		while let Some((node, depth, is_top, is_notes, is_models)) = stack.pop() {
			// Cycle guard: a node we've already emitted would mean an infinite
			// loop (and previously a stack overflow). Skip it.
			if !visited.insert(node as *const ExplorerNode) {
				continue;
			}

			rows.push(ExplorerRowMeta {
				path: node.path.clone(),
				name: node.name.clone(),
				is_dir: node.is_dir,
				expanded: node.expanded,
				depth,
				is_top,
				is_notes,
				is_models,
				is_settings_model: {
					!node.is_dir && Self::path_matches_model(&node.path, &settings_model)
				},
				is_loaded_model: {
					!node.is_dir
						&& loaded_model
							.as_deref()
							.map(|m| Self::path_matches_model(&node.path, m))
							.unwrap_or(false)
				},
			});

			if node.is_dir && node.expanded {
				for c in node.children.iter().rev() {
					stack.push((c, depth + 1, false, false, false));
				}
			}
		}
		rows
	}

	pub(crate) fn render_explorer(&self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
		if !self.show_explorer {
			return div().into_any_element();
		}
		let theme = cx.theme().clone();
		let notes_path = self.notes_root.clone();
		let models_path = self.models_root.clone();

		// Model status shown against `.gguf` rows: which model the next Send will
		// load (settings) and which one is currently resident in the cache.
		let settings_model = self.llama_params.model_path.clone();
		let loaded_model = loaded_model_path();

		let body: AnyElement = if self.tree.is_empty() {
			self.explorer_rows_cache.borrow_mut().clear();
			// No root selected yet: offer to browse a folder.
			v_flex()
				.gap(px(2.0))
				.p_1()
				.border_b_1()
				.border_color(theme.border)
				.child(
					Button::new("ex-browse-root")
						.primary()
						.text_xs()
						.label("Browse root...")
						.on_click({
							let view = cx.entity().clone();
							move |_, window, cx| view.update(cx, |this, cx| this.browse_new_root(window, cx))
						}),
				)
				.child(
					div()
						.text_xs()
						.text_color(theme.muted_foreground)
						.child("Pick a folder to explore its files."),
				)
				.into_any_element()
		} else {
			// Virtualize the tree: flatten only the *visible* nodes into a
			// `Vec<ExplorerRowMeta>` (cheap — owned path/bool clones,
			// no `Div`s yet), then let the `list` element render just
			// the rows that are on screen. This replaces the old code
			// that built a `Vec<Div>` (and measured/painted every
			// row, even far off-screen) on every frame.
			let rows: Vec<ExplorerRowMeta> = self.explorer_flat_rows(
				&notes_path,
				&models_path,
				&settings_model,
				&loaded_model,
			);

			if rows.is_empty() {
				self.explorer_rows_cache.borrow_mut().clear();
				return v_flex().into_any_element();
			}

			// Keep the persisted `ListState` in sync with the visible-row count.
			//
			// Folder expand/collapse already performs a *targeted* `splice` in
			// `toggle_explorer_expand` (inserting/removing only the affected
			// rows in the middle of the list), so on those paths the count is
			// already correct here and this branch is skipped — gpui preserves
			// the scroll offset natively. This fallback only runs for other
			// structural changes (remove/replace root, initial load).
			if self.explorer_list.item_count() != rows.len() {
				self.explorer_list
					.splice(0..self.explorer_list.item_count(), rows.len());
			}

			// Remember this frame's flat order so the next toggle can locate the
			// clicked folder and splice only its own rows.
			*self.explorer_rows_cache.borrow_mut() =
				rows.iter().map(|m| m.path.clone()).collect();

			let view = cx.entity().clone();
			let list_state = self.explorer_list.clone();
			let list_el = list(list_state.clone(), move |ix, window, cx| {
				let m = rows[ix].clone();
				let view = view.clone();
				view.update(cx, |app, cx| {
					app.render_tree_row(
						m.path.clone(),
						m.name.clone(),
						m.is_dir,
						m.expanded,
						m.depth,
						m.is_top,
						m.is_notes,
						m.is_models,
						m.is_settings_model,
						m.is_loaded_model,
						window,
						cx,
					)
					.into_any_element()
				})
			})
			.flex_1()
			.min_w(px(0.))
			.h_full()
			.with_sizing_behavior(ListSizingBehavior::Infer)
			.gap(px(2.))
			.pr(px(4.));

			// `gpui::list` virtualizes but draws no scrollbar of its own, so add
			// `gpui_component`'s `Scrollbar` (implements `ScrollbarHandle` for
			// `gpui::ListState`) in a *reserved* gutter column on the right. The
			// track sits to the right of the rows, separated by padding, and
			// never overlaps them.
			let gutter = div()
				.relative()
				.w(px(16.))
				.mr(px(6.))
				.h_full()
				.child(Scrollbar::vertical(&list_state).scrollbar_show(ScrollbarShow::Always));

			h_flex()
				.flex_1()
				.min_w_0()
				.h_full()
				.child(list_el)
				.child(gutter)
				.into_any_element()
		};

		v_flex()
			.w(px(self.explorer_width))
			.flex_shrink_0()
			.h_full()
			.bg(theme.background)
			.border_1()
			.border_color(theme.border)
			.rounded_md()
			.child(body)
			.into_any_element()
	}

	pub(crate) fn render_tree_row(
		&self,
		path: PathBuf,
		name: String,
		is_dir: bool,
		expanded: bool,
		depth: usize,
		is_top: bool,
		is_notes: bool,
		is_models: bool,
		is_settings_model: bool,
		is_loaded_model: bool,
		_window: &mut Window,
		cx: &mut Context<Self>,
	) -> Div {
		let selected = self.is_selected(&path);
		let indent = px(depth as f32 * 10.0);
		// Model rows: a `.gguf`, or a `.toml` that resolves to a companion gguf.
		let is_model_file = !is_dir
			&& (crate::common::menu::is_gguf_path(&path)
				|| (crate::common::menu::is_toml_path(&path)
					&& crate::common::menu::resolve_companion_gguf_path(&path).is_some()));

		// Tint the row: included in preview as full text -> light-green,
		// included in preview as signature -> light-yellow. Files that are not
		// selected, or selected but excluded from the preview, stay default.
		let light_green = Hsla { h: 0.33, s: 0.45, l: 0.72, a: 1.0 };
		let light_yellow = Hsla { h: 0.14, s: 0.55, l: 0.74, a: 1.0 };
		let preview = if is_dir {
			self.subtree_preview_state(&path)
		} else {
			self.file_preview_state(&path).filter(|(inc, _)| *inc)
		};
		let tint: Option<Hsla> = preview.map(|(_, vm)| {
			if vm == FileViewMode::Signatures {
				light_yellow
			} else {
				light_green
			}
		});

		let checkbox = Button::new(format!("ex-sel-{}", path.display()))
			.label(if selected { "■" } else { "□" })
			.text_xs()
			.on_click({
				let view = cx.entity().clone();
				let path = path.clone();
				move |_, window, cx| {
					view.update(cx, |this, cx| {
						if is_dir {
							this.toggle_select_subtree(&path, window, cx);
						} else {
							this.toggle_select(&path, window, cx);
						}
					});
				}
			});

		// Reuse one `Arc`-backed `SharedString` for the tooltip. Cloning it into
		// the (lazily invoked) tooltip closure is just a refcount bump — no heap
		// allocation per frame. gpui only calls the closure when the row is
		// actually hovered (and caches the built view), so the full-name tooltip
		// costs nothing until the mouse rests on a truncated row.
		let tooltip_label: SharedString = name.clone().into();

		let name_button = div()
			.id(SharedString::from(format!("ex-name-{}", path.display())))
			.text_xs()
			.px(px(2.0))
			.rounded_sm()
			.cursor_pointer()
			.when_some(tint, |d, c| d.bg(c))
			.tooltip_show_delay(std::time::Duration::from_millis(0))
			.tooltip(move |window, cx| Tooltip::new(tooltip_label.clone()).build(window, cx))
			.on_click({
				let view = cx.entity().clone();
				let path = path.clone();
				move |_, window, cx| {
					view.update(cx, |this, cx| {
						if is_dir {
							this.toggle_signature_extractor_subtree(&path, window, cx);
						} else if is_model_file {
							// Model row: select + load / unload (FFI state machine).
							this.toggle_model_row(path.clone(), window, cx);
						} else {
							this.toggle_signature_extractor(&path, window, cx);
						}
					});
				}
			})
			.child(format!("{}{}", if is_dir { "📁 " } else { "📄 " }, name));

		// Mode cell: toggle the editor-only settings block (EDIT/HIDE). The
		// settings block opens with include_in_preview = false, so it is never
		// part of the chat message until the caption's include checkbox is ticked.
		if is_model_file {
			let settings_open = self.model_settings_open(&path);
			let view = cx.entity().clone();
			let path = path.clone();
			row = row.child(
				Button::new(format!("ex-cfg-{}", path.display()))
					.label(if settings_open { "HIDE" } else { "EDIT" })
					.text_xs()
					.on_click(move |_, window, cx| {
						let v = view.clone();
						let p = path.clone();
						v.update(cx, |this, cx| this.toggle_model_settings(&p, window, cx));
					}),
			);
		}

		// Model status shown as a row background tint. Models are `.gguf` files,
		// never text docs, so this never collides with the preview-inclusion tint
		// applied to the filename label:
		//   light green -> weights resident in the cache right now (loaded)
		//   light blue  -> selected in settings; the next Send will load it
		// If a row is both, "loaded" (green) wins — it is the more concrete state.
		let row_bg: Option<Hsla> = if is_loaded_model {
			Some(Hsla { h: 0.33, s: 0.45, l: 0.72, a: 1.0 })
		} else if is_settings_model {
			Some(Hsla { h: 0.58, s: 0.45, l: 0.74, a: 1.0 })
		} else {
			None
		};

		let mut row = h_flex()
			.w_full()
			.gap(px(2.0))
			.pl(indent)
			.items_center()
			.text_xs()
			.rounded_sm()
			.when_some(row_bg, |d, c| {
				// Dark text so the filename stays readable on the light tint
				// regardless of the active (light/dark) theme.
				d.bg(c).text_color(Hsla { h: 0.0, s: 0.0, l: 0.12, a: 1.0 })
			})
			.child(checkbox)
			.child(name_button);

		if is_dir {
			row = row.child(
				Button::new(format!("ex-exp-{}", path.display()))
					.label(if expanded { "▼" } else { "▶" })
					.text_xs()
					.on_click({
						let view = cx.entity().clone();
						let path = path.clone();
						move |_, _window, cx| {
							view.update(cx, |this, cx| this.toggle_explorer_expand(&path, cx));
						}
					}),
			);
			if is_top {
				if is_notes {
					// The `_notes` root is pinned: instead of changing/removing it,
					// the user can only add an additional root folder alongside it.
					row = row.child(
						Button::new("ex-add-root")
							.label("🆕")
							.text_xs()
							.on_click({
								let view = cx.entity().clone();
								move |_, window, cx| {
									view.update(cx, |this, cx| this.browse_new_root(window, cx));
								}
							}),
					);
				} else if is_models {
					// The `_models` root is pinned: managed via buttons.
					for (p_idx, provider) in self.virtual_providers.iter().enumerate() {
						let provider_clone = provider.clone();
						row = row.child(
							h_flex()
								.gap(px(4.0))
								.child(div().text_xs().text_color(Hsla { h: 0.58, s: 0.45, l: 0.5, a: 1.0 }).child(format!("◇ {} ({})", provider.name, provider.model)))
								.child(
									Button::new(SharedString::from(format!("save-provider-{}", p_idx)))
										.label("SAVE")
										.text_xs()
										.on_click({
											let view = cx.entity().clone();
											move |_, _window, cx| {
												let prov = provider_clone.clone();
												view.update(cx, |this, cx| this.save_virtual_provider(&prov, cx));
											}
										})
								)
						);
					}
				} else {
					row = row.child(
						Button::new("ex-change-root")
							.label("🔄")
							.text_xs()
							.on_click({
								let view = cx.entity().clone();
								let path = path.clone();
								move |_, window, cx| {
									let path = path.clone();
									view.update(cx, |this, cx| this.browse_replace_root(path, window, cx));
								}
							}),
					);
					row = row.child(
						Button::new("ex-remove-root")
							.label("❌")
							.text_xs()
							.on_click({
								let view = cx.entity().clone();
								let path = path.clone();
								move |_, _window, cx| {
									let path = path.clone();
									view.update(cx, |this, cx| this.remove_root(&path, cx));
								}
							}),
					);
				}
			}
		} else {
			row = row.child(div().text_xs().child("  "));
		}

		row
	}
}
