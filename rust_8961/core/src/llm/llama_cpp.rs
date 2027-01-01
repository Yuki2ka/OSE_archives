//! llama.cpp provider behind the optional `llama-cpp` feature.
//!
//! This is a lean port of the working `rust_LM_chat` FFI flow: a process-global
//! llama backend, one cached model, model chat-template rendering through raw
//! `llama_chat_apply_template`, and a sampler chain that streams tokens through
//! a callback.

use super::{LlmConfig, LlmError, LlmProvider, LlmRequest, LlmResponse, LlmUsage, LogitEntry, MAX_LOGITS};
use llama_cpp_4::{
	AddBos, LlamaBackend, LlamaBatch, LlamaModel, LlamaModelParams, LlamaSampler, LlamaToken, Special,
};
use llama_cpp_4::context::params::LlamaContextParams;
use llama_cpp_sys_4::{llama_chat_apply_template, llama_chat_message};
use std::ffi::CString;
use std::num::NonZeroU32;
use std::os::raw::{c_char, c_int, c_void};
use std::sync::{Arc, Mutex, OnceLock};

const CHAT_TEMPLATE_BUF: usize = 65_536;
const STOP_MARKERS: &[&str] = &["<end_of_turn>", "<|im_end|>"];

pub struct LlamaCppProvider {
	config: LlmConfig,
}

impl LlamaCppProvider {
	pub fn new(config: LlmConfig) -> Self {
		Self { config }
	}
}

impl LlmProvider for LlamaCppProvider {
	fn name(&self) -> &str {
		"llama.cpp"
	}

	fn complete(
		&mut self,
		request: &LlmRequest,
		on_token: &mut dyn FnMut(&str),
	) -> Result<LlmResponse, LlmError> {
		run_llama_cpp(request, &self.config, on_token)
	}
}

type LlamaLogCallback = Option<unsafe extern "C" fn(level: c_int, text: *const c_char, user_data: *mut c_void)>;

extern "C" {
	fn llama_log_set(callback: LlamaLogCallback, user_data: *mut c_void);
}

unsafe extern "C" fn log_callback(level: c_int, text: *const c_char, _user_data: *mut c_void) {
	let verbose = std::env::var("LLAMA_VERBOSE")
		.map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes"))
		.unwrap_or(false);
	// llama.cpp levels: 0=none 1=debug 2=info 3=warn 4=error 5=cont.
	if verbose || level >= 3 {
		if !text.is_null() {
			let s = std::ffi::CStr::from_ptr(text);
			eprint!("{}", s.to_string_lossy());
		}
	}
}

fn configure_logging() {
	unsafe {
		llama_log_set(Some(log_callback), std::ptr::null_mut());
	}
}

fn global_backend() -> Result<&'static LlamaBackend, LlmError> {
	static BACKEND: OnceLock<Result<LlamaBackend, String>> = OnceLock::new();
	match BACKEND.get_or_init(|| {
		configure_logging();
		LlamaBackend::init().map_err(|e| e.to_string())
	}) {
		Ok(backend) => Ok(backend),
		Err(err) => Err(LlmError::new(format!("failed to initialize llama backend: {err}"))),
	}
}

struct CachedModel {
	path: String,
	n_gpu_layers: u32,
	model: Arc<LlamaModel>,
}

static MODEL_CACHE: Mutex<Option<CachedModel>> = Mutex::new(None);

/// Path of the model currently resident in the weight cache (VRAM/RAM), if
/// any. Used by the explorer to paint the model row green ("loaded").
pub fn loaded_model_path() -> Option<String> {
	MODEL_CACHE
		.lock()
		.ok()
		.and_then(|guard| guard.as_ref().map(|c| c.path.clone()))
}

/// Drop the cached model, freeing its VRAM/RAM. Any generation still in
/// flight holds its own `Arc` clone, so memory is reclaimed only once it
/// finishes. Wired to the explorer row click when the row is green.
pub fn unload_model() {
	if let Ok(mut guard) = MODEL_CACHE.lock() {
		if guard.take().is_some() {
			eprintln!("[llama] unloaded model");
		}
	}
}

/// Eagerly load `config.model_path` into the weight cache (does not run a
/// generation). Used by the explorer so clicking a model row shows
/// "loading... → green" instead of loading lazily on first Send.
pub fn load_model(config: &LlmConfig) -> Result<Arc<LlamaModel>, LlmError> {
	get_or_load_model(config)
}

