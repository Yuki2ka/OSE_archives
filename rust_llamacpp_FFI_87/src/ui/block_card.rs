//! Per-card `View`. Each editor/preview card is rendered as its own `View` so
//! that a re-render of the parent `EditorApp` (e.g. a keystroke that rebuilds
//! the preview document) does **not** repaint this card unless *it* is
//! explicitly notified. This is the granular-invalidation fix: only the card
//! whose data changed re-renders; every other card's retained scene is reused.

use crate::editor_app::EditorApp;
use crate::ui::block::BlockView;
use gpui::*;

pub struct BlockCard {
    pub app: Entity<EditorApp>,
    pub file_id: EntityId,
    pub pane: BlockView,
}

impl Render for BlockCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let app = self.app.clone();
        let file_id = self.file_id;
        let pane = self.pane;
        app.update(cx, |app, cx| {
            let file = match app.files.iter().find(|f| f.id == file_id) {
                Some(f) => f,
                None => return div().into_any_element(),
            };
            app.render_block(file, window, cx, pane)
        })
    }
}
