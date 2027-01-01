use crate::common::llama_wrapper::{CfgSel, LlamaParams, NamedCfg};
use crate::common::signature_extractor::SUPPORTED_EXTENSIONS;
use crate::editor_app::EditorApp;
use crate::perf::{enabled, PerfScope, PerfWrap};
use crate::types::{BLOCK_BODY_HEIGHT, FileBlock, FileKind, FileViewMode, SectionKind};
use crate::ui::block_card::BlockCard;
use gpui::*;
use gpui::prelude::FluentBuilder;
use gpui_component::scroll::ScrollableElement;
use gpui_component::{ActiveTheme, button::*, h_flex, input::Input, input::InputEvent, input::InputState, v_flex};

/// Which pane a block is rendered for. The two panes share the same card
/// layout, header, and toolbar — only the expanded body and the button-element
/// IDs differ, so a single renderer drives both.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum BlockView {
	/// Central editor pane: editable `Input` body (or an image), with IDs
	/// prefixed by nothing (e.g. `up-<id>`).
	Editor,
	/// Preview pane: read-only fenced code body, with IDs prefixed by `pv-`
	/// (e.g. `pv-up-<id>`) to avoid colliding with the editor pane's buttons.
	Preview,
}

impl BlockView {
	/// Prefix used in performance labels so the two panes are distinguishable
	/// (e.g. `editor/body:<id>` vs `preview/body:<id>`).
	fn perf_prefix(self) -> &'static str {
		match self {
			BlockView::Editor => "editor",
			BlockView::Preview => "preview",
		}
	}
}

impl EditorApp {
	/// Get (or lazily create) the per-card `View` for `id` in `pane`. Returning
	/// the same `Entity` each call lets GPUI retain the card's scene across
	/// `EditorApp` re-renders — the card is only repainted when `notify_card`
	/// marks it dirty.
	pub(crate) fn card_view(
		&self,
		id: EntityId,
		pane: BlockView,
		cx: &mut Context<Self>,
	) -> Entity<BlockCard> {
		if let Some(v) = self.card_views.borrow().get(&(id, pane)).cloned() {
			return v;
		}
		let app = cx.entity().clone();
		let card = cx.new(|_cx| BlockCard {
			app,
			file_id: id,
			pane,
		});
		self.card_views.borrow_mut().insert((id, pane), card.clone());
		card
	}

	/// Mark the card `View`(s) for `id` (both panes) dirty so they re-render.
	/// Call this from any mutation that changes a card's visible state instead
	/// of (or in addition to) `cx.notify()`, so unchanged cards are skipped.
	pub(crate) fn notify_card(&self, id: EntityId, cx: &mut Context<Self>) {
		for pane in [BlockView::Editor, BlockView::Preview] {
			if let Some(v) = self.card_views.borrow().get(&(id, pane)) {
				// Calling `cx.notify()` *inside* the card's own context is what
				// actually marks that `View` dirty and schedules a re-render.
				// An `Entity::update` with a no-op closure does not itself
				// request a repaint. We keep the change scoped to this single
				// card so unchanged cards are skipped.
				let _ = v.update(cx, |_, card_cx| {
					card_cx.notify();
				});
			}
		}
	}

	/// Drop the card `View`(s) for `id` (both panes) from the registry. Called
	/// when a file is closed so the `Entity` can be released and a later
	/// re-add starts fresh.
	pub(crate) fn drop_card_views(&self, id: EntityId) {
		self.card_views.borrow_mut().remove(&(id, BlockView::Editor));
		self.card_views.borrow_mut().remove(&(id, BlockView::Preview));
	}

	/// Set the active file and wake the previously- and newly-active cards so
	/// their header highlight updates. Centralizes the `active_file_id`
	/// assignment so retained card `View`s stay in sync.
	pub(crate) fn set_active_file(&mut self, id: EntityId, cx: &mut Context<Self>) {
		if self.active_file_id == Some(id) {
			return;
		}
		if let Some(old) = self.active_file_id {
			self.notify_card(old, cx);
		}
		self.active_file_id = Some(id);
		self.notify_card(id, cx);
	}
}

