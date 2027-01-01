use eframe::egui::{
	self, Align, Align2, Color32, CursorIcon, FontId, Layout, Pos2, Sense, Stroke, Vec2,
};
use rfd;
use singletext_core::app::{EditOrigin, PanelDef, SettingsEditorState, SingleTextApp, LogitFrame, PANEL_ORDER};
use singletext_core::backend::BackendKind;
use singletext_core::chatml_parser::{END, START};
use std::time::{Duration, Instant};

/// Map a logit probability (0.0 .. 1.0) to a background colour.
/// High prob → green tint, low prob → red tint.
fn logit_prob_bg(prob: f32) -> Color32 {
	let p = prob.clamp(0.0, 1.0);
	let r = ((1.0 - p) * 180.0 + 60.0) as u8;
	let g = (p * 180.0 + 60.0) as u8;
	Color32::from_rgba_premultiplied(r, g, 80, 55)
}

/// Build an egui LayoutJob that colours each token in `content` according to
/// the corresponding logit frame's probability.  Returns (job, frame_byte_offsets)
/// where frame_byte_offsets[i] is the byte offset of logit_frames[i] in content.
fn build_logit_layout_job(
	content: &str,
	logit_frames: &[LogitFrame],
	wrap_width: f32,
) -> egui::text::LayoutJob {
	let mut job = egui::text::LayoutJob::default();
	job.wrap.max_width = wrap_width;
	let font = FontId::monospace(12.0);
	let ink = Color32::from_rgb(0x17, 0x17, 0x13);
	let mut pos = 0usize;
	for frame in logit_frames {
		let fo = frame.byte_offset;
		// Text gap before this token
		if pos < fo && fo <= content.len() {
			let before = &content[pos..fo];
			if !before.is_empty() {
				job.append(before, 0.0, egui::TextFormat {
					font_id: font.clone(), color: ink, ..Default::default()
				});
			}
			pos = fo;
		}
		// Token
		let tok_end = (fo + frame.token_len).min(content.len());
		if pos < tok_end {
			let token_text = &content[pos..tok_end];
			let prob = if (frame.selected as usize) < frame.count as usize {
				frame.logits[frame.selected as usize].prob
			} else { 0.5 };
			let bg = logit_prob_bg(prob);
			job.append(token_text, 0.0, egui::TextFormat {
				font_id: font.clone(),
				color: ink,
				background: bg,
				..Default::default()
			});
			pos = tok_end;
		}
	}
	// Remaining text after last frame
	if pos < content.len() {
		job.append(&content[pos..], 0.0, egui::TextFormat {
			font_id: font.clone(), color: ink, ..Default::default()
		});
	}
	job
}

/// Find the logit frame index whose byte range covers `char_byte_offset`.
fn find_frame_for_offset(frames: &[LogitFrame], char_byte_offset: usize) -> Option<usize> {
	frames.iter().position(|f| {
		char_byte_offset >= f.byte_offset && char_byte_offset < f.byte_offset + f.token_len
	})
}

/// Char-index to byte-offset converter (works for the message body slice).
fn char_idx_to_byte_offset(text: &str, char_idx: usize) -> usize {
	text.char_indices()
		.nth(char_idx)
		.map(|(off, _)| off)
		.unwrap_or(text.len())
}

pub fn draw_app(app: &mut SingleTextApp, ctx: &egui::Context) {
	// Optimization: parse ChatML at most once per *unchanged* text (previous
	// tree is reused for ID stability). Covers between-frame mutations
	// (LLM streaming, console, stress). Panes re-sync before use, so
	// mid-frame edits from other panes never leave stale body ranges.
	app.sync_chatml_cache();

	draw_topbar(app, ctx);
	draw_statusbar(app, ctx);
	draw_workspace(app, ctx);
	draw_toast(app, ctx);
	draw_bench_panel(app, ctx);
}

fn draw_topbar(app: &mut SingleTextApp, ctx: &egui::Context) {
	egui::TopBottomPanel::top("topbar")
		.exact_height(66.0_f32)
		.frame(
			egui::Frame::none()
				.fill(Color32::from_rgb(0xfb, 0xfa, 0xf5))
				.stroke(Stroke::new(1.0_f32, Color32::from_rgb(0x17, 0x17, 0x13))),
		)
		.show(ctx, |ui| {
			ui.horizontal_centered(|ui| {
				// Brand section
				let (brand_rect, _resp) =
					ui.allocate_exact_size(Vec2::new(265.0, 66.0), Sense::hover());
				let painter = ui.painter();

				// Brand mark 24x32 box
				let mark_rect = egui::Rect::from_min_size(
					brand_rect.left_center() + Vec2::new(22.0, -16.0),
					Vec2::new(24.0, 32.0),
				);
				painter.rect_filled(mark_rect, 0.0, Color32::from_rgb(0xd9, 0xf4, 0x4a));
				painter.rect_stroke(
					mark_rect,
					0.0,
					Stroke::new(2.0_f32, Color32::from_rgb(0x17, 0x17, 0x13)),
				);

				// Animated scan line in mark
				let time = ctx.input(|i| i.time);
				let scan_y = mark_rect.top() + 7.0 + 16.0 * ((time * 2.2).sin() * 0.5 + 0.5) as f32;
				painter.line_segment(
					[
						Pos2::new(mark_rect.left() + 3.0, scan_y),
						Pos2::new(mark_rect.right() - 3.0, scan_y),
					],
					Stroke::new(2.0_f32, Color32::from_rgb(0x17, 0x17, 0x13)),
				);
				ctx.request_repaint_after(Duration::from_millis(33));

				// Brand name & subtitle
				painter.text(
					mark_rect.right_top() + Vec2::new(13.0, 2.0),
					Align2::LEFT_TOP,
					"SingleText",
					FontId::proportional(18.0),
					Color32::from_rgb(0x17, 0x17, 0x13),
				);
				painter.text(
					mark_rect.right_top() + Vec2::new(13.0, 21.0),
					Align2::LEFT_TOP,
					"one buffer / many views",
					FontId::monospace(9.0),
					Color32::from_rgb(0x77, 0x77, 0x6d),
				);

				// Right border of brand area
				painter.line_segment(
					[brand_rect.right_top(), brand_rect.right_bottom()],
					Stroke::new(1.0_f32, Color32::from_rgb(0x17, 0x17, 0x13)),
				);

				// Top actions right-to-left
				ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
					ui.add_space(16.0);

					// Logit mode checkbox (replaces the removed + NEW BLOCK button)
					let mut logit_mode = app.llm_config.logit_mode;
					let logit_cb = ui.checkbox(&mut logit_mode, "logit mode");
					if logit_cb.changed() {
						app.llm_config.logit_mode = logit_mode;
						if logit_mode {
							app.show_toast("Logit mode ON — top-8 logits will be captured");
						} else {
							app.show_toast("Logit mode OFF");
						}
					}

					ui.add_space(8.0);

					// Imagine KV cached: marks the current text as fully
					// cached, the same call a finished LLM reply makes.
					let kv_btn = ui.add(
						egui::Button::new(
							egui::RichText::new("IMAGINE KV")
								.monospace()
								.strong()
								.size(11.0)
								.color(Color32::from_rgb(0x17, 0x17, 0x13)),
						)
						.fill(Color32::from_rgb(0xdf, 0xf3, 0xe6))
						.min_size(Vec2::new(92.0, 36.0)),
					)
					.on_hover_text("Pretend the current text is fully KV-cached");
					if kv_btn.clicked() {
						app.kv_mark_inferred();
					}

					ui.add_space(8.0);

					// Reset button
					let reset_btn = ui.add(
						egui::Button::new(
							egui::RichText::new("RESET")
								.monospace()
								.strong()
								.size(11.0)
								.color(Color32::from_rgb(0x17, 0x17, 0x13)),
						)
						.fill(Color32::TRANSPARENT)
						.min_size(Vec2::new(64.0, 36.0)),
					);
					if reset_btn.clicked() {
						app.reset_document();
					}

					ui.add_space(4.0);





					ui.add_space(4.0);

					let model_btn = ui.add(
						egui::Button::new(
							egui::RichText::new("MODEL")
								.monospace()
								.strong()
								.size(10.0)
								.color(Color32::from_rgb(0x17, 0x17, 0x13)),
						)
						.fill(Color32::TRANSPARENT)
						.min_size(Vec2::new(58.0, 36.0)),
					);
					if model_btn.clicked() {
						if let Some(path) = rfd::FileDialog::new()
							.add_filter("GGUF model", &["gguf"])
							.pick_file()
						{
							app.select_model_path(path);
						}
					}

					let send_text = if app.llm_busy { "LLM…" } else { "SEND LLM" };
					let send_btn = ui.add_enabled(
						!app.llm_busy,
						egui::Button::new(
							egui::RichText::new(send_text)
								.monospace()
								.strong()
								.size(10.0)
								.color(Color32::WHITE),
						)
						.fill(if app.llm_busy {
							Color32::from_rgb(0x77, 0x77, 0x6d)
						} else {
							Color32::from_rgb(0x2f, 0x6f, 0x4f)
						})
						.min_size(Vec2::new(82.0, 36.0)),
					);
					if send_btn.clicked() {
						app.start_llm_chat();
					}

					ui.add_space(8.0);
					// Layout switcher
					draw_layout_switcher(app, ui);

					ui.add_space(8.0);
					// Stress Test button
					let stress_btn = ui.add(
						egui::Button::new(
							egui::RichText::new("▶ STRESS")
								.monospace()
								.strong()
								.size(10.0)
								.color(Color32::WHITE),
						)
						.fill(Color32::from_rgb(0xff, 0x5b, 0x35))
						.min_size(Vec2::new(80.0, 36.0)),
					);
					if stress_btn.clicked() && !app.stress_running {
						app.start_stress_test(1);
					}

					ui.add_space(4.0);
					// Benchmark button
					draw_bench_button(app, ui);

					ui.add_space(8.0);
					// Backend toggle
					draw_backend_toggle(app, ui);

					ui.add_space(8.0);
					// Sync State widget
					draw_sync_state(app, ui);
				});
			});
		});
}

