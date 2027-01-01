use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, FontId, Layout, Pos2, Sense, Stroke, Vec2,
};
use rfd;
use singletext_core::app::{EditOrigin, SingleTextApp};
use singletext_core::backend::BackendKind;
use singletext_core::chatml_parser::{END, START};
use std::time::{Duration, Instant};

pub fn draw_app(app: &mut SingleTextApp, ctx: &egui::Context) {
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

                    // New block primary button
                    let new_block_btn = ui.add(
                        egui::Button::new(
                            egui::RichText::new("+ NEW BLOCK")
                                .monospace()
                                .strong()
                                .size(11.0)
                                .color(Color32::WHITE),
                        )
                        .fill(Color32::from_rgb(0x17, 0x17, 0x13))
                        .min_size(Vec2::new(110.0, 36.0)),
                    );
                    if new_block_btn.clicked() {
                        app.append_block();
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

                    // Open / Save File buttons
                    let save_btn = ui.add(
                        egui::Button::new(
                            egui::RichText::new("SAVE AS")
                                .monospace()
                                .strong()
                                .size(11.0)
                                .color(Color32::from_rgb(0x17, 0x17, 0x13)),
                        )
                        .fill(Color32::TRANSPARENT)
                        .min_size(Vec2::new(68.0, 36.0)),
                    );
                    if save_btn.clicked() {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("Markdown", &["md", "txt"])
                            .set_file_name("document.md")
                            .save_file()
                        {
                            app.save_to_file(&path);
                        }
                    }

                    let open_btn = ui.add(
                        egui::Button::new(
                            egui::RichText::new("OPEN")
                                .monospace()
                                .strong()
                                .size(11.0)
                                .color(Color32::from_rgb(0x17, 0x17, 0x13)),
                        )
                        .fill(Color32::TRANSPARENT)
                        .min_size(Vec2::new(56.0, 36.0)),
                    );
                    if open_btn.clicked() {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("Markdown", &["md", "txt"])
                            .pick_file()
                        {
                            app.open_file(&path);
                        }
                    }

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
                        app.start_stress_test(2);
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

        let panels = [
            ("explorer", "FILES", Color32::from_rgb(0x2f, 0x6f, 0x4f), Color32::WHITE),
            ("blocks", "BLOCKS", Color32::from_rgb(0xd9, 0xf4, 0x4a), Color32::from_rgb(0x17, 0x17, 0x13)),
            ("messages", "MSGS", Color32::from_rgb(0xff, 0x5b, 0x35), Color32::WHITE),
            ("source", "TEXT", Color32::from_rgb(0x17, 0x17, 0x13), Color32::WHITE),
        ];

        for (panel_key, label, active_bg, active_fg) in panels {
            let is_visible = match panel_key {
                "source" => app.visible_panels.source,
                "messages" => app.visible_panels.messages,
                "blocks" => app.visible_panels.blocks,
                "explorer" => app.visible_panels.explorer,
                _ => false,
            };

            let text_color = if is_visible { active_fg } else { Color32::from_rgb(0x17, 0x17, 0x13) };
            let bg_color = if is_visible { active_bg } else { Color32::from_rgb(0xec, 0xe9, 0xde) };

            let btn = ui.add(
                egui::Button::new(
                    egui::RichText::new(label)
                        .monospace()
                        .strong()
                        .size(10.0)
                        .color(text_color),
                )
                .fill(bg_color)
                .min_size(Vec2::new(56.0, 28.0))
                .sense(egui::Sense::click_and_drag())
            );

            if btn.clicked() {
                app.visible_panels.toggle(panel_key);
            }

            // Long press or double click: show ONLY this panel!
            if btn.double_clicked() || (btn.is_pointer_button_down_on() && ui.ctx().input(|i| {
                i.pointer.press_start_time().map_or(false, |start| i.time - start > 0.25)
            })) {
                app.visible_panels.source = false;
                app.visible_panels.messages = false;
                app.visible_panels.blocks = false;
                app.visible_panels.explorer = false;
                match panel_key {
                    "source" => app.visible_panels.source = true,
                    "messages" => app.visible_panels.messages = true,
                    "blocks" => app.visible_panels.blocks = true,
                    "explorer" => app.visible_panels.explorer = true,
                    _ => {}
                }
            }
        }
    });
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
                    let is_active_model = !app.llm_config.model_path.is_empty() && (
                        app.llm_config.model_path == abs_str.as_ref()
                        || format!("{}.toml", app.llm_config.model_path) == abs_str.as_ref()
                        || (abs_str.ends_with(".toml") && &abs_str[..abs_str.len() - 5] == app.llm_config.model_path)
                    );
                    let name_text = if is_active_model {
                        egui::RichText::new(&name).monospace().strong().background_color(Color32::from_rgb(0xdb, 0xeb, 0xf8))
                    } else {
                        egui::RichText::new(&name)
                    };
                    let name_response = ui.add(egui::Label::new(name_text).sense(egui::Sense::click()));
                    if name_response.clicked() {
                        if in_models || singletext_core::app::SingleTextApp::is_gguf_path(&abs_path) || abs_path.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("toml")).unwrap_or(false) {
                            if abs_path.to_string_lossy().ends_with(".provider.json") {
                                app.select_provider_file(&abs_path);
                                ui.ctx().request_repaint();
                            } else if singletext_core::app::SingleTextApp::is_gguf_path(&abs_path) {
                                app.select_model_path(abs_path.clone());
                                ui.ctx().request_repaint();
                            } else if abs_path.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("toml")).unwrap_or(false) {
                                let path_str = abs_path.to_string_lossy().to_string();
                                if path_str.ends_with(".toml") {
                                    let without_toml = std::path::PathBuf::from(&path_str[..path_str.len() - 5]);
                                    if singletext_core::app::SingleTextApp::is_gguf_path(&without_toml) || without_toml.exists() {
                                        app.select_model_path(without_toml);
                                    } else {
                                        app.open_file(&abs_path);
                                    }
                                } else {
                                    app.open_file(&abs_path);
                                }
                                ui.ctx().request_repaint();
                            }
                        }
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if in_models {
                            if abs_path.to_string_lossy().ends_with(".provider.json") {
                                if ui.add(egui::Button::new(egui::RichText::new("OPEN").monospace().strong().size(9.0).color(Color32::WHITE)).fill(Color32::from_rgb(0x18, 0x5b, 0x88))).clicked() {
                                    app.open_file(&abs_path);
                                }
                            } else if singletext_core::app::SingleTextApp::is_gguf_path(&abs_path) {
                                let selected = app.llm_config.model_path == abs_path.to_string_lossy().as_ref();
                                let label = if selected { "CFG" } else { "CFG" };
                                if ui.add(egui::Button::new(egui::RichText::new(label).monospace().strong().size(9.0).color(Color32::WHITE)).fill(Color32::from_rgb(0x2f, 0x6f, 0x4f))).clicked() {
                                    app.write_model_companion(&abs_path);
                                    let cfg = abs_path.with_extension("gguf.toml");
                                    if cfg.exists() { app.open_file(&cfg); }
                                }
                            } else if abs_path.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("toml")).unwrap_or(false) {
                                if ui.add(egui::Button::new(egui::RichText::new("OPEN").monospace().strong().size(9.0).color(Color32::WHITE)).fill(Color32::from_rgb(0x77, 0x77, 0x6d))).clicked() {
                                    app.open_file(&abs_path);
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
                        
                        let text = app.source_text.clone();
                        let chatml_tree = singletext_core::chatml_parser::parse(&text, None);
                        let messages = chatml_tree.messages;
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
                if ui.button("ADD MODEL").clicked() {
                    if let Some(path) = rfd::FileDialog::new().add_filter("GGUF model", &["gguf"]).pick_file() {
                        app.select_model_path(path);
                        ui.ctx().request_repaint();
                    }
                }
                if ui.button("DISCOVER PROVIDERS").clicked() {
                    app.discover_http_providers(false);
                    ui.ctx().request_repaint();
                }
                ui.label(egui::RichText::new("_notes: ADD role template · _models: SELECT model/provider").monospace().size(8.0).color(Color32::from_rgb(0x77, 0x77, 0x6d)));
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
                let text = app.source_text.clone();
                let chatml_tree = singletext_core::chatml_parser::parse(&text, None);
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
                                ui.horizontal(|ui| {
                                    ui.label("📁");
                                    ui.label(egui::RichText::new(label).monospace().strong());
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.label(egui::RichText::new(root.display().to_string()).monospace().size(8.0).color(Color32::from_rgb(0x77, 0x77, 0x6d)));
                                    });
                                });
                                for provider in app.virtual_model_providers.clone() {
                                    ui.horizontal(|ui| {
                                        ui.add_space(16.0);
                                        ui.label("◇");
                                        ui.label(provider.label());
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            let saved = app.provider_settings_path(&provider).map(|p| p.exists()).unwrap_or(false);
                                            let active = app.llm_config.base_url == provider.base_url && app.llm_config.model == provider.model;
                                            let label = if active { "ACTIVE" } else if saved { "SELECT" } else { "SAVE" };
                                            if ui.add(egui::Button::new(egui::RichText::new(label).monospace().strong().size(9.0).color(Color32::WHITE)).fill(Color32::from_rgb(0x18, 0x5b, 0x88))).clicked() {
                                                if saved { app.select_provider_descriptor(&provider); } else { app.save_provider_descriptor(&provider); }
                                                ui.ctx().request_repaint();
                                            }
                                        });
                                    });
                                }
                                draw_explorer_node(app, ui, &engine, &active_id, &root);
                                ui.separator();
                                continue;
                            }

                            let id = ui.make_persistent_id(("explorer_root", &root));
                            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true)
                                .show_header(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label("📁");
                                        ui.label(egui::RichText::new(label).monospace().strong());
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            ui.label(egui::RichText::new(root.display().to_string()).monospace().size(8.0).color(Color32::from_rgb(0x77, 0x77, 0x6d)));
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
            let total_width = ui.available_width() - 7.0 * (count as f32 - 1.0);

            // Determine order
            let mut panels: Vec<&str> = Vec::new();
            if vis_explorer { panels.push("explorer"); }
            if vis_source { panels.push("source"); }
            if vis_messages { panels.push("messages"); }
            if vis_blocks { panels.push("blocks"); }

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let per_pane = total_width / panels.len() as f32;

                for (idx, panel) in panels.iter().enumerate() {
                    ui.allocate_ui_with_layout(
                        Vec2::new(per_pane, pane_height),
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
                    let kv_split = app.kv_boundary().map(|view| view.green_end);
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
    // Parse ChatML from the current source and render each message body as an
    // editable projection over the same authoritative document buffer.
    let text = app.source_text.clone();
    let chatml_tree = singletext_core::chatml_parser::parse(&text, None);
    let messages = chatml_tree.messages;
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
                        
                        if ui.button("COLLAPSE ALL").clicked() {
                            for m in &messages {
                                app.collapsed_messages.insert(m.id.clone());
                            }
                        }
                        if ui.button("EXPAND ALL").clicked() {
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
                        for (index, msg) in messages.iter().enumerate() {
                            let msg_id = msg.id.clone();
                            let body_end = msg.body_end.min(text.len());
                            let body_start = msg.body_start.min(body_end);
                            let original_body = text[body_start..body_end].to_string();

                            let is_collapsed = app.collapsed_messages.contains(&msg_id);

                            egui::Frame::none()
                                .fill(Color32::from_rgb(0xfb, 0xfa, 0xf5))
                                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(0xd9, 0xd6, 0xca)))
                                .inner_margin(egui::Margin::symmetric(12.0, 10.0))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        let toggle_char = if is_collapsed { "▸" } else { "▼" };
                                        if ui.button(toggle_char).clicked() {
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
                                            if ui.button("✕").clicked() {
                                                app.delete_message(&msg_id);
                                            }
                                            if index < message_count - 1 {
                                                if ui.button("▼").clicked() {
                                                    app.move_message(&msg_id, 1);
                                                }
                                            }
                                            if index > 0 {
                                                if ui.button("▲").clicked() {
                                                    app.move_message(&msg_id, -1);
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
                                        let mut body = original_body.clone();
                                        let response = ui.add_sized(
                                            Vec2::new(ui.available_width(), 120.0),
                                            egui::TextEdit::multiline(&mut body)
                                                .font(FontId::monospace(12.0))
                                                .frame(false)
                                                .lock_focus(true)
                                                .desired_width(f32::INFINITY)
                                                .margin(egui::Margin::symmetric(14.0, 10.0)),
                                        );

                                        if response.changed() {
                                            let (start, end, inserted) =
                                                SingleTextApp::fallback_diff(&original_body, &body);
                                            app.apply_transaction(
                                                body_start + start,
                                                body_start + end,
                                                &inserted,
                                                EditOrigin::Block(format!("message:{}", msg_id)),
                                                true,
                                            );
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
                            ui.add_space(8.0);
                        }
                    }
                });
        });
}