impl EditorApp {
	/// Make file `id` the live, editable `Input` in `pane` and return its editor
	/// entity so the caller can focus it. Shared by hover (which only *enables*
	/// an already-promoted card) and click (which *promotes* a `div` first).
	///
	/// Returns `None` when this card is already the live editor in this pane, so
	/// re-entering it is a no-op.
	pub(crate) fn begin_editing(
		&mut self,
		id: EntityId,
		pane: BlockView,
		cx: &mut Context<Self>,
	) -> Option<Entity<InputState>> {
		if self.editing_file_id == Some(id)
			&& self.active_file_id == Some(id)
			&& self.editing_pane == Some(pane)
		{
			return None;
		}
		let prev_editing = self.editing_file_id;
		self.editing_file_id = Some(id);
		self.editing_pane = Some(pane);
		// NEW: becoming active file clears preview focus (mutual exclusivity)
		self.preview_focused.set(false);
		self.chatml_focused.set(false);
		self.set_active_file(id, cx);
		self.notify_card(id, cx);
		if let Some(prev) = prev_editing {
			if prev != id {
				self.notify_card(prev, cx);
			}
		}
		cx.notify();
		let file = self.files.iter().find(|f| f.id == id)?;
		let editor_entity = if file.view_mode == FileViewMode::Text {
			file.editor.clone()
		} else {
			file.signature_editor.clone()
		};
		if pane == BlockView::Editor {
			let entity = editor_entity.clone();
			self.editor_focus_sub = Some(cx.subscribe(
				&entity,
				move |app, _src, ev, _cx| match ev {
					InputEvent::Focus => {
						app.editor_focused.set(true);
						app.preview_focused.set(false);
						app.chatml_focused.set(false);
					}
					InputEvent::Blur => {
						app.editor_focused.set(false);
					}
					_ => {}
				},
			));
		}
		Some(editor_entity)
	}
}

