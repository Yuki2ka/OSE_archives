//! SingleText GPUI frontend.
//!
//! Wraps the GUI-agnostic `singletext_core::SingleTextApp` engine in a GPUI
//! `Entity` and renders it with `gpui` + `gpui_component`. All editing logic
//! (piece-table transactions, the background structure scanner, undo/redo,
//! compaction) lives in `singletext_core`; this file only handles GPUI event
//! wiring and drawing.

use singletext_core::app::{EditOrigin, SingleTextApp};
use singletext_core::backend::BackendKind;
use singletext_core::chatml_parser::{END, START};

use std::collections::HashMap;
use std::path::Path;

use gpui::{
    px, AnyElement, App, AppContext, Bounds, Context, Element, Entity, Focusable, HighlightStyle,
    Hsla, IntoElement, ParentElement, Point, Size, Styled, Subscription, TitlebarOptions, Window,
    WindowBounds, WindowOptions,
};
use gpui_component::{
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input, InputEvent, InputState, TextDecoration, TextDecorationCollection},
    scroll::ScrollableElement,
    theme::ActiveTheme,
    v_flex, Root, Selectable,
};
use gpui_platform::application;
use gpui::prelude::FluentBuilder;
use gpui_component::Disableable;

const WINDOW_WIDTH: f32 = 1200.0;
const WINDOW_HEIGHT: f32 = 800.0;

/// KV-cache highlight tints, matching the egui frontend and the web build.
/// Backgrounds only, so text contrast is unaffected.
const KV_GREEN: u32 = 0xdff3e6;
const KV_PINK: u32 = 0xffe4dc;

fn fence_label(language: &str) -> String {
    let trimmed = language.trim();
    if trimmed.is_empty() {
        "```".to_string()
    } else {
        format!("```{}", trimmed)
    }
}

struct SingleTextView {
    engine: Entity<SingleTextApp>,
    source_input: Entity<InputState>,
    block_inputs: Vec<(String, Entity<InputState>)>,
    block_subscriptions: Vec<Subscription>,
    block_prev: HashMap<String, String>,
    message_inputs: Vec<(String, Entity<InputState>)>,
    message_subscriptions: Vec<Subscription>,
    message_prev: HashMap<String, String>,
    source_prev: String,
    /// Decoration collection owning the KV-cache green/pink tint on the source
    /// editor.  Created lazily on first paint because it needs `&mut Context`
    /// on the `InputState` entity, which `SingleTextView::new` does not have.
    kv_decorations: Option<TextDecorationCollection>,
    /// Last boundary we pushed, so an unchanged boundary skips the update and
    /// avoids a redundant `cx.notify()` on the input entity every frame.
    kv_prev: Option<(usize, usize)>,
    _subscriptions: Vec<Subscription>,
}

impl SingleTextView {
    fn new(
        engine: Entity<SingleTextApp>,
        source_input: Entity<InputState>,
        block_inputs: Vec<(String, Entity<InputState>)>,
        block_subs: Vec<Subscription>,
        message_inputs: Vec<(String, Entity<InputState>)>,
        message_subs: Vec<Subscription>,
        subscriptions: Vec<Subscription>,
        _cx: &mut Context<Self>,
    ) -> Self {
        let mut block_prev = HashMap::default();
        let mut message_prev = HashMap::default();
        {
            let engine = engine.read(_cx);
            for (id, _) in &block_inputs {
                if let Some(v) = engine.block_texts.get(id) {
                    block_prev.insert(id.clone(), v.clone());
                }
            }
            let text = engine.backend.text();
            let tree = singletext_core::chatml_parser::parse(&text, None);
            for m in tree.messages {
                let body = text.get(m.body_start..m.body_end).unwrap_or_default().to_string();
                message_prev.insert(m.id, body);
            }
        }
        Self {
            engine,
            source_input,
            block_inputs,
            block_subscriptions: block_subs,
            block_prev,
            message_inputs,
            message_subscriptions: message_subs,
            message_prev,
            source_prev: String::new(),
            kv_decorations: None,
            kv_prev: None,
            _subscriptions: subscriptions,
        }
    }

    /// Reconcile ChatML message inputs by stable message ID.
    fn reconcile_message_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.engine.read(cx).backend.text();
        let tree = singletext_core::chatml_parser::parse(&text, None);
        let pairs: Vec<(String, String)> = tree
            .messages
            .iter()
            .map(|m| {
                let body = text.get(m.body_start..m.body_end).unwrap_or_default().to_string();
                (m.id.clone(), body)
            })
            .collect();

        let engine_entity = self.engine.clone();

        let mut preserved: HashMap<String, Entity<InputState>> = HashMap::default();
        for (id, input) in self.message_inputs.drain(..) {
            if pairs.iter().any(|(pid, _)| *pid == id) {
                preserved.insert(id, input);
            }
        }

