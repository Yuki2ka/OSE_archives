use anyhow::{Context, Result};
use llama_cpp_4::{
	AddBos, LlamaBackend, LlamaBatch, LlamaContext, LlamaModel, LlamaModelParams,
	LlamaSampler, LlamaToken, Special,
};
use llama_cpp_sys_4::{llama_chat_apply_template, llama_chat_message};
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::ffi::{CStr, CString};
use std::fs;
use std::hash::{Hash, Hasher};
use std::os::raw::{c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Instant, UNIX_EPOCH};

// -----------------------------------------------------------------------------
// Logging control
//
// llama.cpp prints a large `llama_kv_cache: layer ...` dump (thousands of lines)
// every time a context is created. That is one-time per model load in normal
// use, but the menu-trim benchmark creates ~40 contexts, which floods the
// console. `configure_logging` installs a llama.cpp log callback that drops
// DEBUG/INFO chatter unless `LLAMA_VERBOSE=1` is set (e.g. by
// `build-and-run-qwen.bat ... verbose`). Our own `eprintln!` debug lines are
// gated behind the same flag via the `dbg_log!` macro.
// -----------------------------------------------------------------------------

static VERBOSE: AtomicBool = AtomicBool::new(false);

type LlamaLogCallback = Option<unsafe extern "C" fn(level: c_int, text: *const c_char, user_data: *mut c_void)>;

extern "C" {
	fn llama_log_set(callback: LlamaLogCallback, user_data: *mut c_void);
}

/// Install the quiet log callback. Idempotent — safe to call from every entry
/// point (`LlamaSession::new`, `run_llama_ffi`, `main`) so a later
/// `LlamaBackend::init` cannot restore the noisy default.
pub fn configure_logging() {
	let verbose = std::env::var("LLAMA_VERBOSE")
		.map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes"))
		.unwrap_or(false);
	VERBOSE.store(verbose, Ordering::Relaxed);
	unsafe {
		llama_log_set(Some(log_callback), std::ptr::null_mut());
	}
}

/// Whether debug logging is currently enabled (mirrors `LLAMA_VERBOSE`).
pub fn verbose_enabled() -> bool {
	VERBOSE.load(Ordering::Relaxed)
}

/// Toggle our own debug lines (`dbg_log!`) at runtime — CLI `--verbose` flag
/// and the GUI Debug button. The llama.cpp callback installed by
/// `configure_logging` reads the same flag per call, so it flips live too.
pub fn set_verbose(v: bool) {
	VERBOSE.store(v, Ordering::Relaxed);
}

unsafe extern "C" fn log_callback(level: c_int, text: *const c_char, _user_data: *mut c_void) {
	// llama.cpp levels: 0=none 1=debug 2=info 3=warn 4=error 5=cont.
	// Quiet mode keeps only warnings and errors.
	if VERBOSE.load(Ordering::Relaxed) || level >= 3 {
		if !text.is_null() {
			let s = std::ffi::CStr::from_ptr(text);
			eprint!("{}", s.to_string_lossy());
		}
	}
}

/// Like `eprintln!`, but only emits when `LLAMA_VERBOSE` is enabled.
macro_rules! dbg_log {
	($($arg:tt)*) => {
		if $crate::common::llama_wrapper::verbose_enabled() {
			eprintln!($($arg)*);
		}
	};
}

// -----------------------------------------------------------------------------
// Backend + model cache
//
// The llama.cpp backend is a process-global that can only be initialized once
// (`LlamaBackend::init` errors if it is already live). We therefore init it
// exactly once, lazily, and hand out a `'static` reference from every entry
// point instead of re-initializing per call.
//
// Model *weights* are the expensive thing to (re)load from disk — multiple GB
// per Send. `MODEL_CACHE` keeps the most recently used model resident so
// repeated sends against the same `model_path` reuse the already-loaded weights
// instead of re-reading the GGUF. Only the (cheap) inference *context* / KV
// cache is rebuilt per Send, which is what lets `ctx_size` change take effect
// without a weight reload.
//
// The cached model is wrapped in an `Arc`: a generation clones the `Arc`
// (bumping the refcount) and releases the cache mutex immediately, so a
// concurrent `unload_model()` never blocks on an in-flight generation. Dropping
// the cache entry only frees VRAM/RAM once the last in-flight `Arc` clone is
// gone. At most one model is ever held — loading a different `model_path` evicts
// the previous one first.
// -----------------------------------------------------------------------------

/// Return the process-global llama backend, initializing it once on first use.
///
/// All model loads route through this so the backend is never double-initialized
/// (which `LlamaBackend::init` rejects) and is kept alive for the whole process.
pub(crate) fn global_backend() -> Result<&'static LlamaBackend> {
	static BACKEND: OnceLock<Result<LlamaBackend, String>> = OnceLock::new();
	match BACKEND.get_or_init(|| {
		configure_logging();
		LlamaBackend::init().map_err(|e| e.to_string())
	}) {
		Ok(b) => Ok(b),
		Err(e) => anyhow::bail!("failed to initialize llama backend: {e}"),
	}
}

/// One resident model: source path, offload level, resolved context size, and weights.
struct CachedModel {
	path: String,
	n_gpu_layers: u32,
	ctx_size: u32,
	model: Arc<LlamaModel>,
}

static MODEL_CACHE: Mutex<Option<CachedModel>> = Mutex::new(None);

/// Get the model for `model_path`, loading it from disk only if it is not the
/// currently cached one (matched by both path AND offload level). Loading a
/// different (path, offload) first evicts (drops) the previous model so at most
/// one set of weights is resident at a time. Changing `n_gpu_layers` forces a
/// reload because offload is a load-time parameter (it cannot be re-applied to a
/// live model).
///
/// The returned `Arc` keeps the weights alive for the duration of a generation
/// even if `unload_model` is called mid-flight.
pub(crate) fn get_or_load_model(model_path: &str, n_gpu_layers: u32) -> Result<Arc<LlamaModel>> {
	let backend = global_backend()?;
	let mut guard = MODEL_CACHE
		.lock()
		.map_err(|_| anyhow::anyhow!("model cache mutex poisoned"))?;

	if let Some(cached) = guard.as_ref() {
		if cached.path == model_path && cached.n_gpu_layers == n_gpu_layers {
			return Ok(cached.model.clone());
		}
	}

	// Different (or no) model requested: drop the old one first to release its
	// VRAM/RAM before allocating the new one, then load and cache.
	*guard = None;
	dbg_log!("Debug: loading model weights from {} (n_gpu_layers={})", model_path, n_gpu_layers);
	let model_params = LlamaModelParams::default().with_n_gpu_layers(n_gpu_layers);
	let model = Arc::new(
		LlamaModel::load_from_file(backend, model_path, &model_params)
			.with_context(|| format!("failed to load model from {}", model_path))?,
	);
	// Resolve a default context for the cache (the full ctx_size/offload
	// selectors are only known where the session is built; `LlamaSession::new`
	// overwrites this with the real resolved value via `set_loaded_ctx_size`).
	let probe = crate::common::offload::probe_model(model_path);
	let default_params = LlamaParams {
		model_path: model_path.to_string(),
		..Default::default()
	};
	let resolved_ctx = crate::common::offload::resolve_ctx(&default_params, &probe);
	*guard = Some(CachedModel {
		path: model_path.to_string(),
		n_gpu_layers,
		ctx_size: resolved_ctx,
		model: model.clone(),
	});
	Ok(model)
}

/// Drop the cached model, freeing its VRAM/RAM. Any generation still in flight
/// holds its own `Arc` clone, so memory is reclaimed only once that finishes.
/// The backend stays initialized (cheap) so the next load is fast. Wired to the
/// toolbar "Unload" button.
pub fn unload_model() {
	if let Ok(mut guard) = MODEL_CACHE.lock() {
		if let Some(cached) = guard.take() {
			eprintln!("[model] unloaded {}", cached.path);
		}
	}
}

/// Eagerly load `model_path` into the weight cache (no generation). Used by the
/// explorer row click so a model turns green as soon as its weights are
/// resident, instead of loading lazily on the first Send.
pub fn load_model_now(model_path: &str, n_gpu_layers: u32) -> Result<(), String> {
	get_or_load_model(model_path, n_gpu_layers)
		.map(|_| ())
		.map_err(|e| e.to_string())
}

/// Token statistics kept after model unload for estimates without reloading.
static LAST_MODEL_STATS: Mutex<Option<TokenStats>> = Mutex::new(None);

/// How stale (seconds) before re-measuring against resident model.
const STATS_MAX_AGE_SECS: u64 = 120;

/// Minimum prompt chars before trusting a token-ratio measurement.
const STATS_MIN_PROMPT_CHARS: usize = 100;

/// EMA smoothing factor for ratio updates.
const STATS_EMA_ALPHA: f64 = 0.5;

#[derive(Clone)]
struct TokenStats {
	ctx: u32,
	tokens_per_byte: f64,
	tokens_per_char: f64,
	last_update: u64,
}

/// A single decode-speed data point, persisted as a `[ctx, speed]` tuple in the
/// companion TOML's `speed_points` array, e.g.
/// `speed_points = [[1234, 132], [2234, 213], ...]`. Every generation turn
/// appends its own point (no aggregation) so the external plotter has the full
/// raw dataset to work with.
#[derive(Clone, Debug, Default)]
struct SpeedPoint {
	/// Context size (peak KV-cache fill, in tokens) the turn decoded against.
	ctx: u32,
	/// Decode speed for this turn, in tokens per second.
	speed: f64,
}

pub fn now_secs() -> u64 {
	std::time::SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map(|d| d.as_secs())
		.unwrap_or(0)
}

/// `gemma-4-E2B-it-qat-GGUF\gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf` → `Q4_K_XL`.
/// Returns `unknown` when the pattern is absent.
pub fn quant_from_path(model_path: &str) -> String {
	let name = Path::new(model_path)
		.file_stem()
		.and_then(|s| s.to_str())
		.unwrap_or("");
	let lower = name.to_ascii_lowercase();
	if let Some(pos) = lower.find("q").and_then(|q| {
		let rest = &lower[q + 1..];
		if rest.starts_with(|c: char| c.is_ascii_digit()) {
			rest.find('_').map(|u| q + 1 + u + 1)
		} else {
			None
		}
	}) {
		let end = lower[pos..]
			.find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
			.map(|i| pos + i)
			.unwrap_or(lower.len());
		lower[pos..end].to_uppercase()
	} else {
		"unknown".to_string()
	}
}

/// Return `true` when `path` looks like an HTTP(S) download URL.
pub fn is_model_url(path: &str) -> bool {
	path.starts_with("http://") || path.starts_with("https://")
}

/// Download the model at `model_path` (an HTTP(S) URL) into `models_root`, or
/// resolve the local path if it is already a file path. If an existing file
/// matches the URL-derived filename, the download is skipped. Returns an error
/// message on any HTTP or filesystem failure.
pub fn resolve_model_url(model_path: &str, models_root: &PathBuf) -> Result<String, String> {
	if !is_model_url(model_path) {
		return Ok(model_path.to_string());
	}

	let filename = model_path
		.rsplit('/')
		.next()
		.map(|s| s.split(['?', '#'].as_ref()).next().unwrap_or(s))
		.filter(|s| !s.is_empty())
		.unwrap_or("model.gguf");

	let dest = models_root.join(filename);

	if dest.exists() {
		return Ok(dest.to_string_lossy().to_string());
	}

	let client = reqwest::blocking::Client::builder()
		.user_agent("gpui_text_editor/1.0")
		.build()
		.map_err(|e| format!("Cannot create HTTP client: {}", e))?;

	let mut resp = client
		.get(model_path)
		.send()
		.map_err(|e| format!("Failed to fetch {}: {}", model_path, e))?;

	if !resp.status().is_success() {
		return Err(format!("Server returned {} for {}", resp.status(), model_path));
	}

	std::fs::create_dir_all(models_root)
		.map_err(|e| format!("Cannot create _models dir: {}", e))?;

	let bytes = match resp.bytes() {
		Ok(b) => b,
		Err(e) => return Err(format!("Error reading downloaded data: {}", e)),
	};
	if let Err(e) = std::fs::write(&dest, &bytes) {
		return Err(format!("Error saving downloaded model to {:?}: {}", dest, e));
	}

	Ok(dest.to_string_lossy().to_string())
}

