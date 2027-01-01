//! GPU offload × context-size auto-configuration.
//!
//! Turns the user-facing `cfg` / `offload` selectors (plus `kv_cache_type` /
//! `flash_attn`) on [`LlamaParams`](crate::common::llama_wrapper::LlamaParams)
//! into a concrete `ctx_size` + `n_gpu_layers` at model-load time, and produces
//! the "auto GPU config" guidance shown when a model is selected.
//!
//! The heavy lifting uses llama.cpp's own `get_device_memory_data` dry-run
//! projection (no weight allocation) to estimate, for a given offload level, the
//! largest context that still fits in VRAM/RAM. We sweep offload levels so the
//! `max` figure keeps as much as possible on the GPU (filling VRAM, spilling
//! overflow weights to RAM) while still reaching the model's maximum context —
//! not just 100% GPU nor the minimal-GPU config. (`fit_params` alone can't do
//! this: upstream `common_params_fit_impl`
//! only ever *reduces* `n_ctx` and only moves layers to RAM as a fallback when
//! even a minimal context doesn't fit, so it never grows the context by
//! offloading weights to RAM.)
//! - `maxGPU` forces every layer onto the GPU and reports the largest context
//!   that fits there (`ctx_size = "maxGPU"`).
//! - `max` targets the model's maximum context and offloads as many layers to
//!   the GPU as still fit (filling VRAM, spilling overflow weights to RAM),
//!   reporting that offload level (`ctx_size = "max"`).
//! - `auto` pins a context and asks `fit_params` for the best offload.

use std::collections::HashMap;
use std::fs;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use serde::{Deserialize, Serialize};

use llama_cpp_4::context::params::{LlamaContextParams, LlamaFlashAttnType};
use llama_cpp_4::fit::{fit_params, get_device_memory_data, DeviceMemoryReport, FitParams};
use llama_cpp_4::model::params::LlamaModelParams;
use llama_cpp_4::quantize::GgmlType;
use llama_cpp_sys_4::GGML_LOG_LEVEL_ERROR;

use crate::common::llama_wrapper::{
	global_backend, CfgSel, KVType, LlamaParams, NamedCfg, NamedOff, OffSel,
};

/// Result of probing a model's memory feasibility for the current machine.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GpuEstimate {
	/// Largest context with 100% of layers offloaded to the GPU (`ctx_size = "maxGPU"`).
	/// `None` when even the raw weights don't fit on the GPU.
	pub max_gpu_ctx: Option<u32>,
	/// Largest context reachable by allowing partial offload (`ctx_size = "max"`),
	/// across VRAM + RAM.
	pub max_combined_ctx: Option<u32>,
	/// The offload level (`n_gpu_layers`) that achieves `max_combined_ctx`.
	pub combined_offload: Option<u32>,
	/// The model's training context length (`n_ctx_train`) — the practical
	/// ceiling for any reported context size.
	pub model_max_ctx: Option<u32>,
	/// VRAM / RAM bytes used by the `max_gpu_ctx` config (all layers on GPU).
	pub max_gpu_vram: Option<u64>,
	pub max_gpu_ram: Option<u64>,
	/// VRAM / RAM bytes used by the `max_combined_ctx` config (partial offload).
	pub combined_vram: Option<u64>,
	pub combined_ram: Option<u64>,
}

static EST_CACHE: LazyLock<Mutex<HashMap<String, GpuEstimate>>> =
	LazyLock::new(|| Mutex::new(HashMap::new()));
static NGL_CACHE: LazyLock<Mutex<HashMap<(String, u32), u32>>> =
	LazyLock::new(|| Mutex::new(HashMap::new()));