        let mut next = Vec::with_capacity(pairs.len());
        self.message_subscriptions.clear();
        for (id, value) in pairs {
            let input = if let Some(existing) = preserved.remove(&id) {
                existing
            } else {
                self.message_prev.insert(id.clone(), value.clone());
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .code_editor("markdown")
                        .default_value(value)
                })
            };
            let sub = cx.subscribe(&input, {
                let engine_entity = engine_entity.clone();
                let id = id.clone();
                move |_this, entity, event, cx| {
                    if matches!(event, InputEvent::Change) {
                        let new_text = cx.read_entity(&entity, |input: &InputState, _cx| {
                            input.value().to_string()
                        });
                        engine_entity.update(cx, |e, ecx| {
                            let text = e.backend.text();
                            let tree = singletext_core::chatml_parser::parse(&text, None);
                            if let Some(msg) = tree.messages.iter().find(|m| m.id == id) {
                                let body_start = msg.body_start;
                                let body_end = msg.body_end.min(text.len());
                                let old_body = text.get(body_start..body_end).unwrap_or_default();
                                if old_body != new_text {
                                    let (s, end, ins) = SingleTextApp::fallback_diff(old_body, &new_text);
                                    e.apply_transaction(
                                        body_start + s,
                                        body_start + end,
                                        &ins,
                                        EditOrigin::Block(format!("message:{}", id)),
                                        true,
                                    );
                                }
                            }
                            ecx.notify();
                        });
                    }
                }
            });
            next.push((id, input));
            self.message_subscriptions.push(sub);
        }
        self.message_inputs = next;
    }

    /// Reconcile code block inputs by stable block ID.
    fn reconcile_block_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pairs: Vec<(String, String)> = {
            let engine = self.engine.read(cx);
            engine
                .blocks
                .iter()
                .map(|b| {
                    let value = engine.block_texts.get(&b.id).cloned().unwrap_or_default();
                    (b.id.clone(), value)
                })
                .collect()
        };

        let engine_entity = self.engine.clone();

        let mut preserved: HashMap<String, Entity<InputState>> = HashMap::default();
        for (id, input) in self.block_inputs.drain(..) {
            if pairs.iter().any(|(pid, _)| *pid == id) {
                preserved.insert(id, input);
            }
        }

        let mut next = Vec::with_capacity(pairs.len());
        self.block_subscriptions.clear();
        for (id, value) in pairs {
            let input = if let Some(existing) = preserved.remove(&id) {
                existing
            } else {
                self.block_prev.insert(id.clone(), value.clone());
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .code_editor("markdown")
                        .default_value(value)
                })
            };
            let sub = cx.subscribe(&input, {
                let engine_entity = engine_entity.clone();
                let id = id.clone();
                move |_this, entity, event, cx| {
                    if matches!(event, InputEvent::Change) {
                        let new_text = cx.read_entity(&entity, |input: &InputState, _cx| {
                            input.value().to_string()
                        });
                        engine_entity.update(cx, |e, ecx| {
                            if let Some(block) = e.blocks.iter().find(|b| b.id == id) {
                                if !block.mapping_valid {
                                    e.show_toast("That mapping is rebuilding after a fence edit");
                                    e.schedule_structure_scan(std::time::Duration::from_millis(0));
                                    return;
                                }
                                if let Some(old) = e.block_texts.get(&id).cloned() {
                                    if old == new_text {
                                        return;
                                    }
                                    let prev = old;
                                    let (s, end, ins) =
                                        SingleTextApp::fallback_diff(&prev, &new_text);
                                    e.block_texts.insert(id.clone(), new_text);
                                    let b_start = block.body_start;
                                    e.apply_transaction(
                                        b_start + s,
                                        b_start + end,
                                        &ins,
                                        EditOrigin::Block(id.clone()),
                                        true,
                                    );
                                }
                            }
                            ecx.notify();
                        });
                    }
                }
            });
            next.push((id, input));
            self.block_subscriptions.push(sub);
        }
        self.block_inputs = next;
    }

    fn block_ids_changed(&self, cx: &App) -> bool {
        let engine_ids: Vec<String> = self
            .engine
            .read(cx)
            .blocks
            .iter()
            .map(|b| b.id.clone())
            .collect();
        if engine_ids.len() != self.block_inputs.len() {
            return true;
        }
        engine_ids
            .iter()
            .zip(self.block_inputs.iter().map(|(id, _)| id))
            .any(|(a, b)| a != b)
    }

    fn message_ids_changed(&self, cx: &App) -> bool {
        let text = self.engine.read(cx).backend.text();
        let tree = singletext_core::chatml_parser::parse(&text, None);
        if tree.messages.len() != self.message_inputs.len() {
            return true;
        }
        tree.messages
            .iter()
            .zip(self.message_inputs.iter().map(|(id, _)| id))
            .any(|(m, id)| &m.id != id)
    }

    /// Repaint the KV-cache highlight on the source editor.
    ///
    /// Green up to the first divergence from the text as it stood at the last
    /// inference, pink from there on -- the point where a prefix KV cache stops
    /// being reusable and the server must recompute.
    ///
    /// `gpui_component` exposes Monaco-style decoration collections, which is
    /// exactly the right primitive: ranges are UTF-8 byte offsets (matching
    /// `KvBoundary`, which always reports a char boundary) and the collection
    /// follows subsequent edits on its own, so a stale range can never panic.
    /// `normalize` also clips out-of-range decorations, so a boundary computed
    /// one frame before a shrink is still safe.
    ///
    /// Only the source editor is highlighted.  Message and block cards are left
    /// alone so this never fights their Markdown / code highlighting.
    fn sync_kv_highlight(&mut self, cx: &mut Context<Self>) {
        // The engine owns the tracker, so both frontends share one snapshot.
        let boundary = self.engine.update(cx, |engine, _| engine.kv_boundary());

        let Some(view) = boundary else {
            // No inference yet: clear rather than paint the whole document pink.
            if self.kv_prev.take().is_some() {
                if let Some(collection) = &self.kv_decorations {
                    collection.clear(cx);
                }
            }
            return;
        };

        let key = (view.green_end, view.current_length);
        if self.kv_prev == Some(key) {
            return;
        }
        self.kv_prev = Some(key);

        let green = TextDecoration::new(
            0..view.green_end,
            HighlightStyle {
                background_color: Some(gpui::rgb(KV_GREEN).into()),
                ..Default::default()
            },
        );
        let pink = TextDecoration::new(
            view.green_end..view.current_length,
            HighlightStyle {
                background_color: Some(gpui::rgb(KV_PINK).into()),
                ..Default::default()
            },
        );
        // `normalize` drops empty ranges, so an all-green or all-pink document
        // needs no special case here.
        let decorations = vec![green, pink];

        match &self.kv_decorations {
            Some(collection) => collection.set(decorations, cx),
            None => {
                let collection = self.source_input.update(cx, |state, cx| {
                    state.create_decorations_collection(decorations, cx)
                });
                self.kv_decorations = Some(collection);
            }
        }
    }

    fn sync_editors_from_engine(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (source_value, block_expected, message_expected, force_sync) = {
            let engine = self.engine.read(cx);
            let text = engine.backend.text();
            let tree = singletext_core::chatml_parser::parse(&text, None);
            let source_value = engine.source_text.clone();
            let block_expected: Vec<(String, String)> = self
                .block_inputs
                .iter()
                .map(|(id, _)| {
                    let expected = engine.block_texts.get(id).cloned().unwrap_or_default();
                    (id.clone(), expected)
                })
                .collect();
            let message_expected: Vec<(String, String)> = self
                .message_inputs
                .iter()
                .map(|(id, _)| {
                    let expected = tree
                        .messages
                        .iter()
                        .find(|m| &m.id == id)
                        .map(|m| text.get(m.body_start..m.body_end).unwrap_or_default().to_string())
                        .unwrap_or_default();
                    (id.clone(), expected)
                })
                .collect();
            (source_value, block_expected, message_expected, engine.force_sync_editors)
        };

        if force_sync {
            self.engine.update(cx, |e, _| e.force_sync_editors = false);
        }

        let current = cx.read_entity(&self.source_input, |s: &InputState, _| {
            s.value().to_string()
        });
        if current != source_value {
            let is_focused = self.source_input.focus_handle(cx).is_focused(window);
            let only_whitespace_diff = current.trim_end() == source_value.trim_end();
            if force_sync || !is_focused || !only_whitespace_diff {
                self.source_input.update(cx, |state, cx| {
                    state.set_value(source_value.clone(), window, cx);
                });
            }
            self.source_prev = source_value.clone();
        }

        for (id, expected) in block_expected {
            if let Some(input) = self
                .block_inputs
                .iter()
                .find(|(bid, _)| *bid == id)
                .map(|(_, i)| i)
            {
                let current = cx.read_entity(input, |s: &InputState, _| s.value().to_string());
                if current != expected {
                    let is_focused = input.focus_handle(cx).is_focused(window);
                    let only_whitespace_diff = current.trim_end() == expected.trim_end();
                    if force_sync || !is_focused || !only_whitespace_diff {
                        input.update(cx, |state, cx| {
                            state.set_value(expected.clone(), window, cx);
                        });
                    }
                    self.block_prev.insert(id.clone(), expected);
                }
            }
        }

        for (id, expected) in message_expected {
            if let Some(input) = self
                .message_inputs
                .iter()
                .find(|(mid, _)| *mid == id)
                .map(|(_, i)| i)
            {
                let current = cx.read_entity(input, |s: &InputState, _| s.value().to_string());
                if current != expected {
                    let is_focused = input.focus_handle(cx).is_focused(window);
                    let only_whitespace_diff = current.trim_end() == expected.trim_end();
                    if force_sync || !is_focused || !only_whitespace_diff {
                        input.update(cx, |state, cx| {
                            state.set_value(expected.clone(), window, cx);
                        });
                    }
                    self.message_prev.insert(id.clone(), expected);
                }
            }
        }
    }
}

