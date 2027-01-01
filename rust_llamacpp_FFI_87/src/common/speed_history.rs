use csv::WriterBuilder;
use serde::Deserialize;
use std::fs::OpenOptions;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

/// One row of the speed-history CSV, capturing per-turn decode performance for
/// the external Python plotter.
#[derive(Debug, Clone)]
pub struct SpeedHistoryRow {
	pub ts: u64,
	pub model: String,
	pub quant: String,
	pub provider: String,
	pub gpu_layers: u32,
	pub ctx: u32,
	pub peak_ctx: u32,
	pub kv_cache_type: Option<String>,
	pub flash_attn: bool,
	pub reasoning: bool,
	pub prefill_tokens: usize,
	pub gen_tokens: usize,
	pub t_decode_ms: f64,
	pub tok_s: f64,
	/// Unicode scalar symbols per second. Kept alongside `chars_s` so API-only
	/// rows can plot speed even when token counts are unavailable.
	pub symbols_s: f64,
	/// Backward-compatible alias for symbols/second used by older GUI code.
	pub chars_s: f64,
	pub chars_per_tok: f64,
	pub prompt_chars: usize,
	pub prompt_tokens: usize,
	/// Provider-returned usage/timing JSON or best-effort parsed final-message
	/// statistics. Empty for plain FFI rows.
	pub extra_stats: Option<String>,
}

static SPEED_HISTORY_ROWS: OnceLock<Mutex<Vec<SpeedHistoryRow>>> = OnceLock::new();
static SPEED_HISTORY_TOTAL: AtomicUsize = AtomicUsize::new(0);

fn pending_speed_rows() -> &'static Mutex<Vec<SpeedHistoryRow>> {
	SPEED_HISTORY_ROWS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Number of speed rows collected in this process.
pub fn speed_rows_collected_count() -> usize {
	SPEED_HISTORY_TOTAL.load(Ordering::SeqCst)
}

/// Collect one row in memory. The rows are serialized by [`flush_speed_rows`]
/// (called on console exit) so short-lived console sessions don't lose API-only
/// rows when a provider does not expose token metrics. Callers may also call
/// `flush_speed_rows` after a turn if they want eager persistence.
pub fn append_speed_row(row: SpeedHistoryRow) -> std::io::Result<()> {
	let mut guard = pending_speed_rows()
		.lock()
		.map_err(|_| std::io::Error::new(std::io::ErrorKind::Other, "speed-history mutex poisoned"))?;
	guard.push(row);
	SPEED_HISTORY_TOTAL.fetch_add(1, Ordering::SeqCst);
	Ok(())
}

/// Serialize all collected speed rows to `_benchmarks/speed_history.csv`.
/// Safe to call more than once; rows are drained only after a successful write.
pub fn flush_speed_rows() -> std::io::Result<()> {
	let rows = {
		let mut guard = pending_speed_rows()
			.lock()
			.map_err(|_| std::io::Error::new(std::io::ErrorKind::Other, "speed-history mutex poisoned"))?;
		if guard.is_empty() {
			return Ok(());
		}
		guard.clone()
	};

	write_speed_rows(&rows)?;

	let mut guard = pending_speed_rows()
		.lock()
		.map_err(|_| std::io::Error::new(std::io::ErrorKind::Other, "speed-history mutex poisoned"))?;
	let n = rows.len().min(guard.len());
	guard.drain(..n);
	Ok(())
}

/// Drop all in-memory speed rows without writing them.
/// Returns the number of rows discarded.
pub fn discard_speed_rows() -> usize {
	let mut guard = match pending_speed_rows().lock() {
		Ok(g) => g,
		Err(_) => return 0,
	};
	let n = guard.len();
	guard.clear();
	n
}

