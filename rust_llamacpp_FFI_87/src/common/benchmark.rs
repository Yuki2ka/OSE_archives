//! Menu-trim strategy benchmark (see `docs/menu-trim-benchmark.txt`).
//!
//! Drives the *same* agent job the app runs — open the interactive menu, navigate
//! `7 (rand) -> 2 (color) -> 2 (hex)`, collapse to the single result `#aabbcc` —
//! under two menu-trim strategies and compares wall-clock / token cost:
//!
//! * `AsYouGo` — the current app behavior: drop the previous screen after each
//!   selection, keeping only the latest screen in the prompt.
//! * `KeepTree` — append every screen during navigation (prompt grows with the
//!   whole tree); only at menu exit truncate to the anchor and push the result.
//!
//! Both end in an identical final chat state; the only difference is prompt size
//! *during* navigation and the end-of-menu KV collapse, which is exactly what the
//! benchmark isolates. The selected model is used exactly as the app uses it
//! (`LlamaSession` + the same `Chat`), differing only by deterministic sampling
//! (temp = 0 + a fixed seed) so both variants are reproducible and comparable.

	use crate::common::agent::{Agent, BenchCollector, LlamaGenerator, MenuTrimMode};
use crate::common::llama_wrapper::{Chat, CfgSel, LlamaParams, LlamaSession};
use crate::common::tools::ToolHost;
use anyhow::Result;
use std::time::Instant;

/// The task prompt that drives the canonical navigation path.
pub const TASK_PROMPT: &str =
	"Use the menu to generate a random color in hexadecimal form, then report only that hex value as your final answer.";

/// The menu selection lines the canonical path issues, in order.
pub const EXPECTED_PATH: &[&str] = &["7", "2", "2"];

/// Fixed sampler seed so both variants take the same deterministic path.
pub const FIXED_SEED: u32 = 0x1234_abcd;

/// A `ToolHost` that performs no real side effects. The benchmark's path never
/// hits an `Action` node, but a stray selection could; this keeps the run cheap
/// and deterministic instead of mutating editor state.
struct NullToolHost;

impl ToolHost for NullToolHost {
	fn run_action(&self, _command: &str, _args: &str) -> String {
		String::new()
	}
}

/// Everything measured for a single agent job (one variant, one iteration).
pub struct BenchRun {
	pub wall_ms: u64,
	pub prefill_tokens: usize,
	pub gen_tokens: usize,
	pub total_tokens: usize,
	pub turns: usize,
	pub path: Vec<String>,
	pub final_result: String,
}

/// Result of the whole benchmark: per-variant runs plus the chosen winner.
#[allow(dead_code)]
pub struct BenchSummary {
	pub iterations: usize,
	pub a_runs: Vec<BenchRun>,
	pub b_runs: Vec<BenchRun>,
	/// `true` when both variants took the identical menu path (the only case the
	/// comparison is meaningful).
	pub paths_match: bool,
	/// CSV text (header + one row per run).
	pub csv: String,
	/// One-line medians per variant.
	pub summary_lines: Vec<String>,
}

/// Build the canonical job chat: the agent system hint + the task prompt. This is
/// the same role/message shape the app feeds the agent, so the model sees exactly
/// what it would in normal use.
fn build_job_chat() -> Chat {
	Chat::new()
		.system(crate::common::agent::AGENT_SYSTEM_HINT)
		.user(TASK_PROMPT)
}

/// Run one complete agent job under `trim`, reusing the already-loaded `session`
/// (a fresh `GenContext` per job so the KV cache starts clean).
fn run_one_job(
	session: &LlamaSession,
	trim: MenuTrimMode,
	log: &mut dyn FnMut(&str),
) -> Result<BenchRun> {
	let chat = build_job_chat();
	let collector = BenchCollector {
		turns: Vec::new(),
		path: Vec::new(),
		final_result: String::new(),
	};
	let mut gen = LlamaGenerator::new(session)?;
	let mut agent = Agent::new(&mut gen, chat, 32);
	agent.trim_mode = trim;
	agent.bench = Some(collector);

	let started = Instant::now();
	agent.run(&NullToolHost, &mut |t: &str| {
		log(t);
	})?;
	let wall_ms = started.elapsed().as_millis() as u64;

	let bench = agent.bench.take().unwrap();
	let mut prefill = 0usize;
	let mut gen_tok = 0usize;
	for m in &bench.turns {
		prefill += m.new_len;
		gen_tok += m.gen_tokens;
	}
	Ok(BenchRun {
		wall_ms,
		prefill_tokens: prefill,
		gen_tokens: gen_tok,
		total_tokens: prefill + gen_tok,
		turns: bench.turns.len(),
		path: bench.path,
		final_result: bench.final_result,
	})
}

/// Median of a slice of `u64` (returns 0 for empty input).
fn median_u64(values: &[u64]) -> u64 {
	if values.is_empty() {
		return 0;
	}
	let mut v = values.to_vec();
	v.sort_unstable();
	v[v.len() / 2]
}

