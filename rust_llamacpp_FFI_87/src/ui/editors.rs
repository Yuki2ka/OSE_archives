use crate::editor_app::EditorApp;
use crate::types::SectionKind;
use crate::perf::PerfScope;
use crate::ui::block::BlockView;
use gpui::*;
use gpui_component::scroll::{Scrollbar, ScrollbarShow};
use gpui_component::{ActiveTheme, h_flex, v_flex};

impl EditorApp {
	pub(crate) fn render_editors(&self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
		let _perf = PerfScope::new("render_editors");
		let _theme = cx.theme().clone();

		// Blocks created by pasting markdown live only in the preview until they
		// are written to disk, so exclude them from the central editor column.
		// Loose markdown text (a section with no ``` fence) is likewise not an
		// editable file — it shows only in the preview panes.
		let visible_ids: Vec<EntityId> = self
			.files
			.iter()
			.filter(|f| !self.from_markdown.contains(&f.id) && f.section_kind != SectionKind::Loose)
			.map(|f| f.id)
			.collect();

		// Empty state: no file cards to virtualize.
		if visible_ids.is_empty() {
			return v_flex()
				.flex_1()
				.min_w(px(0.))
				.h_full()
				.items_center()
				.justify_center()
				.text_color(_theme.muted_foreground)
				.child(
					"Drop files here, click + New, or check files in the explorer.",
				)
				.into_any_element();
		}

		// Virtualize: only the visible cards are rendered each frame. The
		// `ListState` is persisted on `EditorApp` so the scroll offset and
		// per-item height cache survive across renders; we only `splice` when
		// the item count changes and `remeasure` a row when its height
		// changes (handled in the mutators).
		let len = visible_ids.len();
		if self.editor_list.item_count() != len {
			self.editor_list.splice(0..self.editor_list.item_count(), len);
		}
		// The live, editable card's height tracks its content; remeasure it
		// every frame so typing that grows/shrinks the body is reflected
		// immediately even though the list caches item heights. Only the pane
		// that currently hosts the live `Input` needs this.
		if self.editing_pane == Some(BlockView::Editor) {
			if let Some(id) = self.editing_file_id {
				if let Some(idx) = visible_ids.iter().position(|&x| x == id) {
					self.editor_list.remeasure_items(idx..idx + 1);
				}
			}
		}

		let view = cx.entity().clone();
		let list_state = self.editor_list.clone();
		let list_el = list(list_state.clone(), move |ix, _window, cx| {
			let view = view.clone();
			let ids = visible_ids.clone();
			let card = view.update(cx, |app, cx| {
				app.card_view(ids[ix], BlockView::Editor, cx)
			});
			card.into_any_element()
		})
		.flex_1()
		.min_w_0()
		.h_full()
		.with_sizing_behavior(ListSizingBehavior::Infer)
		.gap(px(8.))
		// Small inset so card content clears the scrollbar column.
		.pr(px(4.));

		// `gpui::list` virtualizes but draws no scrollbar of its own, so we add
		// `gpui_component`'s `Scrollbar` (which implements `ScrollbarHandle` for
		// `gpui::ListState`). It lives in a *reserved* gutter column on the
		// right: the track sits to the right of the cards, separated by padding,
		// and never overlaps them — matching the old `overflow_y_scrollbar`
		// look without disturbing the card layout.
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
	}
}

// The shared `render_block` (and `editor_body_height`) live in `ui/block.rs`,
// reused by both the editor pane (`BlockView::Editor`) and the preview pane
// (`BlockView::Preview`).