/// Read the last row from `_benchmarks/speed_history.csv`, if the file exists
/// and has data. Returns `None` when the file is missing or empty.
pub fn last_speed_save_point() -> std::io::Result<Option<SpeedHistoryRow>> {
	let path = Path::new("_benchmarks/speed_history.csv");
	if !path.exists() || std::fs::metadata(path)?.len() == 0 {
		return Ok(None);
	}
	let mut last = None;
	#[derive(Debug, Deserialize)]
	struct CsvRow {
		ts: u64,
		provider: String,
		model: String,
		peak_ctx: u32,
		gen_tokens: usize,
		prefill_tokens: usize,
		t_decode_ms: f64,
		tok_s: f64,
		symbols_s: f64,
		chars_s: f64,
		chars_per_tok: f64,
		prompt_chars: usize,
		prompt_tokens: usize,
		ctx: u32,
		gpu_layers: u32,
		quant: String,
		reasoning: bool,
		kv_cache_type: Option<String>,
		flash_attn: bool,
		extra_stats: Option<String>,
	}
	let file = OpenOptions::new().read(true).open(path)?;
	let mut reader = csv::ReaderBuilder::new().has_headers(true).from_reader(file);
	for result in reader.deserialize::<CsvRow>() {
		if let Ok(row) = result {
			last = Some(SpeedHistoryRow {
				ts: row.ts,
				provider: row.provider,
				model: row.model,
				peak_ctx: row.peak_ctx,
				gen_tokens: row.gen_tokens,
				prefill_tokens: row.prefill_tokens,
				t_decode_ms: row.t_decode_ms,
				tok_s: row.tok_s,
				symbols_s: row.symbols_s,
				chars_s: row.chars_s,
				chars_per_tok: row.chars_per_tok,
				prompt_chars: row.prompt_chars,
				prompt_tokens: row.prompt_tokens,
				ctx: row.ctx,
				gpu_layers: row.gpu_layers,
				quant: row.quant,
				reasoning: row.reasoning,
				kv_cache_type: row.kv_cache_type,
				flash_attn: row.flash_attn,
				extra_stats: row.extra_stats,
			});
		}
	}
	Ok(last)
}

fn write_speed_rows(rows: &[SpeedHistoryRow]) -> std::io::Result<()> {
	std::fs::create_dir_all("_benchmarks")?;
	let path = Path::new("_benchmarks/speed_history.csv");
	let empty = !path.exists() || std::fs::metadata(path)?.len() == 0;
	let file = OpenOptions::new().create(true).append(true).open(path)?;
	let mut writer = csv::WriterBuilder::new()
		.has_headers(false)
		.from_writer(file);

	if empty {
		writer.write_record(&[
			"ts",
			"provider",
			"model",
			"peak_ctx",
			"gen_tokens",
			"prefill_tokens",
			"t_decode_ms",
			"tok_s",
			"symbols_s",
			"chars_s",
			"chars_per_tok",
			"prompt_chars",
			"prompt_tokens",
			"ctx",
			"gpu_layers",
			"quant",
			"reasoning",
			"kv_cache_type",
			"flash_attn",
			"extra_stats",
		])?;
	}

	for row in rows {
		writer.write_record(&[
			row.ts.to_string(),
			row.provider.clone(),
			row.model.clone(),
			row.peak_ctx.to_string(),
			row.gen_tokens.to_string(),
			row.prefill_tokens.to_string(),
			format!("{:.1}", row.t_decode_ms),
			format!("{:.3}", row.tok_s),
			format!("{:.3}", row.symbols_s),
			format!("{:.3}", row.chars_s),
			format!("{:.3}", row.chars_per_tok),
			row.prompt_chars.to_string(),
			row.prompt_tokens.to_string(),
			row.ctx.to_string(),
			row.gpu_layers.to_string(),
			row.quant.clone(),
			row.reasoning.to_string(),
			row.kv_cache_type.clone().unwrap_or_default(),
			row.flash_attn.to_string(),
			row.extra_stats.clone().unwrap_or_default(),
		])?;
	}
	writer.flush()?;
	Ok(())
}