pub use crate::common::speed_history::{
	SpeedHistoryRow, append_speed_row, discard_speed_rows, flush_speed_rows,
	last_speed_save_point, speed_rows_collected_count,
};

/// Record token statistics measured against the resident model, persisting them
/// to the model's companion TOML (EMA-merged when a previous value exists) and
/// mirroring into the in-memory `LAST_MODEL_STATS` for instant lookups.
///
/// `tokens`/`bytes`/`chars` must describe **the same** real rendered prompt.
/// `chars` is the `prompt.chars().count()` (not `.len()`) so the char ratio is
/// correct for UTF-8 content. Pass `true` for `force` to bypass the
/// staleness/min-size gates (used by an explicit, on-demand measurement).
pub(crate) fn record_token_stats(
	ctx: u32,
	tokens: usize,
	bytes: usize,
	chars: usize,
	model_path: &str,
	force: bool,
) {
	if tokens == 0 || bytes == 0 || chars == 0 {
		return;
	}
	let tpb = tokens as f64 / bytes as f64;
	let tpc = tokens as f64 / chars as f64;
	let now = now_secs();

	let merged = {
		let prev = LAST_MODEL_STATS.lock().ok().and_then(|g| g.clone());
		let prev = prev.or_else(|| load_token_stats(model_path));
		match prev {
			// Fresh or forced: take the new measurement directly.
			None => TokenStats {
				ctx,
				tokens_per_byte: tpb,
				tokens_per_char: tpc,
				last_update: now,
			},
			Some(mut p) => {
				// Stale (or forced): re-measure. Apply EMA so a single noisy
				// prompt cannot swing the stored ratio far from the trend.
				if force || now.saturating_sub(p.last_update) > STATS_MAX_AGE_SECS {
					let a = STATS_EMA_ALPHA;
					p.tokens_per_byte = a * tpb + (1.0 - a) * p.tokens_per_byte;
					p.tokens_per_char = a * tpc + (1.0 - a) * p.tokens_per_char;
					p.ctx = ctx;
					p.last_update = now;
				}
				// Otherwise: keep the previous value untouched (not stale yet).
				p
			}
		}
	};

	if let Ok(mut g) = LAST_MODEL_STATS.lock() {
		*g = Some(merged.clone());
	}
	save_token_stats(model_path, &merged);
}

/// Read the persisted `[token_stats]` table from the model's companion TOML, if
/// present. Uses raw TOML editing so the user's preset fields are never touched.
fn load_token_stats(model_path: &str) -> Option<TokenStats> {
	let path = companion_preset_path_raw(model_path)?;
	let text = fs::read_to_string(&path).ok()?;
	parse_token_stats(&text)
}

/// Parse a `[token_stats]` table out of raw companion TOML text. Returns `None`
/// when the table is absent or malformed, leaving the rest of the file intact.
fn parse_token_stats(text: &str) -> Option<TokenStats> {
	let doc = text.parse::<toml_edit::DocumentMut>().ok()?;
	let tbl = doc.get("token_stats")?.as_table_like()?;
	let ctx = tbl.get("ctx")?.as_integer()? as u32;
	let tpb = tbl.get("tokens_per_byte")?.as_float()?;
	let tpc = tbl.get("tokens_per_char")?.as_float()?;
	let last_update = tbl
		.get("last_update")
		.and_then(|v| v.as_integer())
		.map(|v| v as u64)
		.unwrap_or(0);
	Some(TokenStats {
		ctx,
		tokens_per_byte: tpb,
		tokens_per_char: tpc,
		last_update,
	})
}

/// Persist `stats` into the model's companion TOML under `[token_stats]`,
/// creating/updating only that table and preserving every other field (the
/// user's `ModelPreset` settings). No-op if the companion path is invalid.
fn save_token_stats(model_path: &str, stats: &TokenStats) {
	let Some(path) = companion_preset_path_raw(model_path) else {
		return;
	};
	let mut doc = match fs::read_to_string(&path) {
		Ok(existing) => existing.parse::<toml_edit::DocumentMut>().unwrap_or_default(),
		Err(_) => toml_edit::DocumentMut::new(),
	};
	let tbl = doc
		.entry("token_stats")
		.or_insert(toml_edit::Item::Table(toml_edit::Table::new()))
		.as_table_mut()
		.unwrap();
	tbl.insert("ctx", toml_edit::value(stats.ctx as i64));
	tbl.insert(
		"tokens_per_byte",
		toml_edit::value(format!("{:.6}", stats.tokens_per_byte)),
	);
	tbl.insert(
		"tokens_per_char",
		toml_edit::value(format!("{:.6}", stats.tokens_per_char)),
	);
	tbl.insert("last_update", toml_edit::value(stats.last_update as i64));
	let _ = fs::write(&path, doc.to_string());
}

/// Record a decode-speed data point bucketed by prompt/context length.
///
/// `ctx_len` is the context size at the time of measurement — the peak KV-cache
/// fill during the turn (prompt tokens + generated tokens), i.e. the context
/// the decode ran against.
/// `gen_tokens` is the number of freshly decoded tokens and `t_decode_ms` the
/// wall-clock decode time for that turn. Each turn appends its own `[ctx, speed]`
/// tuple to the model's companion TOML (`speed_points` array) so the external
/// plotter has the full raw dataset (speed vs context), with no aggregation.
pub(crate) fn record_speed_point(
	model_path: &str,
	ctx_len: usize,
	gen_tokens: usize,
	t_decode_ms: f64,
) {
	if gen_tokens == 0 || t_decode_ms <= 0.0 {
		return;
	}
	let ctx = ctx_len as u32;
	let speed = gen_tokens as f64 / (t_decode_ms / 1000.0);
	let point = SpeedPoint { ctx, speed };
	save_speed_stats(model_path, &point);
}

/// Parse the `speed_points` array of `[ctx, speed]` tuples from raw companion
/// TOML text. Points with a non-positive speed are skipped.
fn parse_speed_stats(text: &str) -> Option<Vec<SpeedPoint>> {
	let doc = text.parse::<toml_edit::DocumentMut>().ok()?;
	let arr = doc.get("speed_points")?.as_array()?;
	let mut out = Vec::new();
	for v in arr.iter() {
		let inner = v.as_array()?;
		let mut it = inner.iter();
		let ctx = it.next()?.as_integer()? as u32;
		let speed = it.next()?.as_float()?;
		if speed <= 0.0 {
			continue;
		}
		out.push(SpeedPoint { ctx, speed });
	}
	Some(out)
}

/// Append a single `SpeedPoint` to the model's companion TOML as a `[ctx, speed]`
/// tuple in the `speed_points` array, preserving every other field (including
/// all previously recorded points). No-op if the companion path is invalid.
fn save_speed_stats(model_path: &str, point: &SpeedPoint) {
	let Some(path) = companion_preset_path_raw(model_path) else {
		return;
	};
	let mut doc = match fs::read_to_string(&path) {
		Ok(existing) => existing.parse::<toml_edit::DocumentMut>().unwrap_or_default(),
		Err(_) => toml_edit::DocumentMut::new(),
	};

	if doc.get("speed_points").is_none() {
		doc["speed_points"] = toml_edit::Item::Value(toml_edit::Value::from(
			toml_edit::Array::new(),
		));
	}
	let arr = doc
		.get_mut("speed_points")
		.and_then(|i| i.as_array_mut())
		.unwrap();

	let mut inner = toml_edit::Array::new();
	inner.push(point.ctx as i64);
	inner.push(format!("{:.3}", point.speed));
	arr.push(inner);

	let _ = fs::write(&path, doc.to_string());
}

/// Estimate, from the last recorded (or persisted) statistics, whether
/// `byte_len` bytes of *content* would exceed the model context on its own.
/// Returns `None` when there are no recorded statistics at all (neither in
/// memory nor on disk for this model), so the caller falls back to the
/// byte-size heuristic. The estimate uses both the byte and char ratios and
/// keeps the larger of the two so a single noisy ratio cannot mask an overflow.
pub fn file_estimate_exceeds_context(byte_len: usize) -> Option<bool> {
	let stats = LAST_MODEL_STATS
		.lock()
		.ok()
		.and_then(|g| g.clone())
		.or_else(|| load_token_stats(current_model_path().as_deref()?))?;
	let est_by_bytes = (byte_len as f64 * stats.tokens_per_byte) as u32;
	// Char ratio guards against prompts where bytes/char diverges from the
	// measured baseline (e.g. very long single-byte vs multi-byte content).
	let est_by_chars = (byte_len as f64 * stats.tokens_per_char) as u32;
	let est = est_by_bytes.max(est_by_chars);
	Some(est > stats.ctx)
}

/// The model path of the currently resident model, used to locate its
/// companion `[token_stats]` when nothing is mirrored in memory.
fn current_model_path() -> Option<String> {
	loaded_model_path()
}

/// Path of the currently resident model, if any. Used to label / enable the
/// toolbar "Unload" button.
pub fn loaded_model_path() -> Option<String> {
	MODEL_CACHE
		.lock()
		.ok()
		.and_then(|g| g.as_ref().map(|c| c.path.clone()))
}

/// The currently resident model weights, if any. Unlike `get_or_load_model`
/// this NEVER loads from disk — it returns `None` when nothing is resident, so
/// it is safe to call on the UI thread to opportunistically use an already
/// loaded tokenizer without triggering a (possibly multi-GB) model load.
pub fn loaded_model() -> Option<Arc<LlamaModel>> {
	MODEL_CACHE.lock().ok().and_then(|g| g.as_ref().map(|c| c.model.clone()))
}

/// The resolved context size (in tokens) of the currently resident model, if
/// any. Mirrors the `ctx_size` `LlamaSession::new` computed for the loaded
/// weights, so callers can compare a prospective prompt's token count to the
/// model's true limit without loading a model.
pub fn loaded_model_ctx() -> Option<u32> {
	MODEL_CACHE.lock().ok().and_then(|g| g.as_ref().map(|c| c.ctx_size))
}

/// Overwrite the cached resident model's context size with the value actually
/// resolved at session-build time (which honors the full ctx_size/offload
/// selectors). Called by `LlamaSession::new` right after the weights load.
pub(crate) fn set_loaded_ctx_size(ctx: u32) {
	if let Ok(mut guard) = MODEL_CACHE.lock() {
		if let Some(c) = guard.as_mut() {
			c.ctx_size = ctx;
		}
	}
}

/// Buffer size passed to `LlamaModel::get_chat_template`. Modern chat templates
/// (e.g. Qwen3.5 ~8 KB) exceed the 4096 that was used originally; a too-small
/// buffer makes `get_chat_template` fail and pushes rendering onto the legacy
/// `format_prompt_for_model` heuristic, which collapses every message into a
/// single user turn and loses the role structure. Keep this well above any
/// realistic template size.
const CHAT_TEMPLATE_BUF: usize = 65536;