impl EditorApp {
	pub(crate) fn render_block(
		&self,
		file: &FileBlock,
		window: &mut Window,
		cx: &mut Context<Self>,
		view: BlockView,
	) -> AnyElement {
		let _perf = PerfScope::new("render_block");
		let view_entity = cx.entity().clone();
		let theme = cx.theme().clone();
		let id = file.id;
		let is_active = Some(id) == self.active_file_id;
		let is_expanded = file.is_expanded;
		let is_dirty = file.is_dirty;
		let label = file.label.clone();
		let view_mode = file.view_mode;
		let file_kind = file.file_kind;
		
		let id_prefix = match view {
			BlockView::Editor => "",
			BlockView::Preview => "pv-",
		};
		let button_id = |name: &str| format!("{}{}-{}", id_prefix, name, id.as_u64());

		let dirty_indicator = if is_dirty { " ●" } else { "" };
		let has_sig_support = file
			.path
			.as_ref()
			.and_then(|p| p.extension())
			.and_then(|e| e.to_str())
			.map(|e| SUPPORTED_EXTENSIONS.contains(&e.to_lowercase().as_str()))
			.unwrap_or(false);

		let icon = match file_kind {
			FileKind::Image => "🖼️",
			FileKind::LlamaParams => "⚙️",
			FileKind::LlamaThink => "🤔",
			FileKind::LlamaAnswer => "💡",
			FileKind::LlamaMeta => "🧬",
			FileKind::Tool => "🔧",
			FileKind::Text => "📄",
		};

		let mut buttons: Vec<Button> = vec![
			Button::new(button_id("up"))
				.label("↑")
				.on_click({
					let view = view_entity.clone();
					move |_, _, cx| view.update(cx, |this, cx| this.move_up(id, cx))
				}),
			Button::new(button_id("down"))
				.label("↓")
				.on_click({
					let view = view_entity.clone();
					move |_, _, cx| view.update(cx, |this, cx| this.move_down(id, cx))
				}),
			Button::new(button_id("toggle"))
				.label(if is_expanded { "▲" } else { "▼" })
				.on_click({
					let view = view_entity.clone();
					move |_, window, cx| view.update(cx, |this, cx| this.toggle_expand(id, window, cx))
				}),
		];

		// Per-block "include in preview" checkbox. Rendered in both panes so the
		// two views stay identical (only the element-id prefix differs to avoid
		// collisions). The label/tooltip reflect the current state.
		buttons.push(
			Button::new(button_id("inc"))
				.label(if file.include_in_preview { "☑" } else { "☐" })
				.tooltip(if file.include_in_preview {
					"Included in preview (click to exclude)"
				} else {
					"Excluded from preview (click to include)"
				})
				.on_click({
					let view = view_entity.clone();
					move |_, window, cx| {
						view.update(cx, |this, cx| this.toggle_include_in_preview(id, window, cx))
					}
				}),
		);

		// Per-block "include content only" checkbox. When on, the block's
		// content is sent raw (without path/fence) in the chat output.
		// Only shown for code blocks that are included in preview.
		if file.include_in_preview && file.section_kind != SectionKind::Loose {
			let raw_mode = file.include_raw;
			buttons.push(
				Button::new(button_id("raw"))
					.label(if raw_mode { "raw" } else { "Raw" })
					.tooltip(if raw_mode {
						"Content sent raw (click to restore path/fence)"
					} else {
						"Send content without path/fence"
					})
					.on_click({
						let view = view_entity.clone();
						move |_, window, cx| {
							view.update(cx, |this, cx| this.toggle_include_raw(id, window, cx))
						}
					}),
			);
		}

		if has_sig_support && file_kind == FileKind::Text {
			buttons.push(
				Button::new(button_id("view"))
					.label(if view_mode == FileViewMode::Text { "Sig" } else { "Txt" })
					.on_click({
						let view = view_entity.clone();
						move |_, window, cx| {
							view.update(cx, |this, cx| this.toggle_view_mode(id, window, cx))
						}
					}),
			);
			if view_mode == FileViewMode::Signatures {
				buttons.push(
					Button::new(button_id("refresh"))
						.label("R")
						.on_click({
							let view = view_entity.clone();
							move |_, window, cx| {
								view.update(cx, |this, cx| this.refresh_signatures(id, window, cx))
							}
						}),
				);
			}
		}

		buttons.push(
			Button::new(button_id("save"))
				.label("S")
				.on_click({
					let view = view_entity.clone();
					move |_, window, cx| view.update(cx, |this, cx| this.save_file(id, window, cx))
				}),
		);
		buttons.push(
			Button::new(button_id("close"))
				.label("✕")
				.on_click({
					let view = view_entity.clone();
					move |_, window, cx| view.update(cx, |this, cx| this.close_file(id, window, cx))
				}),
		);

		// Both panes render the full per-card toolbar (move/save/close/role/…)
		// so the preview blocks stay interactive. The `pv-` id prefix (see
		// `id_prefix`) keeps the two panes' button element-ids from colliding.
		// Per-block role button, kept on the toolbar (second) line below.
		let role_button: AnyElement = {
			let role_assignable = !matches!(
				file_kind,
				FileKind::Image
					| FileKind::LlamaParams
					| FileKind::LlamaThink
					| FileKind::LlamaAnswer
					| FileKind::Tool
			);
			if role_assignable {
				let role_label = match self.message_roles.get(&id).copied() {
					Some(r) => format!("role:{}", r.as_str()),
					None => "role:—".to_string(),
				};
				let view = view_entity.clone();
				AnyElement::from(
					Button::new(button_id("role"))
						.label(role_label)
						.on_click(move |_, window, cx| {
							view.update(cx, |this, cx| this.cycle_role(id, window, cx))
						}),
				)
			} else {
				div().into_any_element()
			}
		};

		// First line shows the icon, the dirty (changed) indicator and the
		// file path; the toolbar buttons are wrapped onto a second line so the
		// header stays compact when several actions are present. A third line
		// carries editor-specific actions (only for the Llama params editor).
		let path_text = file
			.path
			.as_ref()
			.map(|p| p.to_string_lossy().to_string())
			.unwrap_or_else(|| label.to_string());

		// Third-line editor-specific buttons, shown only for the Llama params
		// block. These drive load-time reconfiguration of the model.
		let is_maxgpu = matches!(self.llama_params.ctx_size, CfgSel::Named(NamedCfg::MaxGPU));
		let is_max = matches!(self.llama_params.ctx_size, CfgSel::Named(NamedCfg::Max));
		let params_buttons: Option<Vec<Button>> = if file_kind == FileKind::LlamaParams {
			let view = view_entity.clone();
			let reload = Button::new(button_id("reload"))
				.label("Reload model")
				.tooltip("Evict resident weights; next Send reloads with current loader params")
				.on_click(move |_, window, cx| {
					view.update(cx, |this, cx| this.reload_model(window, cx))
				});
			let view2 = view_entity.clone();
			let maxgpu = Button::new(button_id("maxgpu"))
				.label(if is_maxgpu { "✓ maxGPU ctx" } else { "maxGPU ctx" })
				.tooltip("ctx_size = maxGPU (100% offload) — click again to clear")
				.on_click(move |_, window, cx| {
					view2.update(cx, |this, cx| this.set_max_gpu_ctx(window, cx))
				});
			let view3 = view_entity.clone();
			let maxctx = Button::new(button_id("maxctx"))
				.label(if is_max { "✓ max ctx" } else { "max ctx" })
				.tooltip("ctx_size = max (largest combined VRAM+RAM context) — click again to clear")
				.on_click(move |_, window, cx| {
					view3.update(cx, |this, cx| this.set_max_ctx(window, cx))
				});
			Some(vec![reload, maxgpu, maxctx])
		} else {
			None
		};

		let header = v_flex()
			.gap_1()
			.p_2()
			.rounded_md()
			.border_1()
			.border_color(theme.border)
			.bg(if is_active { theme.accent } else { theme.background })
			.child(
				h_flex()
					.gap_2()
					.items_center()
					.child(div().flex_1().child(format!("{} {}{}", icon, dirty_indicator, path_text))),
			)
			.child(
				h_flex()
					.gap_1()
					.child(role_button)
					.children(buttons),
			)
			.when_some(params_buttons, |header, pb| {
				header.child(h_flex().gap_1().children(pb))
			})
			.into_any_element();

		// Hybrid rendering for speed: a card is a cheap static `div` unless it
		// is the focused file. The focused file is rendered as a real `Input` —
		// live/editable in the pane that hosts editing, and a read-only `div`
		// mirror in the other pane. So only the focused file ever pays the
		// editor machinery (display map + scroll handle, both cached in the
		// shared `InputState` model and built once); every other card is a
		// bounded `div` snapshot with no display map, which keeps a long list
		// fast. Both panes stay editable: hovering a card activates editing in
		// that pane (see `editing_pane`). The other pane's read-only mirror is a
		// plain `div` (NOT an `Input`) so it does not `track_focus` the shared
		// `FocusHandle` — that would let the preview pane (rendered last) steal
		// the focus target from the live `Input`. `gpui_component`'s `Input`
		// only lays out the visible range, so the focused file's mount(s) stay
		// cheap.
		// The Preview pane is strictly read-only: it must never host a live,
		// editable `Input`. Only the read-only mirror `div` (or the cheap static
		// snapshot) may be rendered there, so `editing` can never be true for
		// `BlockView::Preview`. The editor pane keeps full live editing via the
		// `editing_pane`/`input_promoted` machinery below.
		let preview_pane = view == BlockView::Preview;
		// During LLM streaming, linked editors (included in preview) are read-only
		let blocked_by_stream = self.llm_streaming && file.include_in_preview;
		let editing =
			!preview_pane && !blocked_by_stream && self.editing_file_id == Some(id) && self.editing_pane == Some(view);
		// A file becomes an `Input` the first moment it is *clicked* and stays
		// one afterwards (see `input_promoted`). Swapping a live `Input` back to
		// a `div` would steal focus and drop the caret/scroll — the "input turns
		// back into a div" bug — so once promoted a card only toggles
		// live/disabled (via hover), never element type. This also drives
		// whether the body is safe to `PerfWrap` below (only the non-interactive
		// read-only mirror `div` body is).
		let is_input = self.input_promoted.contains(&id);

		let body = match file_kind {
			FileKind::Image => {
				let path = file.path.clone();
				div()
					.w_full()
					.p_2()
					.border_t_1()
					.border_color(theme.border)
					.child(if let Some(path) = path {
						div().w_full().child(img(path))
					} else {
						div().w_full().child("Image preview unavailable: no path")
					})
					.into_any_element()
			}
			_ => {
				let (editor_entity, content) = if view_mode == FileViewMode::Text {
					(file.editor.clone(), file.editor.read(cx).value().to_string())
				} else {
					(
						file.signature_editor.clone(),
						file.signature_editor.read(cx).value().to_string(),
					)
				};

				// Three render states, cheapest first:
				//  * never-focused file -> cheap static `div` (truncated
				//    snapshot). No display-map is built, so a long list of these
				//    stays fast.
				//  * a promoted file that is not being edited in this pane ->
				//    read-only `div` mirror of the text. It is deliberately NOT
				//    an `Input` over `editor_entity` (see the `is_input` branch):
				//    a second `Input` would `track_focus` the same `FocusHandle`
				//    and steal editing focus from the live `Input`.
				//  * the focused file, in the editing pane -> live, editable
			let body: AnyElement = if editing {
					// Live, editable `Input`. `gpui_component`'s `Input` only
					// lays out the visible range, and its display map/scroll
					// live in the shared `InputState` (built once), so this is
					// not a full-document repaint hotspot.
					let input: AnyElement =
						Input::new(&editor_entity).w_full().h_full().into_any_element();
					div()
						.w_full()
						.h(editor_body_height(&content))
						.border_t_1()
						.border_color(theme.border)
						.child(input)
						.into_any_element()
			} else if is_input {
				// Promoted file that is not the live editor in *this* pane: a
				// read-only mirror of the text. This MUST NOT be an `Input`
				// bound to `editor_entity`: both panes share the same
				// `InputState`, so a second `Input` over it would also call
				// `track_focus` on the same `FocusHandle` (gpui-component's
				// `Input` does this unconditionally, see its `RenderOnce`).
				// GPUI then binds the focused handle to whichever element
				// mounted *last*; the preview pane renders after the editor
				// pane, so the preview (disabled) input won the focus target
				// and the central `Input` never received key events — the
				// central pane looked uneditable while preview worked. A plain
				// non-focusable `div` mirror leaves the live `Input` (in the
				// editing pane) as the *only* element tracking the handle, so
				// focus and editing behave identically in both panes. Clicking
				// it still promotes this pane to the editor.
				div()
					.w_full()
					.h(editor_body_height(&content))
					.border_t_1()
					.border_color(theme.border)
					.id(SharedString::from(format!(
						"{}/body:{}",
						view.perf_prefix(),
						id.as_u64()
					)))
					// Clicking a card whose body is the read-only mirror — i.e.
					// the live editor currently lives in the *other* pane —
					// promotes this card to the live editor in *this* pane.
					.on_click({
						let app_entity = view_entity.clone();
						let view = view;
						move |_, window, cx| {
							// The preview pane is read-only: clicking the mirror
							// body must never promote it to a live editor.
							if view == BlockView::Preview {
								return;
							}
							let app_entity = app_entity.clone();
							window.defer(cx, move |window, cx| {
								let editor_entity = app_entity.update(cx, |app, cx| {
									app.input_promoted.insert(id);
									app.begin_editing(id, view, cx)
								});
								if let Some(editor_entity) = editor_entity {
									editor_entity
										.update(cx, |state, cx| state.focus(window, cx));
								}
							});
						}
					})
					.child(
						div()
							.w_full()
							.h_full()
							.overflow_y_scrollbar()
							.bg(theme.input)
							.border_1()
							.border_color(theme.input)
							.rounded(cx.theme().radius)
							.px(px(12.))
							.py(px(8.))
							.text_sm()
							.line_height(relative(1.4))
							.child(SharedString::from(content)),
					)
					.into_any_element()
			} else {
					// Not focused: cheap static snapshot. Styled to match the
					// live `Input` exactly — `input_px`/`input_py` = `px(12.)`/
					// `px(8.)`, `theme.input` bg, `border_1` + `rounded`,
					// `text_sm` font, and `line_height(relative(1.4))` which at
					// the small font size ≈ the editor's `Rems(1.25)` — so the
					// text does not jump when this card is hovered into the live
					// editor. A stable `id` keeps the (cheap) card mounted.
					let display = truncate_display(&content, EDITOR_DISPLAY_LINES);
					div()
						.w_full()
						.max_h(px(BLOCK_BODY_HEIGHT))
						.border_t_1()
						.border_color(theme.border)
						.id(SharedString::from(format!(
							"{}/body:{}",
							view.perf_prefix(),
							id.as_u64()
						)))
						// Click promotes this cheap `div` into a real `Input`
						// (recorded in `input_promoted`) and makes it the live,
						// focused editor. This is the *only* path that converts a
						// `div` to an `Input`; hover merely enables/disables
						// already-promoted cards. Once promoted the card never
						// reverts to a `div`.
						.on_click({
							let app_entity = view_entity.clone();
							let view = view;
							move |_, window, cx| {
								// The preview pane is read-only: clicking a
								// static card must never promote it to an editor.
								if view == BlockView::Preview {
									return;
								}
								let app_entity = app_entity.clone();
								window.defer(cx, move |window, cx| {
									let editor_entity = app_entity.update(cx, |app, cx| {
										app.input_promoted.insert(id);
										app.begin_editing(id, view, cx)
									});
									if let Some(editor_entity) = editor_entity {
										editor_entity
											.update(cx, |state, cx| state.focus(window, cx));
									}
								});
							}
						})
						.child(
							div()
								.w_full()
								.bg(theme.input)
								.border_1()
								.border_color(theme.input)
								.rounded(cx.theme().radius)
								.px(px(12.))
								.py(px(8.))
								.text_sm()
								.line_height(relative(1.4))
								.child(SharedString::from(display)),
						)
						.into_any_element()
				};
				body
			}
		};

		let header_el: AnyElement = if enabled() {
			PerfWrap::new(
				format!("{}/header:{}", view.perf_prefix(), id.as_u64()),
				header.into_any_element(),
			)
			.stable_id(format!("{}/header:{}", view.perf_prefix(), id.as_u64()))
			.into_any_element()
		} else {
			header.into_any_element()
		};

		let body_el: AnyElement = if enabled() && !editing && is_input {
			// Only the read-only mirror `div` body is non-interactive, so it is
			// the only body safe to wrap in `PerfWrap` for timing. The live
			// editing `Input` (has focus) and the static `div` snapshot (has an
			// `on_click` that promotes it) are both interactive, and wrapping
			// interactive elements breaks event routing/focus. Its `stable_id`
			// lives on the wrapper `div` above.
			PerfWrap::new(
				format!("{}/body:{}", view.perf_prefix(), id.as_u64()),
				body,
			)
			.into_any_element()
		} else {
			body
		};

		// For the Llama params block, mount the live, read-only readout `div`
		// above the editor. It is a dedicated `View` that subscribes directly to
		// the params `InputState`, so it re-renders on every keystroke —
		// independent of the parent `EditorApp` render gating that otherwise only
		// refreshes the chrome on blur (see `ParamsReadoutView`).
		let body_el: AnyElement = if file_kind == FileKind::LlamaParams {
			let editor = file.editor.clone();
			let readout = self.ensure_params_readout(view, &editor, window, cx);
			v_flex()
				.w_full()
				.child(readout.into_any_element())
				.child(body_el)
				.into_any_element()
		} else {
			body_el
		};

		let card = v_flex()
			// A stable element id makes the card a stateful interactive element,
			// which is required for `on_hover` (enter/leave) below. The pane
			// prefix keeps the editor- and preview-pane cards for the same file
			// distinct.
			.id(SharedString::from(format!("{}card-{}", id_prefix, id.as_u64())))
			.w_full()
			.rounded_md()
			.border_1()
			.border_color(theme.border)
			.overflow_hidden()
			.child(header_el)
			.when(is_expanded, |card| card.child(body_el));

	let card: AnyElement = {
		// Hover only *enables* a card that is already an `Input` (promoted by a
		// prior click, see `input_promoted`): entering it makes it the live,
		// editable editor and focuses it, so hovering across promoted cards
		// toggles which one is enabled (the rest stay read-only mirrors). Hover
		// deliberately does NOT promote a `div` — that only happens on click
		// (see the body's `on_click`) — so merely sweeping the pointer across a
		// long list never converts cheap `div`s into `Input`s.
		//
		// Uses `on_hover` (enter/leave transitions) rather than raw
		// `on_mouse_move`: the callback fires once when the pointer enters the
		// card (`hovered == true`) and once when it leaves, instead of on every
		// pixel of movement. That removes the per-mouse-move hot path that
		// previously ran on every card in both panes during scrolling.
		//
		//  * Installed on both panes so each pane is independently editable; the
		//    live `Input` is mounted in whichever pane you hover (recorded in
		//    `editing_pane`). Only one pane hosts the live `Input` for a file at
		//    a time, so the shared `editor_entity` is never double-mounted.
		//  * The "not promoted" and "already active" guards run first, so
		//    hovering a `div` or re-entering an already-active card is a no-op.
		//  * A single deferred activation runs per enter transition to avoid a
		//    nested `RefCell` borrow between grabbing and focusing the editor.
		let activate = is_expanded;
		card.on_hover({
			let app_entity = view_entity.clone();
			let id = id;
			let view = view;
			move |hovered, window, cx| {
				// The preview pane is read-only: hover must never activate a
				// live editor there (only the editor pane is editable).
				if view == BlockView::Preview {
					return;
				}
				// Only act on hover-enter; the leave transition is ignored.
				if !activate || !*hovered {
					return;
				}
				// A `div` (never-clicked) card must NOT be promoted by hover, and
				// re-entering the card that is already the live editor here is a
				// no-op.
				let should_activate = app_entity.update(cx, |app, _| {
					if !app.input_promoted.contains(&id) {
						return false;
					}
					!(app.editing_file_id == Some(id)
						&& app.active_file_id == Some(id)
						&& app.editing_pane == Some(view))
				});
				if !should_activate {
					return;
				}
				let app_entity = app_entity.clone();
				let id = id;
				window.defer(cx, move |window, cx| {
					// Enable this (already-promoted) card as the live editor,
					// then focus it in a separate top-level update to avoid a
					// nested RefCell borrow.
					let editor_entity =
						app_entity.update(cx, |app, cx| app.begin_editing(id, view, cx));
					if let Some(editor_entity) = editor_entity {
						editor_entity.update(cx, |state, cx| state.focus(window, cx));
					}
				});
			}
		})
		.into_any_element()
	};

		// NOTE: the whole card (which carries the `on_hover` handler and
		// tool buttons) must not be wrapped in `PerfWrap`; wrapping interactive
		// elements breaks event routing and focus.
		card
	}
}

