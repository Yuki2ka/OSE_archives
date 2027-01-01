#!/usr/bin/env rust
//! Rust port of js_bench/system-benchmark.mjs
//! This file is intended to be placed at rust/core/src/bin/system_benchmark_v2.rs
//! or compiled standalone (adjust imports accordingly).
//!
//! It benchmarks both PieceBackend and SlotBackend with the same 4 scenarios:
//! paste, stream, edit, reorder - validating exact text + semantic shape.
//!
//! Run:
//!   cargo run -p singletext-core --bin system_benchmark_v2 -- --reps 7 --warmup 1
//!   cargo run -p singletext-core --bin system_benchmark_v2 -- --quick

use std::collections::HashMap;
use std::time::Instant;

// --- Import from your crate ---
// Adjust these imports to match your crate layout:
use singletext_core::backend::{SyncBackend, BackendKind};
use singletext_core::chat_document::MessageBackend;
use singletext_core::piece_backend::PieceBackend;
use singletext_core::slot_backend::SlotBackend;

use singletext_core::chatml_parser::{self, parse, semantic_shape, same_shape, first_difference, Tree, START, END};

// ------------------------------------------------------------

#[derive(Clone, Debug)]
struct Edit {
    start: usize,
    end: usize,
    inserted: String,
}

#[derive(Clone, Debug)]
struct Step {
    phase: String,
    label: String,
    edit: Edit,
    expected_text: String,
    expected_shape: chatml_parser::SemanticShape,
}

#[derive(Clone, Debug)]
struct Script {
    name: String,
    initial_text: String,
    steps: Vec<Step>,
    final_text: String,
    final_shape: chatml_parser::SemanticShape,
}

fn apply_string(text: &str, edit: &Edit) -> String {
    let len = text.len();
    let s = edit.start.min(len);
    let e = edit.end.clamp(s, len);
    let mut out = String::with_capacity(len - (e - s) + edit.inserted.len());
    out.push_str(&text[..s]);
    out.push_str(&edit.inserted);
    out.push_str(&text[e..]);
    out
}

fn make_document(messages: usize, blocks_per_message: usize, body_lines: usize, prefix: &str) -> String {
    let roles = ["system", "user", "assistant"];
    let filler = "abcdefghijklmnopqrstuvwxyz 0123456789 stable benchmark payload";
    let mut parts = Vec::new();
    for m in 0..messages {
        parts.push(format!("{}{}", START, roles[m % roles.len()]));
        parts.push(format!("[{}:message:{}] User-visible message content.", prefix, m));
        parts.push(String::new());
        for b in 0..blocks_per_message {
            parts.push(format!("```js {}:block:{}:{}", prefix, m, b));
            for line in 0..body_lines {
                parts.push(format!("const value_{}_{}_{} = {}; // {}", m, b, line, line, filler));
            }
            parts.push("```".to_string());
            parts.push(String::new());
        }
        parts.push(END.to_string());
    }
    parts.join("\n") + "\n"
}

fn find_message<'a>(tree: &'a Tree, text: &str, marker: &str) -> &'a chatml_parser::Message {
    for msg in &tree.messages {
        let body = &text[msg.body_start..msg.body_end];
        if body.contains(marker) {
            return msg;
        }
    }
    panic!("message not found: {}", marker);
}

fn find_block<'a>(tree: &'a Tree, marker: &str) -> &'a chatml_parser::Block {
    for blk in &tree.blocks {
        if blk.title == marker {
            return blk;
        }
    }
    panic!("block not found: {}", marker);
}

struct Scale {
    paste_messages: usize,
    paste_blocks: usize,
    paste_body: usize,
    session_messages: usize,
    session_blocks: usize,
    session_body: usize,
    stream_frames: usize,
    stream_chunk: usize,
    edits: usize,
    message_moves: usize,
    block_moves: usize,
}