/// Serialize `f32` to TOML without the spurious `f64` expansion the `toml`
/// crate applies (e.g. `0.95` instead of `0.949999988079071`). `format!` on an
/// `f32` already yields the shortest round-tripping decimal for `f32`; we parse
/// that back to `f64` so the serializer emits the value the user expects.
mod ser_f32 {
	use serde::{Deserialize, Deserializer, Serializer};

	pub fn serialize<S: Serializer>(v: &f32, s: S) -> Result<S::Ok, S::Error> {
		let parsed: f64 = format!("{}", v).parse().unwrap_or(*v as f64);
		s.serialize_f64(parsed)
	}

	pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
		Ok(f32::deserialize(d)?)
	}
}

/// `Option<f32>` variant of [`ser_f32`].
mod ser_f32_opt {
	use serde::{Deserialize, Deserializer, Serializer};

	pub fn serialize<S: Serializer>(v: &Option<f32>, s: S) -> Result<S::Ok, S::Error> {
		match v {
			Some(x) => {
				let parsed: f64 = format!("{}", x).parse().unwrap_or(*x as f64);
				s.serialize_f64(parsed)
			}
			None => s.serialize_none(),
		}
	}

	pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
		Ok(Option::<f32>::deserialize(d)?)
	}
}

// --- GPU offload / context auto-config selectors -----------------------------
// `cfg` selects the context size; `offload` selects how many layers go to the
// GPU. Both also accept a plain number for direct control. `offload.rs` resolves
// these into a concrete `ctx_size` + `n_gpu_layers` at model-load time.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CfgSel {
	Number(u32),
	Named(NamedCfg),
}

