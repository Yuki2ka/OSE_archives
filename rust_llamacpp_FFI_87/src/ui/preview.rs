use crate::common::signature_extractor::SUPPORTED_EXTENSIONS;
use crate::editor_app::EditorApp;
use crate::perf::PerfScope;
use crate::sync_doc::slot::SlotId;
use crate::ui::block::BlockView;
use crate::types::{FileKind, FileViewMode, PreviewMode, SectionKind};
use gpui::*;
use gpui::prelude::FluentBuilder;
use gpui_component::scroll::{ScrollableElement, Scrollbar, ScrollbarShow};
use gpui_component::{ActiveTheme, button::*, Disableable, h_flex, input::Input, radio::{Radio, RadioGroup}, v_flex};
use std::path::Path;

#[derive(Clone)]
pub(crate) enum BlocksRow {
    Code(SlotId),
}

impl EditorApp {
    pub(crate) fn render_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let _perf = PerfScope::new("render_preview");
        if !self.show_preview {
            return div().into_any_element();
        }
        // NEW ARCH: inactive preview is a plain div showing canonical text.
        // Active preview is a live Input. This prevents set_value on a hidden
        // Input while typing elsewhere (focus-steal fix).
        //
        // While a live keystroke burst is in flight (`derived_preview_scheduled`
        // is set), skip the expensive exact-ChatML re-render here. The re-render
        // owns the main thread on every `cx.notify()` and is what starves input
        // when a key is held (only a few chars render, then it stalls until
        // key-up). The debounced `schedule_derived_refresh` regenerates
        // `exact_preview` once, after typing settles; until then the other panes
        // keep showing the last good render, which is correct because the user
        // is actively editing the *source* pane, not the derived ones.
        if !self.derived_preview_scheduled.get() {
            self.ensure_exact_preview(window, cx);
        }
        self.ensure_preview_role_cache(cx);
        self.sync_preview_editors(window, cx);
        let view = cx.entity().clone();
        let theme = cx.theme().clone();

        let shown_len = match self.preview_mode {
            PreviewMode::Text => {
                if self.preview_focused.get() {
                    self.preview_editor.read(cx).value().len()
                } else {
                    self.build_preview_markdown(cx).len()
                }
            }
            PreviewMode::Blocks => self.get_preview_doc(cx).blocks.len(),
            PreviewMode::ChatML => self.exact_preview.len(),
            PreviewMode::Stat => self.exact_preview.len(),
        };

        let mode_index = match self.preview_mode {
            PreviewMode::Text => 0,
            PreviewMode::Blocks => 1,
            PreviewMode::ChatML => 2,
            PreviewMode::Stat => 3,
        };

        let body: AnyElement = if self.preview_mode == PreviewMode::Blocks {
            let doc = self.get_preview_doc(cx);
            // Slot architecture (Phase 1 read path): drive the Blocks list from
            // the SlotModel instead of re-parsing `PreviewDoc`. Each code-like
            // slot maps back to its `FileBlock` entity for rendering.
            let slot_ids: Vec<SlotId> = self.slot_preview_ids(cx);
            let block_ids: Vec<EntityId> = slot_ids
                .iter()
                .filter_map(|sid| self.entity_for_slot(*sid))
                .collect();
            let rows: Vec<BlocksRow> = slot_ids
                .iter()
                .map(|sid| BlocksRow::Code(*sid))
                .collect();

            let mut head = v_flex().p_1().gap_2();
            if let Some(tree) = doc.ascii_tree.clone() {
                head = head.child(
                    div()
                        .text_sm()
                        .child(SharedString::from(tree))
                        .into_any_element(),
                );
            }

            if self.preview_list.item_count() != rows.len() {
                self.preview_list
                    .splice(0..self.preview_list.item_count(), rows.len());
            }

            let view = cx.entity().clone();
            if self.editing_pane == Some(BlockView::Preview) {
                if let Some(idx) = block_ids.iter().position(|b| Some(*b) == self.editing_file_id) {
                    self.preview_list.remeasure_items(idx..idx + 1);
                }
            }
            let list_el = list(self.preview_list.clone(), move |ix, window, cx| {
                let view = view.clone();
                let row = rows[ix].clone();
                view.update(cx, |app, cx| app.render_blocks_row(&row, window, cx))
            })
            .flex_1()
            .min_w_0()
            .h_full()
            .with_sizing_behavior(ListSizingBehavior::Infer)
            .gap(px(8.))
            .pr(px(4.));

            let gutter = div()
                .relative()
                .w(px(16.))
                .mr(px(6.))
                .h_full()
                .child(Scrollbar::vertical(&self.preview_list.clone()).scrollbar_show(ScrollbarShow::Always));

            let list_scroll = h_flex()
                .flex_1()
                .min_h_0()
                .child(list_el)
                .child(gutter);

            v_flex()
                .flex_1()
                .min_h_0()
                .p_1()
                .rounded_sm()
                .bg(theme.background)
                .border_1()
                .border_color(theme.border)
                .child(head.pr(px(22.)))
                .child(list_scroll)
                .into_any_element()
        } else if self.preview_mode == PreviewMode::Stat {
            let text = self.stat_chatml_text();
            let bytes = text.len();
            let symbols = text.chars().count();
            let tokens = self.stat_tokens;
            let model = self.resolve_llama_params(cx).model_path;
            let model_name = Path::new(&model)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| model.clone());

