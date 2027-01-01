//! SingleText GPUI frontend.
//!
//! Wraps the GUI-agnostic `singletext_core::SingleTextApp` engine in a GPUI
//! `Entity` and renders it with `gpui` + `gpui_component`. All editing logic
//! (piece-table transactions, the background structure scanner, undo/redo,
//! compaction) lives in `singletext_core`; this file only handles GPUI event
//! wiring and drawing.
//!
//! `gpui` tracks the zed *default branch*, so the exact API may drift. If a
//! symbol below no longer matches, the fix is isolated to this crate — the
//! core engine is untouched.

use singletext_core::app::{EditOrigin, LayoutMode, SingleTextApp};
use singletext_core::backend::BackendKind;

use std::collections::HashMap;

use gpui::{
    px, AnyElement, App, AppContext, Bounds, Context, Element, Entity, Focusable, Hsla,
    IntoElement, ParentElement, Point, Size, Styled, Subscription, TitlebarOptions, Window,
    WindowBounds, WindowOptions,
};
use gpui_component::{
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement,
    theme::ActiveTheme,
    v_flex, Root, Selectable,
};
use gpui_platform::application;

const WINDOW_WIDTH: f32 = 1200.0;
const WINDOW_HEIGHT: f32 = 800.0;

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
    source_prev: String,
    _subscriptions: Vec<Subscription>,
}

impl SingleTextView {
    fn new(
        engine: Entity<SingleTextApp>,
        source_input: Entity<InputState>,
        block_inputs: Vec<(String, Entity<InputState>)>,
        subscriptions: Vec<Subscription>,
        _cx: &mut Context<Self>,
    ) -> Self {
        let mut block_prev = HashMap::default();
        {
            let engine = engine.read(_cx);
            for (id, _) in &block_inputs {
                if let Some(v) = engine.block_texts.get(id) {
                    block_prev.insert(id.clone(), v.clone());
                }
            }
        }
        Self {
            engine,
            source_input,
            block_inputs,
            block_subscriptions: Vec::new(),
            block_prev,
            source_prev: String::new(),
            _subscriptions: subscriptions,
        }
    }

    /// Reconcile the per-block `InputState` editors with the engine's current
    /// block set, keyed by stable id: existing editors whose id is still present
    /// are KEPT (so a structure scan that renames/reorders blocks never destroys
    /// the editor the user is typing in, which would otherwise route keystrokes
    /// to a fresh editor and corrupt the wrong block); new ids get a fresh editor
    /// + subscription; removed ids drop theirs.
    fn reconcile_block_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Snapshot (id, value) pairs first so the immutable engine read is
        // released before we mutate `cx` to build the editors.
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

        // Preserve editors that already exist for a still-present id so we never
        // destroy the editor the user is typing in.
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
                // Seed the per-editor diff cache so the first keystroke diffs
                // cleanly against the engine's current block text.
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
                                // CRITICAL: if this block's mapping was invalidated by a
                                // prior edit (or a fence change), `block_position` would
                                // return a STALE offset and the edit would land in the
                                // wrong place (e.g. the block above). Skip and rescan
                                // instead of applying at a bad offset.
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

    /// True when the engine's block id vector differs from the ids the editors
    /// are currently bound to (covers count *and* id reassignment after scans).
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

    fn sync_editors_from_engine(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Snapshot the engine's texts, releasing the immutable engine borrow
        // before we mutate the editor entities (which need `cx` mutably).
        let (source_value, block_expected, force_sync): (String, Vec<(String, String)>, bool) = {
            let engine = self.engine.read(cx);
            let source_value = engine.source_text.clone();
            let block_expected = self
                .block_inputs
                .iter()
                .map(|(id, _)| {
                    let expected = engine.block_texts.get(id).cloned().unwrap_or_default();
                    (id.clone(), expected)
                })
                .collect();
            (source_value, block_expected, engine.force_sync_editors)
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
            // Don't clobber the editor the user is actively typing in when the only
            // difference is a trailing newline after a structure scan; set_value
            // resets the caret to 0..0 and interrupts typing.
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
    }
}

/// Build one `InputState` editor per block, created in a proper window context
/// (with `window` + `cx`) so the entities register and paint correctly. Returns
/// the editors plus their change subscriptions.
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

impl gpui::Render for SingleTextView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Drive the engine's update loop: drain the background structure-scanner
        // results and fire pending save/compact timers. This is the GPUI
        // equivalent of egui's per-frame pp.tick(now). Without it, edits to the
        // source never propagate to the block projections (and vice-versa).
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

