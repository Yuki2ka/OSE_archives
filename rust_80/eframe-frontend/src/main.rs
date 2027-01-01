mod ui;

use eframe::egui::{self, Color32, Key, Stroke};
use singletext_core::app::SingleTextApp;

struct EframeApp {
    inner: SingleTextApp,
}

impl EframeApp {
    fn setup_custom_theme(ctx: &egui::Context) {
        let mut visuals = egui::Visuals::light();
        visuals.panel_fill = Color32::from_rgb(0xfb, 0xfa, 0xf5); // --panel: #fbfaf5
        visuals.window_fill = Color32::from_rgb(0xf4, 0xf2, 0xeb); // --paper: #f4f2eb
        visuals.selection.bg_fill = Color32::from_rgb(0xd9, 0xf4, 0x4a); // --acid: #d9f44a
        visuals.selection.stroke = Stroke::new(1.0_f32, Color32::from_rgb(0x17, 0x17, 0x13)); // --ink
        visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(0xfb, 0xfa, 0xf5);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(0x17, 0x17, 0x13));
        visuals.widgets.inactive.bg_fill = Color32::from_rgb(0xf4, 0xf2, 0xeb);
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(0x17, 0x17, 0x13));
        visuals.widgets.hovered.bg_fill = Color32::from_rgb(0xeb, 0xe8, 0xdd);
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(0x17, 0x17, 0x13));
        visuals.widgets.active.bg_fill = Color32::from_rgb(0xd9, 0xf4, 0x4a);
        visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(0x17, 0x17, 0x13));

        ctx.set_visuals(visuals);
    }
}

impl eframe::App for EframeApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = std::time::Instant::now();
        if self.inner.tick(now) {
            ctx.request_repaint();
        }
        if self.inner.stress_tick(now) {
            ctx.request_repaint();
        }
        if self.inner.llm_busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
        }

        if ctx.input(|i| i.modifiers.command && i.key_pressed(Key::Num1)) {
            self.inner.visible_panels.toggle("source");
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(Key::Num2)) {
            self.inner.visible_panels.toggle("messages");
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(Key::Num3)) {
            self.inner.visible_panels.toggle("blocks");
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(Key::Z)) {
            if ctx.input(|i| i.modifiers.shift) {
                self.inner.redo();
            } else {
                self.inner.undo();
            }
        }
        if ctx.input(|i| i.modifiers.command && !i.modifiers.shift && i.key_pressed(Key::Y)) {
            self.inner.redo();
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(Key::S)) {
            self.inner.save_now();
            self.inner.show_toast("Saved locally");
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(Key::O)) {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Markdown", &["md", "txt"])
                .pick_file()
            {
                self.inner.open_file(&path);
            }
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(Key::S)) {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Markdown", &["md", "txt"])
                .set_file_name("document.md")
                .save_file()
            {
                self.inner.save_to_file(&path);
            }
        }

        let mut app = &mut self.inner;
        ui::draw_app(&mut app, ctx);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        storage.set_string("singletext.document", self.inner.serialize_document());
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions::default();
    let _ = options;

    eframe::run_native(
        "SingleText",
        eframe::NativeOptions {
            viewport: eframe::egui::ViewportBuilder::default()
                .with_title("SingleText - Shared Markdown Buffer (Standalone Rust GUI)")
                .with_inner_size(egui::Vec2::new(1200.0, 800.0))
                .with_min_inner_size(egui::Vec2::new(640.0, 480.0)),
            ..Default::default()
        },
        Box::new(|cc| {
            EframeApp::setup_custom_theme(&cc.egui_ctx);
            let saved = cc
                .storage
                .and_then(|s| s.get_string("singletext.document"));
            let initial = SingleTextApp::load_initial_text(saved.as_deref());
            Ok(Box::new(EframeApp {
                inner: SingleTextApp::new(&initial),
            }))
        }),
    )
}