            let stat_row = |label: &'static str, value: String| {
                h_flex()
                    .gap_2()
                    .items_center()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .w(px(96.))
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(label),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .child(value),
                    )
                    .into_any_element()
            };

            let tokens_value = match tokens {
                Some(n) => n.to_string(),
                None => "— (count pending or model not loaded)".to_string(),
            };

            v_flex()
                .flex_1()
                .min_h_0()
                .p_2()
                .gap_1()
                .rounded_sm()
                .bg(theme.background)
                .border_1()
                .border_color(theme.border)
                .child(
                    v_flex()
                        .gap_0()
                        .child(stat_row("Bytes", format!("{} B", bytes)))
                        .child(stat_row("Symbols", format!("{}", symbols)))
                        .child(stat_row("Tokens", tokens_value)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("Tokenizer: {}", model_name)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(
                            "Bytes/symbols count the exact ChatML text; tokens are measured with the model's tokenizer."
                                .to_string(),
                        ),
                )
                .into_any_element()
        } else if self.preview_mode == PreviewMode::Text {
            // Text preview: active = Input with toolboxes, inactive = scrollable div (grayed)
            let is_active = self.preview_focused.get() && !self.llm_streaming;
            let canonical = self.build_preview_markdown(cx);
            if is_active {
                // Active path: live editable Input
                let fences = self.preview_fence_file_ids(cx);
                let role_headings = self.preview_role_heading_file_ids(cx);
                let (content_y, lh) = self.preview_line_content_y(cx);
                let scroll = self.preview_scroll.get();

                let role_toolbars: Vec<AnyElement> = {
                    role_headings
                        .iter()
                        .enumerate()
                        .filter_map(|(ti, (line_idx, ids))| {
                            let y = if *line_idx < content_y.len() {
                                content_y[*line_idx] + scroll.y
                            } else {
                                lh * (*line_idx as f32) + scroll.y
                            };
                            if y.as_f32() + lh.as_f32() < 0.0 {
                                return None;
                            }
                            let view = view.clone();
                            let ids = ids.clone();
                            let is_first = ti == 0;
                            let is_last = ti + 1 == role_headings.len();
                            let all_included = self.all_included(&ids);
                            let line_idx = *line_idx;
                            let role_label = self.role_label(&ids);
                            let up_ids = ids.clone();
                            let down_ids = ids.clone();
                            let inc_ids = ids.clone();
                            let role_ids = ids.clone();
                            Some(
                                toolbox_container(y, lh)
                                    .child(include_button(
                                        view.clone(),
                                        format!("pv-role-{}-inc", line_idx),
                                        all_included,
                                        ids.is_empty(),
                                        "Include this turn's blocks in the preview / chat",
                                        move |app, window, cx| {
                                            app.toggle_include_turn(inc_ids.clone(), window, cx);
                                        },
                                    ))
                                    .child(
                                        Button::new(format!("pv-role-{}-role", line_idx)).outline()
                                            .label(role_label)
                                            .tooltip("Cycle / add this turn's chat role")
                                            .disabled(ids.is_empty())
                                            .on_click({
                                                let view = view.clone();
                                                move |_, window, cx| {
                                                    view.update(cx, |app, cx| {
                                                        app.cycle_turn_role(role_ids.clone(), window, cx);
                                                    });
                                                }
                                            }),
                                    )
                                    .child(
                                        Button::new(format!("pv-role-{}-up", line_idx)).outline()
                                            .label("↑")
                                            .tooltip("Move this turn up")
                                            .disabled(is_first || ids.is_empty())
                                            .on_click({
                                                let view = view.clone();
                                                move |_, _window, cx| {
                                                    if let Some(id) = up_ids.first().copied() {
                                                        view.update(cx, |app, cx| app.move_turn_up(id, cx));
                                                    }
                                                }
                                            }),
                                    )
                                    .child(
                                        Button::new(format!("pv-role-{}-down", line_idx)).outline()
                                            .label("↓")
                                            .tooltip("Move this turn down")
                                            .disabled(is_last || ids.is_empty())
                                            .on_click({
                                                let view = view.clone();
                                                move |_, _window, cx| {
                                                    if let Some(id) = down_ids.first().copied() {
                                                        view.update(cx, |app, cx| app.move_turn_down(id, cx));
                                                    }
                                                }
                                            }),
                                    )
                                    .into_any_element(),
                            )
                        })
                        .collect()
                };

                let fence_toolbars: Vec<AnyElement> = {
                    fences
                        .iter()
                        .filter_map(|(line_idx, ids)| {
                            if ids.is_empty() {
                                return None;
                            }
                            let y = if *line_idx < content_y.len() {
                                content_y[*line_idx] + scroll.y
                            } else {
                                lh * (*line_idx as f32) + scroll.y
                            };
                            if y.as_f32() + lh.as_f32() < 0.0 {
                                return None;
                            }
                            let view = view.clone();
                            let ids = ids.clone();
                            let all_included = self.all_included(&ids);
                            let line_idx = *line_idx;
                            let file = ids.first().and_then(|id| self.files.iter().find(|f| f.id == *id));
                            let in_sig = file
                                .map(|f| f.view_mode == FileViewMode::Signatures)
                                .unwrap_or(false);
                            let is_text = file
                                .map(|f| f.file_kind == FileKind::Text)
                                .unwrap_or(false);
                            let has_sig_support = file
                                .and_then(|f| f.path.as_ref())
                                .and_then(|p| p.extension())
                                .and_then(|e| e.to_str())
                                .map(|e| SUPPORTED_EXTENSIONS.contains(&e.to_lowercase().as_str()))
                                .unwrap_or(false);
                            let is_raw = file.map(|f| f.include_raw).unwrap_or(false);
                            let sig_ids = ids.clone();
                            Some(
                                toolbox_container(y, lh)
                                    .child(include_button(
                                        view.clone(),
                                        format!("pv-fence-{}-inc", line_idx),
                                        all_included,
                                        false,
                                        "Include this file in the preview / chat",
                                        {
                                            let inc_ids = ids.clone();
                                            move |app, window, cx| {
                                                for id in &inc_ids {
                                                    app.toggle_include_in_preview(*id, window, cx);
                                                }
                                            }
                                        },
                                    ))
                                    .child(
                                        Button::new(format!("pv-fence-{}-sig", line_idx)).outline()
                                            .label(if in_sig { "Txt" } else { "Sig" })
                                            .tooltip("Toggle full text / signatures")
                                            .disabled(!(is_text && has_sig_support))
                                            .on_click({
                                                let view = view.clone();
                                                move |_, window, cx| {
                                                    if let Some(id) = sig_ids.first().copied() {
                                                        view.update(cx, |app, cx| {
                                                            app.toggle_view_mode(id, window, cx);
                                                        });
                                                    }
                                                }
                                            }),
                                    )
                                    .child(
                                        Button::new(format!("pv-fence-{}-raw", line_idx)).outline()
                                            .label(if is_raw { "raw" } else { "Raw" })
                                            .tooltip(if is_raw {
                                                "Content sent raw (click to restore path/fence)"
                                            } else {
                                                "Send content without path/fence"
                                            })
                                            .on_click({
                                                let view = view.clone();
                                                let raw_ids = ids.clone();
                                                move |_, window, cx| {
                                                    if let Some(id) = raw_ids.first().copied() {
                                                        view.update(cx, |app, cx| {
                                                            app.toggle_include_raw(id, window, cx);
                                                        });
                                                    }
                                                }
                                            }),
                                    )
                                    .into_any_element(),
                            )
                        })
                        .collect()
                };

                div()
                    .flex_1()
                    .min_h_0()
                    .p_1()
                    .pr(px(10.))
                    .rounded_sm()
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.accent)
                    .overflow_hidden()
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h_full()
                            .overflow_hidden()
                            .child(
                                Input::new(&self.preview_editor)
                                    .w_full()
                                    .h_full()
                                    .text_sm()
                                    .into_any_element(),
                            )
                            .children(role_toolbars)
                            .children(fence_toolbars),
                    )
                    .into_any_element()
            } else {
                // Inactive: plain scrollable div, grayed, click to activate
                let view_clone = view.clone();
                let text = canonical.clone();
                div()
                    .flex_1()
                    .min_h_0()
                    .p_1()
                    .pr(px(10.))
                    .rounded_sm()
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .overflow_hidden()
                    .child(
                        div()
                            .id("preview-text-inactive")
                            .w_full()
                            .h_full()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .on_click({
                                let view = view_clone.clone();
                                move |_, window, cx| {
                                    view.update(cx, |app, cx| {
                                        app.activate_text_preview(window, cx);
                                        // Focus after activation
                                        let ed = app.preview_editor.clone();
                                        window.defer(cx, move |window, cx| {
                                            ed.update(cx, |e, cx| e.focus(window, cx));
                                        });
                                    });
                                }
                            })
                            .overflow_y_scrollbar()
                            .child(SharedString::from(text))
                            .into_any_element(),
                    )
                    .into_any_element()
            }
        } else if self.preview_mode == PreviewMode::ChatML {
            let is_active = self.chatml_focused.get() && !self.llm_streaming;
            if is_active {
                // Active ChatML Input with toolboxes
                // Ensure editor value matches canonical if needed (already handled on activation)
                let turns = self.exact_preview_turn_file_ids(cx);
                let lh = self
                    .chatml_editor
                    .read(cx)
                    .line_height()
                    .unwrap_or_else(|| px(21.));
                let scroll = self.chatml_scroll.get();

                let chatml_toolbars: Vec<AnyElement> = turns
                    .iter()
                    .filter_map(|(line_idx, ids)| {
                        if ids.is_empty() {
                            return None;
                        }
                        let li = *line_idx;
                        let y = lh * (li as f32) + scroll.y;
                        if y.as_f32() + lh.as_f32() < 0.0 {
                            return None;
                        }
                        let view = view.clone();
                        let ids = ids.clone();
                        let save_ids = ids.clone();
                        let all_included = self.all_included(&ids);
                        let role_label = self.role_label(&ids);
                        let changed = ids
                            .iter()
                            .any(|id| self.slot_changed_vs_disk(*id) == Some(true));
                        Some(
                            toolbox_container(y, lh)
                                .child(
                                    Button::new(format!("chatml-turn-{}-role", li))
                                        .outline()
                                        .label(role_label)
                                        .tooltip("Cycle / add this turn's chat role")
                                        .on_click({
                                            let view = view.clone();
                                            let role_ids = ids.clone();
                                            move |_, window, cx| {
                                                if let Some(id) = role_ids.first().copied() {
                                                    view.update(cx, |app, cx| {
                                                        app.cycle_role(id, window, cx);
                                                    });
                                                }
                                            }
                                        }),
                                )
                                .child(include_button(
                                    view.clone(),
                                    format!("chatml-turn-{}-inc", li),
                                    all_included,
                                    false,
                                    "Include this turn in the preview / chat",
                                    {
                                        let inc_ids = ids.clone();
                                        move |app, window, cx| {
                                            for id in &inc_ids {
                                                app.toggle_include_in_preview(*id, window, cx);
                                            }
                                        }
                                    },
                                ))
                                .child(
                                    div()
                                        .text_xs()
                                        .when(changed, |d| {
                                            d.text_color(theme.accent)
                                                .child(SharedString::from("● changed"))
                                        })
                                        .into_any_element(),
                                )
                                .child(
                                    Button::new(format!("chatml-turn-{}-save", li))
                                        .outline()
                                        .label("Save")
                                        .tooltip("Save the changed file to disk")
                                        .disabled(!changed)
                                        .on_click({
                                            let view = view.clone();
                                            move |_, window, cx| {
                                                view.update(cx, |this, cx| {
                                                    for id in &save_ids {
                                                        if this.slot_changed_vs_disk(*id) == Some(true) {
                                                            this.save_file(*id, window, cx);
                                                        }
                                                    }
                                                });
                                            }
                                        }),
                                )
                                .into_any_element(),
                        )
                    })
                    .collect();

                div()
                    .flex_1()
                    .min_h_0()
                    .p_1()
                    .pr(px(10.))
                    .rounded_sm()
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.accent)
                    .overflow_hidden()
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h_full()
                            .overflow_hidden()
                            .child(
                                Input::new(&self.chatml_editor)
                                    .w_full()
                                    .h_full()
                                    .text_sm()
                                    .into_any_element(),
                            )
                            .children(chatml_toolbars),
                    )
                    .into_any_element()
            } else {
                // Inactive ChatML div
                let text = self.exact_preview.clone();
                let view_clone = view.clone();
                div()
                    .flex_1()
                    .min_h_0()
                    .p_1()
                    .pr(px(10.))
                    .rounded_sm()
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .overflow_hidden()
                    .child(
                        div()
                            .id("preview-chatml-inactive")
                            .w_full()
                            .h_full()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .on_click({
                                let view = view_clone.clone();
                                move |_, window, cx| {
                                    view.update(cx, |app, cx| {
                                        app.activate_chatml_preview(window, cx);
                                        let ed = app.chatml_editor.clone();
                                        window.defer(cx, move |window, cx| {
                                            ed.update(cx, |e, cx| e.focus(window, cx));
                                        });
                                    });
                                }
                            })
                            .overflow_y_scrollbar()
                            .child(SharedString::from(text))
                            .into_any_element(),
                    )
                    .into_any_element()
            }
        } else {
            // Stat fallback already handled? Actually Stat handled above, ChatML handled, Text handled, Blocks handled.
            // This branch for completeness (should not reach)
            let text = self.exact_preview.clone();
            div()
                .flex_1()
                .min_h_0()
                .p_1()
                .pr(px(10.))
                .rounded_sm()
                .bg(theme.background)
                .border_1()
                .border_color(theme.border)
                .overflow_hidden()
                .child(
                    div()
                        .w_full()
                        .h_full()
                        .overflow_y_scrollbar()
                        .text_sm()
                        .child(SharedString::from(text))
                        .into_any_element(),
                )
                .into_any_element()
        };

        let mode_radios = RadioGroup::horizontal("preview-mode")
            .selected_index(Some(mode_index))
            .on_click({
                let view = view.clone();
                move |ix: &usize, window, cx| {
                    let mode = match ix {
                        0 => PreviewMode::Text,
                        1 => PreviewMode::Blocks,
                        2 => PreviewMode::ChatML,
                        3 => PreviewMode::Stat,
                        _ => PreviewMode::Blocks,
                    };
                    view.update(cx, |this, cx| this.set_preview_mode(mode, window, cx));
                }
            })
            .child(Radio::from("Text"))
            .child(Radio::from("blocks only"))
            .child(Radio::from("ChatML"))
            .child(Radio::from("Stat"));

        v_flex()
            .when(self.show_editors, |p| p.w(px(self.preview_width)).flex_shrink_0())
            .when(!self.show_editors, |p| p.flex_1())
            .min_w_0()
            .h_full()
            .gap_1()
            .p_2()
            .border_1()
            .border_color(theme.border)
            .rounded_md()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("ex-copy")
                            .label("Copy")
                            .disabled(shown_len == 0)
                            .on_click({
                                let view = view.clone();
                                move |_, _window, cx| view.update(cx, |this, cx| this.copy_preview(cx))
                            }),
                    )
                    .child(
                        Button::new("ex-save-all")
                            .primary()
                            .label("Save to files")
                            .disabled(self.files.is_empty())
                            .on_click({
                                let view = view.clone();
                                move |_, window, cx| view.update(cx, |this, cx| this.save_all(window, cx))
                            }),
                    )
                    .child(
                        Button::new("ex-to-files")
                            .outline()
                            .label("to files")
                            .tooltip("Write pasted markdown blocks to disk under the last selected root")
                            .disabled(self.from_markdown.is_empty())
                            .on_click({
                                let view = view.clone();
                                move |_, window, cx| view.update(cx, |this, cx| this.to_files_from_markdown(window, cx))
                            }),
                    )
                    .child(
                        Button::new("ex-overwrite")
                            .label(if self.to_files_overwrite { "☑ overwrite" } else { "☐ overwrite" })
                            .tooltip("Overwrite existing files when writing from markdown")
                            .on_click({
                                let view = view.clone();
                                move |_, _window, cx| view.update(cx, |this, cx| {
                                    this.to_files_overwrite = !this.to_files_overwrite;
                                    cx.notify();
                                })
                            }),
                    )
                    .child(mode_radios)
                    .when(self.preview_mode == PreviewMode::ChatML, |row| {
                        row.child(
                            Button::new("ex-merge-seq")
                                .label(if self.merge_sequential_roles { "☑ merge seq" } else { "☐ merge seq" })
                                .tooltip("Merge consecutive same-role messages into one (off keeps each message separate)")
                                .on_click({
                                    let view = view.clone();
                                    move |_, window, cx| {
                                        view.update(cx, |this, cx| this.toggle_merge_sequential(window, cx))
                                    }
                                }),
                        )
                        .child(
                            Button::new("ex-refresh-chatml")
                                .label("↻")
                                .tooltip("Re-render ChatML")
                            .on_click({
                                let view = view.clone();
                                move |_, window, cx| {
                                    view.update(cx, |this, cx| this.render_exact_preview(window, cx))
                                }
                            }),
                        )
                    })
                    .when(self.preview_mode == PreviewMode::Stat, |row| {
                        row.child(
                            Button::new("ex-count-tokens")
                                .label("Count tokens")
                                .tooltip("Count tokens with the current model's tokenizer")
                                .on_click({
                                    let view = view.clone();
                                    move |_, window, cx| {
                                        view.update(cx, |this, cx| this.compute_stat_tokens(window, cx))
                                    }
                                }),
                        )
                    }),
            )
            .child(body)
            .into_any_element()
    }
}

