//! SingleText benchmark harness.
//!
//! Runs scripted multi-LLM and typing scenarios on both backends back-to-back,
//! and reports applied / dropped / coalesced / wall time. Results are saved to
//! a timestamped JSON file for LLM agent comparison and regression detection.
//!
//! Usage:
//!   cargo run -p singletext-core --bin benchmark -- [OPTIONS]
//!
//! Options:
//!   --tokens N       Tokens per producer (default: 4000)
//!   --scenario NAME  Backend scenario: typing|llm1|llm5|firehose|swap|all (default: all)
//!   --sys-chars N    Chars to stream / approx doc size (default: 3000)
//!   --sys-batch N    Chars per token / block count (default: 4)
//!   --output DIR     Output directory for JSON results (default: benchmark_results)
//!   --all            Run both backend and system benchmarks
//!   --stress         Run the 3-phase stress test (CLI mode)
//!   --scale N        Stress test scale factor 1-5 (default: 2)

use singletext_core::backend::{BackendKind, SyncBackend};
use singletext_core::chat_document::MessageBackend;
use singletext_core::piece_backend::PieceBackend;
use singletext_core::slot_backend::{PumpOp, SlotBackend, SlotKind, SlotModel, SlotSpec, SyncPump};
use singletext_core::stress_content::{build_expected_block_bodies, build_stress_content};

use serde::Serialize;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const SAMPLE: &str = "<START>system\nYou are a concise assistant.\n\nPolicy\n```text\nAnswer directly and safely.\n```\n<END>\n<START>user\nExplain how this editor works.\n\nExample\n```js\nconsole.log(\"One source; two editable projections.\");\n```\n<END>\n";

// ─── CLI parsing ─────────────────────────────────────────────────────────────

struct Args {
    tokens: usize,
    scenario: String,
    sys_chars: usize,
    sys_batch: usize,
    output_dir: String,
    run_all: bool,
    run_backend: bool,
    run_system: bool,
    run_stress: bool,
    stress_scale: usize,
}

fn parse_args() -> Args {
    let argv: Vec<String> = std::env::args().collect();
    let mut args = Args {
        tokens: 4000,
        scenario: "all".to_string(),
        sys_chars: 3000,
        sys_batch: 4,
        output_dir: "benchmark_results".to_string(),
        run_all: false,
        run_backend: false,
        run_system: false,
        run_stress: false,
        stress_scale: 2,
    };

    let mut i = 1;
    while i < argv.len() {
        match argv[i].as_str() {
            "--tokens" => {
                i += 1;
                args.tokens = argv[i].parse().unwrap_or(4000);
            }
            "--scenario" => {
                i += 1;
                args.scenario = argv[i].clone();
            }
            "--sys-chars" => {
                i += 1;
                args.sys_chars = argv[i].parse().unwrap_or(3000);
            }
            "--sys-batch" => {
                i += 1;
                args.sys_batch = argv[i].parse().unwrap_or(4);
            }
            "--output" => {
                i += 1;
                args.output_dir = argv[i].clone();
            }
            "--all" => {
                args.run_all = true;
            }
            "--backend" => {
                args.run_backend = true;
            }
            "--system" => {
                args.run_system = true;
            }
            "--stress" => {
                args.run_stress = true;
            }
            "--scale" => {
                i += 1;
                args.stress_scale = argv[i].parse().unwrap_or(2);
            }
            _ => {
                eprintln!("Unknown option: {}", argv[i]);
            }
        }
        i += 1;
    }

    // Default: run backend if no mode specified and not stress
    if !args.run_all && !args.run_backend && !args.run_system && !args.run_stress {
        args.run_backend = true;
    }
    if args.run_all {
        args.run_backend = true;
        args.run_system = true;
    }

    args
}

// ─── Result types ────────────────────────────────────────────────────────────

#[derive(Serialize, Clone, Debug)]
struct BenchResult {
    scenario: String,
    backend: String,
    wall_ms: f64,
    ops: usize,
    ops_per_ms: f64,
    applied: usize,
    dropped: usize,
    coalesced: usize,
    final_len: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    offer_false: Option<usize>,
}

#[derive(Serialize, Clone, Debug)]
struct SystemResult {
    workload: String,
    backend: String,
    wall_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    time_to_cards_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    chars_per_sec: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total_chars: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    per_token: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    doc_len: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    block_count: Option<usize>,
    blocks_found: usize,
    final_len: usize,
}