/// On-disk cache of `GpuEstimate` results, keyed by model path plus a
/// (size, mtime) fingerprint so a re-quantized model with the same filename is
/// re-probed. This turns the first (slow) model probe into a TOML read on every
/// later run: `get_device_memory_data` re-reads the GGUF metadata and rebuilds a
/// compute graph *per offload level*, which is what makes the probe expensive.
const EST_CACHE_FILE: &str = "gpu_estimates.toml";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedEstimate {
	path: String,
	size: u64,
	mtime: i64,
	est: GpuEstimate,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct EstimateCache {
	models: Vec<CachedEstimate>,
}

fn estimate_cache_path() -> Option<PathBuf> {
	let exe = std::env::current_exe().ok()?;
	exe.parent().map(|p| p.join(EST_CACHE_FILE))
}

/// (file size in bytes, mtime as unix seconds) — stable per model content, so a
/// re-quantized model with the same name invalidates the cached estimate.
fn model_fingerprint(path: &str) -> Option<(u64, i64)> {
	let meta = fs::metadata(path).ok()?;
	let mtime = meta
		.modified()
		.ok()?
		.duration_since(std::time::UNIX_EPOCH)
		.ok()?
		.as_secs() as i64;
	Some((meta.len(), mtime))
}

fn load_estimate_cache() -> Vec<CachedEstimate> {
	let Some(p) = estimate_cache_path() else {
		return Vec::new();
	};
	let Ok(text) = fs::read_to_string(&p) else {
		return Vec::new();
	};
	toml::from_str::<EstimateCache>(&text).map(|c| c.models).unwrap_or_default()
}

fn save_estimate_cache(entries: &[CachedEstimate]) {
	let Some(p) = estimate_cache_path() else {
		return;
	};
	let wrapped = EstimateCache {
		models: entries.to_vec(),
	};
	if let Ok(s) = toml::to_string(&wrapped) {
		let _ = fs::write(&p, s);
	}
}

/// Run `fit_params` with the given starting model params and (optional) context
/// size, returning `(n_ctx, n_gpu_layers)`. `None` on any error (e.g. OOM
/// projection, missing/invalid GGUF). Used for `offload = auto` (maximize
/// `n_gpu_layers` for a fixed context).
fn fit_ctx_and_layers(
	model_path: &str,
	model_params: LlamaModelParams,
	n_ctx: Option<u32>,
) -> Option<(u32, u32)> {
	let backend = global_backend().ok()?;
	let ctx_params = LlamaContextParams::default().with_n_ctx(n_ctx.and_then(NonZeroU32::new));
	let fp = FitParams::default()
		.with_model_params(model_params)
		.with_context_params(ctx_params)
		.with_log_level(GGML_LOG_LEVEL_ERROR);
	let res = fit_params(&backend, Path::new(model_path), fp).ok()?;
	let ctx = res.context_params.n_ctx().map(|c| c.get()).unwrap_or(0);
	let ngl = res.model_params.n_gpu_layers().max(0) as u32;
	Some((ctx, ngl))
}

/// Per-device free-memory reserves so a successful projection doesn't OOM at
/// load time. Mirrors the plan's `V_res`/`R_res` heuristics (and llama.cpp's own
/// ~1 GiB fit margin).
const GPU_RESERVE: i64 = 1024 * 1024 * 1024; // 1 GiB
const RAM_RESERVE: i64 = 3 * 1024 * 1024 * 1024; // 3 GiB

/// Dry-run memory projection for a concrete `(n_gpu_layers, n_ctx)` without
/// loading weights. Returns `None` on any error (missing model, bad GGUF, …).
fn project(model_path: &str, n_gpu_layers: u32, n_ctx: u32) -> Option<DeviceMemoryReport> {
	let _ = global_backend();
	let mp = LlamaModelParams::default().with_n_gpu_layers(n_gpu_layers);
	let cp = LlamaContextParams::default().with_n_ctx(NonZeroU32::new(n_ctx));
	get_device_memory_data(Path::new(model_path), &mp, &cp, GGML_LOG_LEVEL_ERROR).ok()
}

/// Does the projection fit within the per-device reserves? The last entry is the
/// host/RAM device; the rest are GPU devices.
fn fits(report: &DeviceMemoryReport) -> bool {
	let n = report.entries.len();
	for (i, e) in report.entries.iter().enumerate() {
		let reserve = if i + 1 == n { RAM_RESERVE } else { GPU_RESERVE };
		if e.free - (e.used() as i64) < reserve {
			return false;
		}
	}
	true
}

/// Pure feasibility check at a context size (loads the model once).
fn fits_at(model_path: &str, n_gpu_layers: u32, n_ctx: u32) -> bool {
	match project(model_path, n_gpu_layers, n_ctx) {
		Some(r) => fits(&r),
		None => false,
	}
}

/// Decomposition of a small-context memory projection into the context-independent
/// constant footprint and the per-token KV slope, per device (VRAM vs RAM). Cached
/// per `(model_path, n_gpu_layers)` so repeating `estimate_memory` for many context
/// sizes (e.g. while the user edits `ctx_size` live) only does arithmetic — the
/// expensive `get_device_memory_data` projection runs once per offload level.
#[allow(dead_code)]
#[derive(Clone)]
struct ProjDecomp {
	vram_const: u64,
	ram_const: u64,
	vram_slope: u64,
	ram_slope: u64,
}

/// Fixed probe context for the cached projection. Equals the `small` clamp used by
/// the old `estimate_memory` for `n_ctx >= 512`, so behavior is unchanged there.
const PROJ_PROBE_CTX: u32 = 2048;

static PROJ_CACHE: LazyLock<Mutex<HashMap<(String, u32), ProjDecomp>>> =
	LazyLock::new(|| Mutex::new(HashMap::new()));

/// Project `(model_path, n_gpu_layers)` at `PROJ_PROBE_CTX` once and cache its
/// KV-cache decomposition. The KV term is the only part of the footprint that
/// scales with context, so caching the constant + per-token slope lets us estimate
/// any context size without re-running `get_device_memory_data` on every call.
fn decompose(model_path: &str, n_gpu_layers: u32) -> Option<ProjDecomp> {
	let key = (model_path.to_string(), n_gpu_layers);
	if let Ok(cache) = PROJ_CACHE.lock() {
		if let Some(d) = cache.get(&key) {
			return Some(d.clone());
		}
	}
	let r = project(model_path, n_gpu_layers, PROJ_PROBE_CTX)?;
	let mut vram_const = 0u64;
	let mut ram_const = 0u64;
	let mut vram_slope = 0u64; // bytes per token on VRAM (KV lives here iff ngl>0)
	let mut ram_slope = 0u64; // bytes per token on RAM (KV lives here iff ngl=0)
	for (i, e) in r.entries.iter().enumerate() {
		let used = e.used() as u64;
		let ctx_bytes = e.context as u64;
		let constant = used.saturating_sub(ctx_bytes);
		let slope = if PROJ_PROBE_CTX > 0 {
			ctx_bytes / PROJ_PROBE_CTX as u64
		} else {
			0
		};
		if i + 1 == r.entries.len() {
			ram_const += constant;
			ram_slope += slope;
		} else {
			vram_const += constant;
			vram_slope += slope;
		}
	}
	let d = ProjDecomp {
		vram_const,
		ram_const,
		vram_slope,
		ram_slope,
	};
	if let Ok(mut cache) = PROJ_CACHE.lock() {
		cache.insert(key, d.clone());
	}
	Some(d)
}

/// Estimate VRAM / RAM for a (possibly large) context *without* building a large
/// compute graph. `get_device_memory_data` does `llama_init_from_model(.., n_ctx)`,
/// and some models abort llama.cpp's scheduler (`GGML_ASSERT(n_inputs <
/// GGML_SCHED_MAX_SPLIT_INPUTS)`) when the graph is built at a large `n_ctx`. So we
/// reuse the cached small-context projection and extrapolate the KV-cache term
/// linearly (the only part of the footprint that scales with context). The
/// projection itself is cached per `(model_path, n_gpu_layers)` in `PROJ_CACHE`.
fn estimate_memory(model_path: &str, n_gpu_layers: u32, n_ctx: u32) -> Option<(u64, u64)> {
	let d = decompose(model_path, n_gpu_layers)?;
	let ctx = n_ctx as u64;
	let vram = d.vram_const.saturating_add(d.vram_slope.saturating_mul(ctx));
	let ram = d.ram_const.saturating_add(d.ram_slope.saturating_mul(ctx));
	Some((vram, ram))
}

/// Format a byte count as gibibytes with two decimals, so small KV-cache
/// deltas (e.g. when editing `ctx_size` with `offload = 0`) are still visible
/// in the readout instead of rounding to the same 1-decimal value.
fn gb(bytes: u64) -> String {
	format!("{:.2}", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
}

/// Largest context that fits for a fixed offload level, using the projection's
/// (near-linear) KV-cache scaling to extrapolate from a single probe rather than
/// binary-searching over the model file. Returns `None` when even a minimal
/// context doesn't fit.
fn max_ctx_for_offload(model_path: &str, n_gpu_layers: u32) -> Option<u32> {
	const PROBE_CTX: u32 = 2048;
	const CAP: u32 = 16_000_000;

	let report = project(model_path, n_gpu_layers, PROBE_CTX)?;
	let n = report.entries.len();
	// KV cache lives on the GPU (device 0) iff any layer is offloaded; otherwise
	// it lives in host/RAM (the last entry).
	let kv_idx = if n_gpu_layers > 0 && n > 1 { 0 } else { n - 1 };
	let entry = &report.entries[kv_idx];

	if !fits(&report) {
		// Even the probe context doesn't fit — search down to the largest that does.
		let mut lo = 512u32;
		let mut hi = PROBE_CTX;
		if !fits_at(model_path, n_gpu_layers, lo) {
			return None;
		}
		let mut best = lo;
		while lo < hi {
			let mid = lo + (hi - lo) / 2;
			if fits_at(model_path, n_gpu_layers, mid) {
				best = mid;
				lo = mid + 1;
			} else {
				hi = mid;
			}
		}
		return Some(best);
	}

	// Available bytes on the KV device after reserving model + compute + margin.
	// `entry.context` is the KV-cache bytes at `PROBE_CTX`; it scales linearly
	// with context, while model/compute are constant for a fixed offload level.
	let used0 = entry.used() as i64;
	let ctx0_bytes = entry.context as i64;
	if ctx0_bytes == 0 {
		return None;
	}
	let reserve = if kv_idx + 1 == n { RAM_RESERVE } else { GPU_RESERVE };
	let avail_for_ctx = (entry.free - reserve) - (used0 - ctx0_bytes);
	if avail_for_ctx <= 0 {
		return None;
	}
	let bytes_per_tok = ctx0_bytes as f64 / PROBE_CTX as f64;
	let max_ctx = (avail_for_ctx as f64 / bytes_per_tok) as u32;
	Some(max_ctx.min(CAP))
}

/// Model hyper-parameters: layer count and training context length.
fn probe_hyperparams(model_path: &str) -> Option<(u32, u32)> {
	let r = project(model_path, 0, 512)?;
	Some((r.hyperparams.n_gpu_layers, r.hyperparams.n_ctx_train))
}

/// Cap a context estimate at the model's training context length (the practical
/// ceiling) and the absolute safety cap.
fn cap_ctx(c: Option<u32>, model_max: Option<u32>) -> Option<u32> {
	let cap = model_max.unwrap_or(16_000_000);
	c.map(|v| v.min(cap))
}

/// Probe a model's memory feasibility. This is the *expensive* part: it calls
/// `get_device_memory_data`, which re-reads the GGUF metadata and rebuilds a
/// compute graph per offload level. `probe_model` wraps this with an in-memory
/// and an on-disk (TOML) cache so repeated selects and known models are instant.
fn compute_estimate(model_path: &str) -> GpuEstimate {
	let (n_layers, model_max_ctx) = probe_hyperparams(model_path).unwrap_or((0, 0));
	let model_max = if model_max_ctx > 0 { Some(model_max_ctx) } else { None };

	// (A) maxGPU — every layer on the GPU.
	let max_gpu_ctx = if n_layers > 0 {
		cap_ctx(max_ctx_for_offload(model_path, n_layers), model_max)
	} else {
		None
	};

	// (B) max (VRAM+RAM) — target the model's maximum context and offload as
	// many layers to the GPU as still fit, filling VRAM up to its safe reserve
	// and spilling any overflow weights to RAM. This is the best-throughput
	// config: the largest context with the *most* GPU offload (the user-facing
	// "max" figure described by LM Studio / the plan), rather than the
	// smallest-GPU config that merely reaches the same context.
	let (max_combined_ctx, combined_offload) = if n_layers > 0 {
		// Largest context reachable at all: the model's training length, capped
		// by what even a fully-CPU (RAM-only) load can hold.
		let ram_max = cap_ctx(max_ctx_for_offload(model_path, 0), model_max);
		let target_ctx = match (model_max, ram_max) {
			(Some(m), Some(r)) => m.min(r),
			(Some(m), None) => m,
			(None, Some(r)) => r,
			(None, None) => 0,
		};
		if target_ctx == 0 {
			(None, None)
		} else {
			// Largest offload level whose own max context still covers the target:
			// that's the most layers we can keep on the GPU while still fitting the
			// model-max context (KV cache stays on VRAM, weights overflow to RAM).
			// `max_ctx_for_offload` is non-increasing in `ngl` (more layers on the
			// GPU leave less VRAM for the KV cache), so binary-search the boundary
			// instead of probing every layer — ~log2(n_layers) projections rather
			// than n_layers+1. Each projection re-reads the GGUF and rebuilds a
			// graph, so this is the main speed win on a cold probe.
			let mut best_ngl = 0u32;
			let (mut lo, mut hi) = (0u32, n_layers);
			while lo <= hi {
				let mid = lo + (hi - lo) / 2;
				let c = cap_ctx(max_ctx_for_offload(model_path, mid), model_max).unwrap_or(0);
				if c >= target_ctx {
					best_ngl = mid;
					lo = mid + 1;
				} else if mid == 0 {
					break;
				} else {
					hi = mid - 1;
				}
			}
			(Some(target_ctx), Some(best_ngl))
		}
	} else {
		(None, None)
	};

	// Memory footprint of each reported config (for the on-screen estimates).
	// Use `estimate_memory` (small-context projection + linear KV extrapolation)
	// so we never build a large context graph, which aborts some models.
	let (max_gpu_vram, max_gpu_ram) = match (n_layers, max_gpu_ctx) {
		(n, Some(c)) if n > 0 => estimate_memory(model_path, n, c).unwrap_or((0, 0)),
		_ => (0, 0),
	};
	let (combined_vram, combined_ram) = match (combined_offload, max_combined_ctx) {
		(Some(l), Some(c)) => estimate_memory(model_path, l, c).unwrap_or((0, 0)),
		_ => (0, 0),
	};

	let est = GpuEstimate {
		max_gpu_ctx,
		max_combined_ctx,
		combined_offload,
		model_max_ctx: model_max,
		max_gpu_vram: Some(max_gpu_vram),
		max_gpu_ram: Some(max_gpu_ram),
		combined_vram: Some(combined_vram),
		combined_ram: Some(combined_ram),
	};
	est
}

/// Public entry point: returns the cached (in-memory or on-disk TOML) estimate
/// for `model_path`, computing and persisting it only on a cache miss.
pub fn probe_model(model_path: &str) -> GpuEstimate {
	// 1. in-memory per-process cache (cheapest).
	if let Ok(cache) = EST_CACHE.lock() {
		if let Some(e) = cache.get(model_path) {
			return e.clone();
		}
	}
	// 2. on-disk TOML cache, keyed by path + size/mtime fingerprint. Skips the
	//    whole probe for models seen in any previous run.
	if let Some(fp) = model_fingerprint(model_path) {
		for entry in load_estimate_cache() {
			if entry.path == model_path && entry.size == fp.0 && entry.mtime == fp.1 {
				if let Ok(mut cache) = EST_CACHE.lock() {
					cache.insert(model_path.to_string(), entry.est.clone());
				}
				return entry.est;
			}
		}
	}
	// 3. compute (slow): re-reads the GGUF and builds graphs per offload level.
	let est = compute_estimate(model_path);
	if let Ok(mut cache) = EST_CACHE.lock() {
		cache.insert(model_path.to_string(), est.clone());
	}
	// 4. persist a usable result so the next run is instant.
	if est.model_max_ctx.is_some() || est.max_combined_ctx.is_some() {
		if let Some(fp) = model_fingerprint(model_path) {
			let mut entries = load_estimate_cache();
			entries.retain(|e| e.path != model_path);
			entries.push(CachedEstimate {
				path: model_path.to_string(),
				size: fp.0,
				mtime: fp.1,
				est: est.clone(),
			});
			save_estimate_cache(&entries);
		}
	}
	est
}

/// Best `n_gpu_layers` for a fixed context size (`offload = auto`).
pub fn fit_offload_for_ctx(model_path: &str, ctx: u32) -> Option<u32> {
	let key = (model_path.to_string(), ctx);
	if let Ok(cache) = NGL_CACHE.lock() {
		if let Some(n) = cache.get(&key) {
			return Some(*n);
		}
	}
	let ngl = fit_ctx_and_layers(model_path, LlamaModelParams::default(), Some(ctx))
		.map(|(_, l)| l);
	if let (Some(n), Ok(mut cache)) = (ngl, NGL_CACHE.lock()) {
		cache.insert(key, n);
	}
	ngl
}

/// Resolve the concrete `ctx_size` from the `ctx_size` selector. A plain number
/// is used as-is; `maxGPU` = largest context that fits with 100% offload,
/// `max` = largest context reachable via partial offload. Falls back to 2048
/// when the probe cannot compute the named size.
pub fn resolve_ctx(params: &LlamaParams, est: &GpuEstimate) -> u32 {
	const FALLBACK: u32 = 2048;
	match &params.ctx_size {
		CfgSel::Number(c) => *c,
		CfgSel::Named(NamedCfg::MaxGPU) => est.max_gpu_ctx.unwrap_or(FALLBACK),
		CfgSel::Named(NamedCfg::Max) => est.max_combined_ctx.unwrap_or(FALLBACK),
	}
}

/// Resolve the concrete `n_gpu_layers` from the selectors, honoring the
/// plan's precedence: `ctx_size = maxGPU` forces 100% offload, and
/// `ctx_size = max` ignores any manual offload (it uses the level that
/// achieves the combined-max context).
pub fn resolve_ngl(params: &LlamaParams, ctx: u32, est: &GpuEstimate) -> u32 {
	match &params.ctx_size {
		CfgSel::Named(NamedCfg::MaxGPU) => return 999, // 100% offload
		CfgSel::Named(NamedCfg::Max) => return est.combined_offload.unwrap_or(999),
		_ => {}
	}
	match &params.offload {
		Some(OffSel::Number(n)) => *n,
		// `max` = all layers; 999 is capped by llama.cpp to the real layer count.
		Some(OffSel::Named(NamedOff::Max)) => 999,
		Some(OffSel::Named(NamedOff::Auto)) => {
			fit_offload_for_ctx(&params.model_path, ctx).unwrap_or(999)
		}
		// No selector → legacy CPU-only behavior.
		None => 0,
	}
}

/// Build the `LlamaContextParams` for a resolved context size, applying the
/// KV-cache element type and flash-attention selection. `ctx` is the concrete
/// (already-resolved) context size; `ctx_size` is a selector resolved earlier.
pub fn build_ctx_params(params: &LlamaParams, ctx: u32) -> LlamaContextParams {
	let mut cp = LlamaContextParams::default().with_n_ctx(NonZeroU32::new(ctx));
	if let Some(kv) = params.kv_cache_type {
		let g = kv_type_to_ggml(kv);
		cp = cp.with_cache_type_k(g).with_cache_type_v(g);
	}
	if let Some(fa) = params.flash_attn {
		cp = cp.with_flash_attn_type(flash_attn_type(fa));
	}
	cp
}

fn kv_type_to_ggml(kv: KVType) -> GgmlType {
	match kv {
		KVType::F16 => GgmlType::F16,
		KVType::Q8_0 => GgmlType::Q8_0,
		KVType::Q4_0 => GgmlType::Q4_0,
	}
}

fn flash_attn_type(on: bool) -> LlamaFlashAttnType {
	if on {
		LlamaFlashAttnType::Enabled
	} else {
		LlamaFlashAttnType::Disabled
	}
}

/// Render the editable params block, grouped into load-time parameters (which
/// require a model reload — `model_path`, `offload`, `kv_cache_type`,
/// `flash_attn`, `seed`) and runtime parameters (which take effect on the next
/// send without reloading — `ctx_size`, `n_predict`, the samplers,
/// `lock_params`). A comment line separates the two groups. The output
/// round-trips back into `LlamaParams`: the separator and the inline hints
/// added later are all comments that TOML ignores on re-read.
pub fn render_params_body(params: &LlamaParams) -> String {
	let raw = toml::to_string(params).unwrap_or_default();
	let mut tbl: toml::Table = toml::from_str(&raw).unwrap_or_default();

	// `offload` is `Option<OffSel>` and skipped when `None` (CPU-only). Always
	// surface it in the editor so it stays editable; a missing value maps to
	// `0` layers, identical to `None` in `resolve_ngl`. Inject it into the
	// source table first so it keeps its LOAD_KEYS ordering (after `model_path`).
	if !tbl.contains_key("offload") {
		tbl.insert("offload".to_string(), toml::Value::Integer(0));
	}

	const LOAD_KEYS: &[&str] = &[
		"model_path", "offload", "system_prompt", "kv_cache_type", "flash_attn", "seed",
	];
	const RUNTIME_KEYS: &[&str] = &[
		"ctx_size", "n_predict", "temp", "top_k", "top_p", "repeat_penalty", "lock_params",
	];

	// `offload` is `Option<OffSel>` and skipped when `None` (CPU-only). Always
	// surface it in the editor so it stays editable; a missing value maps to
	// `0` layers, identical to `None` in `resolve_ngl`. Inject it into the
	// source table first so it keeps its LOAD_KEYS ordering (after `model_path`).
	if !tbl.contains_key("offload") {
		tbl.insert("offload".to_string(), toml::Value::Integer(0));
	}

	let mut load = toml::Table::new();
	for k in LOAD_KEYS {
		if let Some(v) = tbl.get(*k) {
			load.insert((*k).to_string(), v.clone());
		}
	}
	let mut runtime = toml::Table::new();
	for k in RUNTIME_KEYS {
		if let Some(v) = tbl.get(*k) {
			runtime.insert((*k).to_string(), v.clone());
		}
	}

	let load_s = toml::to_string(&load).unwrap_or_default();
	let runtime_s = toml::to_string(&runtime).unwrap_or_default();
	format!("{}\n# {}\n{}", load_s.trim_end(), PARAM_SEPARATOR, runtime_s.trim_end())
}

/// Comment line separating load-time from runtime parameters in the editor.
const PARAM_SEPARATOR: &str =
	"────────────────────────────────────────────────────────────────────";

/// VRAM / RAM bytes the *currently selected* config (resolved offload + context)
/// would occupy. `None` on any projection error.
pub fn current_memory(model_path: &str, ngl: u32, ctx: u32) -> Option<(u64, u64)> {
	estimate_memory(model_path, ngl, ctx)
}

/// Human-readable live summary of the *currently selected* load config: the
/// resolved context size, offload level, and the VRAM/RAM it would occupy. Used
/// by the params block's live readout so the user sees computed values update as
/// they edit `ctx_size` / `offload` (without rewriting the editable text). The
/// underlying projection is cached, so this is cheap to call on every render.
pub fn describe_current(params: &LlamaParams) -> String {
	let est = probe_model(&params.model_path);
	let ctx = resolve_ctx(params, &est);
	let ngl = resolve_ngl(params, ctx, &est);
	let (vram, ram) = current_memory(&params.model_path, ngl, ctx).unwrap_or((0, 0));
	format!(
		"ctx = {} · ngl = {} → VRAM {} GB · RAM {} GB",
		ctx,
		ngl,
		gb(vram),
		gb(ram)
	)
}

/// Render the compact auto-GPU guidance lines shown at the top of the params
/// editor: the largest context that fits with 100% offload, the largest context
/// reachable via partial offload (VRAM+RAM), and the model's training context
/// ceiling. Purely informational — the leading `#` comments are ignored by TOML
/// on re-read, so the block still round-trips cleanly into [`LlamaParams`].
pub fn build_advice_lines(est: &GpuEstimate) -> String {
	let mut s = String::new();
	match est.max_gpu_ctx {
		Some(c) => {
			let vram = est.max_gpu_vram.unwrap_or(0);
			s.push_str(&format!(
				"#   maxGPU ctx (100% offload, ngl=max): {} ~ VRAM {} GB\n",
				c,
				gb(vram)
			));
		}
		None => s.push_str("#   maxGPU: NOT possible (weights don't fit on GPU)\n"),
	}
	match (est.max_combined_ctx, est.combined_offload) {
		(Some(c), Some(l)) => {
			let vram = est.combined_vram.unwrap_or(0);
			let ram = est.combined_ram.unwrap_or(0);
			let total = vram + ram;
			s.push_str(&format!(
				"#   max ctx (VRAM+RAM, offload ngl={}): {} ~ VRAM+RAM {} GB\n",
				l,
				c,
				gb(total)
			));
		}
		_ => s.push_str("#   max (combined VRAM+RAM): not computable\n"),
	}
	if let Some(m) = est.model_max_ctx {
		s.push_str(&format!("#   model max ctx: {}\n", m));
	}
	s
}