impl Default for CfgSel {
	fn default() -> Self {
		CfgSel::Number(2048)
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NamedCfg {
	#[serde(rename = "maxGPU")]
	MaxGPU,
	#[serde(rename = "max")]
	Max,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OffSel {
	Number(u32),
	Named(NamedOff),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NamedOff {
	#[serde(rename = "auto")]
	Auto,
	#[serde(rename = "max")]
	Max,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KVType {
	#[serde(rename = "f16")]
	F16,
	#[serde(rename = "q8_0")]
	Q8_0,
	#[serde(rename = "q4_0")]
	Q4_0,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct LlamaParams {
	pub model_path: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub system_prompt: Option<String>,
	pub n_predict: u32,
	pub top_k: i32,
	#[serde(with = "ser_f32")]
	pub top_p: f32,
	#[serde(with = "ser_f32")]
	pub temp: f32,
	#[serde(with = "ser_f32")]
	pub repeat_penalty: f32,
	/// Context-size selector. A plain number fixes the context directly; the
	/// named selectors resolve at model-load time — `maxGPU` = largest context
	/// that fits with 100% of layers offloaded to the GPU, `max` = largest
	/// context reachable via partial offload (VRAM+RAM). `maxGPU` also forces
	/// 100% offload and `max` ignores any manual `offload` (see `resolve_ngl`).
	#[serde(default)]
	pub ctx_size: CfgSel,
	/// Offload selector. `None` → CPU only (`n_gpu_layers = 0`, legacy default).
	/// `Number(n)` = exactly n layers; `auto` = best offload for the chosen ctx;
	/// `max` = all layers to the GPU.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub offload: Option<OffSel>,
	/// KV-cache element type. `None` → f16 (llama.cpp default).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub kv_cache_type: Option<KVType>,
	/// Flash-attention. `None` → llama.cpp default (Auto); `true`/`false` force.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub flash_attn: Option<bool>,
	/// Fixed sampler seed. When `Some`, overrides the time-based seed so a run is
	/// reproducible (used by the menu-trim benchmark). `None` (default) means
	/// "pick a fresh seed each run", i.e. non-deterministic sampling.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub seed: Option<u32>,
	/// When `true`, skip all preset/companion/GGUF-metadata overlays in
	/// `apply_inference_overrides` so the exact sampling values here (temp, seed,
	/// ...) are used as-is. The menu-trim benchmark sets this to pin greedy,
	/// deterministic sampling.
	#[serde(default)]
	pub lock_params: bool,
}

impl Default for LlamaParams {
	fn default() -> Self {
		Self {
			// Fall back to LLAMA_MODEL_PATH (set by the build-and-run-*.bat
			// scripts) so the default model matches what was launched; otherwise
			// use the built-in Gemma default.
			model_path: std::env::var("LLAMA_MODEL_PATH").unwrap_or_else(|_| {
				"https://huggingface.co/lmstudio/cognitive-computing-500M-GGUF/resolve/main/cognitive-computing-500M-Q4_K_M.gguf".to_string()
			}),
			system_prompt: None,
			// 0 = auto: generate until the context window (`ctx_size`) is full
			// or the model emits EOG / `<end_of_turn>`. A non-zero value caps the
			// number of generated tokens. See `resolve_n_predict`.
			n_predict: 0,
			top_k: 40,
			top_p: 0.9,
			temp: 0.8,
			repeat_penalty: 1.1,
			ctx_size: CfgSel::Number(2048),
			// Default to fully offloading all layers onto the GPU when a CUDA
			// build is available; this is what makes inference run on the GPU
			// out of the box instead of silently falling back to CPU (`offload
			// = None` previously resolved to `n_gpu_layers = 0`).
			offload: Some(OffSel::Named(NamedOff::Max)),
			kv_cache_type: None,
			flash_attn: None,
			seed: None,
			lock_params: false,
		}
	}
}

/// Per-turn generation metrics, recorded by [`GenContext::generate`] so a caller
/// (e.g. the menu-trim benchmark) can measure prefill vs. decode cost without
/// re-instrumenting the sampler loop.
#[derive(Debug, Clone, Default)]
pub struct GenTurnMetrics {
	/// Total prompt tokens for this turn (after re-tokenizing the full chat).
	pub n_tokens: usize,
	/// Tokens of the prompt prefix that were already resident in the KV cache and
	/// reused (not re-decoded).
	pub reuse: usize,
	/// Tokens freshly decoded this turn (`n_tokens - reuse`): the prefill cost.
	pub new_len: usize,
	/// Tokens the model actually produced during decoding (generation).
	pub gen_tokens: usize,
	/// Wall-clock time spent in the decode loop for this turn, in milliseconds.
	pub t_decode_ms: f64,
	/// Rendered prompt char count (not byte length).
	pub prompt_chars: usize,
	/// Resolved context size used for this turn.
	pub ctx: u32,
	/// Resolved GPU layers for this turn.
	pub gpu_layers: u32,
}

/// A *partial* set of inference parameters a model (or a user companion file)
/// can recommend. Only the `Some` fields are applied; everything else is left
/// untouched. This is what lets a companion file contain just `temp = 0.8`
/// and still merge cleanly over the other defaults.
///
/// Serialized with `#[serde(default, skip_serializing_if = "Option::is_none")]`
/// so a written companion file stays short and only shows the values the user
/// actually wants to pin per model.
#[derive(Debug, Default, Serialize, Deserialize, Clone)]
pub struct ModelPreset {
	#[serde(default, skip_serializing_if = "Option::is_none", with = "ser_f32_opt")]
	pub temp: Option<f32>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub top_k: Option<i32>,
	#[serde(default, skip_serializing_if = "Option::is_none", with = "ser_f32_opt")]
	pub top_p: Option<f32>,
	#[serde(default, skip_serializing_if = "Option::is_none", with = "ser_f32_opt")]
	pub repeat_penalty: Option<f32>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub n_predict: Option<u32>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub ctx_size: Option<CfgSel>,
}

impl ModelPreset {
	/// True when no field is set.
	pub fn is_empty(&self) -> bool {
		self.temp.is_none()
			&& self.top_k.is_none()
			&& self.top_p.is_none()
			&& self.repeat_penalty.is_none()
			&& self.n_predict.is_none()
			&& self.ctx_size.is_none()
	}

	/// Build a preset from every field of an existing `LlamaParams` (used to seed
	/// a companion file when no better default is known).
	pub fn from_params(p: &LlamaParams) -> Self {
		ModelPreset {
			temp: Some(p.temp),
			top_k: Some(p.top_k),
			top_p: Some(p.top_p),
			repeat_penalty: Some(p.repeat_penalty),
			n_predict: Some(p.n_predict),
			ctx_size: Some(p.ctx_size),
		}
	}

	/// Overlay this (partial) preset onto `base`: only the `Some` fields win.
	pub fn overlay(&self, base: &mut LlamaParams) {
		if let Some(v) = self.temp {
			base.temp = v;
		}
		if let Some(v) = self.top_k {
			base.top_k = v;
		}
		if let Some(v) = self.top_p {
			base.top_p = v;
		}
		if let Some(v) = self.repeat_penalty {
			base.repeat_penalty = v;
		}
		if let Some(v) = self.n_predict {
			base.n_predict = v;
		}
		if let Some(v) = self.ctx_size {
			base.ctx_size = v;
		}
	}

	/// Overlay onto `base`, but never overwrite a field the user has customized
	/// away from the built-in default. Only `Some` fields whose current value
	/// still equals `LlamaParams::default()` are applied — so a model's embedded
	/// `general.sampling.*` fills in recommendations for untouched fields without
	/// clobbering the user's hand-tuned samplers in the editable params block.
	pub fn overlay_preserving(&self, base: &mut LlamaParams) {
		let d = LlamaParams::default();
		if let Some(v) = self.temp {
			if base.temp == d.temp {
				base.temp = v;
			}
		}
		if let Some(v) = self.top_k {
			if base.top_k == d.top_k {
				base.top_k = v;
			}
		}
		if let Some(v) = self.top_p {
			if base.top_p == d.top_p {
				base.top_p = v;
			}
		}
		if let Some(v) = self.repeat_penalty {
			if base.repeat_penalty == d.repeat_penalty {
				base.repeat_penalty = v;
			}
		}
		if let Some(v) = self.n_predict {
			if base.n_predict == d.n_predict {
				base.n_predict = v;
			}
		}
		if let Some(v) = self.ctx_size {
			if base.ctx_size == d.ctx_size {
				base.ctx_size = v;
			}
		}
	}
}

/// Convenience constructor for the fuzzy table: only the sampling fields most
/// models pin are exposed; `n_predict` / `ctx_size` stay at the llama-internal
/// defaults unless a preset chooses to set them.
fn sampling_preset(
	temp: Option<f32>,
	top_k: Option<i32>,
	top_p: Option<f32>,
	repeat_penalty: Option<f32>,
) -> ModelPreset {
	ModelPreset {
		temp,
		top_k,
		top_p,
		repeat_penalty,
		n_predict: None,
		ctx_size: None,
	}
}

/// Curated per-family sampling defaults, keyed by a fuzzy substring match
/// against the lowercased model file stem (e.g. `Qwen3.5-0.8B-Q4_K_M.gguf`).
///
/// Rules are checked in order; the *first* match wins, so more specific
/// prefixes (e.g. `qwen3-coder`, `qwen3.6`) must come before the broader
/// `qwen3` / `qwen` entries.
///
/// These are community-recommended values; the precedence at apply time is
/// companion file > GGUF metadata > this fuzzy table > llama-internal default.
pub fn fuzzy_preset_for(model_path: &str) -> Option<ModelPreset> {
	let name = std::path::Path::new(model_path)
		.file_stem()
		.map(|s| s.to_string_lossy().to_ascii_lowercase())
		.unwrap_or_default();

	let rules: &[(&str, ModelPreset)] = &[
		(
			"qwen3-coder",
			sampling_preset(Some(0.7), Some(20), Some(0.8), Some(1.05)),
		),
		(
			"qwen3.6",
			sampling_preset(Some(0.7), Some(20), Some(0.8), Some(1.05)),
		),
		(
			"qwen3",
			sampling_preset(Some(0.6), Some(20), Some(0.95), Some(1.0)),
		),
		(
			"qwen2.5",
			sampling_preset(Some(0.6), Some(20), Some(0.95), Some(1.0)),
		),
		(
			"qwen",
			sampling_preset(Some(0.7), Some(40), Some(0.9), Some(1.0)),
		),
		(
			"deepseek-r1",
			sampling_preset(Some(0.6), Some(40), Some(0.95), Some(1.0)),
		),
		(
			"deepseek",
			sampling_preset(Some(0.6), Some(40), Some(0.95), Some(1.0)),
		),
		(
			"llama3",
			sampling_preset(Some(0.6), Some(50), Some(0.9), Some(1.1)),
		),
		(
			"llama",
			sampling_preset(Some(0.8), Some(40), Some(0.9), Some(1.1)),
		),
		(
			"mistral",
			sampling_preset(Some(0.7), Some(50), Some(0.9), Some(1.1)),
		),
		(
			"mixtral",
			sampling_preset(Some(0.7), Some(50), Some(0.9), Some(1.1)),
		),
		(
			"gemma",
			sampling_preset(Some(0.7), Some(40), Some(0.95), Some(1.0)),
		),
		(
			"phi",
			sampling_preset(Some(0.7), Some(50), Some(0.9), Some(1.0)),
		),
		(
			"glm",
			sampling_preset(Some(0.8), Some(0), Some(0.8), Some(1.0)),
		),
		(
			"command-r",
			sampling_preset(Some(0.7), Some(0), Some(0.92), Some(1.0)),
		),
		(
			"stablelm",
			sampling_preset(Some(0.7), Some(40), Some(0.9), Some(1.1)),
		),
		(
			"falcon",
			sampling_preset(Some(0.7), Some(40), Some(0.9), Some(1.1)),
		),
	];

	for (pat, preset) in rules {
		if name.contains(pat) {
			eprintln!("[preset] fuzzy match `{}` -> `{}`", name, pat);
			return Some(preset.clone());
		}
	}
	None
}

/// Read model-embedded `general.sampling.*` metadata from a GGUF file.
/// Uses `meta_val_str` to avoid `metadata()` which panics on values >4096 bytes.
pub fn read_gguf_preset(model_path: &str) -> ModelPreset {
	let mut preset = ModelPreset::default();
	// Reuse the resident weights when this is the active model; otherwise this
	// loads (and caches) them so a following Send is instant.
	let model = match get_or_load_model(model_path, 0) {
		Ok(m) => m,
		Err(e) => {
			eprintln!("[preset] GGUF metadata read failed (load): {e}");
			return preset;
		}
	};

	// Large enough for any realistic sampling value; stays clear of the crate's
	// 4096-byte metadata() pitfall.
	const BUF: usize = 1 << 20;
	let read = |key: &str| -> Option<String> { model.meta_val_str(key, BUF).ok() };

	let parse_f32 = |v: Option<String>| -> Option<f32> { v?.trim().parse::<f32>().ok() };
	let parse_i32 = |v: Option<String>| -> Option<i32> { v?.trim().parse::<i32>().ok() };

	preset.temp = parse_f32(read("general.sampling.temp"));
	preset.top_k = parse_i32(read("general.sampling.top_k"));
	preset.top_p = parse_f32(read("general.sampling.top_p"));
	preset.repeat_penalty = parse_f32(read("general.sampling.repeat_penalty"));

	eprintln!(
		"[preset] GGUF metadata read: temp={:?} top_k={:?} top_p={:?} repeat_penalty={:?}",
		preset.temp, preset.top_k, preset.top_p, preset.repeat_penalty
	);
	preset
}

/// Companion file path for a model: `<model>.gguf.toml` sitting next to it,
/// without symlink resolution (uses the path exactly as given).
fn companion_preset_path_raw(model_path: &str) -> Option<PathBuf> {
	let p = Path::new(model_path);
	if !p
		.extension()
		.map(|e| e.eq_ignore_ascii_case("gguf"))
		.unwrap_or(false)
	{
		return None;
	}
	let name = p.file_name()?.to_string_lossy().to_string();
	Some(p.with_file_name(format!("{}.toml", name)))
}

/// If `model_path` is a symlink, return its (absolute) target; otherwise return
/// the path unchanged. Models added to the `_models/` folder are symlinks, and
/// their companion files / metadata live next to the real `.gguf`.
pub(crate) fn resolve_model_path(model_path: &str) -> PathBuf {
	let p = PathBuf::from(model_path);
	if let Ok(meta) = fs::symlink_metadata(&p) {
		if meta.file_type().is_symlink() {
			if let Ok(target) = fs::read_link(&p) {
				let resolved = if target.is_absolute() {
					target
				} else {
					p.parent()
						.map(|par| par.join(&target))
						.unwrap_or(target)
				};
				return resolved;
			}
		}
	}
	p
}

/// Read the companion `<model>.gguf.toml` from disk, if present. Returns `None`
/// when the file is missing or not valid TOML. Checks the path as given first
/// (companions next to the `_models/` symlink the user manages), then falls back
/// to the symlink-resolved real `.gguf` location.
pub fn read_companion_preset(model_path: &str) -> Option<ModelPreset> {
	let candidates = [
		companion_preset_path_raw(model_path)?,
		companion_preset_path_raw(resolve_model_path(model_path).to_str()?)?,
	];
	for cp in candidates {
		if let Ok(text) = fs::read_to_string(&cp) {
			if let Ok(p) = toml::from_str(&text) {
				return Some(p);
			}
		}
	}
	None
}

/// Read the model-embedded `general.sampling.*` metadata from an *already
/// loaded* model. Unlike `read_gguf_preset` this does not load the weights, so
/// it is safe and cheap to call inside the inference path (which has the model
/// loaded anyway) — avoiding a second model load.
fn read_gguf_preset_from_model(model: &LlamaModel) -> ModelPreset {
	let mut preset = ModelPreset::default();
	const BUF: usize = 1 << 20;
	let read = |key: &str| -> Option<String> { model.meta_val_str(key, BUF).ok() };
	let parse_f32 = |v: Option<String>| -> Option<f32> { v?.trim().parse::<f32>().ok() };
	let parse_i32 = |v: Option<String>| -> Option<i32> { v?.trim().parse::<i32>().ok() };

	preset.temp = parse_f32(read("general.sampling.temp"));
	preset.top_k = parse_i32(read("general.sampling.top_k"));
	preset.top_p = parse_f32(read("general.sampling.top_p"));
	preset.repeat_penalty = parse_f32(read("general.sampling.repeat_penalty"));
	preset
}

/// Resolve the final inference params for a loaded model.
///
/// Precedence (highest wins): companion TOML > GGUF metadata > [the `params`
/// already passed in, which should carry the fuzzy table + llama-internal
/// default] . `params` is expected to be `LlamaParams::default()` overlaid with
/// the fuzzy-name preset; this function then layers the GGUF-embedded metadata
/// and finally the companion file on top. The companion is highest so a user's
/// per-model settings file always wins over what the GGUF happens to embed.
pub(crate) fn apply_inference_overrides(model: &LlamaModel, params: &LlamaParams) -> LlamaParams {
	// `lock_params` is the benchmark's escape hatch: keep the exact sampling the
	// caller specified (greedy + fixed seed) and ignore every model preset.
	if params.lock_params {
		return params.clone();
	}
	let mut p = params.clone();
	let gguf = read_gguf_preset_from_model(model);
	gguf.overlay(&mut p);
	if let Some(companion) = read_companion_preset(&p.model_path) {
		companion.overlay(&mut p);
	}
	p
}

/// Resolve the effective generation budget (max tokens to *produce* this turn).
///
/// A configured `n_predict` of `0` means "auto": use whatever context remains
/// after the prompt (minus a small margin) so the answer length scales with
/// `ctx_size` instead of a fixed cap. A non-zero value is used as-is but still
/// validated against the context window, matching the previous guard so an
/// explicit oversized request keeps failing loudly instead of being silently
/// clamped.
fn resolve_n_predict(n_predict: u32, n_tokens: usize, n_ctx: usize) -> Result<u32> {
	// Reserve a few tokens of headroom (BOS/EOG/template slack).
	const MARGIN: usize = 4;
	let avail = n_ctx.saturating_sub(n_tokens + MARGIN);

	if n_predict == 0 {
		// Auto: fill the rest of the context window.
		if avail == 0 {
			anyhow::bail!(
				"prompt is too long for context: prompt={} ctx={}",
				n_tokens,
				n_ctx
			);
		}
		return Ok(avail as u32);
	}

	// Explicit cap: keep the original "does it fit?" behavior.
	if n_tokens + n_predict as usize + MARGIN > n_ctx {
		anyhow::bail!(
			"prompt + prediction is too long for context: prompt={} predict={} ctx={}",
			n_tokens,
			n_predict,
			n_ctx
		);
	}
	Ok(n_predict)
}

/// A single structured tool invocation emitted by the assistant.
///
/// Not yet passed through to the model in `llama-cpp-4 0.4.0` (its
/// `apply_chat_template` only forwards role + content). It is typed now so the
/// seam exists; when wiring tool calling, serialize `tool_calls` into the
/// assistant message `content` as JSON at render time.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct ToolCall {
	pub id: String,
	pub name: String,
	pub arguments_json: String,
}

/// Strongly-typed chat roles. `as_str` yields the exact token the chat
/// template expects (`system` / `user` / `assistant` / `tool`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
	System,
	User,
	Assistant,
	Tool,
}

impl Role {
	pub fn as_str(self) -> &'static str {
		match self {
			Role::System => "system",
			Role::User => "user",
			Role::Assistant => "assistant",
			Role::Tool => "tool",
		}
	}
}

/// One message in the conversation. Typed, not a JSON string — serialization to
/// the model's template happens only at the render boundary (`Chat::render`).
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct Message {
	pub role: Role,
	pub content: String,
	/// Tool/function name (used by the `Tool` role).
	pub name: Option<String>,
	/// Links a `Tool` result back to the assistant's call.
	pub tool_call_id: Option<String>,
	/// Structured calls emitted by an `Assistant` turn (future use).
	pub tool_calls: Option<Vec<ToolCall>>,
}

impl Message {
	pub fn new(role: Role, content: impl Into<String>) -> Self {
		Self {
			role,
			content: content.into(),
			name: None,
			tool_call_id: None,
			tool_calls: None,
		}
	}
}

/// The message mixer: builds `system + history + new turn (+ tools)` and renders
/// the whole conversation through the model's own chat template.
#[derive(Debug, Clone, Default)]
pub struct Chat {
	pub messages: Vec<Message>,
}

impl Chat {
	pub fn new() -> Self {
		Self { messages: Vec::new() }
	}

	pub fn push(mut self, message: Message) -> Self {
		self.messages.push(message);
		self
	}

	pub fn system(mut self, content: impl Into<String>) -> Self {
		self.messages.push(Message::new(Role::System, content));
		self
	}

	#[allow(dead_code)]
	pub fn system_opt(self, content: &Option<String>) -> Self {
		match content {
			Some(s) => self.system(s.clone()),
			None => self,
		}
	}

	pub fn user(mut self, content: impl Into<String>) -> Self {
		self.messages.push(Message::new(Role::User, content));
		self
	}

	pub fn assistant(mut self, content: impl Into<String>) -> Self {
		self.messages.push(Message::new(Role::Assistant, content));
		self
	}

	/// Append a tool result. `tool_call_id` links it to the assistant's call.
	pub fn tool_result(mut self, tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
		self.messages.push(Message {
			role: Role::Tool,
			content: content.into(),
			name: None,
			tool_call_id: Some(tool_call_id.into()),
			tool_calls: None,
		});
		self
	}
	/// Render Gemma's native chat format while preserving turn/role structure.
	///
	/// Gemma has no dedicated `system` role, so a leading system message is
	/// merged into the following user turn (Gemma's own convention). `Assistant`
	/// maps to Gemma's `model` role, and `Tool` output is surfaced as a user
	/// turn (Gemma has no tool role). BOS is added by the tokenizer
	/// (`AddBos::Always`), so it is intentionally omitted here.
	///
	/// This is used only when the model's embedded template fails to apply: it
	/// keeps the role structure that the generic ChatML fallback would destroy
	/// (and which also mis-primes Gemma into emitting `<|im_end|>` that never
	/// stops generation).
	fn render_gemma_native(&self) -> String {
		let mut out = String::new();
		let mut pending_system: Option<String> = None;
		for m in &self.messages {
			match m.role {
				Role::System => {
					pending_system = Some(match pending_system.take() {
						Some(prev) => format!("{prev}\n\n{}", m.content),
						None => m.content.clone(),
					});
				}
				Role::User => {
					let content = match pending_system.take() {
						Some(sys) => format!("{sys}\n\n{}", m.content),
						None => m.content.clone(),
					};
					out.push_str(&format!(
						"<start_of_turn>user\n{}<end_of_turn>\n",
						content.trim_end()
					));
				}
				Role::Assistant => {
					out.push_str(&format!(
						"<start_of_turn>model\n{}<end_of_turn>\n",
						m.content.trim_end()
					));
				}
				Role::Tool => {
					out.push_str(&format!(
						"<start_of_turn>user\n{}<end_of_turn>\n",
						m.content.trim_end()
					));
				}
			}
		}
		// A system message that never met a user turn still needs a turn.
		if let Some(sys) = pending_system.take() {
			out.push_str(&format!("<start_of_turn>user\n{}<end_of_turn>\n", sys.trim_end()));
		}
		// Prime the model to answer.
		out.push_str("<start_of_turn>model\n");
		out
	}

	/// Render the conversation as canonical ChatML — the deterministic,
	/// model-independent format shown by the ChatML preview pane (and the Stat
	/// view). Unlike `render` this does NOT use the model's embedded Jinja
	/// template, so it is always available without loading weights and always
	/// produces valid ChatML (`<|im_start|>role\n…<|im_end|>\n`) regardless of
	/// the selected model. Generation still goes through `render` (the model's
	/// real template); this is purely the human-readable ChatML view.
	pub fn render_chatml(&self) -> String {
		let mut out = String::new();
		for m in &self.messages {
			out.push_str(&format!("<|im_start|>{}", m.role.as_str()));
			out.push('\n');
			out.push_str(&m.content);
			if !m.content.ends_with('\n') {
				out.push('\n');
			}
			out.push_str("<|im_end|>\n");
		}
		out
	}

	/// Render the conversation using the model's embedded GGUF chat template.
	///
	/// Falls back to the legacy per-model heuristic only when the loaded model
	/// exposes no `tokenizer.chat_template` metadata (rare for Gemma/Qwen GGUFs).
	///
	/// The template is applied via the raw `llama_chat_apply_template` FFI with a
	/// buffer-safe retry loop (see [`apply_chat_template_raw`]). The `llama-cpp-4`
	/// crate's own `apply_chat_template` sizes its output buffer from the input
	/// length with a hard cap, so for long prompts it returns
	/// `LLAMA_STATUS_INSUFFICIENT_BUFFER` (-39, "Insufficient Buffer Space") and
	/// no useful output. The retry loop grows the buffer to the size the C call
	/// reports, which eliminates that error for large conversations.
	pub fn render(&self, model: &LlamaModel, model_path: &str) -> Result<String> {
		let combined = self
			.messages
			.iter()
			.map(|m| m.content.clone())
			.collect::<Vec<_>>()
			.join("\n");

		let is_gemma = model_path.to_ascii_lowercase().contains("gemma");

		match model.get_chat_template(CHAT_TEMPLATE_BUF) {
			Ok(tmpl) => {
				// The embedded template may not be recognized by llama.cpp's
				// built-in detector, which makes `apply_chat_template` fail.
				if let Some(rendered) = Chat::apply_chat_template_raw(self, &tmpl, true) {
					Ok(rendered)
				} else if is_gemma {
					// Do NOT fall back to ChatML for Gemma: that mis-primes the
					// model into emitting `<|im_end|>` (not an EOG token in
					// Gemma's vocab), so generation never stops and runs on into
					// fabricated turns. Use Gemma's native format instead, which
					// preserves roles and stops on `<end_of_turn>`.
					eprintln!(
						"[template] embedded template not recognized for Gemma model — \
						 using native Gemma format instead of ChatML fallback"
					);
					Ok(self.render_gemma_native())
				} else if let Some(rendered) = Chat::apply_chat_template_raw(self, "", true) {
					eprintln!(
						"[template] embedded template not recognized — falling back to default ChatML template"
					);
					Ok(rendered)
				} else {
					eprintln!(
						"[template] embedded + ChatML templates failed — using legacy model-name heuristic"
					);
					Ok(format_prompt_for_model(model_path, &combined))
				}
			}
			Err(_) => {
				eprintln!(
					"[template] model exposes no embedded chat template — using legacy model-name heuristic"
				);
				Ok(format_prompt_for_model(model_path, &combined))
			}
		}
	}

	/// Apply a chat template to this `Chat` using the raw `llama_chat_apply_template`
	/// FFI with a buffer-safe retry loop.
	///
	/// `tmpl` is the Jinja template source; pass `""` to use llama.cpp's built-in
	/// default (ChatML) template. Returns `None` when the template is not
	/// recognized or fails to apply — that is NOT a buffer-size signal, so callers
	/// must not treat `None` as "retry with a bigger buffer".
	fn apply_chat_template_raw(
		chat: &Chat,
		tmpl: &str,
		add_generation_prompt: bool,
	) -> Option<String> {
		// Keep the underlying CStrings alive for the whole FFI call.
		let tmpl_c = CString::new(tmpl).ok()?;
		let mut role_cs: Vec<CString> = Vec::with_capacity(chat.messages.len());
		let mut content_cs: Vec<CString> = Vec::with_capacity(chat.messages.len());
		let mut raw: Vec<llama_chat_message> = Vec::with_capacity(chat.messages.len());
		for m in &chat.messages {
			let rc = CString::new(m.role.as_str()).ok()?;
			let cc = CString::new(m.content.as_str()).ok()?;
			raw.push(llama_chat_message {
				role: rc.as_ptr(),
				content: cc.as_ptr(),
			});
			role_cs.push(rc);
			content_cs.push(cc);
		}

		let message_length = chat
			.messages
			.iter()
			.fold(0usize, |acc, m| acc + m.role.as_str().len() + m.content.len());
		let mut size = message_length.saturating_mul(4).max(4096);

		let mut attempts = 0;
		loop {
			let mut buff = vec![0u8; size];
			let res = unsafe {
				llama_chat_apply_template(
					tmpl_c.as_ptr(),
					raw.as_ptr(),
					raw.len(),
					add_generation_prompt,
					buff.as_mut_ptr() as *mut c_char,
					size as i32,
				)
			};
			if res < 0 {
				// Template not recognized / parse error — not a buffer signal.
				return None;
			}
			let needed = res as usize;
			if needed > size {
				// llama.cpp reported the required buffer size. Grow and retry.
				// Cap retries so a pathological template can't loop forever.
				size = needed + 1;
				attempts += 1;
				if attempts >= 8 {
					return None;
				}
				continue;
			}
			return Some(unsafe {
				CStr::from_ptr(buff.as_ptr() as *const c_char)
					.to_string_lossy()
					.into_owned()
			});
		}
	}
}

/// Legacy, model-name-heuristic formatter. Kept only as a fallback for models
/// whose GGUF has no embedded `tokenizer.chat_template`.
fn format_prompt_for_model(model_path: &str, prompt: &str) -> String {
	// Instruction-tuned Gemma models normally expect the Gemma chat template.
	// Without it, greedy decoding often selects <end_of_turn>/EOG as token 0.
	// Do not add an explicit <bos> here: tokenization below uses AddBos::Always.
	let lower = model_path.to_ascii_lowercase();

	if lower.contains("gemma")
		&& !prompt.contains("<start_of_turn>")
		&& !prompt.contains("<end_of_turn>")
	{
		return format!(
			"<start_of_turn>user\n{}<end_of_turn>\n<start_of_turn>model\n",
			prompt.trim()
		);
	}

	// Qwen instruct models prefer ChatML. Optional, but closer to llama-cli chat mode.
	if lower.contains("qwen") && !prompt.contains("<|im_start|>") {
		return format!(
			"<|im_start|>user\n{}<|im_end|>\n<|im_start|>assistant\n",
			prompt.trim()
		);
	}

	prompt.to_string()
}

/// Length of the largest prefix of `buffer` that can be safely flushed to the
/// output without risking that it later completes `marker`.
///
/// The buffer holds a rolling tail of generated text while we watch for the
/// stop `marker` (e.g. `<end_of_turn>`) arriving split across tokens. We keep
/// back only the longest suffix of `buffer` that is also a prefix of `marker`,
/// so that partial matches are preserved for the next iteration instead of
/// being emitted prematurely.
fn stop_marker_safe_flush(buffer: &str, marker: &str) -> usize {
	let mut back = 0usize;
	for len in (1..=buffer.len().min(marker.len())).rev() {
		if buffer.ends_with(&marker[..len]) {
			back = len;
			break;
		}
	}
	buffer.len() - back
}

/// Fixed llama-cpp-4 implementation.
///
/// Important fixes compared with the broken version:
/// - sample from the batch item that actually has logits enabled
/// - do not ignore `batch.add(...)` errors
/// - honor the configured sampler params (top_k / top_p / temp / repeat_penalty)
///   via a real sampler chain instead of always-greedy decoding
/// - size the prompt batch from ctx_size, not only from prompt length
pub fn run_llama_ffi(
	chat: &Chat,
	params: &LlamaParams,
	mut on_token: impl FnMut(String),
) -> Result<(String, GenTurnMetrics)> {
	configure_logging();
	dbg_log!("\n--- Llama Debug: starting llama-cpp-4 run ---");

	let backend = global_backend()?;

	let est = crate::common::offload::probe_model(&params.model_path);
	let resolved_ctx = crate::common::offload::resolve_ctx(params, &est);
	let ngl = crate::common::offload::resolve_ngl(params, resolved_ctx, &est);

	let model = get_or_load_model(&params.model_path, ngl)?;

		if let Ok(tmpl) = model.get_chat_template(CHAT_TEMPLATE_BUF) {
			save_cached_template(&params.model_path, &tmpl);
		}

        let params = apply_inference_overrides(&model, params);
	let ctx_params = crate::common::offload::build_ctx_params(&params, resolved_ctx);

	let mut ctx = model
		.new_context(backend, ctx_params)
		.context("failed to create llama context")?;

	let prompt_for_model = chat.render(&model, &params.model_path)?;
	dbg_log!("Debug: applied model chat template");

	dbg_log!("Debug: tokenizing prompt...");
	let tokens = model.str_to_token(&prompt_for_model, AddBos::Always)?;
	let n_tokens = tokens.len();
	dbg_log!("Debug: prompt tokenized. Count: {}", n_tokens);

	let n_ctx = ctx.n_ctx() as usize;
	let n_predict = resolve_n_predict(params.n_predict, n_tokens, n_ctx)?;

	dbg_log!("Debug: preparing prompt batch...");
	let mut batch = LlamaBatch::new(resolved_ctx as usize, 1);
	for (i, token) in tokens.iter().enumerate() {
		batch.add(*token, i as i32, &[0], i == n_tokens - 1)?;
	}

	dbg_log!("Debug: running first decode...");
	ctx.decode(&mut batch)?;
	dbg_log!("Debug: first decode finished.");

	let seed = std::time::SystemTime::now()
		.duration_since(std::time::UNIX_EPOCH)
		.map(|d| d.as_secs() as u32)
		.unwrap_or(0);
	let mut sampler = LlamaSampler::chain_simple([
		LlamaSampler::penalties_simple(-1, params.repeat_penalty),
		LlamaSampler::top_k(params.top_k),
		LlamaSampler::top_p(params.top_p, 1),
		LlamaSampler::temp(params.temp),
		LlamaSampler::dist(seed),
	]);

	let mut output = String::with_capacity(n_predict as usize * 4);
	let mut stop_buffer = String::new();
	let mut n_cur = n_tokens as i32;

	let decode_start = Instant::now();
	let mut gen_tokens = 0usize;

	if n_tokens == 0 {
		let metrics = GenTurnMetrics {
			n_tokens: 0,
			reuse: 0,
			new_len: 0,
			gen_tokens: 0,
			t_decode_ms: 0.0,
			prompt_chars: prompt_for_model.chars().count(),
			ctx: resolved_ctx,
			gpu_layers: ngl,
		};
		return Ok((output, metrics));
	}

	let mut sample_idx = (n_tokens - 1) as i32;

	dbg_log!("Debug: entering generation loop...");
	for i in 0..n_predict {
		if i % 10 == 0 {
			dbg_log!("Debug: generating token {}/{}", i, n_predict);
		}

		let token = sampler.sample(&ctx, sample_idx);
		sampler.accept(token);

		if model.is_eog_token(token) {
			dbg_log!("Debug: EOG token reached.");
			break;
		}

		const STOP_MARKER: &str = "<end_of_turn>";
		let bytes = model
			.token_to_bytes_with_size(token, 128, Special::Plaintext, None)
			.unwrap_or_default();
		let piece = String::from_utf8_lossy(&bytes).into_owned();

		stop_buffer.push_str(&piece);
		if let Some(pos) = stop_buffer.find(STOP_MARKER) {
			let keep = &stop_buffer[..pos];
			if !keep.is_empty() {
				output.push_str(keep);
				on_token(keep.to_string());
			}
			break;
		}

		let safe = stop_marker_safe_flush(&stop_buffer, STOP_MARKER);
		if safe > 0 {
			let send = stop_buffer[..safe].to_string();
			output.push_str(&send);
			on_token(send);
			stop_buffer.drain(..safe);
		}

		batch.clear();
		batch.add(token, n_cur, &[0], true)?;
		ctx.decode(&mut batch)?;
		n_cur += 1;
		sample_idx = 0;
		gen_tokens += 1;
	}

	dbg_log!("Debug: generation loop completed.");
	let metrics = GenTurnMetrics {
		n_tokens,
		reuse: 0,
		new_len: n_tokens,
		gen_tokens,
		t_decode_ms: decode_start.elapsed().as_secs_f64() * 1000.0,
		prompt_chars: prompt_for_model.chars().count(),
		ctx: resolved_ctx,
		gpu_layers: ngl,
	};
	Ok((output, metrics))
}

// =============================================================================
// Interruptible / resumable session for the streaming coding agent.
//
// A `LlamaSession` loads the (multi-GB) model once and exposes `generate`, which
// streams text like `run_llama_ffi` but also watches the token stream for the
// inline `@@` menu marker. The moment `@@` at line start is fully decoded the
// loop stops *immediately* and returns `GenOutcome::MenuOpen`; the marker and
// any tokens the model streamed after it are dropped AND rewound out of the KV
// cache. While the menu is open, each completed answer line stops the segment
// (`GenOutcome::MenuLine`) or, when a GBNF `grammar` constraint is installed,
// the model can only sample a valid option (e.g. `1`) and stops at EOG. The
// agent injects the menu screen / tool result as a new message and calls
// `generate` again — tools execute *mid-generation* rather than only after the
// model finishes a full turn.
// =============================================================================

/// Result of one generation segment. Defined in `common::agent` (the type is
/// backend-independent and shared with API/mock generators); re-exported here
/// for the FFI callers that historically imported it from this module.
pub use crate::common::agent::GenOutcome;

/// A loaded model + its parameters, reused across agent turns so the weights are
/// only read from disk once.
pub struct LlamaSession {
	backend: &'static LlamaBackend,
	model: Arc<LlamaModel>,
	params: LlamaParams,
	ctx_size: u32,
}

impl LlamaSession {
	pub fn new(params: &LlamaParams) -> Result<Self> {
		configure_logging();
		let backend = global_backend()?;
		// Share the process-wide model cache so an agent run and a plain Send
		// against the same weights reuse a single resident copy. Offload is a
		// load-time parameter, so resolve it (from cfg/offload selectors) here.
		let est = crate::common::offload::probe_model(&params.model_path);
		let resolved_ctx = crate::common::offload::resolve_ctx(params, &est);
	let ngl = crate::common::offload::resolve_ngl(params, resolved_ctx, &est);
	let model = get_or_load_model(&params.model_path, ngl)?;
	// Record the true resolved context on the cache so `loaded_model_ctx()` /
	// `file_exceeds_context` report the limit the session actually uses.
	set_loaded_ctx_size(resolved_ctx);
		// Cache the chat template so future previews/renderings skip the reload.
		if let Ok(tmpl) = model.get_chat_template(CHAT_TEMPLATE_BUF) {
			save_cached_template(&params.model_path, &tmpl);
		}
    let params = apply_inference_overrides(&model, params);

		Ok(Self {
			backend,
			params,
			model,
			ctx_size: resolved_ctx,
		})
	}

	/// Begin a persistent generation context whose KV cache is reused across
	/// turns. Create it once per agent run and call [`GenContext::generate`]
	/// repeatedly: each call re-tokenizes the full chat, keeps the longest token
	/// prefix already resident in the KV cache, and decodes only the newly
	/// appended suffix. This turns the per-turn cost from "re-prefill the whole
	/// conversation" into "prefill just the new text", which is what makes the
	/// menu loop (many short turns over a growing prompt) cheap.
	pub fn start(&self) -> Result<GenContext<'_>> {
		let ctx_params = crate::common::offload::build_ctx_params(&self.params, self.ctx_size);
		let ctx = self
			.model
			.new_context(self.backend, ctx_params)
			.context("failed to create llama context")?;
		Ok(GenContext {
			session: self,
			ctx,
			cached: Vec::new(),
			last_metrics: None,
		})
	}
}

/// A live generation context bound to a [`LlamaSession`]. It owns the llama
/// context (and therefore the KV cache) plus the exact token sequence currently
/// resident in that cache, so successive [`generate`](GenContext::generate)
/// calls reuse the shared prefix instead of re-decoding the whole prompt.
pub struct GenContext<'a> {
	session: &'a LlamaSession,
	ctx: LlamaContext<'a>,
	/// Tokens currently decoded into the KV cache for sequence 0, in order.
	/// Compared against the next prompt to find the reusable prefix.
	cached: Vec<LlamaToken>,
	/// Metrics from the most recent [`generate`](GenContext::generate) call.
	/// `take_last_metrics` drains it so a caller can accumulate per-turn stats.
	last_metrics: Option<GenTurnMetrics>,
}

impl GenContext<'_> {
	/// Drain the metrics recorded by the most recent [`generate`](GenContext::generate)
	/// call. Returns `None` if no turn has been generated yet.
	pub fn take_last_metrics(&mut self) -> Option<GenTurnMetrics> {
		self.last_metrics.take()
	}