#[derive(Serialize, Debug)]
struct BenchmarkReport {
    timestamp: String,
    hostname: String,
    platform: String,
    backend_results: Vec<BenchResult>,
    system_results: Vec<SystemResult>,
    stress_results: Vec<StressResult>,
    stress_scale: Option<usize>,
    summary: String,
}

#[derive(Serialize, Debug)]
struct StressResult {
    name: String,
    total_wall_ms: f64,
    correctness_pass: bool,
    phase1_wall_ms: f64,
    phase2_wall_ms: f64,
    phase3_wall_ms: f64,
}

// ─── Token builder ───────────────────────────────────────────────────────────

fn build_tokens(token_count: usize) -> Vec<char> {
    let snippets = [
        "  console.log(\"Processing batch chunk...\");\n",
        "  const status = await db.save();\n",
        "  if (!status.ok) throw new Error(\"Sync failed\");\n",
        "  // stream token update inside buffer\n",
        "  let revised = model.serialize();\n",
        "  return revised;\n",
    ];
    let mut tokens = Vec::with_capacity(token_count);
    let mut si = 0;
    while tokens.len() < token_count {
        for ch in snippets[si % snippets.len()].chars() {
            tokens.push(ch);
            if tokens.len() >= token_count {
                break;
            }
        }
        si += 1;
    }
    tokens
}

// ─── Backend benchmarks ──────────────────────────────────────────────────────

fn make_backend(kind: BackendKind) -> Box<dyn SyncBackend> {
    match kind {
        BackendKind::MessageStore => Box::new(MessageBackend::new(SAMPLE)),
        BackendKind::SyncPump => {
            let mut b = SlotBackend::new();
            b.reset(SAMPLE);
            Box::new(b)
        }
        BackendKind::PieceTable => Box::new(PieceBackend::new(SAMPLE)),
    }
}

fn measure_pass(kind: BackendKind, scenario: &str, tokens: &[char]) -> BenchResult {
    let mut b = make_backend(kind);
    b.reset(SAMPLE);

    let blocks = b.scan();
    let body_end = blocks.first().map(|b| b.body_end).unwrap_or(b.length());

    let mut ops: usize = 0;
    let mut offer_false: usize = 0;

    let t0 = Instant::now();

    for i in 0..tokens.len() {
        let mut buf = [0u8; 4];
        let ch_str = tokens[i].encode_utf8(&mut buf);
        let r = b.apply_edit(body_end, body_end, ch_str);
        ops += 1;
        if !r.ok {
            offer_false += 1;
        }
    }

    // Final drain
    let mut g = 0;
    while b.drain_pump() > 0 && g < 100000 {
        g += 1;
    }

    let wall = t0.elapsed().as_secs_f64() * 1000.0;
    let stats = b.stats();

    BenchResult {
        scenario: scenario.to_string(),
        backend: kind.name().to_string(),
        wall_ms: wall,
        ops,
        ops_per_ms: if wall > 0.0 { ops as f64 / wall } else { 0.0 },
        applied: stats.applied,
        dropped: stats.dropped,
        coalesced: stats.coalesced,
        final_len: b.length(),
        offer_false: if offer_false > 0 {
            Some(offer_false)
        } else {
            None
        },
    }
}

fn run_scenario_on_backend(kind: BackendKind, scenario: &str, token_count: usize) -> BenchResult {
    let tokens = build_tokens(token_count);
    let reps = 5;

    measure_pass(kind, scenario, &tokens); // warm-up

    let mut best: Option<BenchResult> = None;
    let mut sum_wall = 0.0;

    for _ in 0..reps {
        let res = measure_pass(kind, scenario, &tokens);
        sum_wall += res.wall_ms;
        if best.is_none() || res.wall_ms < best.as_ref().unwrap().wall_ms {
            best = Some(res);
        }
    }

    let mut result = best.unwrap();
    let avg_wall = sum_wall / reps as f64;
    result.ops_per_ms = if avg_wall > 0.0 {
        result.ops as f64 / avg_wall
    } else {
        0.0
    };
    result
}

