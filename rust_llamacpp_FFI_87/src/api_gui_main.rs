//! Minimal GPUI shell for the external-API-only package. It intentionally does
//! not import the editor's local GGUF/CUDA inference modules.
use gpui::*;
use gpui_component::{v_flex, ActiveTheme};

struct ApiOnlyApp;
impl Render for ApiOnlyApp {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        v_flex().size_full().p_6().gap_3().bg(theme.background)
            .text_color(theme.foreground)
            .child("External API mode")
            .child("This package has no llama.cpp, CUDA, or GGUF dependencies.")
            .child("Configure LLM_BASE_URL, LLM_MODEL, and LLM_API_KEY. The API console provides the interactive chat REPL.")
    }
}
fn main() {
    let app = gpui_platform::application();
    app.run(|cx| { gpui_component::init(cx); cx.open_window(gpui::WindowOptions::default(), |_, cx| cx.new(|_| ApiOnlyApp)).expect("Failed to open API-only window"); });
}