fn build_block_inputs(
    engine: Entity<SingleTextApp>,
    window: &mut Window,
    cx: &mut App,
) -> (Vec<(String, Entity<InputState>)>, Vec<Subscription>) {
    let pairs: Vec<(String, String)> = {
        let e = engine.read(cx);
        e.blocks
            .iter()
            .map(|b| {
                let value = e.block_texts.get(&b.id).cloned().unwrap_or_default();
                (b.id.clone(), value)
            })
            .collect()
    };

    let mut inputs = Vec::with_capacity(pairs.len());
    let mut subs = Vec::with_capacity(pairs.len());
    for (id, value) in pairs {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .code_editor("markdown")
                .default_value(value)
        });
        let sub = cx.subscribe(&input, {
            let engine = engine.clone();
            let id = id.clone();
            move |entity, event, cx| {
                if matches!(event, InputEvent::Change) {
                    let new_text = cx
                        .read_entity(&entity, |input: &InputState, _cx| input.value().to_string());
                    engine.update(cx, |e, ecx| {
                        if let Some(block) = e.blocks.iter().find(|b| b.id == id) {
                            if !block.mapping_valid {
                                e.show_toast("That mapping is rebuilding after a fence edit");
                                e.schedule_structure_scan(std::time::Duration::from_millis(0));
                                return;
                            }
                            if let Some(old) = e.block_texts.get(&id).cloned() {
                                if old == new_text {
                                    return;
                                }
                                let (s, end, ins) = SingleTextApp::fallback_diff(&old, &new_text);
                                e.block_texts.insert(id.clone(), new_text);
                                let b_start = block.body_start;
                                e.apply_transaction(
                                    b_start + s,
                                    b_start + end,
                                    &ins,
                                    EditOrigin::Block(id.clone()),
                                    true,
                                );
                            }
                        }
                        ecx.notify();
                    });
                }
            }
        });
        inputs.push((id, input));
        subs.push(sub);
    }
    (inputs, subs)
}

fn build_message_inputs(
    engine: Entity<SingleTextApp>,
    window: &mut Window,
    cx: &mut App,
) -> (Vec<(String, Entity<InputState>)>, Vec<Subscription>) {
    let text = engine.read(cx).backend.text();
    let tree = singletext_core::chatml_parser::parse(&text, None);
    let pairs: Vec<(String, String)> = tree
        .messages
        .iter()
        .map(|m| {
            let body = text.get(m.body_start..m.body_end).unwrap_or_default().to_string();
            (m.id.clone(), body)
        })
        .collect();

    let mut inputs = Vec::with_capacity(pairs.len());
    let mut subs = Vec::with_capacity(pairs.len());
    for (id, value) in pairs {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .code_editor("markdown")
                .default_value(value)
        });
        let sub = cx.subscribe(&input, {
            let engine = engine.clone();
            let id = id.clone();
            move |entity, event, cx| {
                if matches!(event, InputEvent::Change) {
                    let new_text = cx
                        .read_entity(&entity, |input: &InputState, _cx| input.value().to_string());
                    engine.update(cx, |e, ecx| {
                        let text = e.backend.text();
                        let tree = singletext_core::chatml_parser::parse(&text, None);
                        if let Some(msg) = tree.messages.iter().find(|m| m.id == id) {
                            let body_start = msg.body_start;
                            let body_end = msg.body_end.min(text.len());
                            let old_body = text.get(body_start..body_end).unwrap_or_default();
                            if old_body != new_text {
                                let (s, end, ins) = SingleTextApp::fallback_diff(old_body, &new_text);
                                e.apply_transaction(
                                    body_start + s,
                                    body_start + end,
                                    &ins,
                                    EditOrigin::Block(format!("message:{}", id)),
                                    true,
                                );
                            }
                        }
                        ecx.notify();
                    });
                }
            }
        });
        inputs.push((id, input));
        subs.push(sub);
    }
    (inputs, subs)
}

fn render_explorer_node<T: AppContext>(
    app: &SingleTextApp,
    engine_entity: &Entity<SingleTextApp>,
    _window: &mut Window,
    cx: &T,
    engine: singletext_core::explorer::ExplorerEngine,
    active_id: &str,
    path: &Path,
    depth: usize,
) -> Vec<AnyElement> {
    let mut elements = Vec::new();
    if let Ok(entries) = singletext_core::explorer::fs_scan::list_dir(path) {
        for entry in entries {
            let name = entry.name.clone();
            let abs_path = entry.path.clone();
            let indent = depth * 10;

            if entry.is_dir {
                elements.push(
                    h_flex()
                        .pl(px(indent as f32))
                        .gap(px(4.0))
                        .items_center()
                        .child(gpui::div().text_xs().child("📁"))
                        .child(
                            gpui::div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::BOLD)
                                .child(name.clone()),
                        )
                        .into_any(),
                );
                let sub = render_explorer_node(
                    app,
                    engine_entity,
                    _window,
                    cx,
                    engine.clone(),
                    active_id,
                    &abs_path,
                    depth + 1,
                );
                elements.extend(sub);
            } else {
                let in_models = app.path_is_models(&abs_path);
                let in_notes = app.path_is_notes(&abs_path);
                let abs_str = abs_path.to_string_lossy();
                let is_active_model = !app.llm_config.model_path.is_empty() && (
                    app.llm_config.model_path == abs_str.as_ref()
                    || format!("{}.toml", app.llm_config.model_path) == abs_str.as_ref()
                    || (abs_str.ends_with(".toml") && &abs_str[..abs_str.len() - 5] == app.llm_config.model_path)
                );

                let bg_color = if is_active_model {
                    Some(gpui::rgb(0xdbebf8))
                } else {
                    None
                };

                let name_element = gpui::div()
                    .text_xs()
                    .when_some(bg_color, |d, c| d.bg(c).text_color(gpui::rgb(0x171713)))
                    .child(name.clone());

                let mut row = h_flex()
                    .pl(px(indent as f32))
                    .gap(px(4.0))
                    .items_center()
                    .child(gpui::div().text_xs().child("📄"))
                    .child(name_element);

                if in_models {
                    if abs_str.ends_with(".provider.json") || abs_str.ends_with(".provider.toml") {
                        let path_clone = abs_path.clone();
                        let engine_entity = engine_entity.clone();
                        row = row.child(
                            Button::new(format!("sel-prov-{}", abs_str))
                                .label("OPEN")
                                .text_xs()
                                .on_click(move |_, _, cx| {
                                    let p = path_clone.clone();
                                    engine_entity.update(cx, |e, ecx| {
                                        e.select_provider_file(&p);
                                        ecx.notify();
                                    });
                                }),
                        );
                    } else if singletext_core::app::SingleTextApp::is_gguf_path(&abs_path)
                        || abs_str.ends_with(".toml")
                    {
                        let path_clone = abs_path.clone();
                        let engine_entity = engine_entity.clone();
                        row = row.child(
                            Button::new(format!("sel-mod-{}", abs_str))
                                .label("SELECT")
                                .text_xs()
                                .on_click(move |_, _, cx| {
                                    let p = path_clone.clone();
                                    engine_entity.update(cx, |e, ecx| {
                                        e.select_model_path(p);
                                        ecx.notify();
                                    });
                                }),
                        );
                    }
                } else if in_notes && singletext_core::app::SingleTextApp::is_note_template_path(&abs_path) {
                    let role = singletext_core::app::SingleTextApp::infer_role_from_note_path(&abs_path);
                    let path_clone = abs_path.clone();
                    let engine_entity = engine_entity.clone();
                    row = row.child(
                        Button::new(format!("add-note-{}", abs_str))
                            .label(format!("ADD {}", role))
                            .text_xs()
                            .on_click(move |_, _, cx| {
                                let p = path_clone.clone();
                                engine_entity.update(cx, |e, ecx| {
                                    e.add_note_template_to_chat(&p);
                                    ecx.notify();
                                });
                            }),
                    );
                } else {
                    let mode = engine.mode_for(&abs_path, active_id);
                    let mode_str = if mode.is_empty() { "NONE".to_string() } else { mode.to_uppercase() };
                    let path_clone = abs_path.clone();
                    let engine_entity = engine_entity.clone();
                    let active_id = active_id.to_string();
                    let engine_for_click = engine.clone();
                    row = row.child(
                        Button::new(format!("cycle-mode-{}", abs_str))
                            .label(mode_str)
                            .text_xs()
                            .on_click(move |_, _, cx| {
                                let p = path_clone.clone();
                                let aid = active_id.clone();
                                engine_entity.update(cx, |e, ecx| {
                                    let text = e.backend.text();
                                    let tree = singletext_core::chatml_parser::parse(&text, None);
                                    let _ = engine_for_click.cycle(e.backend.as_mut(), &p, &tree, &aid, None);
                                    e.revision += 1;
                                    ecx.notify();
                                });
                            }),
                    );
                }

                elements.push(row.into_any());
            }
        }
    }
    elements
}