/// Pump backpressure test: directly stress the SyncPump's bounded queue.
fn pump_backpressure_report(token_count: usize) -> String {
    let mut model = SlotModel::new();
    let slot_id = model.create_slot(
        SlotSpec {
            kind: SlotKind::Block,
            name: Some("bench".to_string()),
            has_name_line: Some(true),
            role: None,
            open_line: Some("```".to_string()),
            closed: Some(true),
            close_line: Some("```".to_string()),
            content: Some("".to_string()),
            content_is_empty: Some(true),
        },
        None,
    );

    let mut pump = SyncPump::new();
    pump.max_queue = 512;
    pump.max_queue_bytes = 128 * 1024;
    pump.max_batch_bytes = 16 * 1024;

    let t0 = Instant::now();
    let mut offered: usize = 0;
    let mut rejected: usize = 0;

    for i in 0..token_count {
        let ok = pump.offer(PumpOp::Append {
            slot_id: slot_id.clone(),
            text: "x".to_string(),
        });
        offered += 1;
        if !ok {
            rejected += 1;
        }
        if i % 700 == 699 {
            pump.drain(&mut model);
        }
    }
    pump.drain(&mut model);
    let wall = t0.elapsed().as_secs_f64() * 1000.0;

    format!(
        "  SyncPump direct backpressure:\n    offered: {}, rejected: {}, applied: {}, coalesced: {}, peak_depth: {}, flushes: {}, wall: {:.2}ms\n    note: PieceTable has no queue, so it cannot reject; it applies every op synchronously.",
        offered, rejected, pump.stats.applied, pump.stats.coalesced, pump.stats.peak_depth, pump.stats.flushes, wall
    )
}

// ─── System benchmarks ───────────────────────────────────────────────────────

fn build_big_markdown(approx_chars: usize, block_count: usize) -> String {
    let code_line = "const value = compute(items.map((x) => x.id)).reduce((a, b) => a + b, 0);\n";
    let per_block = (approx_chars / block_count.max(1) / code_line.len()).max(1);
    let mut parts = Vec::new();
    for b in 0..block_count {
        parts.push(format!("Section {} — generated module", b + 1));
        parts.push("```".to_string());
        parts.push(format!("// language: js — block {}", b + 1));
        for i in 0..per_block {
            parts.push(code_line.replace("value", &format!("v{}_{}", b, i)));
        }
        parts.push("```".to_string());
        parts.push(String::new());
    }
    parts.join("\n")
}

fn run_stream_system(kind: BackendKind, total_chars: usize, per_token: usize) -> SystemResult {
    let mut b = make_backend(kind);
    b.reset(SAMPLE);
    let tokens = build_tokens(total_chars);
    let _start_len = b.length();

    let t0 = Instant::now();
    let mut delivered = 0;
    while delivered < tokens.len() {
        let chunk_end = (delivered + per_token).min(tokens.len());
        let mut chunk = String::new();
        for k in delivered..chunk_end {
            chunk.push(tokens[k]);
        }
        delivered = chunk_end;
        let blocks = b.scan();
        if blocks.is_empty() {
            break;
        }
        let off = blocks[0].body_end;
        b.apply_edit(off, off, &chunk);
    }
    let wall = t0.elapsed().as_secs_f64() * 1000.0;
    let blocks_found = b.scan().len();
    let chars_per_sec = if wall > 0.0 {
        (total_chars as f64 / wall) * 1000.0
    } else {
        0.0
    };

    SystemResult {
        workload: "stream".to_string(),
        backend: kind.name().to_string(),
        wall_ms: wall,
        time_to_cards_ms: None,
        chars_per_sec: Some(chars_per_sec),
        total_chars: Some(total_chars),
        per_token: Some(per_token),
        doc_len: None,
        block_count: None,
        blocks_found,
        final_len: b.length(),
    }
}

fn run_paste_system(kind: BackendKind, approx_chars: usize, block_count: usize) -> SystemResult {
    let mut b = make_backend(kind);
    b.reset("");
    let doc = build_big_markdown(approx_chars, block_count);
    let doc_len = doc.len();
    let t0 = Instant::now();
    b.reset(&doc);
    let wall = t0.elapsed().as_secs_f64() * 1000.0;
    let blocks_found = b.scan().len();
    let final_len = b.length();

    SystemResult {
        workload: "paste".to_string(),
        backend: kind.name().to_string(),
        wall_ms: wall,
        time_to_cards_ms: Some(wall),
        chars_per_sec: None,
        total_chars: None,
        per_token: None,
        doc_len: Some(doc_len),
        block_count: Some(block_count),
        blocks_found,
        final_len,
    }
}

// ─── Output formatting ───────────────────────────────────────────────────────