fn get_or_load_model(config: &LlmConfig) -> Result<Arc<LlamaModel>, LlmError> {
	if config.model_path.trim().is_empty() {
		return Err(LlmError::new(
			"LLAMA_MODEL_PATH/model path is empty; choose a .gguf model before sending",
		));
	}
	let backend = global_backend()?;
	let mut guard = MODEL_CACHE
		.lock()
		.map_err(|_| LlmError::new("llama model cache mutex poisoned"))?;

	if let Some(cached) = guard.as_ref() {
		if cached.path == config.model_path && cached.n_gpu_layers == config.n_gpu_layers {
			return Ok(cached.model.clone());
		}
	}

	*guard = None;
	let params = LlamaModelParams::default().with_n_gpu_layers(config.n_gpu_layers);
	let model = Arc::new(
		LlamaModel::load_from_file(backend, &config.model_path, &params)
			.map_err(|e| LlmError::new(format!("failed to load model '{}': {e}", config.model_path)))?,
	);
	*guard = Some(CachedModel {
		path: config.model_path.clone(),
		n_gpu_layers: config.n_gpu_layers,
		model: model.clone(),
	});
	Ok(model)
}

fn run_llama_cpp(
	request: &LlmRequest,
	config: &LlmConfig,
	on_token: &mut dyn FnMut(&str),
) -> Result<LlmResponse, LlmError> {
	configure_logging();
	let backend = global_backend()?;
	let model = get_or_load_model(config)?;

	let ctx_size = config.ctx_size.max(128) as u32;
	let ctx_params = LlamaContextParams::default().with_n_ctx(NonZeroU32::new(ctx_size));
	let mut ctx = model
		.new_context(backend, ctx_params)
		.map_err(|e| LlmError::new(format!("failed to create llama context: {e}")))?;

	let prompt = render_prompt(&model, &config.model_path, request)?;
	let tokens = model
		.str_to_token(&prompt, AddBos::Always)
		.map_err(|e| LlmError::new(format!("failed to tokenize prompt: {e}")))?;
	let n_tokens = tokens.len();
	if n_tokens == 0 {
		return Ok(LlmResponse::default());
	}
	let n_ctx = ctx.n_ctx() as usize;
	if n_tokens >= n_ctx {
		return Err(LlmError::new(format!(
			"prompt has {n_tokens} tokens but context is {n_ctx}; increase LLAMA_CTX_SIZE or remove history"
		)));
	}
	let n_predict = if config.n_predict == 0 {
		(n_ctx - n_tokens).max(1)
	} else {
		config.n_predict.min(n_ctx.saturating_sub(n_tokens).max(1))
	};

	let mut batch = LlamaBatch::new(ctx_size as usize, 1);
	for (i, token) in tokens.iter().enumerate() {
		batch
			.add(*token, i as i32, &[0], i == n_tokens - 1)
			.map_err(|e| LlmError::new(format!("failed to add prompt token to batch: {e}")))?;
	}
	ctx.decode(&mut batch)
		.map_err(|e| LlmError::new(format!("prompt decode failed: {e}")))?;

	let seed = config.seed.unwrap_or_else(|| {
		std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.map(|d| d.as_secs() as u32)
			.unwrap_or(0)
	});
	let mut sampler = LlamaSampler::chain_simple([
		LlamaSampler::penalties_simple(-1, config.repeat_penalty),
		LlamaSampler::top_k(config.top_k),
		LlamaSampler::top_p(config.top_p, 1),
		LlamaSampler::temp(config.temperature),
		LlamaSampler::dist(seed),
	]);

	let mut output = String::new();
	let mut generated_tokens = 0usize;
	let mut stop_buffer = String::new();
	let mut n_cur = n_tokens as i32;
	let mut sample_idx = (n_tokens - 1) as i32;

	for _ in 0..n_predict {
		let token = sampler.sample(&ctx, sample_idx);
		sampler.accept(token);
		if model.is_eog_token(token) {
			break;
		}
		generated_tokens += 1;

		let piece = model
			.token_to_str(token, Special::Plaintext)
			.map_err(|e| LlmError::new(format!("failed to detokenize token: {e}")))?;
		stop_buffer.push_str(&piece);

		if let Some((marker_pos, _marker)) = first_stop_marker(&stop_buffer) {
			let keep = stop_buffer[..marker_pos].to_string();
			if !keep.is_empty() {
				output.push_str(&keep);
				on_token(&keep);
			}
			break;
		}

		let safe = stop_marker_safe_flush(&stop_buffer);
		if safe > 0 {
			let send = stop_buffer[..safe].to_string();
			output.push_str(&send);
			on_token(&send);
			stop_buffer.drain(..safe);
		}

		batch.clear();
		batch
			.add(token, n_cur, &[0], true)
			.map_err(|e| LlmError::new(format!("failed to add generated token to batch: {e}")))?;
		ctx.decode(&mut batch)
			.map_err(|e| LlmError::new(format!("decode failed: {e}")))?;
		n_cur += 1;
		sample_idx = 0;
	}

	if !stop_buffer.is_empty() && first_stop_marker(&stop_buffer).is_none() {
		output.push_str(&stop_buffer);
		on_token(&stop_buffer);
	}

	Ok(LlmResponse {
		content: output,
		usage: Some(LlmUsage {
			prompt_tokens: Some(n_tokens),
			completion_tokens: Some(generated_tokens),
			total_tokens: Some(n_tokens + generated_tokens),
			source: "exact".to_string(),
		}),
	})
}