fn draw_sync_state(app: &mut SingleTextApp, ui: &mut egui::Ui) {
	let (rect, _resp) = ui.allocate_exact_size(Vec2::new(140.0, 66.0), Sense::hover());
	let painter = ui.painter();

	// Left border line
	painter.line_segment(
		[rect.left_top(), rect.left_bottom()],
		Stroke::new(1.0_f32, Color32::from_rgb(0xd9, 0xd6, 0xca)),
	);

	let dot_center = rect.left_center() + Vec2::new(24.0, 0.0);
	if app.structure_pending {
		let time = ui.ctx().input(|i| i.time);
		let pulse = ((time * 5.0).sin() * 0.5 + 0.5) as f32;
		painter.circle_filled(
			dot_center,
			7.0 + pulse * 4.0,
			Color32::from_rgba_premultiplied(0xff, 0x5b, 0x35, 80),
		);
		painter.circle_filled(dot_center, 4.0, Color32::from_rgb(0xff, 0x5b, 0x35));
		painter.text(
			dot_center + Vec2::new(14.0, 0.0),
			Align2::LEFT_CENTER,
			"STRUCTURE PENDING",
			FontId::monospace(10.0),
			Color32::from_rgb(0xff, 0x5b, 0x35),
		);
	} else {
		painter.circle_filled(dot_center, 4.0, Color32::from_rgb(0x2c, 0xab, 0x63));
		painter.text(
			dot_center + Vec2::new(14.0, 0.0),
			Align2::LEFT_CENTER,
			"DIRECT SYNC",
			FontId::monospace(10.0),
			Color32::from_rgb(0x17, 0x17, 0x13),
		);
	}
}

fn draw_backend_toggle(app: &mut SingleTextApp, ui: &mut egui::Ui) {
	ui.horizontal(|ui| {
		ui.spacing_mut().item_spacing.x = 0.0;

		ui.label(
			egui::RichText::new("SYNC")
				.monospace()
				.strong()
				.size(8.0)
				.color(Color32::from_rgb(0x77, 0x77, 0x6d)),
		);
		ui.add_space(4.0);

		for (kind, label, width) in [
			(BackendKind::MessageStore, "Msg", 44.0),
			(BackendKind::PieceTable, "Piece", 46.0),
			(BackendKind::SyncPump, "Pump", 46.0),
		] {
			let active = app.backend_kind == kind;
			let color = if active {
				Color32::from_rgb(0xf4, 0xf2, 0xeb)
			} else {
				Color32::from_rgb(0x77, 0x77, 0x6d)
			};
			let button = ui.add(
				egui::Button::new(
					egui::RichText::new(label)
						.monospace()
						.strong()
						.size(9.0)
						.color(color),
				)
				.fill(if active {
					Color32::from_rgb(0x17, 0x17, 0x13)
				} else {
					Color32::TRANSPARENT
				})
				.min_size(egui::Vec2::new(width, 24.0)),
			);
			if button.clicked() && !active {
				app.switch_backend(kind);
			}
		}
	});
}

fn draw_layout_switcher(app: &mut SingleTextApp, ui: &mut egui::Ui) {
	ui.horizontal(|ui| {
		ui.spacing_mut().item_spacing.x = 2.0;

		for panel in PANEL_ORDER {
			draw_panel_toggle(app, ui, ToggleSpec::from_panel(panel));
		}

		ui.add_space(4.0);
		let console_selected = app.console_button_label().starts_with('▼');
		let console_response = draw_visibility_toggle(
			ui,
			app.console_button_label(),
			console_selected,
			Color32::from_rgb(0x18, 0x5b, 0x88),
			Color32::WHITE,
			82.0,
		)
		.on_hover_text("Toggle the native console. While @@ menu is open, console input is menu input; otherwise plain text creates user messages.");
		if console_response.clicked() || toggle_long_action(ui, &console_response) {
			app.toggle_console();
		}
	});
}

#[derive(Clone, Copy)]
struct ToggleSpec {
	key: &'static str,
	label: &'static str,
	active_bg: Color32,
	active_fg: Color32,
	width: f32,
}

impl ToggleSpec {
	fn from_panel(panel: PanelDef) -> Self {
		let (active_bg, active_fg) = panel_toggle_colors(panel.key);
		Self { key: panel.key, label: panel.label, active_bg, active_fg, width: 56.0 }
	}
}

fn panel_toggle_colors(key: &str) -> (Color32, Color32) {
	match key {
		"explorer" => (Color32::from_rgb(0x2f, 0x6f, 0x4f), Color32::WHITE),
		"source" => (Color32::from_rgb(0x17, 0x17, 0x13), Color32::WHITE),
		"messages" => (Color32::from_rgb(0xff, 0x5b, 0x35), Color32::WHITE),
		"blocks" => (Color32::from_rgb(0xd9, 0xf4, 0x4a), Color32::from_rgb(0x17, 0x17, 0x13)),
		_ => (Color32::from_rgb(0xec, 0xe9, 0xde), Color32::from_rgb(0x17, 0x17, 0x13)),
	}
}

fn draw_panel_toggle(app: &mut SingleTextApp, ui: &mut egui::Ui, spec: ToggleSpec) {
	let selected = app.panel_visible(spec.key);
	let response = draw_visibility_toggle(ui, spec.label, selected, spec.active_bg, spec.active_fg, spec.width)
		.on_hover_text("Click toggles this pane. Double-click or long-press shows only this pane.");
	if response.clicked() {
		app.toggle_panel(spec.key);
	}
	if toggle_long_action(ui, &response) {
		app.show_only_panel(spec.key);
	}
}

fn draw_visibility_toggle(
	ui: &mut egui::Ui,
	label: &str,
	selected: bool,
	active_bg: Color32,
	active_fg: Color32,
	width: f32,
) -> egui::Response {
	let text_color = if selected { active_fg } else { Color32::from_rgb(0x17, 0x17, 0x13) };
	let bg_color = if selected { active_bg } else { Color32::from_rgb(0xec, 0xe9, 0xde) };
	ui.add(
		egui::Button::new(
			egui::RichText::new(label)
				.monospace()
				.strong()
				.size(10.0)
				.color(text_color),
		)
		.fill(bg_color)
		.min_size(Vec2::new(width, 28.0))
		.sense(egui::Sense::click_and_drag()),
	)
}

fn toggle_long_action(ui: &egui::Ui, response: &egui::Response) -> bool {
	response.double_clicked()
		|| (response.is_pointer_button_down_on()
			&& ui.ctx().input(|i| {
				i.pointer
					.press_start_time()
					.map_or(false, |start| i.time - start > 0.25)
			}))
}


fn draw_statusbar(app: &mut SingleTextApp, ctx: &egui::Context) {
	egui::TopBottomPanel::bottom("statusbar")
		.exact_height(30.0_f32)
		.frame(
			egui::Frame::none()
				.fill(Color32::from_rgb(0x17, 0x17, 0x13))
				.stroke(Stroke::new(1.0_f32, Color32::from_rgb(0x17, 0x17, 0x13))),
		)
		.show(ctx, |ui| {
			// Computed before the closure: `app` is borrowed mutably here and
			// only immutably inside.
			let kv_label = app.kv_boundary().map(|view| {
				let percent = (view.reusable * 100.0).round() as i32;
				(
					format!("kv {}/{} ({}%)", view.green_end, view.current_length, percent),
					view.dirty,
				)
			});
			ui.horizontal_centered(|ui| {
				ui.add_space(11.0);
				ui.label(
					egui::RichText::new(&app.buffer_status)
						.monospace()
						.strong()
						.size(9.0)
						.color(Color32::from_rgb(0xd9, 0xf4, 0x4a)),
				);
				draw_status_sep(ui);
				ui.label(
					egui::RichText::new(format!("{} chars", app.doc_length()))
						.monospace()
						.strong()
						.size(9.0)
						.color(Color32::from_rgb(0xf4, 0xf2, 0xeb)),
				);
				draw_status_sep(ui);
				ui.label(
					egui::RichText::new(format!("{} blocks", app.blocks.len()))
						.monospace()
						.strong()
						.size(9.0)
						.color(Color32::from_rgb(0xf4, 0xf2, 0xeb)),
				);
				if let Some((label, dirty)) = &kv_label {
					draw_status_sep(ui);
					ui.label(
						egui::RichText::new(label)
							.monospace()
							.strong()
							.size(9.0)
							.color(if *dirty {
								Color32::from_rgb(0xff, 0xb3, 0x9f)
							} else {
								Color32::from_rgb(0x9a, 0xd7, 0xb0)
							}),
					);
				}
				draw_status_sep(ui);
				ui.label(
					egui::RichText::new(&app.llm_status)
						.monospace()
						.strong()
						.size(9.0)
						.color(if app.llm_busy {
							Color32::from_rgb(0xd9, 0xf4, 0x4a)
						} else {
							Color32::from_rgb(0xf4, 0xf2, 0xeb)
						}),
				);
				if !app.request_stats.is_empty() {
					draw_status_sep(ui);
					ui.label(
						egui::RichText::new(&app.stats_status)
							.monospace()
							.strong()
							.size(9.0)
							.color(Color32::from_rgb(0x9a, 0xd7, 0xb0)),
					);
				}
				draw_status_sep(ui);
				ui.label(
					egui::RichText::new(format!("{} direct patches", app.direct_patches))
						.monospace()
						.strong()
						.size(9.0)
						.color(Color32::from_rgb(0xf4, 0xf2, 0xeb)),
				);
				if app.backend_kind == BackendKind::SyncPump {
					draw_status_sep(ui);
					let stats = app.stats();
					let drop_color = if stats.dropped > 0 {
						Color32::from_rgb(0xff, 0x5b, 0x35)
					} else {
						Color32::from_rgb(0x2c, 0xab, 0x63)
					};
					ui.label(
						egui::RichText::new(format!("ops {}/{}", stats.applied, stats.dropped))
							.monospace()
							.strong()
							.size(9.0)
							.color(drop_color),
					);
				}

				ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
					ui.add_space(11.0);
					ui.label(
						egui::RichText::new("structure debounce 500ms")
							.monospace()
							.strong()
							.size(9.0)
							.color(Color32::from_rgb(0xf4, 0xf2, 0xeb)),
					);
					draw_status_sep(ui);
					ui.label(
						egui::RichText::new(&app.save_status)
							.monospace()
							.strong()
							.size(9.0)
							.color(Color32::from_rgb(0xf4, 0xf2, 0xeb)),
					);
					draw_status_sep(ui);
					ui.label(
						egui::RichText::new(&app.cursor_status)
							.monospace()
							.strong()
							.size(9.0)
							.color(Color32::from_rgb(0xf4, 0xf2, 0xeb)),
					);
				});
			});
		});
}