fn format_bench_result(r: &BenchResult) -> String {
    let drop_cls = if r.dropped > 0 { "WARN" } else { "ok" };
    format!(
        "\n[{}]\n  wall best: {:.2} ms\n  ops      : {}\n  ops/ms   : {:.1}\n  applied  : {}\n  dropped  : [{}] {}\n  coalesced: {}\n  finalLen : {}\n",
        r.backend, r.wall_ms, r.ops, r.ops_per_ms, r.applied, drop_cls, r.dropped, r.coalesced, r.final_len
    )
}

fn format_bench_comparison(a: &BenchResult, b: &BenchResult) -> String {
    let faster = if a.wall_ms < b.wall_ms {
        &a.backend
    } else {
        &b.backend
    };
    let ratio = a.wall_ms.max(b.wall_ms) / a.wall_ms.min(b.wall_ms).max(1e-6);
    format!("\n==> faster wall : {} ({:.2}x)\n", faster, ratio)
}

fn format_system_result(r: &SystemResult) -> String {
    match r.workload.as_str() {
        "stream" => format!(
            "\n[{}]\n  total wall  : {:.1} ms\n  throughput  : {:.0} chars/s\n  blocks found: {}\n  finalLen    : {}\n",
            r.backend, r.wall_ms, r.chars_per_sec.unwrap_or(0.0), r.blocks_found, r.final_len
        ),
        "paste" => {
            let intact = r.final_len == r.doc_len.unwrap_or(0);
            format!(
                "\n[{}]\n  time to cards: {:.1} ms\n  doc length   : {} chars\n  applied len  : {} ({})\n  blocks found : {} (expected {:?})\n",
                r.backend, r.time_to_cards_ms.unwrap_or(0.0), r.doc_len.unwrap_or(0),
                r.final_len, if intact { "ok" } else { "WARN" }, r.blocks_found, r.block_count,
            )
        }
        _ => format!("\n[{}] unknown workload\n", r.backend),
    }
}

// ─── Stress Test (CLI) ───────────────────────────────────────────────────────

fn run_stress_cli(scale: usize) -> (String, Vec<StressResult>) {
    let content = build_stress_content(scale.max(1).min(5));
    let expected_bodies = build_expected_block_bodies(&content);
    let mut output = String::new();
    let mut results = Vec::new();

    for kind in &[BackendKind::MessageStore, BackendKind::PieceTable, BackendKind::SyncPump] {
        let kind_name = kind.name();
        output.push_str(&format!(
            "\n── Stress Test: scale={} on {} ──\n",
            scale, kind_name
        ));

        // Phase 1: load document
        let mut backend: Box<dyn SyncBackend> = match kind {
            BackendKind::MessageStore => Box::new(MessageBackend::new(&content.phase1)),
            BackendKind::PieceTable => Box::new(PieceBackend::new(&content.phase1)),
            BackendKind::SyncPump => {
                let mut b = SlotBackend::new();
                b.reset(&content.phase1);
                Box::new(b)
            }
        };

        let p1_text = backend.text();
        if p1_text != content.phase1 {
            output.push_str(&format!("  Phase 1: ✗ text mismatch!\n"));
            continue;
        }
        output.push_str(&format!("  Phase 1: ✓ {} chars\n", p1_text.len()));

        // Phase 2: append edits to each block
        let p2_start = Instant::now();
        for i in 0..content.block_edits.len() {
            let blocks = backend.scan();
            if i >= blocks.len() {
                break;
            }
            backend.apply_edit(
                blocks[i].body_end,
                blocks[i].body_end,
                &content.block_edits[i],
            );
        }
        backend.drain_pump();
        let p2_wall = p2_start.elapsed().as_secs_f64() * 1000.0;
        output.push_str(&format!(
            "  Phase 2: ✓ {} edits\n",
            content.block_edits.len()
        ));

        let mut blocks = backend.scan();

        // Phase 3: deletions
        let p3_start = Instant::now();
        for i in 0..content.deletes.len() {
            if i >= blocks.len() {
                break;
            }
            if let Some((del_s, del_e)) = content.deletes[i] {
                blocks = backend.scan();
                if i >= blocks.len() {
                    break;
                }
                let abs_start = blocks[i].body_start + del_s;
                let abs_end = blocks[i].body_start + del_e;
                backend.apply_edit(abs_start, abs_end, "");
            }
        }
        backend.drain_pump();
        let p3_wall = p3_start.elapsed().as_secs_f64() * 1000.0;
        output.push_str(&format!(
            "  Phase 3: ✓ {} deletes\n",
            content.deletes.iter().filter(|d| d.is_some()).count()
        ));

        let actual_full = backend.text();
        let all_pass = actual_full == content.expected;

        if all_pass {
            output.push_str(&format!(
                "  Correctness: ✓ ALL PASS ({} chars)\n",
                actual_full.len()
            ));
        } else {
            output.push_str(&format!(
                "  Correctness: ✗ FAIL ({} vs {} chars)\n",
                actual_full.len(),
                content.expected.len()
            ));
        }

        results.push(StressResult {
            name: kind_name.to_string(),
            total_wall_ms: p2_wall + p3_wall,
            correctness_pass: all_pass,
            phase1_wall_ms: 0.0,
            phase2_wall_ms: p2_wall,
            phase3_wall_ms: p3_wall,
        });
    }

    (output, results)
}