// =============================================================================
// Dynamic editor body height.
//
// The preview pane auto-sizes its (read-only) body to the text, so a one-line
// file shows a one-line box. The central `Input` is a fixed-height scroll view,
// so we estimate its content height from the text and clamp it to a small
// minimum (one line) and the shared `BLOCK_BODY_HEIGHT` maximum.
// =============================================================================
const EDITOR_LINE_HEIGHT: f32 = 21.0;
const EDITOR_VPAD: f32 = 18.0;
const EDITOR_MIN_LINES: f32 = 1.0;
const EDITOR_CHARS_PER_LINE: f32 = 80.0;
const EDITOR_HEIGHT_BUFFER: f32 = 6.0;

fn editor_body_height(text: &str) -> Pixels {
	// The result is clamped to `BLOCK_BODY_HEIGHT`, which corresponds to at most
	// `height_cap_lines` visible lines. Once the estimated line count reaches
	// that cap the height is constant, so we stop scanning instead of walking the
	// entire (possibly huge) document on every render.
	let height_cap_lines = ((BLOCK_BODY_HEIGHT - EDITOR_VPAD - EDITOR_HEIGHT_BUFFER)
		/ EDITOR_LINE_HEIGHT)
		.max(EDITOR_MIN_LINES);
	// Break once newlines alone would exceed the cap (line count is integer, so
	// `>` is equivalent to reaching the next whole line past the cap).
	let newline_cap = height_cap_lines + 1.0;
	// Break once the wrapped-line estimate would exceed the cap.
	let char_cap = (height_cap_lines * EDITOR_CHARS_PER_LINE).ceil() as usize + 1;

	let mut newline_lines = 1.0f32;
	let mut total_chars = 0usize;
	for ch in text.chars() {
		if ch == '\n' {
			newline_lines += 1.0;
			if newline_lines > newline_cap {
				break;
			}
		} else {
			total_chars += 1;
			if total_chars > char_cap {
				break;
			}
		}
	}

	let wrapped_lines = (total_chars as f32 / EDITOR_CHARS_PER_LINE).ceil().max(1.0);
	let lines = newline_lines.max(wrapped_lines).max(EDITOR_MIN_LINES);
	let h = lines * EDITOR_LINE_HEIGHT + EDITOR_VPAD + EDITOR_HEIGHT_BUFFER;
	px(h.min(BLOCK_BODY_HEIGHT))
}