fn draw_status_sep(ui: &mut egui::Ui) {
	ui.add_space(8.0);
	let (rect, _resp) = ui.allocate_exact_size(Vec2::new(1.0, 16.0), Sense::hover());
	ui.painter().line_segment(
		[rect.center_top(), rect.center_bottom()],
		Stroke::new(1.0_f32, Color32::from_rgb(0x3e, 0x3e, 0x38)),
	);
	ui.add_space(8.0);
}

fn draw_explorer_node(
	app: &mut SingleTextApp,
	ui: &mut egui::Ui,
	engine: &singletext_core::explorer::ExplorerEngine,
	active_id: &str,
	path: &std::path::Path,
) {
	if let Ok(entries) = singletext_core::explorer::fs_scan::list_dir(path) {
		for entry in entries {
			let name = entry.name.clone();
			let abs_path = entry.path.clone();
			
			if !singletext_core::llm::supports_gguf() {
				let is_gguf = singletext_core::app::SingleTextApp::is_gguf_path(&abs_path);
				let is_gguf_toml = abs_path.to_string_lossy().ends_with(".gguf.toml");
				if is_gguf || is_gguf_toml {
					continue;
				}
			}

			if entry.is_dir {
				let id = ui.make_persistent_id(&abs_path);
				egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false)
					.show_header(ui, |ui| {
						ui.horizontal(|ui| {
							ui.label("📁");
							ui.label(&name);
							
							let special_root = app.path_is_models(&abs_path) || app.path_is_notes(&abs_path);
							if special_root {
								ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
									let label = if app.path_is_models(&abs_path) { "MODELS" } else { "NOTES" };
									ui.label(egui::RichText::new(label).monospace().strong().size(9.0).color(Color32::from_rgb(0x77, 0x77, 0x6d)));
								});
							} else {
								let mode = engine.folder_mode(&abs_path, active_id);
								let mode_str = if mode.is_empty() { "NONE".to_string() } else { mode.to_uppercase() };
								
								ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
									let label_color = match mode.as_str() {
										"full" => Color32::from_rgb(0x2f, 0x6f, 0x4f),
										"signature" => Color32::from_rgb(0xff, 0x5b, 0x35),
										"..." => Color32::from_rgb(0x91, 0x72, 0xb8),
										_ => Color32::from_rgb(0x77, 0x77, 0x6d),
									};
									
									if ui.add(egui::Button::new(egui::RichText::new(&mode_str).monospace().strong().size(9.0).color(Color32::WHITE)).fill(label_color)).clicked() {
										let target_mode = match mode.as_str() {
											"" | "none" => "full",
											"full" => "signature",
											_ => "none",
										};
										fn apply_all_files(app: &mut SingleTextApp, engine: &singletext_core::explorer::ExplorerEngine, active_id: &str, dir: &std::path::Path, target: &str) {
											if let Ok(sub_entries) = singletext_core::explorer::fs_scan::list_dir(dir) {
												for s in sub_entries {
													if s.is_dir {
														apply_all_files(app, engine, active_id, &s.path, target);
													} else {
														let tree = singletext_core::chatml_parser::parse(&app.source_text, None);
														let _ = engine.set_mode(app.backend.as_mut(), &s.path, &tree, active_id, target, None);
														app.source_text = app.backend.text();
														app.revision += 1;
													}
												}
											}
										}
										apply_all_files(app, engine, active_id, &abs_path, target_mode);
									}
								});
							}
						});
					})
					.body(|ui| {
						draw_explorer_node(app, ui, engine, active_id, &abs_path);
					});
			} else {
				ui.horizontal(|ui| {
					ui.add_space(16.0);
					ui.label("📄");
					let in_models = app.path_is_models(&abs_path);
					let in_notes = app.path_is_notes(&abs_path);
					let abs_str = abs_path.to_string_lossy();
					let is_gguf = singletext_core::app::SingleTextApp::is_gguf_path(&abs_path);
					let is_toml = abs_path.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("toml")).unwrap_or(false);
					let is_model_file = in_models && (is_gguf || is_toml);
					// Selected model -> blue; resident model -> green (green wins,
					// FFI builds only — `loaded_model_path()` is None without the
					// llama-cpp feature). Provider json rows are active when
					// their base_url+model matches the current provider.
					let is_active_model = app.config_row_is_active(&abs_path);
					let is_loaded_model = app.llm_loaded_path()
						.map(|lp| singletext_core::app::SingleTextApp::model_row_matches(&lp, &abs_path))
						.unwrap_or(false);
					let is_loading_this = app.llm_loading && is_active_model && !is_loaded_model;
					let display_name = if in_models {
						app.model_stats_label_for_path(&abs_path)
							.map(|stats| format!("{}  ·  {}", name, stats))
							.unwrap_or_else(|| name.clone())
					} else {
						name.clone()
					};
					let name_text = if is_loaded_model {
						egui::RichText::new(&display_name).monospace().strong().background_color(Color32::from_rgb(0xdc, 0xef, 0xe2))
					} else if is_active_model {
						egui::RichText::new(&display_name).monospace().strong().background_color(Color32::from_rgb(0xdb, 0xeb, 0xf8))
					} else {
						egui::RichText::new(&display_name)
					};
					let name_response = ui.add(egui::Label::new(name_text).sense(egui::Sense::click()));
					if name_response.clicked() {
						if abs_path.to_string_lossy().ends_with(".provider.json") {
							app.select_provider_file(&abs_path);
							ui.ctx().request_repaint();
						} else if is_gguf || (in_models && is_toml && !matches!(app.resolve_companion_target(&abs_path), singletext_core::app::CompanionModelTarget::None)) {
							// Click = select (blue) + load/unload in FFI builds.
							let status = app.click_model_row(abs_path.clone());
							if !status.is_empty() { app.llm_status = status.clone(); }
							ui.ctx().request_repaint();
						} else if is_toml {
							app.open_file(&abs_path);
							ui.ctx().request_repaint();
						}
					}

					ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
						if in_models {
							if abs_path.to_string_lossy().ends_with(".provider.json") {
								// Config file: mode cell toggles the config
								// editor (EDIT/HIDE), like the ◇ provider rows.
								let editor_open = app.settings_editor_open_for(&abs_path);
								let toggle_label = if editor_open { "HIDE" } else { "EDIT" };
								if ui.add(egui::Button::new(egui::RichText::new(toggle_label).monospace().strong().size(9.0).color(Color32::WHITE)).fill(if editor_open { Color32::from_rgb(0x18, 0x5b, 0x88) } else { Color32::from_rgb(0x77, 0x77, 0x6d) })).clicked() {
									app.toggle_settings_editor(&abs_path);
									ui.ctx().request_repaint();
								}
							} else if is_gguf || (is_toml && !matches!(app.resolve_companion_target(&abs_path), singletext_core::app::CompanionModelTarget::None)) {
								// "loading…" indicator while the background load runs.
								if is_loading_this {
									ui.label(egui::RichText::new("LOADING…").monospace().strong().size(9.0).color(Color32::from_rgb(0x18, 0x5b, 0x88)));
								}
								// Mode cell: toggle the editor-only settings
								// strip (show/hide). Never opens the chat doc.
								let editor_open = app.settings_editor_open_for(&abs_path);
								let toggle_label = if editor_open { "HIDE" } else { "EDIT" };
								if ui.add(egui::Button::new(egui::RichText::new(toggle_label).monospace().strong().size(9.0).color(Color32::WHITE)).fill(if editor_open { Color32::from_rgb(0x18, 0x5b, 0x88) } else { Color32::from_rgb(0x77, 0x77, 0x6d) })).clicked() {
									app.toggle_settings_editor(&abs_path);
									ui.ctx().request_repaint();
								}
								// ⚙ alias for the same toggle.
								if ui.add(egui::Button::new(egui::RichText::new("⚙").monospace().strong().size(11.0).color(Color32::WHITE)).fill(Color32::from_rgb(0x77, 0x77, 0x6d))).clicked() {
									app.toggle_settings_editor(&abs_path);
									ui.ctx().request_repaint();
								}
							}
						} else if in_notes && singletext_core::app::SingleTextApp::is_note_template_path(&abs_path) {
							let role = singletext_core::app::SingleTextApp::infer_role_from_note_path(&abs_path);
							if ui.add(egui::Button::new(egui::RichText::new(format!("ADD {role}")).monospace().strong().size(9.0).color(Color32::WHITE)).fill(Color32::from_rgb(0xff, 0x5b, 0x35))).clicked() {
								app.add_note_template_to_chat(&abs_path);
							}
						} else {
							let mode = engine.mode_for(&abs_path, active_id);
							let mode_str = if mode.is_empty() { "NONE".to_string() } else { mode.to_uppercase() };
							let label_color = match mode.as_str() {
								"full" => Color32::from_rgb(0x2f, 0x6f, 0x4f),
								"signature" => Color32::from_rgb(0xff, 0x5b, 0x35),
								_ => Color32::from_rgb(0x77, 0x77, 0x6d),
							};
							if ui.add(egui::Button::new(egui::RichText::new(&mode_str).monospace().strong().size(9.0).color(Color32::WHITE)).fill(label_color)).clicked() {
								let tree = singletext_core::chatml_parser::parse(&app.source_text, None);
								let _ = engine.cycle(app.backend.as_mut(), &abs_path, &tree, active_id, None);
								app.source_text = app.backend.text();
								app.revision += 1;
							}
						}
					});
				});
			}
		}
	}
}

