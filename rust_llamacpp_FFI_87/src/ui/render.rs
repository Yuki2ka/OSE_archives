use crate::editor_app::{EditorApp, Resizer};
use crate::perf::{paint_pass_begin, paint_pass_end, PerfScope};
use gpui::*;
use gpui_component::{ActiveTheme, Root, h_flex, v_flex};

impl Render for EditorApp {
	fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let _perf = PerfScope::new("EditorApp::render");
		let view = cx.entity().clone();
		let theme = cx.theme().clone();

		let active_label = self
			.active_file_id
			.and_then(|id| self.files.iter().find(|f| f.id == id).map(|f| f.label.clone()))
			.unwrap_or_else(|| SharedString::from("No file selected"));

		let explorer_pane = self.render_explorer(window, cx);
		let editors_pane = self.render_editors(window, cx);
		let preview_pane = self.render_preview(window, cx);

		let mut root = v_flex()
			.size_full()
			.bg(theme.background)
			.gap_2()
			.p_3()
			.on_drop({
				let view = view.clone();
				move |paths: &ExternalPaths, window, cx| {
					for path in paths.paths() {
						view.update(cx, |this, cx| this.load_file(path.clone(), window, cx));
					}
				}
			})
			// ---- Toolbar ----
			.child(self.render_toolbar(window, cx))
			// ---- Status summary row ----
			.child(
				h_flex()
					.gap_2()
					.text_sm()
					.text_color(theme.muted_foreground)
					.child(format!("Active: {}", active_label))
					.child(div().flex_1())
					.child(format!("Files: {}", self.files.len()))
					.child(self.status.clone()),
			)
			// ---- Main split: explorer | editors | preview ----
			.child({
				let show_ex = self.show_explorer;
				let show_ed = self.show_editors;
				let show_pv = self.show_preview;
				let mut split = h_flex()
					.flex_1()
					.min_h_0()
					.gap_2();
				if show_ex {
					split = split.child(explorer_pane);
					// Separator between explorer and the next visible pane.
					if show_ed || show_pv {
						split = split.child(self.render_resizer(Resizer::Explorer, &view, window, cx));
					}
				}
				if show_ed {
					split = split.child(editors_pane);
					// Separator between editors and preview.
					if show_pv {
						split = split.child(self.render_resizer(Resizer::Preview, &view, window, cx));
					}
				}
				if show_pv {
					split = split.child(preview_pane);
				}
				split
			});

		// While a splitter drag is active, mount a full-window, pointer-receiving
		// overlay. The cursor is always over it during the drag, so its
		// `on_mouse_move` / `on_mouse_up` fire reliably (unlike window-global
		// move listeners, which don't fire once the cursor leaves the divider).
		if self.resizing.is_some() {
			let v_move = view.clone();
			let v_up = view.clone();
			root = root.child(
				div()
					.id("resize-overlay")
					.absolute()
					.inset_0()
					.cursor(CursorStyle::ResizeLeftRight)
					.on_mouse_move(move |e: &MouseMoveEvent, _window: &mut Window, cx: &mut App| {
						let x = f32::from(e.position.x);
						v_move.update(cx, |this, cx| this.handle_resize_move(x, cx));
					})
					.on_mouse_up(
						MouseButton::Left,
						move |_: &MouseUpEvent, _window: &mut Window, cx: &mut App| {
							v_up.update(cx, |this, cx| this.handle_resize_end(cx));
						},
					)
					.into_any_element(),
			);
		}

		root = root
			// ---- Dialog layer ----
			.children(Root::render_dialog_layer(window, cx));

		TextStyleScope {
			child: root.into_any_element(),
			refinement: TextStyleRefinement {
				color: Some(theme.foreground),
				..Default::default()
			},
		}
	}
}

// =============================================================================
// Theme-aware text color scope (Input paints text from window.text_style()).
// =============================================================================

pub struct TextStyleScope {
	child: AnyElement,
	refinement: TextStyleRefinement,
}

impl Element for TextStyleScope {
	type RequestLayoutState = ();
	type PrepaintState = ();

	fn id(&self) -> Option<ElementId> {
		None
	}

	fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
		None
	}

	fn request_layout(
		&mut self,
		_id: Option<&GlobalElementId>,
		_inspector_id: Option<&InspectorElementId>,
		window: &mut Window,
		cx: &mut App,
	) -> (LayoutId, ()) {
		(self.child.request_layout(window, cx), ())
	}

	fn prepaint(
		&mut self,
		_id: Option<&GlobalElementId>,
		_inspector_id: Option<&InspectorElementId>,
		_bounds: Bounds<Pixels>,
		_rl: &mut (),
		window: &mut Window,
		cx: &mut App,
	) {
		self.child.prepaint(window, cx);
	}

	fn paint(
		&mut self,
		_id: Option<&GlobalElementId>,
		_inspector_id: Option<&InspectorElementId>,
		_bounds: Bounds<Pixels>,
		_rl: &mut (),
		_prepaint: &mut (),
		window: &mut Window,
		cx: &mut App,
	) {
		window.with_text_style(Some(self.refinement.clone()), |window| {
			paint_pass_begin();
			self.child.paint(window, cx);
			paint_pass_end();
		});
	}
}

impl IntoElement for TextStyleScope {
	type Element = TextStyleScope;
	fn into_element(self) -> Self::Element {
		self
	}
}