/// Find the top-k (token_id, logit) pairs from a raw logits slice.
/// Returns exactly `k` entries sorted by descending logit value.
/// Uses a linear scan with a fixed-size buffer — no heap allocation.
fn top_k_from_logits(logits: &[f32], k: usize) -> [(usize, f32); MAX_LOGITS] {
	let mut top = [(0usize, f32::NEG_INFINITY); MAX_LOGITS];
	for (idx, &val) in logits.iter().enumerate() {
		// Find the minimum entry in our top-k buffer
		let mut min_pos = 0usize;
		for i in 1..k {
			if top[i].1 < top[min_pos].1 {
				min_pos = i;
			}
		}
		if val > top[min_pos].1 {
			top[min_pos] = (idx, val);
		}
	}
	// Sort descending by logit value
	top[..k].sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
	top
}

/// Convert raw (token_id, logit) pairs into `LogitEntry` with softmax
/// probabilities.  Uses the log-sum-exp trick for numerical stability.
fn logits_to_entries(
	top: &[(usize, f32); MAX_LOGITS],
	k: usize,
	model: &LlamaModel,
) -> [LogitEntry; MAX_LOGITS] {
	let mut entries: [LogitEntry; MAX_LOGITS] = Default::default();
	if k == 0 { return entries; }
	// Find max logit for numerical stability
	let max_logit = top[..k].iter().map(|(_, l)| *l).fold(f32::NEG_INFINITY, f32::max);
	let mut sum_exp = 0.0f32;
	for i in 0..k {
		let e = (top[i].1 - max_logit).exp();
		sum_exp += e;
	}
	let inv_sum = if sum_exp > 0.0 { 1.0 / sum_exp } else { 0.0 };
	for i in 0..k {
		let prob = (top[i].1 - max_logit).exp() * inv_sum;
		let token_str = model
			.token_to_str(llama_cpp_4::LlamaToken::new(top[i].0 as i32), Special::Plaintext)
			.unwrap_or_default();
		entries[i] = LogitEntry {
			token: token_str,
			logprob: top[i].1,
			prob,
		};
	}
	entries
}