fn draw_explorer_pane(app: &mut SingleTextApp, ui: &mut egui::Ui) {
	egui::Frame::none()
		.fill(Color32::from_rgb(0xfb, 0xfa, 0xf5))
		.show(ui, |ui| {
			// Pane heading
			egui::Frame::none()
				.inner_margin(egui::Margin::symmetric(15.0, 12.0))
				.show(ui, |ui| {
					ui.horizontal(|ui| {
						ui.spacing_mut().item_spacing.x = 8.0;
						ui.label(
							egui::RichText::new("04")
								.monospace()
								.strong()
								.size(10.0)
								.color(Color32::from_rgb(0x2f, 0x6f, 0x4f)),
						);
						ui.label(
							egui::RichText::new("EXPLORER")
								.monospace()
								.strong()
								.size(10.0)
								.color(Color32::from_rgb(0x17, 0x17, 0x13)),
						);
						
						// Use the cached tree, refreshed in case another pane
						// edited the text earlier this frame.
						app.sync_chatml_cache();
						let chatml_tree = app.cached_chatml.as_ref().expect("Tree should be cached in draw_app");
						let messages = &chatml_tree.messages;
						let active_id = app.active_message_id.clone()
							.or_else(|| messages.last().map(|m| m.id.clone()))
							.unwrap_or_default();
						
						if let Some(msg) = messages.iter().find(|m| m.id == active_id) {
							ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
								ui.label(
									egui::RichText::new(format!("Target: {} #{}", msg.role, msg.ordinal + 1))
										.monospace()
										.size(9.0)
										.color(Color32::from_rgb(0x77, 0x77, 0x6d)),
								);
							});
						}
					});
				});

			// Separator
			let (sep_rect, _) =
				ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
			ui.painter()
				.rect_filled(sep_rect, 0.0, Color32::from_rgb(0xd9, 0xd6, 0xca));

			ui.add_space(8.0);

			// Folder / model import actions
			ui.horizontal(|ui| {
				ui.add_space(15.0);
				if ui.button("ADD FOLDER").clicked() {
					if let Some(path) = rfd::FileDialog::new().pick_folder() {
						app.add_user_explorer_root(path);
						ui.ctx().request_repaint();
					}
				}
				if singletext_core::llm::supports_gguf() {
					if ui.button("ADD MODEL").clicked() {
						if let Some(path) = rfd::FileDialog::new().add_filter("GGUF model", &["gguf"]).pick_file() {
							app.select_model_path(path);
							ui.ctx().request_repaint();
						}
					}
				}
				
				ui.label("↻");
				if ui.button("local API").clicked() {
					app.action_local_api();
					ui.ctx().request_repaint();
				}
				if ui.button("online").clicked() {
					app.action_online_api();
					ui.ctx().request_repaint();
				}
				if ui.button("config").clicked() {
					app.action_config_api();
					ui.ctx().request_repaint();
				}
				if ui.button("x").clicked() {
					app.action_clear_virtual_providers();
					ui.ctx().request_repaint();
				}
			});

			ui.add_space(8.0);
			let (sep_rect2, _) =
				ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
			ui.painter()
				.rect_filled(sep_rect2, 0.0, Color32::from_rgb(0xd9, 0xd6, 0xca));

			// Root listings: persistent _notes + _models, plus user-added roots.
			let roots = app.explorer_roots.clone();
			if roots.is_empty() {
				ui.horizontal(|ui| {
					ui.add_space(15.0);
					ui.label("No explorer roots. Use ADD FOLDER.");
				});
			} else {
				// Use the cached tree, refreshed in case another pane edited
				// the text earlier this frame.
				app.sync_chatml_cache();
				let chatml_tree = app.cached_chatml.as_ref().expect("Tree should be cached in draw_app");
				let active_id = app.active_message_id.clone()
					.or_else(|| chatml_tree.messages.last().map(|m| m.id.clone()))
					.unwrap_or_default();

				egui::ScrollArea::vertical()
					.id_salt("explorer_scroll")
					.show(ui, |ui| {
						for root in roots {
							let label = app.root_label(&root);
							let store_path = root.join(".state/attachments.json");
							let store = singletext_core::explorer::store::AttachmentStore::new(Some(store_path));
							let engine = singletext_core::explorer::ExplorerEngine::new(root.clone(), store);
							if app.path_is_models(&root) {
								let id = ui.make_persistent_id(("explorer_root", &root));
								egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true)
									.show_header(ui, |ui| {
										ui.horizontal(|ui| {
											ui.label("📁");
											ui.label(egui::RichText::new(label).monospace().strong());
											ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
												ui.label(egui::RichText::new(singletext_core::app::SingleTextApp::display_path(&root)).monospace().size(8.0).color(Color32::from_rgb(0x77, 0x77, 0x6d)));
											});
										});
									})
									.body(|ui| {
										for provider in app.virtual_model_providers.clone() {
											// Click the NAME to select the active model
											// (blue highlight); the mode column toggles
											// the config editor (EDIT/HIDE).
											let active = app.llm_config.base_url == provider.base_url && app.llm_config.model == provider.model;
											let saved = app.provider_settings_path(&provider).map(|p| p.exists()).unwrap_or(false);
											let settings_path = app.provider_settings_path(&provider);
											let editor_open = settings_path.as_ref().map(|p| app.settings_editor_open_for(p)).unwrap_or(false);
											ui.horizontal(|ui| {
												ui.add_space(16.0);
												ui.label("◇");
												let name_text = egui::RichText::new(provider.label())
													.monospace()
													.strong()
													.background_color(if active { Color32::from_rgb(0xdb, 0xeb, 0xf8) } else { Color32::TRANSPARENT });
												if ui.add(egui::Label::new(name_text).sense(egui::Sense::click())).clicked() {
													if saved {
														app.select_provider_descriptor(&provider);
													} else {
														app.save_provider_descriptor(&provider);
													}
													ui.ctx().request_repaint();
												}
												ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
													// Mode column: EDIT/HIDE -> config editor.
													let toggle_label = if editor_open { "HIDE" } else { "EDIT" };
													if ui.add(egui::Button::new(egui::RichText::new(toggle_label).monospace().strong().size(9.0).color(Color32::WHITE)).fill(if editor_open { Color32::from_rgb(0x18, 0x5b, 0x88) } else { Color32::from_rgb(0x77, 0x77, 0x6d) })).clicked() {
														if let Some(p) = settings_path.clone() {
															app.toggle_settings_editor(&p);
															ui.ctx().request_repaint();
														}
													}
													if !saved {
														if ui.add(egui::Button::new(egui::RichText::new("SAVE").monospace().strong().size(9.0).color(Color32::WHITE)).fill(Color32::from_rgb(0x2f, 0x6f, 0x4f))).clicked() {
															app.save_provider_descriptor(&provider);
															ui.ctx().request_repaint();
														}
													}
												});
										});
									}
										draw_explorer_node(app, ui, &engine, &active_id, &root);
									ui.separator();
								});
								continue;
							}
							let id = ui.make_persistent_id(("explorer_root", &root));
							egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true)
								.show_header(ui, |ui| {
									ui.horizontal(|ui| {
										ui.label("📁");
										ui.label(egui::RichText::new(label).monospace().strong());
										ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
											ui.label(egui::RichText::new(singletext_core::app::SingleTextApp::display_path(&root)).monospace().size(8.0).color(Color32::from_rgb(0x77, 0x77, 0x6d)));
										});
									});
								})
								.body(|ui| {
									draw_explorer_node(app, ui, &engine, &active_id, &root);
								});
						}
					});
			}
		});
}

fn draw_workspace(app: &mut SingleTextApp, ctx: &egui::Context) {
	egui::CentralPanel::default()
		.frame(egui::Frame::none().fill(Color32::from_rgb(0xf4, 0xf2, 0xeb)))
		.show(ctx, |ui| {
			let vis_source = app.visible_panels.source;
			let vis_messages = app.visible_panels.messages;
			let vis_blocks = app.visible_panels.blocks;
			let vis_explorer = app.visible_panels.explorer;
			let count = app.visible_panels.count();

			// If only one panel visible, draw it full width
			if count == 1 {
				if vis_source {
					draw_source_pane(app, ui);
				} else if vis_messages {
					draw_messages_pane(app, ui);
				} else if vis_blocks {
					draw_blocks_pane(app, ui);
				} else if vis_explorer {
					draw_explorer_pane(app, ui);
				}
				return;
			}

			// 2, 3 or 4 panels visible – horizontal split
			let pane_height = ui.available_height();
			let total_spacing = 7.0 * (count as f32 - 1.0);
			let available_width = ui.available_width() - total_spacing;

			// Determine order from the shared core panel-order definition.
			let panels = app.ordered_visible_panel_keys();
			
				// Map pane_weights (PANEL_ORDER) to visible weights
				let panel_order: Vec<&str> = singletext_core::app::PANEL_ORDER.iter().map(|p| p.key).collect();
				let mut visible_weights: Vec<f32> = panels.iter().map(|k| {
					let idx = panel_order.iter().position(|&x| x == *k).unwrap_or(0);
					app.pane_weights.get(idx).copied().unwrap_or(1.0)
				}).collect();
			
			ui.horizontal(|ui| {
				ui.spacing_mut().item_spacing.x = 0.0;
				for (idx, panel) in panels.iter().enumerate() {
					let total_w: f32 = visible_weights.iter().sum();
					let pane_w = if total_w > 0.0 { (available_width * visible_weights[idx] / total_w).max(120.0) } else { available_width / panels.len() as f32 };
					ui.allocate_ui_with_layout(
						Vec2::new(pane_w, pane_height),
						Layout::top_down(Align::Min),
						|ui| match *panel {
							"source" => draw_source_pane(app, ui),
							"messages" => draw_messages_pane(app, ui),
							"blocks" => draw_blocks_pane(app, ui),
							"explorer" => draw_explorer_pane(app, ui),
							_ => {}
						},
					);

					// Divider except after last
					if idx < panels.len() - 1 {
						let (divider_rect, resp) =
							ui.allocate_exact_size(Vec2::new(7.0, pane_height), Sense::drag());
						let painter = ui.painter();
						
						// Drag divider to resize panels
						if resp.dragged() {
							let delta = resp.drag_delta().x;
							if delta.abs() > 0.5 {
								let total_w: f32 = visible_weights.iter().sum();
								if total_w > 0.0 {
									let shift = delta / available_width * total_w;
									let c_idx = idx;
									let n_idx = idx + 1;
									if c_idx < visible_weights.len() - 1 {
										visible_weights[c_idx] = (visible_weights[c_idx] + shift).max(0.2);
										visible_weights[n_idx] = (visible_weights[n_idx] - shift).max(0.2);
										let panel_order: Vec<&str> = singletext_core::app::PANEL_ORDER.iter().map(|p| p.key).collect();
										if let Some(c_orig) = panel_order.iter().position(|&x| x == panels[c_idx]) {
											if let Some(n_orig) = panel_order.iter().position(|&x| x == panels[n_idx]) {
												app.pane_weights[c_orig] = visible_weights[c_idx];
												app.pane_weights[n_orig] = visible_weights[n_idx];
											}
										}
									}
								}
							}
						}

						let is_active = resp.hovered() || resp.dragged();
						painter.rect_filled(
							divider_rect,
							0.0,
							if is_active {
								Color32::from_rgb(0xd9, 0xf4, 0x4a)
							} else {
								Color32::from_rgb(0xeb, 0xe8, 0xdd)
							},
						);
						painter.line_segment(
							[divider_rect.left_top(), divider_rect.left_bottom()],
							Stroke::new(1.0_f32, Color32::from_rgb(0x17, 0x17, 0x13)),
						);
						painter.line_segment(
							[divider_rect.right_top(), divider_rect.right_bottom()],
							Stroke::new(1.0_f32, Color32::from_rgb(0x17, 0x17, 0x13)),
						);
						if resp.hovered() || resp.dragged() {
							ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
						}
					}
				}
			});
		});
}