	/// Generate one segment of the conversation, reusing the KV-cache prefix.
	///
	/// Streams text to `on_text` until the model stops naturally
	/// (`GenOutcome::Done`), emits `@@` on its own line (`GenOutcome::MenuOpen`),
	/// or — when `menu_active` is true — emits any completed line
	/// (`GenOutcome::MenuLine`). The caller drives the interactive menu (open it
	/// on `MenuOpen`, feed the line on `MenuLine`) and calls `generate` again.
	///
	/// Immediate menu stop: the moment `@@` at line start is fully decoded the
	/// loop returns — it does *not* wait for a newline. The marker and any
	/// tokens decoded after it are dropped from the stream **and rewound out of
	/// the KV cache**, so model output racing ahead of our stop ("streaming
	/// faster than we can abort") never reaches the transcript or the next
	/// turn's prefix.
	///
	/// `grammar` is an optional GBNF grammar (from
	/// `AnswerConstraint::gbnf`) installed as the first sampler in the chain:
	/// llama.cpp then masks every token the grammar rejects, so e.g. a
	/// numbered selector can only ever sample one of the offered digits.
	pub fn generate(
		&mut self,
		chat: &Chat,
		menu_active: bool,
		on_text: &mut dyn FnMut(&str),
		grammar: Option<&str>,
	) -> Result<GenOutcome> {
		let params = &self.session.params;
		let model = &self.session.model;

		let prompt_for_model = chat.render(model, &params.model_path)?;
		let tokens = model.str_to_token(&prompt_for_model, AddBos::Always)?;
		let n_tokens = tokens.len();

		let n_ctx = self.ctx.n_ctx() as usize;
		// Resolve the token budget: `n_predict == 0` scales it from the
		// remaining context, otherwise it is validated against the window.
		let n_predict = resolve_n_predict(params.n_predict, n_tokens, n_ctx)?;

		if n_tokens == 0 {
			self.last_metrics = Some(GenTurnMetrics::default());
			return Ok(GenOutcome::Done { text: String::new() });
		}

		// Longest common token prefix between the new prompt and what is already
		// decoded into the KV cache. Everything before `shared` can be kept; the
		// rest of the cache is a stale suffix from a previous turn.
		let mut shared = 0usize;
		while shared < n_tokens
			&& shared < self.cached.len()
			&& tokens[shared] == self.cached[shared]
		{
			shared += 1;
		}

		// Sampling needs at least one freshly decoded token to read logits from,
		// so never reuse the *entire* prompt — always re-decode its last token.
		// This also covers the "prompt unchanged" case.
		let reuse = shared.min(n_tokens - 1);

		// Evict the divergent (or final) suffix from the KV cache so the kept
		// prefix [0, reuse) stays valid and positions line up on re-decode.
		if reuse < self.cached.len() {
			self.ctx
				.clear_kv_cache_seq(Some(0), Some(reuse as u32), None)
				.map_err(|e| anyhow::anyhow!("failed to trim kv cache: {e}"))?;
			self.cached.truncate(reuse);
		}

		// Decode only the not-yet-resident suffix, at absolute positions.
		let new_tokens = &tokens[reuse..];
		let new_len = new_tokens.len();
		let mut batch = LlamaBatch::new(self.session.ctx_size as usize, 1);
		for (j, token) in new_tokens.iter().enumerate() {
			batch.add(*token, (reuse + j) as i32, &[0], j == new_len - 1)?;
		}
		self.ctx.decode(&mut batch)?;
		self.cached.extend_from_slice(new_tokens);

		// Deterministic sampling for the menu-trim benchmark: when a fixed seed
		// is pinned we reuse it every turn instead of the time-based default, so
		// a run (and its menu path) is reproducible.
		let seed = params
			.seed
			.unwrap_or_else(|| {
				std::time::SystemTime::now()
					.duration_since(UNIX_EPOCH)
					.map(|d| d.as_secs() as u32)
					.unwrap_or(0)
			});
		// The grammar sampler comes first in the chain: it assigns zero
		// probability to every token the constraint rejects, so the remaining
		// samplers only ever pick a valid menu answer (e.g. just `1`..`N`).
		let mut sampler = match grammar {
			Some(g) => LlamaSampler::chain_simple([
				LlamaSampler::grammar(model, g, "root"),
				LlamaSampler::penalties_simple(-1, params.repeat_penalty),
				LlamaSampler::top_k(params.top_k),
				LlamaSampler::top_p(params.top_p, 1),
				LlamaSampler::temp(params.temp),
				LlamaSampler::dist(seed),
			]),
			None => LlamaSampler::chain_simple([
				LlamaSampler::penalties_simple(-1, params.repeat_penalty),
				LlamaSampler::top_k(params.top_k),
				LlamaSampler::top_p(params.top_p, 1),
				LlamaSampler::temp(params.temp),
				LlamaSampler::dist(seed),
			]),
		};

		// Benchmark metrics for this turn. `n_tokens`/`reuse`/`new_len` are
		// already known; `gen_tokens` and `t_decode_ms` are filled in below.
		let decode_start = Instant::now();
		let mut gen_tokens = 0usize;
		let record_metrics = |gen_tokens: usize, decode_start: &Instant, prompt_chars: usize| GenTurnMetrics {
			n_tokens,
			reuse,
			new_len,
			gen_tokens,
			t_decode_ms: decode_start.elapsed().as_secs_f64() * 1000.0,
			prompt_chars,
			ctx: self.session.ctx_size,
			gpu_layers: 0,
		};

		let mut output = String::with_capacity(n_predict as usize * 4);
		let mut stop_buffer = String::new();
		// Next absolute position to write, and the batch index whose logits we
		// sample from (the last item of the just-decoded suffix batch).
		let mut n_cur = n_tokens as i32;
		let mut sample_idx = (new_len - 1) as i32;

		const STOP_MARKER: &str = "<end_of_turn>";
		// Tokens decoded since the last stream flush (the tail whose text still
		// sits in `stop_buffer`). When the loop stops at `@@` this tail is
		// rewound out of the KV cache, so post-`@@` junk the model had already
		// decoded never becomes part of the next turn's prefix.
		let mut tail_tokens = 0usize;
		// Last character flushed to the UI in this segment (or `None` before
		// the first flush). Together with the buffer contents it tells whether
		// an `@@` starting at buffer position 0 is a real line start — the old
		// buffer-local check misfired when the preceding text had already been
		// flushed (e.g. `x` flushed, then `@@y` arriving mid-line).
		let mut prev_emit: Option<char> = None;

		for i in 0..n_predict {
			if i % 10 == 0 {
				dbg_log!("Debug: agent generating token {}/{}", i, n_predict);
			}

			let token = sampler.sample(&self.ctx, sample_idx);
			sampler.accept(token);
			if model.is_eog_token(token) {
				dbg_log!("Debug: EOG token reached.");
				// With the immediate menu stop below, `@@` at line start opens
				// the menu the moment it is complete — a turn ending here has
				// no pending menu line, so just stop naturally.
				break;
			}

		gen_tokens += 1;
		let bytes = model
			.token_to_bytes_with_size(token, 128, Special::Plaintext, None)
			.unwrap_or_default();
		let piece = String::from_utf8_lossy(&bytes).into_owned();

			// Feed the generated token into the context (and mirror it into the
			// resident-token log) so the next turn can reuse it as prefix.
			batch.clear();
			batch.add(token, n_cur, &[0], true)?;
			self.ctx.decode(&mut batch)?;
			self.cached.push(token);
			n_cur += 1;
			sample_idx = 0;

			stop_buffer.push_str(&piece);
			tail_tokens += 1;

			if menu_active {
				// The menu is open: every completed line is an answer. Stop on
				// the newline so the caller can feed it to the session. A `@@`
				// on its own line resets the menu to root.
				if let Some(p) = stop_buffer.find('\n') {
					let line = stop_buffer[..p].to_string();
					let disp = stop_buffer[..p + 1].to_string();
					on_text(&disp);
					output.push_str(&disp);
					stop_buffer.drain(..p + 1);
					let trimmed = line.trim();
					if trimmed == "@@" {
						// Re-open mid-menu: the segment stops at the first line
						// end; the emitted `@@` line collapses with the rest of
						// the navigation, so no KV rewind is needed beyond the
						// prefix-divergence eviction at the start of each turn.
						self.last_metrics = Some(record_metrics(gen_tokens, &decode_start, prompt_for_model.chars().count()));
						return Ok(GenOutcome::MenuOpen { text: output });
					}
					self.last_metrics = Some(record_metrics(gen_tokens, &decode_start, prompt_for_model.chars().count()));
					return Ok(GenOutcome::MenuLine { line });
				}
			} else {
				let menu_p = crate::common::stream_watch::menu_open_pos(&stop_buffer, prev_emit);
				let stop_p = stop_buffer.find(STOP_MARKER);
				// A natural stop only wins when it starts strictly before the
				// menu opener (disjoint byte ranges — `@` vs `<`).
				let menu_wins = match (menu_p, stop_p) {
					(Some(p), Some(s)) => p < s,
					(Some(_), None) => true,
					_ => false,
				};
				if let (Some(p), true) = (menu_p, menu_wins) {
					// Immediate menu stop: flush the text *before* `@@`, drop
					// the marker and anything decoded after it, and rewind those
					// tokens out of the KV cache. This is the "the model did not
					// stop by itself and streamed faster than we could abort"
					// path: the junk never reaches the transcript.
					let pre = stop_buffer[..p].to_string();
					if !pre.is_empty() {
						on_text(&pre);
						output.push_str(&pre);
						prev_emit = pre.chars().last().or(prev_emit);
					}
					stop_buffer.clear();
					let rewind_to = self.cached.len().saturating_sub(tail_tokens);
					if rewind_to < self.cached.len() {
						self.ctx
							.clear_kv_cache_seq(Some(0), Some(rewind_to as u32), None)
							.map_err(|e| anyhow::anyhow!("failed to rewind kv cache: {e}"))?;
						self.cached.truncate(rewind_to);
					}
					self.last_metrics = Some(record_metrics(gen_tokens, &decode_start, prompt_for_model.chars().count()));
					return Ok(GenOutcome::MenuOpen { text: output });
				}
				if let Some(pos) = stop_p.filter(|_| !menu_wins) {
					let keep = &stop_buffer[..pos];
					if !keep.is_empty() {
						on_text(keep);
						output.push_str(keep);
						prev_emit = keep.chars().last().or(prev_emit);
					}
					break;
				}
				let safe = agent_safe_flush(&stop_buffer, STOP_MARKER);
				if safe > 0 {
					let send = stop_buffer[..safe].to_string();
					on_text(&send);
					output.push_str(&send);
					prev_emit = send.chars().last().or(prev_emit);
					stop_buffer.drain(..safe);
					tail_tokens = 0;
				}
			}
		}

		let tail = agent_safe_flush(&stop_buffer, STOP_MARKER);
		if tail > 0 {
			let send = stop_buffer[..tail].to_string();
			on_text(&send);
			output.push_str(&send);
		}
		self.last_metrics = Some(record_metrics(gen_tokens, &decode_start, prompt_for_model.chars().count()));

		// Record a decode-speed data point bucketed by context length so the
		// external plotter can chart speed vs context. The decode loop grows the
		// KV cache from `n_tokens` (prompt) to `n_tokens + gen_tokens` (peak
		// fill at end of turn), so the representative context for this turn's
		// average decode speed is that peak.
		let t_decode_ms = decode_start.elapsed().as_secs_f64() * 1000.0;
		record_speed_point(
			&self.session.params.model_path,
			n_tokens + gen_tokens,
			gen_tokens,
			t_decode_ms,
		);

		Ok(GenOutcome::Done { text: output })
	}
}