fn build_scripts(quick: bool) -> HashMap<String, Script> {
    let scale = if quick {
        Scale {
            paste_messages: 20, paste_blocks: 2, paste_body: 8,
            session_messages: 14, session_blocks: 2, session_body: 7,
            stream_frames: 24, stream_chunk: 96, edits: 18, message_moves: 2, block_moves: 3,
        }
    } else {
        Scale {
            paste_messages: 80, paste_blocks: 3, paste_body: 16,
            session_messages: 36, session_blocks: 3, session_body: 12,
            stream_frames: 96, stream_chunk: 192, edits: 48, message_moves: 4, block_moves: 6,
        }
    };

    let mut scripts = HashMap::new();

    // Helper closure to build a script
    let mut build_one = |name: &str, builder: Box<dyn Fn(&mut String, &mut Tree, &mut Vec<Step>)>| {
        let initial = "Scratch source. Select all and paste a document.\n".to_string();
        let mut text = initial.clone();
        let mut tree = parse(&text, None);
        let mut steps = Vec::new();
        builder(&mut text, &mut tree, &mut steps);
        let final_shape = semantic_shape(&tree);
        let final_text = text.clone();
        scripts.insert(name.to_string(), Script {
            name: name.to_string(),
            initial_text: initial,
            steps,
            final_text,
            final_shape,
        });
    };

    // PASTE
    {
        let s = scale;
        build_one("paste", Box::new(move |text, tree, steps| {
            let doc = make_document(s.paste_messages, s.paste_blocks, s.paste_body, "paste");
            let edit = Edit { start: 0, end: text.len(), inserted: doc };
            *text = apply_string(text, &edit);
            *tree = parse(text, Some(&tree.clone()));
            steps.push(Step {
                phase: "input".to_string(),
                label: "replace the complete source with a large pasted document".to_string(),
                edit,
                expected_text: text.clone(),
                expected_shape: semantic_shape(tree),
            });
        }));
    }
    // STREAM
    {
        let sc = Scale {
            paste_messages: if quick {20} else {80},
            paste_blocks: if quick {2} else {3},
            paste_body: if quick {8} else {16},
            session_messages: if quick {14} else {36},
            session_blocks: if quick {2} else {3},
            session_body: if quick {7} else {12},
            stream_frames: if quick {24} else {96},
            stream_chunk: if quick {96} else {192},
            edits: if quick {18} else {48},
            message_moves: if quick {2} else {4},
            block_moves: if quick {3} else {6},
        };
        build_one("stream", Box::new(move |text, tree, steps| {
            let doc = make_document(sc.session_messages, sc.session_blocks, sc.session_body, "stream");
            let edit = Edit { start: 0, end: text.len(), inserted: doc };
            *text = apply_string(text, &edit);
            *tree = parse(text, Some(&tree.clone()));
            steps.push(Step {
                phase: "input".to_string(),
                label: "paste the current document before streaming".to_string(),
                edit,
                expected_text: text.clone(),
                expected_shape: semantic_shape(tree),
            });
            for frame in 0..sc.stream_frames {
                let target = find_block(tree, "js stream:block:7:1").clone();
                let payload = format!("\n// streamed frame {:03} {}", frame, "x".repeat(sc.stream_chunk.saturating_sub(28)));
                let edit = Edit { start: target.body_end, end: target.body_end, inserted: payload };
                *text = apply_string(text, &edit);
                *tree = parse(text, Some(&tree.clone()));
                steps.push(Step {
                    phase: "interaction".to_string(),
                    label: format!("stream frame {}", frame+1),
                    edit,
                    expected_text: text.clone(),
                    expected_shape: semantic_shape(tree),
                });
            }
        }));
    }
    // EDIT
    {
        let sc = Scale {
            paste_messages: if quick {20} else {80},
            paste_blocks: if quick {2} else {3},
            paste_body: if quick {8} else {16},
            session_messages: if quick {14} else {36},
            session_blocks: if quick {2} else {3},
            session_body: if quick {7} else {12},
            stream_frames: if quick {24} else {96},
            stream_chunk: if quick {96} else {192},
            edits: if quick {18} else {48},
            message_moves: if quick {2} else {4},
            block_moves: if quick {3} else {6},
        };
        build_one("edit", Box::new(move |text, tree, steps| {
            let doc = make_document(sc.session_messages, sc.session_blocks, sc.session_body, "edit");
            let edit = Edit { start: 0, end: text.len(), inserted: doc };
            *text = apply_string(text, &edit);
            *tree = parse(text, Some(&tree.clone()));
            steps.push(Step {
                phase: "input".to_string(),
                label: "paste the document before editing code blocks".to_string(),
                edit,
                expected_text: text.clone(),
                expected_shape: semantic_shape(tree),
            });
            for op in 0..sc.edits {
                let message = (op * 7 + 3) % sc.session_messages;
                let block_idx = op % sc.session_blocks;
                let block = find_block(tree, &format!("js edit:block:{}:{}", message, block_idx)).clone();
                let body_len = block.body_end - block.body_start;
                let offset = std::cmp::min(body_len.saturating_sub(1), 9 + ((op * 37) % std::cmp::max(1, body_len.saturating_sub(18))));
                let start = block.body_start + offset;
                let edit = if op % 3 == 0 {
                    Edit { start, end: start, inserted: format!("/* edit-{} */", op) }
                } else if op % 3 == 1 {
                    Edit { start, end: std::cmp::min(block.body_end, start+11), inserted: format!("v{}_changed", op) }
                } else {
                    Edit { start, end: std::cmp::min(block.body_end, start+9), inserted: "".to_string() }
                };
                *text = apply_string(text, &edit);
                *tree = parse(text, Some(&tree.clone()));
                steps.push(Step {
                    phase: "interaction".to_string(),
                    label: format!("edit block {}", op+1),
                    edit,
                    expected_text: text.clone(),
                    expected_shape: semantic_shape(tree),
                });
            }
        }));
    }
    // REORDER
    {
        let sc = Scale {
            paste_messages: if quick {20} else {80},
            paste_blocks: if quick {2} else {3},
            paste_body: if quick {8} else {16},
            session_messages: if quick {14} else {36},
            session_blocks: if quick {2} else {3},
            session_body: if quick {7} else {12},
            stream_frames: if quick {24} else {96},
            stream_chunk: if quick {96} else {192},
            edits: if quick {18} else {48},
            message_moves: if quick {2} else {4},
            block_moves: if quick {3} else {6},
        };
        build_one("reorder", Box::new(move |text, tree, steps| {
            let doc = make_document(sc.session_messages, sc.session_blocks, sc.session_body, "reorder");
            let edit = Edit { start: 0, end: text.len(), inserted: doc };
            *text = apply_string(text, &edit);
            *tree = parse(text, Some(&tree.clone()));
            steps.push(Step {
                phase: "input".to_string(),
                label: "paste the document before structural reordering".to_string(),
                edit,
                expected_text: text.clone(),
                expected_shape: semantic_shape(tree),
            });

            let n = sc.session_messages;
            for i in 0..sc.message_moves {
                let from = n - 2 - i;
                let before = 2 + i*3;
                // cut
                let source = find_message(tree, text, &format!("[reorder:message:{}]", from)).clone();
                let selected = text[source.open_start..source.close_end.as_ref().unwrap_or(&source.body_end).clone()].to_string();
                let edit = Edit { start: source.open_start, end: source.close_end.unwrap_or(source.body_end), inserted: "".to_string() };
                *text = apply_string(text, &edit);
                *tree = parse(text, Some(&tree.clone()));
                steps.push(Step {
                    phase: "interaction".to_string(),
                    label: format!("cut message {} for reorder {}", from, i+1),
                    edit,
                    expected_text: text.clone(),
                    expected_shape: semantic_shape(tree),
                });
                // insert
                let target = find_message(tree, text, &format!("[reorder:message:{}]", before)).clone();
                let edit = Edit { start: target.open_start, end: target.open_start, inserted: selected };
                *text = apply_string(text, &edit);
                *tree = parse(text, Some(&tree.clone()));
                steps.push(Step {
                    phase: "interaction".to_string(),
                    label: format!("insert message {} before {}", from, before),
                    edit,
                    expected_text: text.clone(),
                    expected_shape: semantic_shape(tree),
                });
            }
            for i in 0..sc.block_moves {
                let from_m = n - 3 - i;
                let from_b = i % sc.session_blocks;
                let before_m = 1 + i*4;
                let before_b = (i+1) % sc.session_blocks;
                let source = find_block(tree, &format!("js reorder:block:{}:{}", from_m, from_b)).clone();
                let selected = text[source.open_start..source.close_end.unwrap_or(source.body_end)].to_string();
                let edit = Edit { start: source.open_start, end: source.close_end.unwrap_or(source.body_end), inserted: "".to_string() };
                *text = apply_string(text, &edit);
                *tree = parse(text, Some(&tree.clone()));
                steps.push(Step {
                    phase: "interaction".to_string(),
                    label: format!("cut fenced block {}", i+1),
                    edit,
                    expected_text: text.clone(),
                    expected_shape: semantic_shape(tree),
                });
                let target = find_block(tree, &format!("js reorder:block:{}:{}", before_m, before_b)).clone();
                let edit = Edit { start: target.open_start, end: target.open_start, inserted: selected };
                *text = apply_string(text, &edit);
                *tree = parse(text, Some(&tree.clone()));
                steps.push(Step {
                    phase: "interaction".to_string(),
                    label: format!("insert fenced block {}", i+1),
                    edit,
                    expected_text: text.clone(),
                    expected_shape: semantic_shape(tree),
                });
            }
        }));
    }

    scripts
}