fn draw_source_pane(app: &mut SingleTextApp, ui: &mut egui::Ui) {
	egui::Frame::none()
		.fill(Color32::from_rgb(0xfb, 0xfa, 0xf5))
		.show(ui, |ui| {
			// Pane heading
			egui::Frame::none()
				.inner_margin(egui::Margin::symmetric(15.0, 12.0))
				.show(ui, |ui| {
					ui.horizontal(|ui| {
						ui.spacing_mut().item_spacing.x = 8.0;
						ui.label(
							egui::RichText::new("01")
								.monospace()
								.strong()
								.size(10.0)
								.color(Color32::from_rgb(0xff, 0x5b, 0x35)),
						);
						ui.label(
							egui::RichText::new("SHARED SOURCE")
								.monospace()
								.strong()
								.size(10.0)
								.color(Color32::from_rgb(0x17, 0x17, 0x13)),
						);
						ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
							ui.label(
								egui::RichText::new("Tab inserts one tab")
									.size(9.0)
									.color(Color32::from_rgb(0x77, 0x77, 0x6d)),
							);
						});
					});
				});

			// Separator
			let (sep_rect, _) =
				ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
			ui.painter()
				.rect_filled(sep_rect, 0.0, Color32::from_rgb(0xd9, 0xd6, 0xca));

			let editor_rect = ui.available_rect_before_wrap();

			egui::ScrollArea::both()
				.id_salt("source_scroll")
				.max_height(editor_rect.height())
				.show(ui, |ui| {
					let mut text = app.source_text.clone();

					// KV-cache highlight: green up to the first divergence from
					// the text as it stood at the last inference, pink after.
					// egui has no range styling on TextEdit, so we hand it a
					// layouter that builds the two runs itself.
					// SKIPPED when logit_mode is active (logit probability coloring
					// takes priority in the messages pane instead).
					let kv_split = if app.llm_config.logit_mode { None } else { app.kv_boundary().map(|view| view.green_end) };
					// egui 0.29 hands the layouter a &str; later versions pass
					// a &dyn TextBuffer instead.
					let mut layouter = |ui: &egui::Ui, content: &str, wrap_width: f32| {
						let mut job = egui::text::LayoutJob::default();
						job.wrap.max_width = wrap_width;
						let font = FontId::monospace(14.0);
						let ink = Color32::from_rgb(0x17, 0x17, 0x13);
						match kv_split {
							// Clamp: the document can shrink between the
							// boundary computation and this layout pass, and a
							// stale index would panic on slicing.
							Some(split) if split <= content.len()
								&& content.is_char_boundary(split) => {
								let green = egui::TextFormat {
									font_id: font.clone(),
									color: ink,
									background: Color32::from_rgb(0xdf, 0xf3, 0xe6),
									..Default::default()
								};
								let pink = egui::TextFormat {
									font_id: font.clone(),
									color: ink,
									background: Color32::from_rgb(0xff, 0xe4, 0xdc),
									..Default::default()
								};
								job.append(&content[..split], 0.0, green);
								job.append(&content[split..], 0.0, pink);
							}
							_ => {
								job.append(
									content,
									0.0,
									egui::TextFormat {
										font_id: font.clone(),
										color: ink,
										..Default::default()
									},
								);
							}
						}
						ui.fonts(|f| f.layout_job(job))
					};

					let response = ui.add_sized(
						Vec2::new(editor_rect.width(), editor_rect.height()),
						egui::TextEdit::multiline(&mut text)
							.font(FontId::monospace(14.0))
							.frame(false)
							.lock_focus(true)
							.margin(egui::Margin::symmetric(24.0, 20.0))
							.desired_width(f32::INFINITY)
							.layouter(&mut layouter),
					);

					if response.changed() {
						let (start, end, inserted) =
							SingleTextApp::fallback_diff(&app.source_text, &text);
						app.source_text = text;
						app.apply_transaction(start, end, &inserted, EditOrigin::Source, true);
					}

					if response.has_focus() {
						if let Some(state) = egui::TextEdit::load_state(ui.ctx(), response.id) {
							if let Some(range) = state.cursor.char_range() {
								let c_idx = range.primary.index;
								app.cursor_status = format!("source cursor {}", c_idx);
							}
						}
					}
				});

			// Syntax key overlay at bottom right
			let painter = ui.painter();
			let overlay_size = Vec2::new(175.0, 42.0);
			if editor_rect.width() > overlay_size.x + 30.0
				&& editor_rect.height() > overlay_size.y + 30.0
			{
				let overlay_rect = egui::Rect::from_min_size(
					editor_rect.right_bottom() - overlay_size - Vec2::new(18.0, 16.0),
					overlay_size,
				);
				painter.rect_filled(
					overlay_rect,
					0.0,
					Color32::from_rgba_premultiplied(0xf4, 0xf2, 0xeb, 235),
				);
				painter.line_segment(
					[overlay_rect.left_top(), overlay_rect.left_bottom()],
					Stroke::new(2.0_f32, Color32::from_rgb(0xff, 0x5b, 0x35)),
				);
				painter.text(
					overlay_rect.left_top() + Vec2::new(9.0, 6.0),
					Align2::LEFT_TOP,
					"name on previous line\n``` opens / closes block",
					FontId::monospace(9.0),
					Color32::from_rgb(0x77, 0x77, 0x6d),
				);
			}
		});
}