/// Run the full benchmark with the given (selected-model) params and iteration
/// count. `on_log` receives every streamed token + progress line so a caller can
/// show it in the UI. Returns the collected runs, a CSV, and a one-line summary.
pub fn run_menu_trim_benchmark(
	mut params: LlamaParams,
	iterations: usize,
	on_log: &mut dyn FnMut(&str),
) -> Result<BenchSummary> {
	// Deterministic, reproducible sampling as required by the plan: greedy
	// (temp = 0) plus a fixed seed. `lock_params` keeps the model's companion /
	// GGUF presets from overriding these, so both variants take the same path.
	params.temp = 0.0;
	params.seed = Some(FIXED_SEED);
	params.lock_params = true;
	if let CfgSel::Number(c) = params.ctx_size {
		if c < 4096 {
			params.ctx_size = CfgSel::Number(4096);
		}
	}
	params.n_predict = params.n_predict.max(256);

	on_log(&format!(
		"[bench] model = {}\n[bench] temp = 0 (greedy), seed = {}, iters = {}\n",
		params.model_path, FIXED_SEED, iterations
	));

	on_log("[bench] loading model once...\n");
	let session = LlamaSession::new(&params)?;

	// Warm-up: run the job once and discard it (model load, lazy CUDA init,
	// cold caches). Not counted in the results.
	on_log("[bench] warm-up run (discarded)...\n");
	run_one_job(&session, MenuTrimMode::AsYouGo, &mut |_| {})?;

	let mut a_runs = Vec::with_capacity(iterations);
	let mut b_runs = Vec::with_capacity(iterations);

	for variant in [MenuTrimMode::AsYouGo, MenuTrimMode::KeepTree] {
		let label = match variant {
			MenuTrimMode::AsYouGo => "A (trim-as-you-go)",
			MenuTrimMode::KeepTree => "B (keep-tree-then-collapse)",
		};
		let sink = if variant == MenuTrimMode::AsYouGo {
			&mut a_runs
		} else {
			&mut b_runs
		};
		for i in 0..iterations {
			on_log(&format!("[bench] {label}: iter {}/{}\n", i + 1, iterations));
			let run = run_one_job(&session, variant, &mut |_| {})?;
			sink.push(run);
		}
	}

	let a_path = a_runs.first().map(|r| r.path.clone()).unwrap_or_default();
	let b_path = b_runs.first().map(|r| r.path.clone()).unwrap_or_default();
	let paths_match = a_path == b_path && !a_path.is_empty();

	// CSV: variant, iter, wall_ms, prefill_tokens, gen_tokens, total_tokens, turns, path_ok
	let mut csv = String::from(
		"variant,iter,wall_ms,prefill_tokens,gen_tokens,total_tokens,turns,path_ok\n",
	);
	let mut push_csv = |variant: &str, runs: &[BenchRun]| {
		for (i, r) in runs.iter().enumerate() {
			let path_ok = r.path == EXPECTED_PATH && r.final_result.contains("#");
			csv.push_str(&format!(
				"{},{},{},{},{},{},{},{}\n",
				variant,
				i + 1,
				r.wall_ms,
				r.prefill_tokens,
				r.gen_tokens,
				r.total_tokens,
				r.turns,
				if path_ok { 1 } else { 0 }
			));
		}
	};
	push_csv("A", &a_runs);
	push_csv("B", &b_runs);

	let a_wall: Vec<u64> = a_runs.iter().map(|r| r.wall_ms).collect();
	let b_wall: Vec<u64> = b_runs.iter().map(|r| r.wall_ms).collect();
	let a_tok: Vec<u64> = a_runs.iter().map(|r| r.total_tokens as u64).collect();
	let b_tok: Vec<u64> = b_runs.iter().map(|r| r.total_tokens as u64).collect();

	let mut summary_lines = Vec::new();
	summary_lines.push(format!(
		"A median wall_ms = {} | median total_tokens = {}",
		median_u64(&a_wall),
		median_u64(&a_tok)
	));
	summary_lines.push(format!(
		"B median wall_ms = {} | median total_tokens = {}",
		median_u64(&b_wall),
		median_u64(&b_tok)
	));
	summary_lines.push(format!(
		"path A = {:?} | path B = {:?} | paths_match = {}",
		a_path, b_path, paths_match
	));
	if paths_match {
		let winner = if median_u64(&a_wall) <= median_u64(&b_wall) {
			"A (trim-as-you-go)"
		} else {
			"B (keep-tree)"
		};
		summary_lines.push(format!("DECISION: pick {winner} (lower median wall_ms)"));
	} else {
		summary_lines.push(
			"DECISION: paths differ — runs not comparable; keep A (smaller context default)".into(),
		);
	}

	on_log(&format!(
		"\n[bench] summary:\n{}\n",
		summary_lines.join("\n")
	));

	Ok(BenchSummary {
		iterations,
		a_runs,
		b_runs,
		paths_match,
		csv,
		summary_lines,
	})
}