impl gpui::Render for SingleTextView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = std::time::Instant::now();
        let (tick_repaint, stress_repaint) = self.engine.update(cx, |e, ecx| {
            let r = e.tick(now);
            let sr = e.stress_tick(now);
            ecx.notify();
            (r, sr)
        });
        if tick_repaint || stress_repaint {
            cx.notify();
        }

        if self.block_ids_changed(cx) {
            self.reconcile_block_inputs(window, cx);
            cx.notify();
        }

        if self.message_ids_changed(cx) {
            self.reconcile_message_inputs(window, cx);
            cx.notify();
        }

        self.sync_editors_from_engine(window, cx);
        // After set_value, so the decoration ranges apply to the text the user
        // is actually looking at this frame.
        self.sync_kv_highlight(cx);

        let toast_needs_repaint = self.engine.update(cx, |e, ecx| {
            if e.toast
                .as_ref()
                .is_some_and(|(_, expiry)| std::time::Instant::now() >= *expiry)
            {
                e.toast = None;
                ecx.notify();
            }
            e.toast.is_some()
        });
        let engine = self.engine.read(cx);

        let (
            chars,
            blocks,
            patches,
            scan_note,
            save_status,
            cursor_status,
            buffer_status,
            structure_pending,
            backend_stats,
            bench_panel_open,
            bench_scenario,
            bench_tokens,
            bench_output,
            bench_status,
            stress_running,
            toast,
            visible_panels,
            explorer_roots,
            virtual_providers,
        ) = (
            engine.doc_length(),
            engine.blocks.len(),
            engine.direct_patches,
            engine.scan_note.clone(),
            engine.save_status.clone(),
            engine.cursor_status.clone(),
            engine.buffer_status.clone(),
            engine.structure_pending,
            {
                let s = engine.stats();
                (s.applied, s.dropped, engine.backend_kind)
            },
            engine.bench_panel_open,
            engine.bench_scenario.clone(),
            engine.bench_tokens,
            engine.bench_output.clone(),
            engine.bench_status.clone(),
            engine.stress_running,
            engine.toast.clone(),
            engine.visible_panels.clone(),
            engine.explorer_roots.clone(),
            engine.virtual_model_providers.clone(),
        );

        let text = engine.backend.text();
        let chatml_tree = singletext_core::chatml_parser::parse(&text, None);

        // KV reuse readout.  `engine` is an immutable borrow here, so this uses
        // the tracker's snapshot directly rather than `kv_boundary()`, which
        // needs `&mut self` for its memo.
        let kv_label: Option<(String, bool)> = engine.kv_cache.cached_text().map(|cached| {
            let prefix = singletext_core::kv_cache::common_prefix_len(cached, &text);
            let raw_break = prefix.min(cached.len());
            let green_end = singletext_core::kv_cache::snap_to_line_start(&text, raw_break);
            let percent = if text.is_empty() {
                100
            } else {
                ((green_end as f32 / text.len() as f32) * 100.0).round() as i32
            };
            (
                format!("kv {}/{} ({}%)", green_end, text.len(), percent),
                prefix < cached.len(),
            )
        });
        let active_msg_id = engine
            .active_message_id
            .clone()
            .or_else(|| chatml_tree.messages.last().map(|m| m.id.clone()))
            .unwrap_or_default();

        let engine_entity = self.engine.clone();
        let source_input = self.source_input.clone();

        // 01. Source Pane
        let source_pane = v_flex()
            .flex_1()
            .h_full()
            .child(
                h_flex()
                    .h(px(34.0))
                    .px(px(14.0))
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .items_center()
                    .justify_between()
                    .child(
                        h_flex()
                            .gap(px(8.0))
                            .items_center()
                            .child(
                                gpui::div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(gpui::rgb(0xff5b35))
                                    .child("01"),
                            )
                            .child(
                                gpui::div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .child("SHARED SOURCE"),
                            ),
                    )
                    .child(
                        gpui::div()
                            .text_xs()
                            .text_color(cx.theme().muted)
                            .child("Tab inserts one tab"),
                    ),
            )
            .child(
                gpui::div()
                    .flex_1()
                    .h_full()
                    .p(px(8.0))
                    .child(Input::new(&source_input).h_full()),
            );

        // 02. Messages Pane
        let messages_list_children: Vec<AnyElement> = if chatml_tree.messages.is_empty() {
            vec![v_flex()
                .flex_1()
                .h_full()
                .items_center()
                .justify_center()
                .p(px(40.0))
                .gap(px(8.0))
                .child(
                    gpui::div()
                        .text_xl()
                        .font_weight(gpui::FontWeight::BOLD)
                        .child("No messages yet"),
                )
                .child(
                    gpui::div()
                        .text_sm()
                        .text_color(cx.theme().muted)
                        .child(format!("Add {}system and {} in source.", START, END)),
                )
                .into_any()]
        } else {
            chatml_tree
                .messages
                .iter()
                .enumerate()
                .filter_map(|(idx, msg)| {
                    let input = self
                        .message_inputs
                        .iter()
                        .find(|(id, _)| *id == msg.id)
                        .map(|(_, inp)| inp.clone())?;
                    let msg_id = msg.id.clone();
                    let role = msg.role.clone();
                    let range_str = format!("{}:{}", msg.body_start, msg.body_end);
                    let is_active = msg.id == active_msg_id;
                    let border_color = if is_active {
                        gpui::rgb(0x2f6f4f)
                    } else {
                        cx.theme().border.to_rgb()
                    };

                    let engine_entity_c1 = engine_entity.clone();
                    let engine_entity_c2 = engine_entity.clone();
                    let engine_entity_c3 = engine_entity.clone();
                    let engine_entity_c4 = engine_entity.clone();
                    let msg_id_c1 = msg_id.clone();
                    let msg_id_c2 = msg_id.clone();
                    let msg_id_c3 = msg_id.clone();
                    let msg_id_c4 = msg_id.clone();

                    Some(
                        v_flex()
                            .border_1()
                            .border_color(border_color)
                            .child(
                                h_flex()
                                    .h(px(32.0))
                                    .px(px(12.0))
                                    .bg(cx.theme().background)
                                    .border_b_1()
                                    .border_color(cx.theme().border)
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        h_flex()
                                            .gap(px(8.0))
                                            .items_center()
                                            .child(
                                                gpui::div()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::BOLD)
                                                    .text_color(gpui::rgb(0xff5b35))
                                                    .child(format!("{:02}", idx + 1)),
                                            )
                                            .child(
                                                Button::new(format!("role-{}", msg_id))
                                                    .label(role)
                                                    .text_xs()
                                                    .on_click(move |_, _, cx| {
                                                        let mid = msg_id_c1.clone();
                                                        engine_entity_c1.update(cx, |e, ecx| {
                                                            e.cycle_message_role(&mid);
                                                            ecx.notify();
                                                        });
                                                    }),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .gap(px(4.0))
                                            .items_center()
                                            .child(
                                                gpui::div()
                                                    .text_xs()
                                                    .text_color(cx.theme().muted)
                                                    .child(range_str),
                                            )
                                            .child(
                                                Button::new(format!("up-{}", msg_id))
                                                    .label("▲")
                                                    .text_xs()
                                                    .disabled(idx == 0)
                                                    .on_click(move |_, _, cx| {
                                                        let mid = msg_id_c2.clone();
                                                        engine_entity_c2.update(cx, |e, ecx| {
                                                            e.move_message(&mid, -1);
                                                            ecx.notify();
                                                        });
                                                    }),
                                            )
                                            .child(
                                                Button::new(format!("down-{}", msg_id))
                                                    .label("▼")
                                                    .text_xs()
                                                    .disabled(idx == chatml_tree.messages.len() - 1)
                                                    .on_click(move |_, _, cx| {
                                                        let mid = msg_id_c3.clone();
                                                        engine_entity_c3.update(cx, |e, ecx| {
                                                            e.move_message(&mid, 1);
                                                            ecx.notify();
                                                        });
                                                    }),
                                            )
                                            .child(
                                                Button::new(format!("del-{}", msg_id))
                                                    .label("✕")
                                                    .text_xs()
                                                    .on_click(move |_, _, cx| {
                                                        let mid = msg_id_c4.clone();
                                                        engine_entity_c4.update(cx, |e, ecx| {
                                                            e.delete_message(&mid);
                                                            ecx.notify();
                                                        });
                                                    }),
                                            ),
                                    ),
                            )
                            .child(
                                gpui::div()
                                    .h(px(120.0))
                                    .p(px(8.0))
                                    .child(Input::new(&input).h_full()),
                            )
                            .into_any(),
                    )
                })
                .collect()
        };

        let messages_pane = v_flex()
            .flex_1()
            .h_full()
            .child(
                h_flex()
                    .h(px(34.0))
                    .px(px(14.0))
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .items_center()
                    .justify_between()
                    .child(
                        h_flex()
                            .gap(px(8.0))
                            .items_center()
                            .child(
                                gpui::div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(gpui::rgb(0xff5b35))
                                    .child("02"),
                            )
                            .child(
                                gpui::div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .child("MESSAGES (ChatML)"),
                            ),
                    )
                    .child(
                        gpui::div()
                            .text_xs()
                            .text_color(cx.theme().muted)
                            .child(format!("{} msgs", chatml_tree.messages.len())),
                    ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .h_full()
                    .overflow_y_scrollbar()
                    .gap(px(4.0))
                    .children(messages_list_children),
            );

        // 03. Blocks Projections Pane
        let blocks_list_children: Vec<AnyElement> = if engine.blocks.is_empty() {
            vec![v_flex()
                .flex_1()
                .h_full()
                .items_center()
                .justify_center()
                .p(px(40.0))
                .gap(px(8.0))
                .child(
                    gpui::div()
                        .text_xl()
                        .font_weight(gpui::FontWeight::BOLD)
                        .child("No blocks yet"),
                )
                .child(
                    gpui::div()
                        .text_sm()
                        .text_color(cx.theme().muted)
                        .child("Add a fenced block to the source. A focused editor will appear here automatically."),
                )
                .into_any()]
        } else {
            engine
                .blocks
                .iter()
                .enumerate()
                .filter_map(|(idx, block)| {
                    let input = self
                        .block_inputs
                        .iter()
                        .find(|(id, _)| *id == block.id)
                        .map(|(_, inp)| inp.clone())?;
                    let is_stale = !block.mapping_valid;
                    let range_str = if block.mapping_valid {
                        let b_start = block.body_start;
                        let b_end = block.body_end;
                        format!("{}:{}", b_start, b_end)
                    } else {
                        "mapping pending".to_string()
                    };
                    let range_color: Hsla = if is_stale {
                        gpui::rgb(0xff5b35).into()
                    } else {
                        cx.theme().muted
                    };
                    let header_bg: Hsla = if is_stale {
                        gpui::rgb(0xfff0ea).into()
                    } else {
                        cx.theme().background
                    };

                    Some(
                        v_flex()
                            .border_b_1()
                            .border_color(cx.theme().border)
                            .child(
                                h_flex()
                                    .h(px(32.0))
                                    .px(px(12.0))
                                    .bg(header_bg)
                                    .border_b_1()
                                    .border_color(cx.theme().border)
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        h_flex()
                                            .gap(px(8.0))
                                            .items_center()
                                            .child(
                                                gpui::div()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::BOLD)
                                                    .text_color(gpui::rgb(0xff5b35))
                                                    .child(format!("{:02}", idx + 1)),
                                            )
                                            .child(if block.unnamed {
                                                gpui::div()
                                                    .text_sm()
                                                    .italic()
                                                    .text_color(cx.theme().muted)
                                                    .child(block.name.clone())
                                            } else {
                                                gpui::div()
                                                    .text_sm()
                                                    .font_weight(gpui::FontWeight::BOLD)
                                                    .child(block.name.clone())
                                            })
                                            .child(
                                                gpui::div()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::BOLD)
                                                    .text_color(cx.theme().muted)
                                                    .child(fence_label(&block.language)),
                                            ),
                                    )
                                    .child(
                                        gpui::div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .text_color(range_color)
                                            .child(range_str),
                                    ),
                            )
                            .child(
                                gpui::div()
                                    .h(px(150.0))
                                    .p(px(8.0))
                                    .child(Input::new(&input).h_full()),
                            )
                            .into_any(),
                    )
                })
                .collect()
        };

        let blocks_pane = v_flex()
            .flex_1()
            .h_full()
            .child(
                h_flex()
                    .h(px(34.0))
                    .px(px(14.0))
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .items_center()
                    .justify_between()
                    .child(
                        h_flex()
                            .gap(px(8.0))
                            .items_center()
                            .child(
                                gpui::div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(gpui::rgb(0xff5b35))
                                    .child("03"),
                            )
                            .child(
                                gpui::div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .child("BLOCK PROJECTIONS"),
                            ),
                    )
                    .child(
                        gpui::div()
                            .text_xs()
                            .text_color(cx.theme().muted)
                            .child(scan_note.clone()),
                    ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .h_full()
                    .overflow_y_scrollbar()
                    .gap(px(1.0))
                    .children(blocks_list_children),
            );

        // 04. Explorer Pane
        let mut explorer_children: Vec<AnyElement> = Vec::new();
        for root in &explorer_roots {
            let label = engine.root_label(root);
            let store_path = root.join(".state/attachments.json");
            let store = singletext_core::explorer::store::AttachmentStore::new(Some(store_path));
            let explorer_eng = singletext_core::explorer::ExplorerEngine::new(root.clone(), store);

            if engine.path_is_models(root) {
                // Header for _models
                let mut model_nodes = vec![
                    h_flex()
                        .px(px(10.0))
                        .py(px(4.0))
                        .gap(px(6.0))
                        .child(gpui::div().text_xs().child("📁"))
                        .child(
                            gpui::div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::BOLD)
                                .child(label),
                        )
                        .into_any(),
                ];
                // Virtual providers
                for (p_idx, provider) in virtual_providers.iter().enumerate() {
                    let provider_clone = provider.clone();
                    let engine_entity = engine_entity.clone();
                    model_nodes.push(
                        h_flex()
                            .pl(px(16.0))
                            .gap(px(6.0))
                            .items_center()
                            .child(gpui::div().text_xs().child("◇"))
                            .child(gpui::div().text_xs().child(provider.label()))
                            .child(
                                Button::new(format!("save-vprov-{}", p_idx))
                                    .label("SAVE")
                                    .text_xs()
                                    .on_click(move |_, _, cx| {
                                        let p = provider_clone.clone();
                                        engine_entity.update(cx, |e, ecx| {
                                            e.save_provider_descriptor(&p);
                                            ecx.notify();
                                        });
                                    }),
                            )
                            .into_any(),
                    );
                }
                let node_els = render_explorer_node(
                    &engine,
                    &engine_entity,
                    window,
                    cx,
                    explorer_eng,
                    &active_msg_id,
                    root,
                    1,
                );
                model_nodes.extend(node_els);
                explorer_children.push(v_flex().children(model_nodes).into_any());
            } else {
                let mut root_nodes = vec![
                    h_flex()
                        .px(px(10.0))
                        .py(px(4.0))
                        .gap(px(6.0))
                        .child(gpui::div().text_xs().child("📁"))
                        .child(
                            gpui::div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::BOLD)
                                .child(label),
                        )
                        .into_any(),
                ];
                let node_els = render_explorer_node(
                    &engine,
                    &engine_entity,
                    window,
                    cx,
                    explorer_eng,
                    &active_msg_id,
                    root,
                    1,
                );
                root_nodes.extend(node_els);
                explorer_children.push(v_flex().children(root_nodes).into_any());
            }
        }

        let engine_entity_f1 = engine_entity.clone();
        let engine_entity_m1 = engine_entity.clone();
        let engine_entity_p1 = engine_entity.clone();

        let explorer_pane = v_flex()
            .flex_1()
            .h_full()
            .child(
                h_flex()
                    .h(px(34.0))
                    .px(px(14.0))
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .items_center()
                    .justify_between()
                    .child(
                        h_flex()
                            .gap(px(8.0))
                            .items_center()
                            .child(
                                gpui::div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(gpui::rgb(0x2f6f4f))
                                    .child("04"),
                            )
                            .child(
                                gpui::div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .child("EXPLORER"),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap(px(4.0))
                            .child(
                                Button::new("ex-add-folder")
                                    .label("ADD FOLDER")
                                    .text_xs()
                                    .on_click(move |_, _, cx| {
                                        if let Some(path) = rfd::FileDialog::new().pick_folder() {
                                            engine_entity_f1.update(cx, |e, ecx| {
                                                e.add_user_explorer_root(path);
                                                ecx.notify();
                                            });
                                        }
                                    }),
                            )
                            .child(
                                Button::new("ex-add-model")
                                    .label("ADD MODEL")
                                    .text_xs()
                                    .on_click(move |_, _, cx| {
                                        if let Some(path) = rfd::FileDialog::new()
                                            .add_filter("GGUF model", &["gguf"])
                                            .pick_file()
                                        {
                                            engine_entity_m1.update(cx, |e, ecx| {
                                                e.select_model_path(path);
                                                ecx.notify();
                                            });
                                        }
                                    }),
                            )
                            .child(
                                Button::new("ex-discover")
                                    .label("PROVIDERS")
                                    .text_xs()
                                    .on_click(move |_, _, cx| {
                                        engine_entity_p1.update(cx, |e, ecx| {
                                            e.discover_http_providers(true);
                                            ecx.notify();
                                        });
                                    }),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .h_full()
                    .overflow_y_scrollbar()
                    .gap(px(4.0))
                    .children(explorer_children),
            );

        // Dynamic 4-panel workspace
        let mut active_panes: Vec<AnyElement> = Vec::new();
        if visible_panels.explorer {
            active_panes.push(
                v_flex()
                    .flex_1()
                    .h_full()
                    .border_r_1()
                    .border_color(cx.theme().border)
                    .child(explorer_pane)
                    .into_any(),
            );
        }
        if visible_panels.source {
            active_panes.push(
                v_flex()
                    .flex_1()
                    .h_full()
                    .border_r_1()
                    .border_color(cx.theme().border)
                    .child(source_pane)
                    .into_any(),
            );
        }
        if visible_panels.messages {
            active_panes.push(
                v_flex()
                    .flex_1()
                    .h_full()
                    .border_r_1()
                    .border_color(cx.theme().border)
                    .child(messages_pane)
                    .into_any(),
            );
        }
        if visible_panels.blocks {
            active_panes.push(v_flex().flex_1().h_full().child(blocks_pane).into_any());
        }

        let workspace: AnyElement = if active_panes.is_empty() {
            v_flex()
                .flex_1()
                .h_full()
                .items_center()
                .justify_center()
                .child("No panels visible. Use topbar toggles to enable panels.")
                .into_any()
        } else {
            h_flex().flex_1().h_full().children(active_panes).into_any()
        };

        if toast_needs_repaint {
            cx.notify();
        }

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(
                h_flex()
                    .h(px(66.0))
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .items_center()
                    .justify_between()
                    .px(px(16.0))
                    .child(
                        h_flex()
                            .gap(px(12.0))
                            .items_center()
                            .child(
                                gpui::div()
                                    .w(px(22.0))
                                    .h(px(30.0))
                                    .bg(gpui::rgb(0xd9f44a))
                                    .border_2()
                                    .border_color(gpui::rgb(0x171713)),
                            )
                            .child(
                                v_flex()
                                    .child(
                                        gpui::div()
                                            .text_xl()
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .child("SingleText"),
                                    )
                                    .child(
                                        gpui::div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(cx.theme().muted)
                                            .child("one buffer / many views"),
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap(px(8.0))
                            .items_center()
                            .child(
                                Button::new("new-block")
                                    .label("+ NEW BLOCK")
                                    .primary()
                                    .on_click({
                                        let engine_entity = engine_entity.clone();
                                        move |_event, _window, cx| {
                                            engine_entity.update(cx, |e, ecx| {
                                                e.append_block();
                                                ecx.notify();
                                            });
                                        }
                                    }),
                            )
                            .child(
                                Button::new("imagine-kv")
                                    .label("IMAGINE KV")
                                    .on_click({
                                        let engine_entity = engine_entity.clone();
                                        move |_event, _window, cx| {
                                            // Same call a finished LLM reply
                                            // makes, so the button exercises
                                            // the production path.
                                            engine_entity.update(cx, |e, ecx| {
                                                e.kv_mark_inferred();
                                                ecx.notify();
                                            });
                                        }
                                    }),
                            )
                            .child(Button::new("reset").label("RESET").on_click({
                                let engine_entity = engine_entity.clone();
                                move |_event, _window, cx| {
                                    engine_entity.update(cx, |e, ecx| {
                                        e.reset_document();
                                        ecx.notify();
                                    });
                                }
                            }))
                            .child(Button::new("save-as").label("SAVE AS").on_click({
                                let engine_entity = engine_entity.clone();
                                move |_event, _window, cx| {
                                    engine_entity.update(cx, |e, ecx| {
                                        e.save_now();
                                        ecx.notify();
                                    });
                                }
                            }))
                            .child(Button::new("open").label("OPEN").on_click({
                                let engine_entity = engine_entity.clone();
                                move |_event, _window, cx| {
                                    if let Some(path) = rfd::FileDialog::new()
                                        .add_filter("Markdown", &["md", "txt"])
                                        .pick_file()
                                    {
                                        engine_entity.update(cx, |e, ecx| {
                                            e.open_file(&path);
                                            ecx.notify();
                                        });
                                    }
                                }
                            }))
                            .child(
                                h_flex()
                                    .gap(px(2.0))
                                    .px(px(8.0))
                                    .child(
                                        Button::new("layout-files")
                                            .label("FILES")
                                            .selected(visible_panels.explorer)
                                            .on_click({
                                                let engine_entity = engine_entity.clone();
                                                move |_event, _window, cx| {
                                                    engine_entity.update(cx, |e, ecx| {
                                                        e.visible_panels.toggle("explorer");
                                                        ecx.notify();
                                                    });
                                                }
                                            }),
                                    )
                                    .child(
                                        Button::new("layout-source")
                                            .label("TEXT")
                                            .selected(visible_panels.source)
                                            .on_click({
                                                let engine_entity = engine_entity.clone();
                                                move |_event, _window, cx| {
                                                    engine_entity.update(cx, |e, ecx| {
                                                        e.visible_panels.toggle("source");
                                                        ecx.notify();
                                                    });
                                                }
                                            }),
                                    )
                                    .child(
                                        Button::new("layout-msgs")
                                            .label("MSGS")
                                            .selected(visible_panels.messages)
                                            .on_click({
                                                let engine_entity = engine_entity.clone();
                                                move |_event, _window, cx| {
                                                    engine_entity.update(cx, |e, ecx| {
                                                        e.visible_panels.toggle("messages");
                                                        ecx.notify();
                                                    });
                                                }
                                            }),
                                    )
                                    .child(
                                        Button::new("layout-blocks")
                                            .label("BLOCKS")
                                            .selected(visible_panels.blocks)
                                            .on_click({
                                                let engine_entity = engine_entity.clone();
                                                move |_event, _window, cx| {
                                                    engine_entity.update(cx, |e, ecx| {
                                                        e.visible_panels.toggle("blocks");
                                                        ecx.notify();
                                                    });
                                                }
                                            }),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap(px(2.0))
                                    .px(px(4.0))
                                    .child(
                                        gpui::div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(cx.theme().muted)
                                            .child("SYNC"),
                                    )
                                    .child(
                                        Button::new("backend-piece")
                                            .label("Piece")
                                            .selected(backend_stats.2 == BackendKind::PieceTable)
                                            .on_click({
                                                let engine_entity = engine_entity.clone();
                                                move |_event, _window, cx| {
                                                    engine_entity.update(cx, |e, ecx| {
                                                        if e.backend_kind != BackendKind::PieceTable
                                                        {
                                                            e.switch_backend(
                                                                BackendKind::PieceTable,
                                                            );
                                                        }
                                                        ecx.notify();
                                                    });
                                                }
                                            }),
                                    )
                                    .child(Button::new("backend-slot").label("Pump").on_click({
                                        let engine_entity = engine_entity.clone();
                                        move |_event, _window, cx| {
                                            engine_entity.update(cx, |e, ecx| {
                                                if e.backend_kind != BackendKind::SyncPump {
                                                    e.switch_backend(BackendKind::SyncPump);
                                                }
                                                ecx.notify();
                                            });
                                        }
                                    })),
                            )
                            .child(
                                Button::new("stress")
                                    .label(if stress_running {
                                        "STRESS…"
                                    } else {
                                        "▶ STRESS"
                                    })
                                    .on_click({
                                        let engine_entity = engine_entity.clone();
                                        move |_event, _window, cx| {
                                            engine_entity.update(cx, |e, ecx| {
                                                if !e.stress_running {
                                                    e.start_stress_test(2);
                                                }
                                                ecx.notify();
                                            });
                                        }
                                    }),
                            )
                            .child(
                                Button::new("bench-toggle")
                                    .label(if bench_panel_open {
                                        "BENCH ▲"
                                    } else {
                                        "BENCH"
                                    })
                                    .selected(bench_panel_open)
                                    .on_click({
                                        let engine_entity = engine_entity.clone();
                                        move |_event, _window, cx| {
                                            engine_entity.update(cx, |e, ecx| {
                                                e.bench_panel_open = !e.bench_panel_open;
                                                ecx.notify();
                                            });
                                        }
                                    }),
                            )
                            .child(h_flex().gap(px(6.0)).px(px(8.0)).items_center().child(
                                if structure_pending {
                                    gpui::div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(gpui::rgb(0xff5b35))
                                        .child("STRUCTURE PENDING")
                                } else {
                                    gpui::div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(gpui::rgb(0x2cab63))
                                        .child("DIRECT SYNC")
                                },
                            )),
                    ),
            )
            .child(workspace)
            .child(if bench_panel_open {
                v_flex()
                    .max_h(px(300.0))
                    .m(px(10.0))
                    .p(px(12.0))
                    .gap(px(8.0))
                    .border_1()
                    .border_color(gpui::rgb(0xd9f44a))
                    .bg(gpui::rgb(0xfbfaf5))
                    .child(
                        h_flex()
                            .gap(px(6.0))
                            .items_center()
                            .child(
                                gpui::div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .child("BENCHMARK"),
                            )
                            .child(
                                gpui::div()
                                    .text_xs()
                                    .text_color(cx.theme().muted)
                                    .child(bench_status.clone()),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap(px(4.0))
                            .items_center()
                            .child(gpui::div().text_xs().child("Scenario:"))
                            .child(
                                Button::new("bench-typing")
                                    .label("Typing")
                                    .selected(bench_scenario == "typing")
                                    .on_click({
                                        let engine_entity = engine_entity.clone();
                                        move |_, _, cx| {
                                            engine_entity.update(cx, |e, ecx| {
                                                e.bench_scenario = "typing".into();
                                                ecx.notify();
                                            })
                                        }
                                    }),
                            )
                            .child(
                                Button::new("bench-llm1")
                                    .label("LLM ×1")
                                    .selected(bench_scenario == "llm1")
                                    .on_click({
                                        let engine_entity = engine_entity.clone();
                                        move |_, _, cx| {
                                            engine_entity.update(cx, |e, ecx| {
                                                e.bench_scenario = "llm1".into();
                                                ecx.notify();
                                            })
                                        }
                                    }),
                            )
                            .child(
                                Button::new("bench-llm5")
                                    .label("LLM ×5")
                                    .selected(bench_scenario == "llm5")
                                    .on_click({
                                        let engine_entity = engine_entity.clone();
                                        move |_, _, cx| {
                                            engine_entity.update(cx, |e, ecx| {
                                                e.bench_scenario = "llm5".into();
                                                ecx.notify();
                                            })
                                        }
                                    }),
                            )
                            .child(
                                Button::new("bench-firehose-select")
                                    .label("Firehose")
                                    .selected(bench_scenario == "firehose")
                                    .on_click({
                                        let engine_entity = engine_entity.clone();
                                        move |_, _, cx| {
                                            engine_entity.update(cx, |e, ecx| {
                                                e.bench_scenario = "firehose".into();
                                                ecx.notify();
                                            })
                                        }
                                    }),
                            )
                            .child(
                                Button::new("bench-swap")
                                    .label("Swap")
                                    .selected(bench_scenario == "swap")
                                    .on_click({
                                        let engine_entity = engine_entity.clone();
                                        move |_, _, cx| {
                                            engine_entity.update(cx, |e, ecx| {
                                                e.bench_scenario = "swap".into();
                                                ecx.notify();
                                            })
                                        }
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap(px(6.0))
                            .items_center()
                            .child(
                                gpui::div()
                                    .text_xs()
                                    .child(format!("Tokens: {}", bench_tokens)),
                            )
                            .child(Button::new("bench-tokens-less").label("− 100").on_click({
                                let engine_entity = engine_entity.clone();
                                move |_, _, cx| {
                                    engine_entity.update(cx, |e, ecx| {
                                        e.bench_tokens =
                                            e.bench_tokens.saturating_sub(100).max(100);
                                        ecx.notify();
                                    })
                                }
                            }))
                            .child(Button::new("bench-tokens-more").label("+ 100").on_click({
                                let engine_entity = engine_entity.clone();
                                move |_, _, cx| {
                                    engine_entity.update(cx, |e, ecx| {
                                        e.bench_tokens = (e.bench_tokens + 100).min(50_000);
                                        ecx.notify();
                                    })
                                }
                            }))
                            .child(Button::new("bench-run-llm5").label("Run LLM×5").on_click({
                                let engine_entity = engine_entity.clone();
                                move |_, _, cx| {
                                    engine_entity.update(cx, |e, ecx| {
                                        let n = e.bench_tokens;
                                        e.run_visual_benchmark("llm5", n);
                                        ecx.notify();
                                    })
                                }
                            }))
                            .child(
                                Button::new("bench-run-firehose")
                                    .label("Run Firehose")
                                    .on_click({
                                        let engine_entity = engine_entity.clone();
                                        move |_, _, cx| {
                                            engine_entity.update(cx, |e, ecx| {
                                                let n = e.bench_tokens;
                                                e.run_visual_benchmark("firehose", n);
                                                ecx.notify();
                                            })
                                        }
                                    }),
                            )
                            .child(
                                Button::new("bench-run-selected")
                                    .label("Run Selected")
                                    .primary()
                                    .on_click({
                                        let engine_entity = engine_entity.clone();
                                        move |_, _, cx| {
                                            engine_entity.update(cx, |e, ecx| {
                                                let scenario = e.bench_scenario.clone();
                                                let n = e.bench_tokens;
                                                e.run_visual_benchmark(&scenario, n);
                                                ecx.notify();
                                            })
                                        }
                                    }),
                            ),
                    )
                    .child(
                        gpui::div()
                            .max_h(px(170.0))
                            .overflow_y_scrollbar()
                            .p(px(8.0))
                            .bg(gpui::rgb(0x171713))
                            .text_xs()
                            .text_color(gpui::rgb(0xf4f2eb))
                            .child(bench_output.clone()),
                    )
                    .into_any()
            } else {
                gpui::div().into_any()
            })
            .child(if stress_running || !bench_status.is_empty() {
                h_flex()
                    .px(px(14.0))
                    .py(px(4.0))
                    .bg(gpui::rgb(0xfff0ea))
                    .child(
                        gpui::div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(if stress_running {
                                gpui::rgb(0xff5b35)
                            } else {
                                gpui::rgb(0x2cab63)
                            })
                            .child(bench_status.clone()),
                    )
                    .into_any()
            } else {
                gpui::div().into_any()
            })
            .child(
                if toast
                    .as_ref()
                    .is_some_and(|(_, expiry)| std::time::Instant::now() < *expiry)
                {
                    let msg = toast.as_ref().expect("checked above").0.clone();
                    h_flex()
                        .justify_center()
                        .pb(px(8.0))
                        .child(
                            gpui::div()
                                .px(px(14.0))
                                .py(px(10.0))
                                .border_1()
                                .border_color(gpui::rgb(0xd9f44a))
                                .bg(gpui::rgb(0x171713))
                                .text_xs()
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(gpui::rgb(0xffffff))
                                .child(msg),
                        )
                        .into_any()
                } else {
                    gpui::div().into_any()
                },
            )
            .child(
                h_flex()
                    .h(px(30.0))
                    .bg(gpui::rgb(0x171713))
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .px(px(14.0))
                    .items_center()
                    .justify_between()
                    .text_xs()
                    .text_color(gpui::rgb(0xf4f2eb))
                    .child(
                        h_flex()
                            .gap(px(12.0))
                            .child(
                                gpui::div()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(gpui::rgb(0xd9f44a))
                                    .child(buffer_status),
                            )
                            .child(format!("{} chars", chars))
                            .child(format!("{} blocks", blocks))
                            .child(format!("{} direct patches", patches))
                            .child(match &kv_label {
                                Some((label, dirty)) => gpui::div()
                                    .text_color(if *dirty {
                                        gpui::rgb(0xffb39f)
                                    } else {
                                        gpui::rgb(0x9ad7b0)
                                    })
                                    .child(label.clone())
                                    .into_any(),
                                None => gpui::div().into_any(),
                            })
                            .child(if backend_stats.2 == BackendKind::SyncPump {
                                format!("ops {}/{}", backend_stats.0, backend_stats.1)
                            } else {
                                String::new()
                            }),
                    )
                    .child(
                        h_flex()
                            .gap(px(12.0))
                            .child("structure debounce 500ms")
                            .child(save_status)
                            .child(cursor_status),
                    ),
            )
            .into_any()
    }
}

fn main() {
    application().run(|cx: &mut App| {
        gpui_component::init(cx);

        let initial = SingleTextApp::load_initial_text(None);
        let engine = cx.new(|_| SingleTextApp::new(&initial));

        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Point::new(px(0.0), px(0.0)),
                    Size::new(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)),
                ))),
                titlebar: Some(TitlebarOptions {
                    title: Some("SingleText (GPUI)".into()),
                    appears_transparent: false,
                    traffic_light_position: None,
                }),
                ..Default::default()
            },
            |window, cx| {
                let source_value = engine.read(cx).source_text.clone();
                let source_input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .code_editor("markdown")
                        .default_value(source_value)
                });

                let engine_for_sub = engine.clone();
                let sub = cx.subscribe(&source_input, move |entity, event, cx| {
                    if matches!(event, InputEvent::Change) {
                        let new_text = cx.read_entity(&entity, |input: &InputState, _cx| {
                            input.value().to_string()
                        });
                        engine_for_sub.update(cx, |e, ecx| {
                            let old = e.source_text.clone();
                            let (s, end, ins) = SingleTextApp::fallback_diff(&old, &new_text);
                            e.source_text = new_text;
                            e.apply_transaction(s, end, &ins, EditOrigin::Source, true);
                            ecx.notify();
                        });
                    }
                });

                let (block_inputs, block_subs) = build_block_inputs(engine.clone(), window, cx);
                let (message_inputs, message_subs) = build_message_inputs(engine.clone(), window, cx);

                let source_focus = source_input.focus_handle(cx);
                window.focus(&source_focus, cx);

                let view = cx.new(|cx| {
                    SingleTextView::new(
                        engine.clone(),
                        source_input,
                        block_inputs,
                        block_subs,
                        message_inputs,
                        message_subs,
                        Vec::new(),
                        cx,
                    )
                });

                view.update(cx, |v, _| v._subscriptions.push(sub));

                let engine_for_view = engine.clone();
                let view_sub = cx.observe(&engine_for_view, {
                    let view = view.clone();
                    move |_, cx| cx.notify(view.entity_id())
                });
                view.update(cx, |v, _| v._subscriptions.push(view_sub));

                cx.new(|cx| Root::new(view, window, cx))
            },
        )
        .unwrap();
        cx.activate(true);
    });
}