        // Rebuild block editors when the *set of block ids* differs from what the
        // editors are bound to. A structure scan can re-assign ids even when the
        // count is unchanged, which would otherwise leave editors bound to stale
        // ids and never updated.
        if self.block_ids_changed(cx) {
            self.reconcile_block_inputs(window, cx);
            cx.notify();
        }

        // Push engine text into the editors so external changes (RESET, open,
        // structure scans, and cross-editor projections) are reflected.
        self.sync_editors_from_engine(window, cx);

        // Expire toast state before taking the long-lived read used to build the
        // editor panes. GPUI entities cannot be updated while that read exists.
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
        let layout = engine.layout_mode;
        // Take every non-editor value needed by controls/status from the core
        // engine.  Benchmark and stress work deliberately remain in core: this
        // frontend only selects a scenario and displays its authoritative output.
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
        );

        let engine_entity = self.engine.clone();
        let source_input = self.source_input.clone();

        // Source Pane Element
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

        // Blocks Projections Pane Element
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
                                    .child("02"),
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
                    .gap(px(1.0))
                    .children(blocks_list_children),
            );

        let workspace: AnyElement = match layout {
            LayoutMode::Source => source_pane.into_any(),
            LayoutMode::Blocks => blocks_pane.into_any(),
            LayoutMode::Split => h_flex()
                .flex_1()
                .h_full()
                .child(
                    v_flex()
                        .w(px(550.0))
                        .h_full()
                        .border_r_1()
                        .border_color(cx.theme().border)
                        .child(source_pane),
                )
                .child(blocks_pane)
                .into_any(),
        };
        // No engine fields are needed after workspace has been materialized.
        // Non-lexical lifetimes release the entity read before the next notification.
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
                                        Button::new("layout-source")
                                            .label("[] ")
                                            .selected(layout == LayoutMode::Source)
                                            .on_click({
                                                let engine_entity = engine_entity.clone();
                                                move |_event, _window, cx| {
                                                    engine_entity.update(cx, |e, ecx| {
                                                        e.layout_mode = LayoutMode::Source;
                                                        ecx.notify();
                                                    });
                                                }
                                            }),
                                    )
                                    .child(
                                        Button::new("layout-split")
                                            .label("[|]")
                                            .selected(layout == LayoutMode::Split)
                                            .on_click({
                                                let engine_entity = engine_entity.clone();
                                                move |_event, _window, cx| {
                                                    engine_entity.update(cx, |e, ecx| {
                                                        e.layout_mode = LayoutMode::Split;
                                                        ecx.notify();
                                                    });
                                                }
                                            }),
                                    )
                                    .child(
                                        Button::new("layout-blocks")
                                            .label("[]")
                                            .selected(layout == LayoutMode::Blocks)
                                            .on_click({
                                                let engine_entity = engine_entity.clone();
                                                move |_event, _window, cx| {
                                                    engine_entity.update(cx, |e, ecx| {
                                                        e.layout_mode = LayoutMode::Blocks;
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
                                                // Ignore repeat clicks while the three-phase test owns
                                                // the document; this is the GPUI equivalent of a disabled button.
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
                // Keep this panel in the retained tree rather than opening a second
                // window: benchmark output remains visible while the editor updates.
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
                    // The output is intentionally text, not frontend-generated numbers.
                    // It is the core benchmark's result, preserving backend correctness data.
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

                // Keep the engine's source text in sync with the editor.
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

                // Focus the source editor so the window has a focused element
                // and is immediately editable. Clicking any editor also focuses it.
                let source_focus = source_input.focus_handle(cx);
                window.focus(&source_focus, cx);

                let view = cx.new(|cx| {
                    SingleTextView::new(engine.clone(), source_input, block_inputs, block_subs, cx)
                });

                // Keep the source editor's change subscription alive on the view.
                view.update(cx, |v, _| v._subscriptions.push(sub));

                // Refresh the view whenever the engine state changes so the
                // block/status panes stay in sync with edits made elsewhere.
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