/// Like [`run_llama_cpp`] but also extracts the top-k logits for each
/// generated token and forwards them through `on_logit`.
pub fn run_llama_cpp_with_logprobs(
	request: &LlmRequest,
	config: &LlmConfig,
	on_token: &mut dyn FnMut(&str),
	on_logit: &mut dyn FnMut(&str, &[LogitEntry]),
) -> Result<LlmResponse, LlmError> {
	configure_logging();
	let backend = global_backend()?;
	let model = get_or_load_model(config)?;

	let ctx_size = config.ctx_size.max(128) as u32;
	let ctx_params = LlamaContextParams::default().with_n_ctx(NonZeroU32::new(ctx_size));
	let mut ctx = model
		.new_context(backend, ctx_params)
		.map_err(|e| LlmError::new(format!("failed to create llama context: {e}")))?;

	let prompt = render_prompt(&model, &config.model_path, request)?;
	let tokens = model
		.str_to_token(&prompt, AddBos::Always)
		.map_err(|e| LlmError::new(format!("failed to tokenize prompt: {e}")))?;
	let n_tokens = tokens.len();
	if n_tokens == 0 {
		return Ok(LlmResponse::default());
	}
	let n_ctx = ctx.n_ctx() as usize;
	if n_tokens >= n_ctx {
		return Err(LlmError::new(format!(
			"prompt has {n_tokens} tokens but context is {n_ctx}; increase LLAMA_CTX_SIZE or remove history"
		)));
	}
	let n_predict = if config.n_predict == 0 {
		(n_ctx - n_tokens).max(1)
	} else {
		config.n_predict.min(n_ctx.saturating_sub(n_tokens).max(1))
	};

	let mut batch = LlamaBatch::new(ctx_size as usize, 1);
	for (i, token) in tokens.iter().enumerate() {
		batch
			.add(*token, i as i32, &[0], i == n_tokens - 1)
			.map_err(|e| LlmError::new(format!("failed to add prompt token to batch: {e}")))?;
	}
	ctx.decode(&mut batch)
		.map_err(|e| LlmError::new(format!("prompt decode failed: {e}")))?;

	let seed = config.seed.unwrap_or_else(|| {
		std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.map(|d| d.as_secs() as u32)
			.unwrap_or(0)
	});
	let mut sampler = LlamaSampler::chain_simple([
		LlamaSampler::penalties_simple(-1, config.repeat_penalty),
		LlamaSampler::top_k(config.top_k),
		LlamaSampler::top_p(config.top_p, 1),
		LlamaSampler::temp(config.temperature),
		LlamaSampler::dist(seed),
	]);

	let n_vocab = model.n_vocab() as usize;
	let k = MAX_LOGITS.min(n_vocab);
	let mut output = String::new();
	let mut generated_tokens = 0usize;
	let mut stop_buffer = String::new();
	let mut n_cur = n_tokens as i32;
	let mut sample_idx = (n_tokens - 1) as i32;

	eprintln!("[logit-ffi] n_vocab={} top_k_extract={} starting generation", n_vocab, k);

	for _ in 0..n_predict {
		// ---- Extract top-k logits BEFORE sampling ----
		let logits_raw = ctx.get_logits();
		let top = top_k_from_logits(logits_raw, k);
		let entries = logits_to_entries(&top, k, &model);

		let token = sampler.sample(&ctx, sample_idx);
		sampler.accept(token);
		if model.is_eog_token(token) {
			break;
		}
		generated_tokens += 1;

		let piece = model
			.token_to_str(token, Special::Plaintext)
			.map_err(|e| LlmError::new(format!("failed to detokenize token: {e}")))?;

		// ---- Fire the logit callback with the top-k for this token ----
		let valid_k = k.min(entries.len());
		// Find which index in `top` matches the sampled token
		let sampled_id = token.0 as usize;
		let mut selected_idx = 0u8;
		for i in 0..valid_k {
			if top[i].0 == sampled_id {
				selected_idx = i as u8;
				break;
			}
		}
		// Reorder: put the selected token at index 0 for the UI
		let mut reordered = entries.clone();
		if selected_idx != 0 && (selected_idx as usize) < valid_k {
			reordered.swap(0, selected_idx as usize);
			// Fix the "selected" field — we'll mark index 0 as selected
		}
		on_logit(&piece, &reordered[..valid_k]);

		if generated_tokens <= 3 {
			eprintln!("[logit-ffi] token#{generated_tokens} {:?} prob={:.3} top={:?}({:.3})",
				piece, reordered[0].prob, reordered[0].token, reordered[0].prob);
		}

		// ---- Stop marker handling ----
		stop_buffer.push_str(&piece);
		if let Some((marker_pos, _marker)) = first_stop_marker(&stop_buffer) {
			let keep = stop_buffer[..marker_pos].to_string();
			if !keep.is_empty() {
				output.push_str(&keep);
				on_token(&keep);
			}
			break;
		}
		let safe = stop_marker_safe_flush(&stop_buffer);
		if safe > 0 {
			let send = stop_buffer[..safe].to_string();
			output.push_str(&send);
			on_token(&send);
			stop_buffer.drain(..safe);
		}

		// ---- Prepare next decode ----
		batch.clear();
		batch
			.add(token, n_cur, &[0], true)
			.map_err(|e| LlmError::new(format!("failed to add generated token to batch: {e}")))?;
		ctx.decode(&mut batch)
			.map_err(|e| LlmError::new(format!("decode failed: {e}")))?;
		n_cur += 1;
		sample_idx = 0;
	}

	if !stop_buffer.is_empty() && first_stop_marker(&stop_buffer).is_none() {
		output.push_str(&stop_buffer);
		on_token(&stop_buffer);
	}

	eprintln!("[logit-ffi] done: {} tokens generated, {} chars output", generated_tokens, output.len());

	Ok(LlmResponse {
		content: output,
		usage: Some(LlmUsage {
			prompt_tokens: Some(n_tokens),
			completion_tokens: Some(generated_tokens),
			total_tokens: Some(n_tokens + generated_tokens),
			source: "exact".to_string(),
		}),
	})
}