// ─── Main ────────────────────────────────────────────────────────────────────

fn main() {
    let args = parse_args();
    println!("SingleText Benchmark Harness");
    println!("============================");

    let mut backend_results = Vec::new();
    let mut system_results = Vec::new();

    let mut stress_results = Vec::new();

    if args.run_stress {
        let (stress_out, sr) = run_stress_cli(args.stress_scale);
        stress_results = sr;
        println!("{}", stress_out);
    }

    if args.run_backend {
        let scenarios: Vec<&str> = if args.scenario == "all" {
            vec!["typing", "llm1", "llm5", "firehose", "swap"]
        } else {
            vec![&args.scenario]
        };

        for scenario in &scenarios {
            println!(
                "\n── Backend benchmark: {} ({} tokens) ──",
                scenario, args.tokens
            );
            let piece_res = run_scenario_on_backend(BackendKind::PieceTable, scenario, args.tokens);
            println!("{}", format_bench_result(&piece_res));
            backend_results.push(piece_res.clone());
            let slot_res = run_scenario_on_backend(BackendKind::SyncPump, scenario, args.tokens);
            println!("{}", format_bench_result(&slot_res));
            backend_results.push(slot_res.clone());
            println!("{}", format_bench_comparison(&piece_res, &slot_res));
            if *scenario == "firehose" {
                println!("{}", pump_backpressure_report(args.tokens));
            }
        }
    }

    if args.run_system {
        for workload in &["stream", "paste"] {
            println!("\n── System benchmark: {} ──", workload);
            match *workload {
                "stream" => {
                    let pr =
                        run_stream_system(BackendKind::PieceTable, args.sys_chars, args.sys_batch);
                    println!("{}", format_system_result(&pr));
                    system_results.push(pr.clone());
                    let sr =
                        run_stream_system(BackendKind::SyncPump, args.sys_chars, args.sys_batch);
                    println!("{}", format_system_result(&sr));
                    system_results.push(sr.clone());
                }
                "paste" => {
                    let pr =
                        run_paste_system(BackendKind::PieceTable, args.sys_chars, args.sys_batch);
                    println!("{}", format_system_result(&pr));
                    system_results.push(pr.clone());
                    let sr =
                        run_paste_system(BackendKind::SyncPump, args.sys_chars, args.sys_batch);
                    println!("{}", format_system_result(&sr));
                    system_results.push(sr.clone());
                }
                _ => {}
            }
        }
    }

    let (summary, stress_scale_val) = if args.run_stress {
        (
            format!("Stress Test: scale={} done", args.stress_scale),
            Some(args.stress_scale),
        )
    } else if !backend_results.is_empty() {
        let faster = backend_results
            .iter()
            .min_by(|a, b| a.wall_ms.partial_cmp(&b.wall_ms).unwrap())
            .map(|r| r.backend.as_str())
            .unwrap_or("unknown");
        (format!("Fastest backend overall: {}", faster), None)
    } else {
        ("No backend benchmarks run".to_string(), None)
    };

    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let hostname = std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "unknown".to_string());
    let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);

    let report = BenchmarkReport {
        timestamp: format!("{}", timestamp),
        hostname,
        platform,
        backend_results,
        system_results,
        stress_results,
        stress_scale: stress_scale_val,
        summary: summary.clone(),
    };

    std::fs::create_dir_all(&args.output_dir).ok();
    let json_path = format!("{}/benchmark_{}.json", args.output_dir, timestamp);
    match serde_json::to_string_pretty(&report) {
        Ok(json) => {
            let _ = std::fs::write(&json_path, &json);
            println!("\nJSON report saved to: {}", json_path);
        }
        Err(e) => eprintln!("Failed to serialize report: {}", e),
    }
    println!("\nSummary: {}", summary);
}
