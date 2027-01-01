mod ui;

use eframe::egui::{self, Color32, Key, Stroke};
use singletext_core::app::SingleTextApp;

struct EframeApp {
	inner: SingleTextApp,
}

impl EframeApp {
	/// Guarantee that the toolbar/button glyphs (▲ ▼ ▶ ◆ ⚙ ✓ ✕ ☐ ↻ 📃 📄 …)
	/// render on every platform. egui bundles `NotoEmoji-Regular` and
	/// `emoji-icon-font` for exactly this; register them as the last-resort
	/// fallbacks for BOTH families so no symbol ever shows up as a missing-glyph
	/// box. This mirrors the design note that the buttons need a symbol-capable
	/// font (the previous agent left font setup to egui's implicit defaults).
	fn setup_fonts(ctx: &egui::Context) {
		let mut fonts = egui::FontDefinitions::default();
		for family in [
			egui::FontFamily::Proportional,
			egui::FontFamily::Monospace,
		] {
			let list = fonts.families.entry(family).or_default();
			// `Hack` (already bundled) is the only family member that covers the
			// geometric glyphs used for toolbar buttons (▲ ▼ ▸ ▾ ◆). `Ubuntu-Light`
			// (the Proportional primary) does not, so without this the `▲▲` / `▼▼`
			// collapse-all buttons render as missing-glyph boxes. `NotoEmoji` /
			// `emoji-icon-font` cover emoji and dingbats (📁 📄 ⚙ ↻ ✖).
			for name in ["Hack", "NotoEmoji-Regular", "emoji-icon-font"] {
				if !list.iter().any(|n| n == name) {
					list.push(name.to_owned());
				}
			}
		}
		ctx.set_fonts(fonts);
	}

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
		} else {
			// Keep the GUI responsive to the native console bridge even when
			// no ordinary egui input is happening.
			ctx.request_repaint_after(std::time::Duration::from_millis(120));
		}

		let input = ctx.input(|i| i.clone());

		if input.modifiers.command && input.key_pressed(Key::Num1) {
			self.inner.visible_panels.toggle("source");
		}
		if input.modifiers.command && input.key_pressed(Key::Num2) {
			self.inner.visible_panels.toggle("messages");
		}
		if input.modifiers.command && input.key_pressed(Key::Num3) {
			self.inner.visible_panels.toggle("blocks");
		}
		if input.modifiers.command && input.key_pressed(Key::Z) {
			if input.modifiers.shift {
				self.inner.redo();
			} else {
				self.inner.undo();
			}
		}
		if input.modifiers.command && !input.modifiers.shift && input.key_pressed(Key::Y) {
			self.inner.redo();
		}
		if input.modifiers.command && !input.modifiers.shift && input.key_pressed(Key::S) {
			self.inner.save_now();
			self.inner.show_toast("Saved locally");
		}
		if input.modifiers.command && input.key_pressed(Key::O) {
			if let Some(path) = rfd::FileDialog::new()
				.add_filter("Markdown", &["md", "txt"])
				.pick_file()
			{
				self.inner.open_file(&path);
			}
		}
		if input.modifiers.command && input.modifiers.shift && input.key_pressed(Key::S) {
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
		self.inner.persist_new_request_stats();
		storage.set_string("singletext.document", self.inner.serialize_document());
	}
}

fn main() -> eframe::Result<()> {
	let args: Vec<String> = std::env::args().collect();
	let console_visible = args.iter().any(|a| matches!(a.as_str(), "--console-visible" | "--show-console" | "--console"));
	SingleTextApp::apply_console_startup_mode(console_visible);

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
			EframeApp::setup_fonts(&cc.egui_ctx);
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