fn draw_blocks_pane(app: &mut SingleTextApp, ui: &mut egui::Ui) {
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
                            egui::RichText::new("02")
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
                    if app.blocks.is_empty() {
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
                            let block_id = block.id.clone();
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
                                                });
                                            });
                                        });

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
                                        app.block_texts.insert(block_id.clone(), text);
                                        let b_start = block.body_start;
                                        app.apply_transaction(
                                            b_start + start,
                                            b_start + end,
                                            &inserted,
                                            EditOrigin::Block(block_id.clone()),
                                            true,
                                        );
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
                                });

                            let (bot_sep_rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
                            ui.painter().rect_filled(bot_sep_rect, 0.0, Color32::from_rgb(0x17, 0x17, 0x13));
                        }
                    }
                });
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
    if let Some((msg, expiry)) = app.toast.clone() {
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
                            let mut scale_val = 2i32;
                            let sl =
                                ui.add(egui::Slider::new(&mut scale_val, 1..=5).text("blocks"));
                            if sl.changed() {
                                // Store scale in bench_tokens temporarily
                                app.bench_tokens = scale_val as usize * 1000;
                            }
                        });
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new("▶ Stress Test")
                                        .color(Color32::WHITE)
                                        .strong(),
                                )
                                .fill(Color32::from_rgb(0xff, 0x5b, 0x35))
                                .min_size(egui::Vec2::new(120.0, 30.0)),
                            )
                            .clicked()
                        {
                            let s = (app.bench_tokens / 1000).max(1).min(5);
                            app.start_stress_test(s);
                        }
                    }
                    ui.add_space(6.0);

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