/// Like `stop_marker_safe_flush`, but also keeps back a trailing `@` so a command
/// marker split across tokens (`@` then `@save`) is not emitted prematurely.
fn agent_safe_flush(buffer: &str, marker: &str) -> usize {
	let mut safe = stop_marker_safe_flush(buffer, marker);
	while safe > 0 && buffer.as_bytes()[safe - 1] == b'@' {
		safe -= 1;
	}
	safe
}

/// Split a completed command line into its name (without the `@@` prefix) and the
/// remaining arguments. Shared by the streaming detector and the agent's
/// pre-scan of manually-authored assistant messages.
#[allow(dead_code)]
pub(crate) fn parse_command_line(line: &str) -> (String, String) {
	let line = line.trim();
	let mut it = line.splitn(2, char::is_whitespace);
	let first = it.next().unwrap_or("").to_string();
	let args = it.next().unwrap_or("").trim().to_string();
	let command = first.strip_prefix("@@").unwrap_or(&first).to_string();
	(command, args)
}

// =============================================================================
// Chat-template cache
//
// Extracting a model's chat template requires loading its GGUF. To avoid
// reloading multi-GB weights just to format a preview, we cache the template
// string on disk (one JSON file per model, keyed by a hash of its path and
// guarded by size+mtime so it is refreshed when the GGUF changes). Once cached,
// the template can be applied to any chat with `llama_chat_apply_template`
// *without* a model instance — that C function only needs the template string
// and the messages, not the weights.
// =============================================================================