fn draw_messages_pane(app: &mut SingleTextApp, ui: &mut egui::Ui) {
	// Use the cached tree, refreshed in case the source/blocks/explorer
	// panes edited the text earlier this frame (otherwise body slices land
	// at shifted offsets = one frame of garbled text = "blinking").
	app.sync_chatml_cache();
	let messages = std::rc::Rc::new(
		app.cached_chatml
			.as_ref()
			.expect("Tree should be cached in draw_app")
			.messages
			.clone(),
	);
	let message_count = messages.len();

	egui::Frame::none()
		.fill(Color32::from_rgb(0xf4, 0xf2, 0xeb))
		.show(ui, |ui| {
			egui::Frame::none()
				.fill(Color32::from_rgb(0xfb, 0xfa, 0xf5))
				.inner_margin(egui::Margin::symmetric(15.0, 12.0))
				.show(ui, |ui| {
					ui.horizontal(|ui| {
						ui.spacing_mut().item_spacing.x = 8.0;
						ui.label(
							egui::RichText::new("02")
								.monospace()
								.strong()
								.size(10.0)
								.color(Color32::from_rgb(0xff, 0x5b, 0x35)),
						);
						ui.label(
							egui::RichText::new("MESSAGES (ChatML)")
								.monospace()
								.strong()
								.size(10.0)
								.color(Color32::from_rgb(0x17, 0x17, 0x13)),
						);

						if ui.button("OPEN").clicked() {
							if let Some(path) = rfd::FileDialog::new()
								.add_filter("Markdown", &["md", "txt"])
								.pick_file()
							{
								app.add_note_template_to_chat(&path);
								ui.ctx().request_repaint();
							}
						}
						if ui.button("NEW").clicked() {
							app.append_chat_message("user", "", singletext_core::app::EditOrigin::System("new-message".to_string()));
							ui.ctx().request_repaint();
						}
						
						if ui.button("▲▲").clicked() {
							for m in messages.iter() {
								app.collapsed_messages.insert(m.id.clone());
							}
						}
						if ui.button("▼▼").clicked() {
							app.collapsed_messages.clear();
						}

						ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
							ui.label(
								egui::RichText::new(format!("{} msgs", message_count))
									.size(9.0)
									.color(Color32::from_rgb(0x77, 0x77, 0x6d)),
							);
						});
					});
				});

			let (sep_rect, _) =
				ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
			ui.painter()
				.rect_filled(sep_rect, 0.0, Color32::from_rgb(0xd9, 0xd6, 0xca));

			egui::ScrollArea::vertical()
				.id_salt("messages_scroll")
				.max_height(ui.available_height())
				.show(ui, |ui| {
					if messages.is_empty() {
						ui.add_space(ui.available_height() * 0.3);
						ui.vertical_centered(|ui| {
							ui.label(
								egui::RichText::new("No ChatML messages yet")
									.strong()
									.size(18.0)
									.color(Color32::from_rgb(0x17, 0x17, 0x13)),
							);
							ui.add_space(8.0);
							ui.label(
								egui::RichText::new(format!("Add {}system and {} in source. Messages are editable projections.", START, END))
									.monospace()
									.size(10.0)
									.color(Color32::from_rgb(0x77, 0x77, 0x6d)),
							);
						});
					} else {
						let source_text = app.source_text.clone();
						for (index, msg) in messages.iter().enumerate() {
							let msg_id = msg.id.clone();
							let body_end = msg.body_end.min(source_text.len());
							let body_start = msg.body_start.min(body_end);
							let original_body = &source_text[body_start..body_end];

							let is_collapsed = app.collapsed_messages.contains(&msg_id);

							ui.push_id(&msg_id, |ui| {
								egui::Frame::none()
									.fill(Color32::from_rgb(0xfb, 0xfa, 0xf5))
									.stroke(Stroke::new(1.0_f32, Color32::from_rgb(0xd9, 0xd6, 0xca)))
									.inner_margin(egui::Margin::symmetric(12.0, 10.0))
									.show(ui, |ui| {
										ui.horizontal(|ui| {
											let toggle_char = if is_collapsed { "▸" } else { "▼" };
											if ui.button(egui::RichText::new(toggle_char).monospace()).clicked() {
												if is_collapsed {
													app.collapsed_messages.remove(&msg_id);
												} else {
													app.collapsed_messages.insert(msg_id.clone());
												}
											}

											ui.label(
												egui::RichText::new(format!("{:02}", index + 1))
													.monospace()
													.strong()
													.size(9.0)
													.color(Color32::from_rgb(0xff, 0x5b, 0x35)),
											);

										let role_label = ui.add(
											egui::Label::new(
												egui::RichText::new(&msg.role)
													.strong()
													.size(12.0)
													.color(Color32::from_rgb(0x17, 0x17, 0x13))
													.underline(),
											)
											.sense(egui::Sense::click())
										);
										if role_label.clicked() {
											app.cycle_message_role(&msg_id);
										}

										ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
											if ui.button(egui::RichText::new("✕").monospace()).clicked() {
												app.delete_message(&msg_id);
											}
											if index < message_count - 1 {
												if ui.button(egui::RichText::new("▼").monospace()).clicked() {
													app.move_message(&msg_id, 1);
												}
											}
											if index > 0 {
												if ui.button(egui::RichText::new("▲").monospace()).clicked() {
													app.move_message(&msg_id, -1);
												}
											}
											if ui.button("SAVE").clicked() {
												if let Some(path) = rfd::FileDialog::new()
													.add_filter("Markdown", &["md", "txt"])
													.set_file_name("message.md")
													.save_file()
												{
													let _ = std::fs::write(&path, original_body);
													app.show_toast(&format!("Saved message to {}", singletext_core::app::SingleTextApp::display_path(&path)));
												}
											}

											let state = if msg.closed { "CLOSED" } else { "UNFINISHED" };
											ui.label(
												egui::RichText::new(format!("{}  {}:{}", state, body_start, body_end))
													.monospace()
													.size(8.0)
													.color(Color32::from_rgb(0x77, 0x77, 0x6d)),
											);
										});
									});
									ui.add_space(4.0);

									if !is_collapsed {
												// MUST be an owned String: TextEdit takes &mut dyn TextBuffer
												// and &str is egui's *immutable* TextBuffer (no edits ever
												// apply, no caret is painted). Passing &str here is what
												// broke message editing ("lost cursor") in rust_86.
												let mut body = original_body.to_string();

												// Logit mode: apply probability-coloured layouter to
												// the last assistant message when frames exist.
												let is_logit_msg = app.llm_config.logit_mode
													&& msg.role == "assistant"
													&& !app.logit_frames.is_empty()
													&& index == message_count - 1;

												let response = if is_logit_msg {
													let frames = app.logit_frames.clone();
													let mut logit_layouter = |ui: &egui::Ui, content: &str, wrap_width: f32| {
														let job = build_logit_layout_job(content, &frames, wrap_width);
														ui.fonts(|f| f.layout_job(job))
													};
													ui.add_sized(
														Vec2::new(ui.available_width(), 120.0),
														egui::TextEdit::multiline(&mut body)
															.font(FontId::monospace(12.0))
															.frame(false)
															.lock_focus(true)
															.desired_width(f32::INFINITY)
															.margin(egui::Margin::symmetric(14.0, 10.0))
															.layouter(&mut logit_layouter),
													)
												} else {
													ui.add_sized(
														Vec2::new(ui.available_width(), 120.0),
														egui::TextEdit::multiline(&mut body)
															.font(FontId::monospace(12.0))
															.frame(false)
															.lock_focus(true)
															.desired_width(f32::INFINITY)
															.margin(egui::Margin::symmetric(14.0, 10.0)),
													)
												};

									// Don't force-focus the assistant message in logit mode —
											// it fights the user's cursor placement and causes blinking.
											if !is_logit_msg && app.active_message_id.as_ref() == Some(&msg_id) && app.draft_text.is_empty() {
												if !response.has_focus() {
													response.request_focus();
												}
											}

											if response.changed() {
											let (start, end, inserted) =
												SingleTextApp::fallback_diff(original_body, &body);
											app.apply_transaction(
												body_start + start,
												body_start + end,
												&inserted,
												EditOrigin::Block(format!("message:{}", msg_id)),
												true,
											);
											let _ = app.handle_editor_command_input(&msg_id, &body);
										}

											if response.has_focus() {
												app.active_message_id = Some(msg_id.clone());
												if let Some(state) = egui::TextEdit::load_state(ui.ctx(), response.id) {
													if let Some(range) = state.cursor.char_range() {
														let c_idx = range.primary.index;
														app.cursor_status = format!("message cursor {}", c_idx);
													}
												}
											}

										// Logit alternatives panel: shows the 8 logits for the
										// token under the cursor when in logit mode.
										// ALWAYS shown (not just when focused) to avoid blink.
										if is_logit_msg {
											// Try to find the frame from cursor position; fall back to last frame.
											let fi_opt = if response.has_focus() {
												if let Some(state) = egui::TextEdit::load_state(ui.ctx(), response.id) {
													if let Some(range) = state.cursor.char_range() {
														let cursor_byte = char_idx_to_byte_offset(original_body, range.primary.index);
														find_frame_for_offset(&app.logit_frames, cursor_byte)
													} else { None }
												} else { None }
											} else { None };
											let fi = fi_opt.unwrap_or(app.logit_frames.len().saturating_sub(1));
											let frame_c = app.logit_frames.clone();
											let frame = &frame_c[fi];
											egui::Frame::none()
												.fill(Color32::from_rgb(0xf4, 0xf2, 0xeb))
												.stroke(Stroke::new(1.0_f32, Color32::from_rgb(0xd9, 0xd6, 0xca)))
												.inner_margin(egui::Margin::symmetric(10.0, 8.0))
												.show(ui, |ui| {
													ui.horizontal_wrapped(|ui| {
														ui.label(
															egui::RichText::new(format!("logit #{}: {:?}  (p={:.3})",
																fi + 1,
																&frame.logits[frame.selected as usize].token,
																frame.logits[frame.selected as usize].prob,
															)).monospace().strong().size(10.0),
														);
														ui.separator();
														for li in 0..frame.count as usize {
															let entry = &frame_c[fi].logits[li];
															let is_sel = li == frame_c[fi].selected as usize;
															let bg = logit_prob_bg(entry.prob);
															let label = format!("{} {:.1}%", entry.token, entry.prob * 100.0);
															let btn = ui.add(
																egui::Button::new(
																	egui::RichText::new(&label)
																		.monospace().strong().size(9.0)
																		.color(if is_sel { Color32::WHITE } else { Color32::from_rgb(0x17, 0x17, 0x13) }),
																)
																.fill(if is_sel { Color32::from_rgb(0x17, 0x17, 0x13) } else { bg })
															);
															if btn.clicked() && !is_sel {
																app.select_alternative_logit(fi, li);
															}
														}
													});
												});
										}

											// Parse and render inline media references
											let media_refs = singletext_core::explorer::find_media_references(&original_body);
										if !media_refs.is_empty() {
											ui.add_space(6.0);
											for (m_idx, media) in media_refs.iter().enumerate() {
												egui::Frame::none()
													.fill(Color32::from_rgb(0xea, 0xf1, 0xf7))
													.stroke(Stroke::new(1.0_f32, Color32::from_rgb(0x78, 0xa6, 0xc8)))
													.inner_margin(egui::Margin::symmetric(10.0, 8.0))
													.show(ui, |ui| {
														ui.horizontal(|ui| {
															ui.label(
																egui::RichText::new(format!("{} #{:02}", media.kind.to_uppercase(), m_idx + 1))
																	.monospace()
																	.strong()
																	.size(9.0)
																	.color(Color32::from_rgb(0x18, 0x5b, 0x88)),
															);
															ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
																ui.label(
																	egui::RichText::new(&media.source)
																		.monospace()
																		.size(8.0)
																		.color(Color32::from_rgb(0x48, 0x62, 0x70)),
																);
															});
														});
													});
											}
										}
									}
									});
								});
							ui.add_space(8.0);
						}
						
						let mut should_render_draft = false;
						if messages.is_empty() {
							should_render_draft = true;
						} else if let Some(last_msg) = messages.last() {
							if last_msg.role == "assistant" || last_msg.role == "system" {
								should_render_draft = true;
							}
						}

						if should_render_draft {
							egui::Frame::none()
								.fill(Color32::from_rgb(0xfb, 0xfa, 0xf5))
								.stroke(Stroke::new(1.0_f32, Color32::from_rgb(0xd9, 0xd6, 0xca)))
								.inner_margin(egui::Margin::symmetric(12.0, 10.0))
								.show(ui, |ui| {
									ui.horizontal(|ui| {
										ui.label(
											egui::RichText::new(format!("{:02}", messages.len() + 1))
												.monospace()
												.strong()
												.size(9.0)
												.color(Color32::from_rgb(0xff, 0x5b, 0x35)),
										);

										let cycle_clicked = ui.add(
											egui::Label::new(
												egui::RichText::new(format!("{} (draft)", app.draft_role))
													.strong()
													.size(12.0)
													.color(Color32::from_rgb(0x17, 0x17, 0x13))
													.underline(),
											)
											.sense(egui::Sense::click())
										).clicked();
										if cycle_clicked {
											let roles = vec!["user", "assistant", "system", "tool"];
											if let Some(curr_idx) = roles.iter().position(|&r| r == app.draft_role) {
												app.draft_role = roles[(curr_idx + 1) % roles.len()].to_string();
											}
										}

										ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
											ui.label(
												egui::RichText::new("DRAFT CARD")
													.monospace()
													.size(8.0)
													.color(Color32::from_rgb(0x77, 0x77, 0x6d)),
											);
										});
									});

									ui.add_space(4.0);

									let response = ui.add_sized(
										Vec2::new(ui.available_width(), 60.0),
										egui::TextEdit::multiline(&mut app.draft_text)
											.font(FontId::monospace(12.0))
											.frame(false)
											.desired_width(f32::INFINITY)
											.margin(egui::Margin::symmetric(14.0, 10.0))
											.hint_text("Type or paste here to spawn a new message..."),
									);

									if response.changed() {
										let content = app.draft_text.clone();
										if !content.trim().is_empty() {
											let role = app.draft_role.clone();
											app.append_chat_message(&role, &content, singletext_core::app::EditOrigin::System("new-message".to_string()));
											app.draft_text.clear();
											
											app.sync_chatml_cache();
											if let Some(tree) = &app.cached_chatml {
												if let Some(new_msg) = tree.messages.last() {
													app.active_message_id = Some(new_msg.id.clone());
												}
											}
										}
									}
								});
							ui.add_space(8.0);
						}
					}
				});
		});
}