// =============================================================================
// Bounded display text (cheap static snapshot).
//
// A card that is *not* the focused file renders as a plain `div` rather than an
// `Input`, specifically to keep a long editor list fast: a `div` only shapes
// the truncated text below (no display-map/wrap of the whole document, no
// scroll handle). The focused file is rendered as a real `Input` (live when
// editing, a read-only `div` mirror in the other pane), which is the only place
// editor machinery is paid. See `render_block`'s three-state body.
// =============================================================================
const EDITOR_DISPLAY_LINES: usize = 14;

/// Maximum number of characters shown for a single line before it is truncated
/// in-place. Bounds text shaping: a pathological line (e.g. a 5 MB minified
/// blob) is capped to a few hundred visual lines that the card's `max_h`
/// clips anyway.
const MAX_DISPLAY_LINE_CHARS: usize = 2048;

fn truncate_display(text: &str, max_lines: usize) -> String {
	// Lazily walk only the lines we can actually display. The `(max_lines + 1)`-th
	// line is needed solely to detect truncation; we never materialize the whole
	// document.
	let mut it = text.lines();
	let mut out = String::new();
	let mut shown = 0usize;
	let mut truncated = false;
	while let Some(line) = it.next() {
		if shown < max_lines {
			if shown > 0 {
				out.push('\n');
			}
			// Cap an over-long line at a character boundary so we never split a
			// multibyte codepoint, and mark the cut in-place.
			let cut = line
				.char_indices()
				.nth(MAX_DISPLAY_LINE_CHARS)
				.map(|(i, _)| i)
				.unwrap_or(line.len());
			if cut < line.len() {
				out.push_str(&line[..cut]);
				out.push_str(" …");
			} else {
				out.push_str(line);
			}
			shown += 1;
		} else {
			truncated = true;
			break;
		}
	}

	if !truncated {
		return text.to_string();
	}

	// Only once we know the document is long enough to truncate do we count the
	// remaining lines (a cheap, allocation-free scan) to report how many were
	// hidden.
	let hidden = 1 + it.count();
	out.push_str(&format!("\n… ({} more lines)", hidden));
	out
}