#[derive(Serialize, Deserialize)]
struct CachedTemplate {
	path: String,
	size: u64,
	mtime: i64,
	template: String,
}

/// `_templates` folder next to the workspace root (mirrors `_notes`/`_models`).
fn template_cache_dir() -> Option<PathBuf> {
	let exe = std::env::current_exe().ok()?;
	let exe_dir = exe.parent()?;
	let mut dir = exe_dir.to_path_buf();
	loop {
		if dir.join("Cargo.toml").exists() {
			break;
		}
		match dir.parent() {
			Some(p) => dir = p.to_path_buf(),
			None => {
				dir = exe_dir.to_path_buf();
				break;
			}
		}
	}
	let sub = dir.join("_templates");
	let _ = fs::create_dir_all(&sub);
	Some(sub)
}

fn cache_file_for(model_path: &str) -> Option<PathBuf> {
	let mut hasher = DefaultHasher::new();
	model_path.hash(&mut hasher);
	let hash = hasher.finish();
	template_cache_dir().map(|d| d.join(format!("{:016x}.json", hash)))
}

/// Return the cached template if present and still valid for this GGUF.
pub(crate) fn load_cached_template(model_path: &str) -> Option<String> {
	let path = PathBuf::from(model_path);
	let meta = fs::metadata(&path).ok()?;
	let mtime = meta
		.modified()
		.ok()?
		.duration_since(UNIX_EPOCH)
		.ok()?
		.as_secs() as i64;
	let size = meta.len();
	let cache_path = cache_file_for(model_path)?;
	let data = fs::read_to_string(&cache_path).ok()?;
	let cached: CachedTemplate = serde_json::from_str(&data).ok()?;
	if cached.path == model_path && cached.size == size && cached.mtime == mtime {
		Some(cached.template)
	} else {
		eprintln!("[template] cache invalidated for {} — will reload", model_path);
		None
	}
}