fn draw_blocks_pane(app: &mut SingleTextApp, ui: &mut egui::Ui) {
	let block_ids: Vec<String> = app.blocks.iter().map(|block| block.id.clone()).collect();
	egui::Frame::none()
		.fill(Color32::from_rgb(0xf4, 0xf2, 0xeb))
		.show(ui, |ui| {
			// Pane heading
			egui::Frame::none()
				.fill(Color32::from_rgb(0xfb, 0xfa, 0xf5))
				.inner_margin(egui::Margin::symmetric(15.0, 12.0))
				.show(ui, |ui| {
					ui.horizontal(|ui| {
						ui.spacing_mut().item_spacing.x = 8.0;
						ui.label(
							egui::RichText::new("03")
								.monospace()
								.strong()
								.size(10.0)
								.color(Color32::from_rgb(0xff, 0x5b, 0x35)),
						);
					ui.label(
						egui::RichText::new("BLOCK PROJECTIONS")
							.monospace()
							.strong()
							.size(10.0)
							.color(Color32::from_rgb(0x17, 0x17, 0x13)),
					);
					if ui.button("NEW").clicked() {
						app.append_block();
					}
					if ui.button("▲▲").clicked() {
							app.collapsed_blocks.extend(block_ids.iter().cloned());
						}
						if ui.button("▼▼").clicked() {
							app.collapsed_blocks.clear();
						}
						ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
							ui.label(
								egui::RichText::new(&app.scan_note)
									.size(9.0)
									.color(Color32::from_rgb(0x77, 0x77, 0x6d)),
							);
						});
					});
				});

			let (sep_rect, _) =
				ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
			ui.painter()
				.rect_filled(sep_rect, 0.0, Color32::from_rgb(0xd9, 0xd6, 0xca));

			egui::ScrollArea::vertical()
				.id_salt("blocks_scroll")
				.max_height(ui.available_height())
				.show(ui, |ui| {
					// Editor-only settings block (a model/config file opened from
					// the explorer): rendered in the blocks list like any other
					// block, with an include checkbox in the caption. The ChatML
					// document is untouched unless include is enabled.
					// Editor-only settings card: STABLE — shown while the editor
					// is open, never swapped/hidden by attach state. The parsed
					// block for the same file is skipped below, so the settings
					// card is the single editor (no duplicate card, no rebuild).
					let settings_open = app.settings_card_visible();
					if settings_open {
						if let Some(state) = app.settings_editor.clone() {
							draw_settings_block(app, ui, state);
							ui.add_space(8.0);
						}
					}
					let settings_display = if settings_open { app.settings_display_path() } else { None };
					if app.blocks.is_empty() && !settings_open && app.settings_editor.is_none() {
						ui.add_space(ui.available_height() * 0.3);
						ui.vertical_centered(|ui| {
							ui.label(
								egui::RichText::new("No blocks yet")
									.strong()
									.size(23.0)
									.color(Color32::from_rgb(0x17, 0x17, 0x13)),
							);
							ui.add_space(8.0);
							ui.label(
								egui::RichText::new("Add a fenced block to the source. A focused editor will appear here automatically.")
									.monospace()
									.size(10.0)
									.color(Color32::from_rgb(0x77, 0x77, 0x6d)),
							);
						});
					} else {
						for (index, block) in app.blocks.clone().iter().enumerate() {
							// Skip the parsed duplicate of the open settings file:
							// the stable settings card above is its editor.
							if settings_open
								&& settings_display.as_deref() == Some(block.name.trim())
							{
								continue;
							}
							let block_id = block.id.clone();
							let is_collapsed = app.collapsed_blocks.contains(&block_id);
							let is_stale = !block.mapping_valid;

							let bg_color = if is_stale {
								Color32::from_rgb(0xff, 0xf0, 0xea)
							} else {
								Color32::from_rgb(0xf4, 0xf2, 0xeb)
							};

							egui::Frame::none()
								.fill(bg_color)
								.show(ui, |ui| {
									// Block heading
									egui::Frame::none()
										.inner_margin(egui::Margin::symmetric(12.0, 10.0))
										.show(ui, |ui| {
											ui.horizontal(|ui| {
												let toggle_char = if is_collapsed { "▸" } else { "▼" };
												if ui.button(egui::RichText::new(toggle_char).monospace()).clicked() {
													if is_collapsed {
														app.collapsed_blocks.remove(&block_id);
													} else {
														app.collapsed_blocks.insert(block_id.clone());
													}
												}
												ui.label(
													egui::RichText::new(format!("{:02}", index + 1))
														.monospace()
														.strong()
														.size(9.0)
														.color(Color32::from_rgb(0xff, 0x5b, 0x35)),
												);
												ui.add_space(8.0);
												if block.unnamed {
													ui.label(
														egui::RichText::new(&block.name)
															.italics()
															.strong()
															.size(12.0)
															.color(Color32::from_rgb(0x77, 0x77, 0x6d)),
													);
												} else {
													ui.label(
														egui::RichText::new(&block.name)
															.strong()
															.size(12.0)
															.color(Color32::from_rgb(0x17, 0x17, 0x13)),
													);
												}
												ui.label(
													egui::RichText::new(fence_label(&block.language))
														.monospace()
														.strong()
														.size(10.0)
														.color(Color32::from_rgb(0x77, 0x77, 0x6d)),
												);
												ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
													// Include checkbox for file-chunk blocks: linked (checked)
													// = the file's content is in the message; unchecking
													// detaches/removes it from the message (unlink).
													let is_file_chunk = !block.unnamed
														&& !block.name.starts_with("```")
														&& !block.name.trim().is_empty();
													if is_file_chunk {
														let mut linked = app.block_is_linked(&block.name);
														if ui.checkbox(&mut linked, "").on_hover_text("include in message (link/unlink)").changed() {
															let _ = app.toggle_file_chunk(std::path::Path::new(&block.name));
															app.source_text = app.backend.text();
															app.revision += 1;
															ui.ctx().request_repaint();
														}
														ui.label(
															egui::RichText::new(if linked { "in" } else { "" })
																.monospace()
																.size(8.0)
																.color(if linked { Color32::from_rgb(0x2f, 0x6f, 0x4f) } else { Color32::TRANSPARENT }),
														);
													}
													let range_str = if block.mapping_valid {
														let b_start = block.body_start;
														let b_end = block.body_end;
														format!("{}:{}", b_start, b_end)
													} else {
														"mapping pending".to_string()
													};
													let range_color = if is_stale {
														Color32::from_rgb(0xff, 0x5b, 0x35)
													} else {
														Color32::from_rgb(0x77, 0x77, 0x6d)
													};
													ui.label(
														egui::RichText::new(range_str)
															.monospace()
															.strong()
															.size(8.0)
															.color(range_color),
													);
													if ui.button("SAVE").clicked() {
														let _ = app.save_now();
													}
												});
											});
										});

									if !is_collapsed {
										let (head_sep_rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
									ui.painter().rect_filled(head_sep_rect, 0.0, Color32::from_rgb(0xd9, 0xd6, 0xca));

									// Block TextEdit
									let mut text = app.block_texts.get(&block_id).cloned().unwrap_or_default();
									let response = ui.add_sized(
										Vec2::new(ui.available_width(), 160.0),
										egui::TextEdit::multiline(&mut text)
											.font(FontId::monospace(13.0))
											.frame(false)
											.lock_focus(true)
											.margin(egui::Margin::symmetric(20.0, 16.0)),
									);

									if response.changed() && block.mapping_valid {
										let (start, end, inserted) = SingleTextApp::fallback_diff(
											app.block_texts.get(&block_id).unwrap_or(&String::new()),
											&text,
										);
										let new_body = text.clone();
										app.block_texts.insert(block_id.clone(), text);
										let b_start = block.body_start;
										app.apply_transaction(
											b_start + start,
											b_start + end,
											&inserted,
											EditOrigin::Block(block_id.clone()),
											true,
										);
										// If this block is the included settings chunk,
										// keep the on-disk file + editor state in sync
										// (use the card's own buffer — the stale
										// block offsets may no longer slice correctly).
										if !block.unnamed && !block.name.trim().is_empty() {
											app.sync_settings_from_block(&block.name, &new_body);
										}
									} else if !block.mapping_valid && response.changed() {
										app.show_toast("That mapping is rebuilding after a fence edit");
										app.schedule_structure_scan(Duration::from_millis(0));
									}

									if response.has_focus() {
										if let Some(state) = egui::TextEdit::load_state(ui.ctx(), response.id) {
											if let Some(range) = state.cursor.char_range() {
												let c_idx = range.primary.index;
												app.cursor_status = format!("block cursor {}", c_idx);
											}
										}
									}

									if app.focus_target_id.as_ref() == Some(&block_id) {
										response.request_focus();
										app.focus_target_id = None;
									}
									}
								});

							let (bot_sep_rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
							ui.painter().rect_filled(bot_sep_rect, 0.0, Color32::from_rgb(0x17, 0x17, 0x13));
						}
					}
				});
		});
}