// =============================================================================
// Live params readout.
//
// A dedicated `View` mounted above the Llama params editor. It subscribes
// directly to the params `InputState`, so it re-renders on every
// `InputEvent::Change` (per keystroke) — bypassing the parent `EditorApp`
// render gating that otherwise keeps the chrome stale until the editor loses
// focus. It shows the auto-GPU advice and the currently-resolved
// ctx/ngl/VRAM/RAM, replacing the old inline `# → …` comments that were
// injected into the editable TOML.
// =============================================================================

pub(crate) struct ParamsReadoutView {
	editor: Entity<InputState>,
	// Kept alive so the subscription stays registered; the closure only needs
	// to notify this view to trigger a re-render.
	_sub: Option<Subscription>,
}

impl ParamsReadoutView {
	fn new(editor: Entity<InputState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
		let mut this = Self { editor, _sub: None };
		// Re-render this view whenever the params text changes — independent of
		// the parent `EditorApp` view's scheduling. `InputState` change events
		// are window-scoped, so we must use `subscribe_in` (with the window);
		// a plain `subscribe` never receives them.
		let sub = cx.subscribe_in(&this.editor, window, |_this, _source, _event: &InputEvent, _window, cx| {
			cx.notify();
		});
		this._sub = Some(sub);
		this
	}
}

