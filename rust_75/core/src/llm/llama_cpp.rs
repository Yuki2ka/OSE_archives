//! llama.cpp provider behind the optional `llama-cpp` feature.
//!
//! This is a lean port of the working `rust_LM_chat` FFI flow: a process-global
//! llama backend, one cached model, model chat-template rendering through raw
//! `llama_chat_apply_template`, and a sampler chain that streams tokens through
//! a callback.

use super::{LlmConfig, LlmError, LlmProvider, LlmRequest, LlmResponse};
use llama_cpp_4::{
    AddBos, LlamaBackend, LlamaBatch, LlamaModel, LlamaModelParams, LlamaSampler, Special,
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
    let mut stop_buffer = String::new();
    let mut n_cur = n_tokens as i32;
    let mut sample_idx = (n_tokens - 1) as i32;

    for _ in 0..n_predict {
        let token = sampler.sample(&ctx, sample_idx);
        sampler.accept(token);
        if model.is_eog_token(token) {
            break;
        }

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

    Ok(LlmResponse { content: output })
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