/// Persist the template, stamped with the GGUF's size+mtime for later
/// invalidation.
fn save_cached_template(model_path: &str, template: &str) {
	let path = PathBuf::from(model_path);
	let meta = match fs::metadata(&path) {
		Ok(m) => m,
		Err(_) => return,
	};
	let mtime = match meta
		.modified()
		.ok()
		.and_then(|t| t.duration_since(UNIX_EPOCH).ok())
		.map(|d| d.as_secs() as i64)
	{
		Some(m) => m,
		None => return,
	};
	let cached = CachedTemplate {
		path: model_path.to_string(),
		size: meta.len(),
		mtime,
		template: template.to_string(),
	};
	if let Some(cache_path) = cache_file_for(model_path) {
		if let Ok(json) = serde_json::to_string_pretty(&cached) {
			let _ = fs::write(cache_path, json);
		}
	}
}

/// Apply a chat template string to a `Chat` using the raw
/// `llama_chat_apply_template` — no model instance required. Mirrors the buffer
/// sizing/retry logic used by `llama_cpp_4`'s own `apply_chat_template`.
fn render_chat_from_template(chat: &Chat, tmpl: &str, _model_path: &str) -> Result<String> {
	let tmpl_c = CString::new(tmpl).map_err(|e| anyhow::anyhow!("template contains NUL: {e}"))?;

	let mut role_cs: Vec<CString> = Vec::with_capacity(chat.messages.len());
	let mut content_cs: Vec<CString> = Vec::with_capacity(chat.messages.len());
	let mut msgs: Vec<llama_chat_message> = Vec::with_capacity(chat.messages.len());
	for m in &chat.messages {
		let rc = CString::new(m.role.as_str())
			.map_err(|e| anyhow::anyhow!("role contains NUL: {e}"))?;
		let cc =
			CString::new(m.content.as_str()).map_err(|e| anyhow::anyhow!("content contains NUL: {e}"))?;
		msgs.push(llama_chat_message {
			role: rc.as_ptr(),
			content: cc.as_ptr(),
		});
		role_cs.push(rc);
		content_cs.push(cc);
	}

	let message_length = chat
		.messages
		.iter()
		.fold(0usize, |acc, c| acc + c.role.as_str().len() + c.content.len());
	let buf_size = message_length.saturating_mul(4).max(4096);

	// `llama_chat_apply_template` runs the template string through llama.cpp's
	// built-in detector and returns -1 for any template it does not recognize
	// (e.g. some GGUF-embedded templates) — it is NOT a buffer-size signal.
	let try_ptr = |tmpl_ptr: *const c_char| -> Option<String> {
		let mut size = buf_size;
		let mut attempts = 0;
		loop {
			let mut buff = vec![0u8; size];
			let res = unsafe {
				llama_chat_apply_template(
					tmpl_ptr,
					msgs.as_ptr(),
					msgs.len(),
					true,
					buff.as_mut_ptr() as *mut c_char,
					size as i32,
				)
			};
			if res < 0 {
				// Template not recognized / parse error.
				return None;
			}
			let needed = res as usize;
			if needed > size {
				// llama.cpp reported the required buffer size. Grow and retry.
				size = needed + 1;
				attempts += 1;
				if attempts >= 8 {
					return None;
				}
				continue;
			}
			let formatted = unsafe {
				CStr::from_ptr(buff.as_ptr() as *const c_char)
					.to_string_lossy()
					.into_owned()
			};
			return Some(formatted);
		}
	};

	// 1. Try the model's own embedded template first.
	if let Some(rendered) = try_ptr(tmpl_c.as_ptr()) {
		return Ok(rendered);
	}

	// 2. The embedded template did not produce usable ChatML. NOTE: do NOT
	// special-case Gemma here. This function's only caller
	// (`render_chat_preview_cached`) renders the *ChatML preview pane*, which
	// must always show canonical `<|im_start|>…<|im_end|>` regardless of the
	// selected model. The Gemma-native fallback lives in `Chat::render` (the
	// generation path); emitting it here would both mislabel the preview and
	// spam a warning on every keystroke. Just let the caller fall back to
	// `chat.render_chatml()` below.

	// 3. Otherwise fall back to the default ChatML template (NULL pointer),
	// which llama.cpp always recognizes.
	if let Some(rendered) = try_ptr(std::ptr::null()) {
		return Ok(rendered);
	}

	anyhow::bail!("failed to apply chat template");
}

/// Render a `Chat` to the exact text the model will receive, without running
/// generation. Uses the cached template when available (no model load at all);
/// otherwise loads the model once to extract + cache the template, then renders.
///
/// The cached (no-model) path calls `llama_chat_apply_template` directly. That C
/// function resolves special tokens such as `{{ bos_token }}` from the *loaded*
/// model, so for templates that reference them the no-model render yields an
/// empty string or leaves `{{ ... }}` unresolved. We detect that and fall back
/// to a real model load, which renders correctly. Templates that inline their
/// tokens (e.g. Gemma, plain ChatML) render fine without a model, keeping the
/// preview instant.
pub fn render_chat_preview(chat: &Chat, params: &LlamaParams) -> Result<String> {
	let model_path = &params.model_path;
	if let Some(rendered) = render_chat_preview_cached(chat, params) {
		return Ok(rendered);
	}

	eprintln!("[template] cache miss — loading model to extract chat template: {}", model_path);
	// Reuse the resident weights if this is the active model; otherwise load and
	// cache them so the next Send is instant.
	let model = get_or_load_model(model_path, 0)?;
	if let Ok(tmpl) = model.get_chat_template(CHAT_TEMPLATE_BUF) {
		save_cached_template(model_path, &tmpl);
		eprintln!(
			"[template] extracted + cached chat template ({} chars) from model",
			tmpl.len()
		);
	}
	chat.render(&model, model_path)
}

/// Fast, no-model ChatML render using ONLY the on-disk cached template.
///
/// Returns `None` when there is no valid cache for this GGUF, or when the
/// cached template needs a *resident* model to resolve special tokens (empty
/// output, or leftover `{{ … }}`). In both cases the caller should fall back to
/// the model-loading `render_chat_preview`. This path never loads a model and
/// never blocks beyond reading the small cache file, so it is safe to call
/// synchronously on the UI thread on every document change — which is exactly
/// what makes the ChatML pane a cheap, race-free pure render of the document.
pub fn render_chat_preview_cached(chat: &Chat, params: &LlamaParams) -> Option<String> {
	let model_path = &params.model_path;
	// Prefer the model's own template when it actually produces ChatML (e.g.
	// Qwen). For models whose template is not ChatML (e.g. Gemma) or when no
	// template is cached, fall back to deterministic canonical ChatML so the
	// ChatML pane always shows valid `<|im_start|>…<|im_end|>` regardless of
	// the selected model — this recovers the formatting that the model-template
	// path broke for non-ChatML models and when no model/template is resident.
	if let Some(tmpl) = load_cached_template(model_path) {
		if let Ok(rendered) = render_chat_from_template(chat, &tmpl, model_path) {
			if !chat.messages.is_empty()
				&& !rendered.is_empty()
				&& !rendered.contains("{{")
				&& rendered.contains("<|im_start|>")
			{
				return Some(rendered);
			}
		}
	}
	Some(chat.render_chatml())
}

pub fn count_chat_tokens(chat: &Chat, params: &LlamaParams) -> Result<usize> {
	let model = get_or_load_model(&params.model_path, 0)?;
	// Count over the same canonical ChatML text the ChatML pane shows, so the
	// Stat view stays consistent with the displayed preview.
	let prompt = chat.render_chatml();
	let tokens = model.str_to_token(&prompt, AddBos::Always)?;
	Ok(tokens.len())
}

/// Re-measure and persist token statistics at "Send" time, but only when the
/// resident model's last measurement is missing or older than
/// `STATS_MAX_AGE_SECS` AND the prompt is large enough (`STATS_MIN_PROMPT_CHARS`)
/// to yield a trustworthy ratio. This is the disciplined, per-plan gate that
/// keeps the EMA'd `[token_stats]` in the companion TOML fresh without
/// re-tokenizing on every trivial request.
///
/// Uses the **real** prompt the model will actually receive (its own chat
/// template, not canonical ChatML) so the ratio reflects true tokenization cost.
/// Never loads a model from disk; returns `false` when no model is resident.
pub fn record_stats_on_send(chat: &Chat, params: &LlamaParams) -> bool {
	let Some(model) = loaded_model() else {
		return false;
	};
	let Some(ctx) = loaded_model_ctx() else {
		return false;
	};
	let Ok(prompt) = chat.render(&model, &params.model_path) else {
		return false;
	};
	let chars = prompt.chars().count();
	if chars < STATS_MIN_PROMPT_CHARS {
		return false;
	}
	let tokens = match model.str_to_token(&prompt, AddBos::Always) {
		Ok(t) => t.len(),
		Err(_) => return false,
	};
	let now = now_secs();
	let prev = LAST_MODEL_STATS.lock().ok().and_then(|g| g.clone());
	let stale = match &prev {
		Some(p) => now.saturating_sub(p.last_update) > STATS_MAX_AGE_SECS,
		None => true,
	};
	if !stale {
		return false;
	}
	record_token_stats(
		ctx,
		tokens,
		prompt.len(),
		chars,
		&params.model_path,
		true,
	);
	true
}

/// Whether sending `chat` (rendered with the model's own template) to the
/// resolved model context would exceed `cfg_ctx` tokens. Uses the resident
/// model's tokenizer for an exact count; falls back to the EMA'd byte/char
/// ratio when the model is not resident but statistics exist. Returns `None`
/// when neither a resident model nor any token statistics are available.
pub fn chat_exceeds_context(chat: &Chat, params: &LlamaParams, cfg_ctx: u32) -> Option<bool> {
	if let Some(model) = loaded_model() {
		let prompt = chat.render(&model, &params.model_path).ok()?;
		let tokens = model.str_to_token(&prompt, AddBos::Always).ok()?;
		return Some(tokens.len() as u32 > cfg_ctx);
	}
	let stats = LAST_MODEL_STATS
		.lock()
		.ok()
		.and_then(|g| g.clone())
		.or_else(|| load_token_stats(&params.model_path))?;
	let prompt = chat.render_chatml();
	let by_bytes = (prompt.len() as f64 * stats.tokens_per_byte) as u32;
	let by_chars = (prompt.chars().count() as f64 * stats.tokens_per_char) as u32;
	let est = by_bytes.max(by_chars);
	Some(est > cfg_ctx)
}

/// Estimate the ChatML token count of `content` (wrapped as a single user turn)
/// using the already-resident model's tokenizer, and report whether it exceeds
/// the loaded model's context window.
///
/// Returns `None` when no model is currently resident (so the caller can fall
/// back to the byte-size heuristic). Never loads a model from disk.
pub fn file_exceeds_context(content: &str) -> Option<bool> {
	let model = loaded_model()?;
	let ctx = loaded_model_ctx()?;
	let model_path = loaded_model_path()?;
	let chat = Chat::new().user(content);
	let prompt = chat.render_chatml();
	let tokens = model.str_to_token(&prompt, AddBos::Always).ok()?;
	// Remember the measured tokens/byte (+char) ratio and this model's ctx so
	// the estimate stays valid after the model is unloaded (persisted to the
	// companion TOML). The single-file check uses the exact token count; the
	// caller's separate "total chat" check guards the full context budget.
	record_token_stats(
		ctx,
		tokens.len(),
		prompt.len(),
		prompt.chars().count(),
		&model_path,
		true,
	);
	Some(tokens.len() as u32 > ctx)
}