impl Render for ParamsReadoutView {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let theme = cx.theme().clone();
		let text = self.editor.read(cx).value().to_string();
		let content = if let Ok(params) = toml::from_str::<LlamaParams>(&text) {
			#[cfg(feature = "api-only")]
			let readout = format!("API endpoint: {}\nModel: {}\nToken count is an estimate; the provider owns its tokenizer.", params.api_base_url.as_deref().unwrap_or("LLM_BASE_URL"), params.model_path);
			#[cfg(not(feature = "api-only"))]
			let readout = { let est = crate::common::offload::probe_model(&params.model_path); let advice = crate::common::offload::build_advice_lines(&est); let current = crate::common::offload::describe_current(&params); format!("{}{}\n", advice, current) };
			readout
		} else {
			"# (params not yet parseable)".to_string()
		};
		div()
			.w_full()
			.p_2()
			.border_t_1()
			.border_color(theme.border)
			.bg(theme.background)
			.text_sm()
			.text_color(theme.foreground)
			.child(SharedString::from(content))
			.into_any_element()
	}
}

impl EditorApp {
	/// Lazily create (once per pane) the `ParamsReadoutView` for the Llama params
	/// block, subscribing it to `editor` so it updates live as the user types.
	fn ensure_params_readout(
		&self,
		pane: BlockView,
		editor: &Entity<InputState>,
		window: &mut Window,
		cx: &mut Context<Self>,
	) -> Entity<ParamsReadoutView> {
		if let Some(v) = self.params_readout_views.borrow().get(&pane).cloned() {
			return v;
		}
		let view = cx.new(|cx| ParamsReadoutView::new(editor.clone(), window, cx));
		self.params_readout_views.borrow_mut().insert(pane, view.clone());
		view
	}
}