// ------------------------------------------------------------
// Runner

struct RunResult {
    pass: bool,
    failure: Option<String>,
    total_ms: f64,
    input_ms: f64,
    interaction_ms: f64,
    max_step_ms: f64,
    operations: usize,
    input_ops: usize,
    interaction_ops: usize,
    final_chars: usize,
    final_messages: usize,
    final_blocks: usize,
}

fn run_script(kind: BackendKind, script: &Script) -> RunResult {
    let mut backend: Box<dyn SyncBackend> = match kind {
        BackendKind::MessageStore => Box::new(MessageBackend::new(&script.initial_text)),
        BackendKind::PieceTable => Box::new(PieceBackend::new(&script.initial_text)),
        BackendKind::SyncPump => {
            let mut b = SlotBackend::new();
            b.reset(&script.initial_text);
            Box::new(b)
        }
    };

    let mut actual_tree = parse(&script.initial_text, None);
    let mut total_ms = 0.0;
    let mut phase_ms: HashMap<String, f64> = HashMap::new();
    let mut phase_steps: HashMap<String, usize> = HashMap::new();
    let mut max_step_ms = 0.0;
    let mut failure: Option<String> = None;

    for (idx, step) in script.steps.iter().enumerate() {
        let started = Instant::now();
        let res = backend.apply_edit(step.edit.start, step.edit.end, &step.edit.inserted);
        // drain pump
        while backend.drain_pump() > 0 {}
        let actual_text = backend.text();
        actual_tree = parse(&actual_text, Some(&actual_tree));
        let elapsed = started.elapsed().as_secs_f64() * 1000.0;

        total_ms += elapsed;
        if elapsed > max_step_ms { max_step_ms = elapsed; }
        *phase_ms.entry(step.phase.clone()).or_insert(0.0) += elapsed;
        *phase_steps.entry(step.phase.clone()).or_insert(0) += 1;

        if failure.is_none() {
            let rejected = !res.ok;
            let text_diff = first_difference(&actual_text, &step.expected_text);
            let actual_shape = semantic_shape(&actual_tree);
            let shape_matches = same_shape(&actual_shape, &step.expected_shape);
            if rejected || text_diff.is_some() || !shape_matches {
                failure = Some(format!("step {} {} rejected={} textDiff={:?} shapeMatch={}", idx+1, step.label, rejected, text_diff.is_some(), shape_matches));
            }
        }
    }

    let final_text = backend.text();
    let final_tree = parse(&final_text, Some(&actual_tree));
    let final_text_diff = first_difference(&final_text, &script.final_text);
    let final_shape = semantic_shape(&final_tree);
    let final_shape_matches = same_shape(&final_shape, &script.final_shape);
    if failure.is_none() && (final_text_diff.is_some() || !final_shape_matches) {
        failure = Some(format!("final check textDiff={:?} shapeMatch={}", final_text_diff.is_some(), final_shape_matches));
    }

    RunResult {
        pass: failure.is_none(),
        failure,
        total_ms,
        input_ms: *phase_ms.get("input").unwrap_or(&0.0),
        interaction_ms: *phase_ms.get("interaction").unwrap_or(&0.0),
        max_step_ms,
        operations: script.steps.len(),
        input_ops: *phase_steps.get("input").unwrap_or(&0),
        interaction_ops: *phase_steps.get("interaction").unwrap_or(&0),
        final_chars: final_text.len(),
        final_messages: final_tree.messages.len(),
        final_blocks: final_tree.blocks.len(),
    }
}