impl EditorApp {
    pub(crate) fn render_blocks_row(
        &self,
        row: &BlocksRow,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match row {
            BlocksRow::Code(sid) => {
                // Slot architecture: resolve the slot to its backing file entity
                // and reuse the existing card renderer (unchanged).
                match self.entity_for_slot(*sid) {
                    Some(id) => self.card_view(id, BlockView::Preview, cx).into_any_element(),
                    None => div().into_any_element(),
                }
            }
        }
    }
}

fn toolbox_container(y: Pixels, lh: Pixels) -> Div {
    h_flex()
        .absolute()
        .top(y)
        .right(px(8.))
        .h(lh)
        .items_center()
        .gap(px(4.))
        .px(px(4.))
        .rounded_sm()
}

fn include_button(
    view: Entity<EditorApp>,
    name: String,
    all_included: bool,
    disabled: bool,
    tooltip: &'static str,
    action: impl Fn(&mut EditorApp, &mut Window, &mut Context<EditorApp>) + 'static,
) -> Button {
    Button::new(name)
        .outline()
        .label(if all_included { "☑" } else { "☐" })
        .tooltip(tooltip)
        .disabled(disabled)
        .on_click(move |_, window, cx| {
            view.update(cx, |app, cx| action(app, window, cx));
        })
}