fn render_prompt(
	model: &LlamaModel,
	model_path: &str,
	request: &LlmRequest,
) -> Result<String, LlmError> {
	if let Ok(template) = model.get_chat_template(CHAT_TEMPLATE_BUF) {
		if let Some(rendered) = apply_chat_template_raw(request, &template, true) {
			return Ok(rendered);
		}
	}

	let lower = model_path.to_ascii_lowercase();
	if lower.contains("gemma") {
		return Ok(render_gemma_native(request));
	}
	if let Some(rendered) = apply_chat_template_raw(request, "", true) {
		return Ok(rendered);
	}
	Ok(render_chatml(request, true))
}

fn render_chatml(request: &LlmRequest, add_generation_prompt: bool) -> String {
	let mut out = String::new();
	for message in &request.messages {
		out.push_str("<|im_start|>");
		out.push_str(message.role.as_str());
		out.push('\n');
		out.push_str(&message.content);
		if !message.content.ends_with('\n') {
			out.push('\n');
		}
		out.push_str("<|im_end|>\n");
	}
	if add_generation_prompt {
		out.push_str("<|im_start|>assistant\n");
	}
	out
}

fn render_gemma_native(request: &LlmRequest) -> String {
	let mut out = String::new();
	let mut pending_system: Option<String> = None;
	for message in &request.messages {
		match message.role.as_str() {
			"system" => {
				pending_system = Some(match pending_system.take() {
					Some(prev) => format!("{prev}\n\n{}", message.content),
					None => message.content.clone(),
				});
			}
			"assistant" => {
				out.push_str("<start_of_turn>model\n");
				out.push_str(message.content.trim_end());
				out.push_str("<end_of_turn>\n");
			}
			_ => {
				let content = match pending_system.take() {
					Some(sys) => format!("{sys}\n\n{}", message.content),
					None => message.content.clone(),
				};
				out.push_str("<start_of_turn>user\n");
				out.push_str(content.trim_end());
				out.push_str("<end_of_turn>\n");
			}
		}
	}
	if let Some(sys) = pending_system.take() {
		out.push_str("<start_of_turn>user\n");
		out.push_str(sys.trim_end());
		out.push_str("<end_of_turn>\n");
	}
	out.push_str("<start_of_turn>model\n");
	out
}

fn apply_chat_template_raw(
	request: &LlmRequest,
	template: &str,
	add_generation_prompt: bool,
) -> Option<String> {
	let template_c = CString::new(template).ok()?;
	let mut role_storage = Vec::with_capacity(request.messages.len());
	let mut content_storage = Vec::with_capacity(request.messages.len());
	let mut raw = Vec::with_capacity(request.messages.len());
	for message in &request.messages {
		let role = CString::new(message.role.as_str()).ok()?;
		let content = CString::new(message.content.as_str()).ok()?;
		raw.push(llama_chat_message {
			role: role.as_ptr(),
			content: content.as_ptr(),
		});
		role_storage.push(role);
		content_storage.push(content);
	}

	let message_len = request
		.messages
		.iter()
		.map(|m| m.role.as_str().len() + m.content.len())
		.sum::<usize>();
	let mut size = message_len.saturating_mul(4).max(4096);
	for _ in 0..8 {
		let mut buffer = vec![0u8; size];
		let result = unsafe {
			llama_chat_apply_template(
				template_c.as_ptr(),
				raw.as_ptr(),
				raw.len(),
				add_generation_prompt,
				buffer.as_mut_ptr() as *mut c_char,
				size as i32,
			)
		};
		if result < 0 {
			return None;
		}
		let needed = result as usize;
		if needed > size {
			size = needed + 1;
			continue;
		}
		let nul = buffer.iter().position(|b| *b == 0).unwrap_or(needed.min(buffer.len()));
		return String::from_utf8(buffer[..nul].to_vec()).ok();
	}
	None
}

fn first_stop_marker(buffer: &str) -> Option<(usize, &'static str)> {
	STOP_MARKERS
		.iter()
		.filter_map(|marker| buffer.find(marker).map(|pos| (pos, *marker)))
		.min_by_key(|(pos, _)| *pos)
}

fn stop_marker_safe_flush(buffer: &str) -> usize {
	let mut keep_back = 0usize;
	for marker in STOP_MARKERS {
		for len in (1..=buffer.len().min(marker.len())).rev() {
			if buffer.ends_with(&marker[..len]) {
				keep_back = keep_back.max(len);
				break;
			}
		}
	}
	buffer.len().saturating_sub(keep_back)
}