fn percentile(mut vals: Vec<f64>, frac: f64) -> f64 {
    if vals.is_empty() { return 0.0; }
    vals.sort_by(|a,b| a.partial_cmp(b).unwrap());
    let idx = ((vals.len() as f64 * frac).ceil() as usize).saturating_sub(1).min(vals.len()-1);
    vals[idx]
}

fn main() {
    // Parse args
    let args: Vec<String> = std::env::args().collect();
    let mut reps = 7usize;
    let mut warmup = 1usize;
    let mut quick = false;
    let mut scenarios = vec!["paste".to_string(), "stream".to_string(), "edit".to_string(), "reorder".to_string()];

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--reps" => { i+=1; reps = args[i].parse().unwrap_or(7); }
            "--warmup" => { i+=1; warmup = args[i].parse().unwrap_or(1); }
            "--scenarios" => { i+=1; scenarios = args[i].split(',').map(|s| s.to_string()).collect(); }
            "--quick" => { quick = true; }
            _ => {}
        }
        i+=1;
    }
    if quick { reps = reps.min(3); warmup = warmup.min(1); }

    println!("Rust system benchmark (cross-lang compatible)");
    println!("reps={} warmup={} quick={} scenarios={:?}", reps, warmup, quick, scenarios);

    let scripts = build_scripts(quick);

    for scenario in scenarios {
        let script = scripts.get(&scenario).expect("no script");
        println!("\n{}: {} edits, final {} chars, {} messages, {} blocks", scenario, script.steps.len(), script.final_text.len(), script.final_shape.messages.len(), script.final_shape.blocks.len());

        for kind in [BackendKind::MessageStore, BackendKind::PieceTable, BackendKind::SyncPump] {
            for _ in 0..warmup {
                run_script(kind, script);
            }
            let mut samples = Vec::new();
            for _ in 0..reps {
                samples.push(run_script(kind, script));
            }
            let total_vals: Vec<f64> = samples.iter().map(|s| s.total_ms).collect();
            let median = percentile(total_vals.clone(), 0.5);
            let p95 = percentile(total_vals.clone(), 0.95);
            let pass = samples.iter().all(|s| s.pass);
            println!("  {}/{} {} median {:.2}ms p95 {:.2}ms final {}ch {}m/{}b",
                "rust",
                match kind { BackendKind::MessageStore => "message", BackendKind::PieceTable => "piece", BackendKind::SyncPump => "slot" },
                if pass {"PASS"} else {"FAIL"},
                median, p95,
                samples[0].final_chars, samples[0].final_messages, samples[0].final_blocks
            );
        }
    }
}