impl EditorApp {
    fn preview_line_content_y(&self, cx: &mut Context<Self>) -> (Vec<Pixels>, Pixels) {
        let ed = self.preview_editor.read(cx);
        let lh = ed.line_height().unwrap_or_else(|| px(21.));
        let line_count = ed.value().as_str().lines().count();
        let folds: Vec<(usize, usize)> = ed
            .folded_ranges()
            .iter()
            .map(|f| (f.start_line, f.end_line))
            .collect();
        let mut hidden = vec![false; line_count];
        for (s, e) in &folds {
            let end = (*e).min(line_count.saturating_sub(1));
            for i in (*s + 1)..=end {
                hidden[i] = true;
            }
        }
        let mut content_y = vec![px(0.); line_count];
        let mut acc = px(0.);
        for i in 0..line_count {
            content_y[i] = acc;
            if !hidden[i] {
                acc += lh;
            }
        }
        (content_y, lh)
    }

    fn all_included(&self, ids: &[EntityId]) -> bool {
        ids.iter().all(|id| {
            self.files
                .iter()
                .find(|f| f.id == *id)
                .map(|f| f.include_in_preview)
                .unwrap_or(true)
        })
    }

    fn role_label(&self, ids: &[EntityId]) -> String {
        match ids.first().and_then(|id| self.message_roles.get(id).copied()) {
            Some(r) => format!("role:{}", r.as_str()),
            None => "role:—".to_string(),
        }
    }
}