/// The editor-only settings card — rendered exactly like a regular block card
/// (same number/name/fence/range header, same body area) plus an include
/// checkbox that links the file into the message. Include=false by default;
/// while included the chunk lives in the document and the regular parsed block
/// card takes over (this card hides, so there is never a duplicate).
fn draw_settings_block(app: &mut SingleTextApp, ui: &mut egui::Ui, state: SettingsEditorState) {
	let fname = state
		.path
		.file_name()
		.map(|n| n.to_string_lossy().to_string())
		.unwrap_or_else(|| singletext_core::app::SingleTextApp::display_path(&state.path));

	egui::Frame::none()
		.fill(Color32::from_rgb(0xff, 0xfb, 0xf0))
		.show(ui, |ui| {
			egui::Frame::none()
				.inner_margin(egui::Margin::symmetric(12.0, 10.0))
				.show(ui, |ui| {
					ui.horizontal(|ui| {
						ui.label(
							egui::RichText::new("⚙")
								.monospace()
								.strong()
								.size(9.0)
								.color(Color32::from_rgb(0xff, 0x5b, 0x35)),
						);
						ui.add_space(8.0);
						ui.label(egui::RichText::new(&fname).strong().size(12.0));
						ui.label(
							egui::RichText::new("```toml")
								.monospace()
								.strong()
								.size(10.0)
								.color(Color32::from_rgb(0x77, 0x77, 0x6d)),
						);
						ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
							// Include checkbox: ✓ links into the active message,
							// ☐ keeps it editor-only (not in chat). Source of
							// truth is the store (chunk attached or not), so it
							// stays correct no matter who toggled it.
							let mut include = app.settings_chunk_attached();
							if ui.checkbox(&mut include, "include").on_hover_text("include in message (link/unlink)").changed() {
								app.set_settings_include(include);
								ui.ctx().request_repaint();
							}
							if ui.button(egui::RichText::new("✕").monospace()).on_hover_text("close editor").clicked() {
								app.close_settings_editor();
								ui.ctx().request_repaint();
							}
							if ui.button("Save").clicked() {
								app.save_settings_editor();
							}
							ui.label(
								egui::RichText::new("settings")
									.monospace()
									.size(8.0)
									.color(Color32::from_rgb(0x77, 0x77, 0x6d)),
							);
						});
					});
				});

			let (sep_rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
			ui.painter().rect_filled(sep_rect, 0.0, Color32::from_rgb(0xd9, 0xd6, 0xca));

			let mut content = state.content;
			let response = ui.add_sized(
				Vec2::new(ui.available_width(), 160.0),
				egui::TextEdit::multiline(&mut content)
					.font(FontId::monospace(13.0))
					.frame(false)
					.lock_focus(true)
					.margin(egui::Margin::symmetric(20.0, 16.0)),
			);
			// Live sync: every edit persists to disk and, when included, keeps
			// the linked message chunk up to date.
			if response.changed() {
				app.settings_editor_edited(content);
			}
		});
}

fn fence_label(language: &str) -> String {
	let trimmed = language.trim();
	if trimmed.is_empty() {
		"```".to_string()
	} else {
		format!("```{}", trimmed)
	}
}

fn draw_toast(app: &mut SingleTextApp, ctx: &egui::Context) {
	if let Some((ref msg, expiry)) = app.toast {
		if Instant::now() >= expiry {
			app.toast = None;
			return;
		}

		egui::Area::new(egui::Id::new("toast_overlay"))
			.anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -46.0))
			.show(ctx, |ui| {
				egui::Frame::none()
					.fill(Color32::from_rgb(0x17, 0x17, 0x13))
					.stroke(Stroke::new(1.0_f32, Color32::from_rgb(0xd9, 0xf4, 0x4a)))
					.inner_margin(egui::Margin::symmetric(14.0, 10.0))
					.show(ui, |ui| {
						ui.label(
							egui::RichText::new(msg)
								.monospace()
								.strong()
								.size(10.0)
								.color(Color32::WHITE),
						);
					});
			});
		ctx.request_repaint_after(Duration::from_millis(100));
	}
}

fn draw_bench_button(app: &mut SingleTextApp, ui: &mut egui::Ui) {
	ui.horizontal(|ui| {
		let btn = ui.add(
			egui::Button::new(
				egui::RichText::new("Bench")
					.monospace()
					.strong()
					.size(10.0)
					.color(if app.bench_panel_open {
						Color32::from_rgb(0x17, 0x17, 0x13)
					} else {
						Color32::from_rgb(0x17, 0x17, 0x13)
					}),
			)
			.fill(if app.bench_panel_open {
				Color32::from_rgb(0xd9, 0xf4, 0x4a)
			} else {
				Color32::TRANSPARENT
			})
			.min_size(egui::Vec2::new(52.0, 28.0)),
		);
		if btn.clicked() {
			app.bench_panel_open = !app.bench_panel_open;
		}
	});
}

fn draw_bench_panel(app: &mut SingleTextApp, ctx: &egui::Context) {
	if !app.bench_panel_open {
		return;
	}
	let mut open = app.bench_panel_open;
	egui::Window::new("Benchmark Panel")
		.open(&mut open)
		.resizable(true)
		.default_width(360.0)
		.show(ctx, |ui| {
			egui::Frame::none()
				.fill(Color32::from_rgb(0xfb, 0xfa, 0xf5))
				.inner_margin(egui::Margin::same(12.0))
				.show(ui, |ui| {
					ui.horizontal(|ui| {
						ui.label(egui::RichText::new("Scenario:").strong().size(11.0));
						egui::ComboBox::from_id_salt("bench_scenario")
							.selected_text(match app.bench_scenario.as_str() {
								"typing" => "User typing burst",
								"llm1" => "Single LLM stream",
								"llm5" => "5 LLMs concurrent",
								"firehose" => "Firehose (backpressure)",
								"swap" => "Swap mid-stream",
								_ => &app.bench_scenario,
							})
							.show_ui(ui, |ui| {
								ui.selectable_value(
									&mut app.bench_scenario,
									"typing".to_string(),
									"User typing burst",
								);
								ui.selectable_value(
									&mut app.bench_scenario,
									"llm1".to_string(),
									"Single LLM stream",
								);
								ui.selectable_value(
									&mut app.bench_scenario,
									"llm5".to_string(),
									"5 LLMs concurrent",
								);
								ui.selectable_value(
									&mut app.bench_scenario,
									"firehose".to_string(),
									"Firehose (backpressure)",
								);
								ui.selectable_value(
									&mut app.bench_scenario,
									"swap".to_string(),
									"Swap mid-stream",
								);
							});
					});
					ui.add_space(6.0);
					ui.horizontal(|ui| {
						ui.label(egui::RichText::new("Tokens:").strong().size(11.0));
						ui.add(
							egui::DragValue::new(&mut app.bench_tokens)
								.speed(100.0)
								.range(100..=50000),
						);
					});
					ui.add_space(10.0);

					// Quick-run buttons
					ui.horizontal(|ui| {
						if ui
							.add(
								egui::Button::new("Run LLMx5")
									.min_size(egui::Vec2::new(70.0, 28.0)),
							)
							.clicked()
						{
							app.run_visual_benchmark("llm5", app.bench_tokens);
						}
						if ui
							.add(
								egui::Button::new("Run Firehose")
									.min_size(egui::Vec2::new(90.0, 28.0)),
							)
							.clicked()
						{
							app.run_visual_benchmark("firehose", app.bench_tokens);
						}
						if ui
							.add(
								egui::Button::new(
									egui::RichText::new("Run Selected").color(Color32::WHITE),
								)
								.fill(Color32::from_rgb(0x17, 0x17, 0x13))
								.min_size(egui::Vec2::new(100.0, 28.0)),
							)
							.clicked()
						{
							let sc = app.bench_scenario.clone();
							let tc = app.bench_tokens;
							app.run_visual_benchmark(&sc, tc);
						}
					});
					ui.add_space(10.0);
					ui.separator();
					ui.add_space(6.0);

					// Stress test controls in bench panel
					if app.stress_running {
						ui.horizontal(|ui| {
							ui.label(
								egui::RichText::new("Stress active:")
									.strong()
									.size(10.0)
									.color(Color32::from_rgb(0xff, 0x5b, 0x35)),
							);
							ui.label(
								egui::RichText::new(&app.bench_status)
									.monospace()
									.size(10.0),
							);
						});
					} else {
						ui.horizontal(|ui| {
							ui.label(egui::RichText::new("Scale:").strong().size(10.0));
							let mut scale_val = (app.bench_tokens / 1000).max(1).min(5) as i32;
							let sl =
								ui.add(egui::Slider::new(&mut scale_val, 1..=5).text("volume"));
							if sl.changed() {
								app.bench_tokens = scale_val as usize * 1000;
							}
						});
						ui.horizontal(|ui| {
							ui.label(
								egui::RichText::new("Backend:")
									.strong()
									.size(10.0),
							);
							ui.label(
								egui::RichText::new(app.backend_kind.name())
									.monospace()
									.size(10.0)
									.color(Color32::from_rgb(0xff, 0x5b, 0x35)),
							);
						});
						if ui
							.add(
								egui::Button::new(
									egui::RichText::new("▶ Full Scenario Stress")
										.color(Color32::WHITE)
										.strong(),
								)
								.fill(Color32::from_rgb(0xff, 0x5b, 0x35))
								.min_size(egui::Vec2::new(170.0, 30.0)),
							)
							.clicked()
						{
							let s = (app.bench_tokens / 1000).max(1).min(5);
							app.start_stress_test(s);
						}
						ui.label(
							egui::RichText::new(
								"big-MD paste, LLM-stream, body/block edit, reorder, delete; measured end-to-end incl. GUI",
							)
							.size(9.0)
							.color(Color32::from_rgb(0x77, 0x77, 0x6d)),
						);
					}
					ui.add_space(6.0);

					// Status (last run total time is folded into bench_status on finish)
					if !app.stress_running && app.stress_total_ms > 0.0 {
						ui.horizontal(|ui| {
							ui.label(egui::RichText::new("Last run total:").strong().size(10.0));
							ui.label(
								egui::RichText::new(format!("{:.1} ms", app.stress_total_ms))
									.monospace().strong().size(11.0)
									.color(Color32::from_rgb(0xd9, 0x3f, 0x21)),
							);
						});
					}
					ui.add_space(4.0);

					// Status
					ui.label(
						egui::RichText::new(&app.bench_status)
							.monospace().strong().size(10.0)
							.color(Color32::from_rgb(0x77, 0x77, 0x6d)),
					);
					ui.add_space(4.0);

					egui::ScrollArea::both().max_height(260.0).show(ui, |ui| {
						ui.label(
							egui::RichText::new(&app.bench_output)
								.monospace().size(10.0)
								.color(Color32::from_rgb(0x17, 0x17, 0x13)),
						);
					});
				});
		});
	app.bench_panel_open = open;
}
