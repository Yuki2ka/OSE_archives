//! Modular LLM provider boundary.
//!
//! The GUI/app layer talks only to the types and trait in this module. Local
//! llama.cpp and HTTP/OpenAI-compatible APIs are low-level additive Cargo
//! features; the default core has neither heavy FFI nor reqwest.

use std::fmt;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LlmRole {
	System,
	User,
	Assistant,
	Tool,
	Other(String),
}

impl LlmRole {
	pub fn as_str(&self) -> &str {
		match self {
			Self::System => "system",
			Self::User => "user",
			Self::Assistant => "assistant",
			Self::Tool => "tool",
			Self::Other(value) => value.as_str(),
		}
	}

	pub fn from_chatml_role(role: &str) -> Self {
		match role.trim().to_ascii_lowercase().as_str() {
			"system" => Self::System,
			"user" => Self::User,
			"assistant" => Self::Assistant,
			"tool" => Self::Tool,
			other => Self::Other(other.to_string()),
		}
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LlmMessage {
	pub role: LlmRole,
	pub content: String,
}

impl LlmMessage {
	pub fn new(role: LlmRole, content: impl Into<String>) -> Self {
		Self { role, content: content.into() }
	}
}

#[derive(Clone, Debug)]
pub struct LlmRequest {
	pub messages: Vec<LlmMessage>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct LlmUsage {
	pub prompt_tokens: Option<usize>,
	pub completion_tokens: Option<usize>,
	pub total_tokens: Option<usize>,
	/// `provider_reported`, `exact`, or `estimated`.
	pub source: String,
}

#[derive(Clone, Debug, Default)]
pub struct LlmResponse {
	pub content: String,
	pub usage: Option<LlmUsage>,
}

/// A single entry in a top-k logit distribution for one generated token.
/// Stored in `LogitFrame` so the GUI can colour text by probability and show
/// an interactive tooltip with all alternatives.
#[derive(Clone, Debug, Default)]
pub struct LogitEntry {
	pub token: String,
	pub logprob: f32,
	pub prob: f32,
}

pub const MAX_LOGITS: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LlmProviderKind {
	LlamaCpp,
	OpenAiCompat,
	Mock,
	OnlineApi(String),
}

#[derive(Clone, Debug)]
pub struct LlmConfig {
	pub provider: LlmProviderKind,
	pub model_path: String,
	pub base_url: String,
	pub model: String,
	/// Legacy in-memory key. New provider files should set `api_key_env`
	/// instead; raw secrets are never written by core persistence helpers.
	pub api_key: String,
	pub api_key_env: Option<String>,
	pub stream: bool,
	pub n_predict: usize,
	pub ctx_size: usize,
	pub n_gpu_layers: u32,
	pub top_k: i32,
	pub top_p: f32,
	pub temperature: f32,
	pub repeat_penalty: f32,
	pub seed: Option<u32>,
	pub logit_mode: bool,
}

impl Default for LlmConfig {
	fn default() -> Self {
		Self {
			provider: LlmProviderKind::LlamaCpp,
			model_path: std::env::var("LLAMA_MODEL_PATH").unwrap_or_default(),
			base_url: std::env::var("LLM_BASE_URL").unwrap_or_default(),
			model: std::env::var("LLM_MODEL").or_else(|_| std::env::var("KILO_MODEL")).unwrap_or_default(),
			api_key: std::env::var("LLM_API_KEY").or_else(|_| std::env::var("KILO_API_KEY")).unwrap_or_default(),
			api_key_env: std::env::var("LLM_API_KEY_ENV").ok(),
			stream: true,
			n_predict: std::env::var("LLAMA_N_PREDICT").ok().and_then(|v| v.parse().ok()).unwrap_or(512),
			ctx_size: std::env::var("LLAMA_CTX_SIZE").ok().and_then(|v| v.parse().ok()).unwrap_or(4096),
			n_gpu_layers: std::env::var("LLAMA_N_GPU_LAYERS").ok().and_then(|v| v.parse().ok()).unwrap_or(0),
			top_k: 40,
			top_p: 0.9,
			temperature: 0.8,
			repeat_penalty: 1.1,
			seed: None,
			logit_mode: false,
		}
	}
}

#[derive(Debug, Clone)]
pub struct LlmError {
	pub message: String,
}

impl LlmError {
	pub fn new(message: impl Into<String>) -> Self {
		Self { message: message.into() }
	}
}

impl fmt::Display for LlmError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}", self.message)
	}
}

impl std::error::Error for LlmError {}

impl From<String> for LlmError {
	fn from(value: String) -> Self { Self::new(value) }
}

impl From<&str> for LlmError {
	fn from(value: &str) -> Self { Self::new(value) }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct ProviderDescriptor {
	pub id: String,
	pub provider_type: String,
	pub name: String,
	pub base_url: String,
	pub model: String,
	/// Deprecated persisted field. It is kept for backward-compatible reads but
	/// `SingleTextApp::save_provider_descriptor` always clears it.
	#[serde(default)]
	pub api_key: String,
	/// Name of the environment variable containing the secret.
	#[serde(default)]
	pub api_key_env: Option<String>,
	#[serde(default)]
	pub online: bool,
	#[serde(default = "default_true")]
	pub stream: bool,
	#[serde(default = "default_true")]
	pub virtual_item: bool,
}

fn default_true() -> bool { true }

impl ProviderDescriptor {
	pub fn label(&self) -> String {
		let scope = if self.online { "online" } else { "local" };
		format!("{} / {} ({})", self.name, self.model, scope)
	}

	pub fn to_config(&self) -> LlmConfig {
		let mut config = LlmConfig::default();
		config.provider = match self.provider_type.as_str() {
			"kilo" => LlmProviderKind::OnlineApi("kilo".to_string()),
			"online" => LlmProviderKind::OnlineApi("online".to_string()),
			"ffi" | "rust_server" => LlmProviderKind::LlamaCpp,
			_ => LlmProviderKind::OpenAiCompat,
		};
		config.base_url = self.base_url.clone();
		config.model = self.model.clone();
		// The local LM Studio discovery path (and the Python frontend) use this
		// conventional non-secret placeholder.  It is restored for older saved
		// descriptors whose raw key was intentionally stripped before writing.
		let is_lm_studio = !self.online
			&& (self.provider_type.eq_ignore_ascii_case("lmstudio")
				|| self.base_url.contains("127.0.0.1:1234"));
		config.api_key = if self.api_key.trim().is_empty() && is_lm_studio {
			"lm-studio".to_string()
		} else {
			self.api_key.clone()
		};
		config.api_key_env = self.api_key_env.clone();
		config.stream = self.stream;
		config
	}
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct ModelSourceItem {
	pub source: String,
	pub name: String,
	pub endpoint: String,
	pub detail: String,
}

/// Whether this build can actually *run* GGUF models natively (the `llama-cpp`
/// FFI feature). When false, `.gguf`/companion `.toml` entries must not be
/// shown in the models menu — they are unusable in this build.
pub fn supports_gguf() -> bool {
	cfg!(feature = "llama-cpp")
}

/// Whether this build can reach HTTP/OpenAI-compatible servers (the `http-api`
/// feature: local LM Studio / Ollama / llama.cpp servers + the Kilo gateway).
pub fn supports_http() -> bool {
	cfg!(feature = "http-api")
}

/// Scan a models directory for usable model/config entries.
///
/// Feature-aware:
/// - with `llama-cpp` (native FFI) — `.gguf`, companion `.toml` and provider
///   `.json` files are all usable;
/// - without it — only provider `.json` descriptors can be used (they point at
///   HTTP endpoints); `.gguf`/`.toml` model files are *not* listed.
pub fn discover_models_from_folder(base: &Path) -> Vec<ModelSourceItem> {
	let mut out = Vec::new();
	let Ok(entries) = std::fs::read_dir(base) else { return out; };
	for entry in entries.flatten() {
		let path = entry.path();
		if !path.is_file() { continue; }
		let ext = path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase());
		#[cfg(feature = "llama-cpp")]
		let accepted = matches!(ext.as_deref(), Some("gguf") | Some("toml") | Some("json"));
		// No FFI in this build: only provider JSON descriptors are usable.
		#[cfg(not(feature = "llama-cpp"))]
		let accepted = ext.as_deref() == Some("json");
		if !accepted { continue; }
		let kind = ext.as_deref().unwrap_or("");
		let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
		out.push(ModelSourceItem {
			source: "folder".to_string(),
			name: name.clone(),
			endpoint: path.to_string_lossy().to_string(),
			detail: kind.to_string(),
		});
	}
	out.sort_by(|a, b| a.name.cmp(&b.name));
	out
}

#[cfg(feature = "http-api")]
pub fn discover_all_model_sources(base: &Path) -> Vec<ModelSourceItem> {
	let mut out = Vec::new();
	// Grouped order (mirrors rust_llamacpp_FFI's selector): local model files
	// first, then reachable local servers, then the remote gateway. No global
	// name sort — it would interleave sections (e.g. "Kilo Gateway / …" sorts
	// before local files).
	out.extend(discover_models_from_folder(base));
	out.extend(http_provider::discover_local_server_sources());
	out.extend(http_provider::discover_online_sources());
	// Dedup exact duplicates only (source + endpoint + detail). NOT by
	// endpoint alone: every Kilo model shares the gateway URL, so an
	// endpoint-based dedup would collapse all 11 free models into one.
	let mut seen = std::collections::HashSet::new();
	out.retain(|item| {
		seen.insert(format!("{}|{}|{}", item.source, item.endpoint, item.detail))
	});
	out
}

#[cfg(not(feature = "http-api"))]
pub fn discover_all_model_sources(base: &Path) -> Vec<ModelSourceItem> {
	discover_models_from_folder(base)
}

pub trait LlmProvider: Send {
	fn name(&self) -> &str;
	fn complete(
		&mut self,
		request: &LlmRequest,
		on_token: &mut dyn FnMut(&str),
	) -> Result<LlmResponse, LlmError>;
}

pub fn complete_blocking(
	config: &LlmConfig,
	request: &LlmRequest,
	mut on_token: impl FnMut(&str),
) -> Result<LlmResponse, LlmError> {
	complete_blocking_with_logprobs(config, request, on_token, |_text, _logits| {})
}

/// Like [`complete_blocking`] but also forwards top-k logprobs for each
/// generated token when the provider supports them. The `on_logit` callback
/// receives the decoded token text and a slice of [`LogitEntry`] (up to
/// `MAX_LOGITS`) ordered by descending probability.
pub fn complete_blocking_with_logprobs(
	config: &LlmConfig,
	request: &LlmRequest,
	mut on_token: impl FnMut(&str),
	mut on_logit: impl FnMut(&str, &[LogitEntry]),
) -> Result<LlmResponse, LlmError> {
	match &config.provider {
		LlmProviderKind::LlamaCpp => complete_llama_cpp_with_logprobs(config, request, &mut on_token, &mut on_logit),
		LlmProviderKind::OpenAiCompat => complete_http_with_logprobs(config, request, &mut on_token, &mut on_logit),
		LlmProviderKind::Mock => {
			let content = "(mock LLM provider: no model was invoked)".to_string();
			on_token(&content);
			Ok(LlmResponse { content, usage: None })
		}
		LlmProviderKind::OnlineApi(_) => complete_http_with_logprobs(config, request, &mut on_token, &mut on_logit),
	}
}

#[cfg(feature = "http-api")]
pub mod http_provider;

#[cfg(feature = "http-api")]
pub use http_provider::OpenAiCompatibleProvider;

#[cfg(feature = "http-api")]
fn complete_http(
	config: &LlmConfig,
	request: &LlmRequest,
	on_token: &mut dyn FnMut(&str),
) -> Result<LlmResponse, LlmError> {
	http_provider::complete_http(config, request, on_token)
}

#[cfg(feature = "http-api")]
fn complete_http_with_logprobs(
	config: &LlmConfig,
	request: &LlmRequest,
	on_token: &mut dyn FnMut(&str),
	on_logit: &mut dyn FnMut(&str, &[LogitEntry]),
) -> Result<LlmResponse, LlmError> {
	http_provider::complete_http_with_logprobs(config, request, on_token, on_logit)
}

#[cfg(not(feature = "http-api"))]
fn complete_http(
	_config: &LlmConfig,
	_request: &LlmRequest,
	_on_token: &mut dyn FnMut(&str),
) -> Result<LlmResponse, LlmError> {
	Err(LlmError::new(
		"HTTP provider is not compiled. Rebuild with feature `http-api` or use the mock provider.",
	))
}

#[cfg(not(feature = "http-api"))]
fn complete_http_with_logprobs(
	_config: &LlmConfig,
	_request: &LlmRequest,
	_on_token: &mut dyn FnMut(&str),
	_on_logit: &mut dyn FnMut(&str, &[LogitEntry]),
) -> Result<LlmResponse, LlmError> {
	Err(LlmError::new(
		"HTTP provider is not compiled. Rebuild with feature `http-api` or use the mock provider.",
	))
}

#[cfg(feature = "http-api")]
pub fn discover_providers(include_online: bool) -> Vec<ProviderDescriptor> {
	http_provider::discover_providers(include_online)
}

#[cfg(not(feature = "http-api"))]
pub fn discover_providers(_include_online: bool) -> Vec<ProviderDescriptor> {
	Vec::new()
}

#[cfg(feature = "llama-cpp")]
mod llama_cpp;

/// Path of the model currently loaded into the llama.cpp weight cache
/// (green row in the explorer). `None` in builds without the `llama-cpp`
/// FFI feature — those can never have a resident GGUF model.
pub fn loaded_model_path() -> Option<String> {
	#[cfg(feature = "llama-cpp")]
	{ llama_cpp::loaded_model_path() }
	#[cfg(not(feature = "llama-cpp"))]
	{ None }
}

/// Unload the resident model (frees VRAM/RAM). No-op without FFI.
pub fn unload_model() {
	#[cfg(feature = "llama-cpp")]
	{ llama_cpp::unload_model(); }
	#[cfg(not(feature = "llama-cpp"))]
	{}
}

/// Eagerly load `config.model_path` into the weight cache. Without the FFI
/// feature this always fails with an explanatory error.
pub fn load_model(config: &LlmConfig) -> Result<(), LlmError> {
	#[cfg(feature = "llama-cpp")]
	{ llama_cpp::load_model(config).map(|_| ()) }
	#[cfg(not(feature = "llama-cpp"))]
	{
		let _ = config;
		Err(LlmError::new(
			"llama.cpp FFI is not compiled in this build; GGUF models cannot be loaded. Rebuild with the `llama-cpp` feature.",
		))
	}
}

#[cfg(feature = "llama-cpp")]
fn complete_llama_cpp(
	config: &LlmConfig,
	request: &LlmRequest,
	on_token: &mut dyn FnMut(&str),
) -> Result<LlmResponse, LlmError> {
	llama_cpp::LlamaCppProvider::new(config.clone()).complete(request, on_token)
}

#[cfg(feature = "llama-cpp")]
fn complete_llama_cpp_with_logprobs(
	config: &LlmConfig,
	request: &LlmRequest,
	on_token: &mut dyn FnMut(&str),
	on_logit: &mut dyn FnMut(&str, &[LogitEntry]),
) -> Result<LlmResponse, LlmError> {
	llama_cpp::run_llama_cpp_with_logprobs(request, config, on_token, on_logit)
}

#[cfg(not(feature = "llama-cpp"))]
fn complete_llama_cpp(
	_config: &LlmConfig,
	_request: &LlmRequest,
	_on_token: &mut dyn FnMut(&str),
) -> Result<LlmResponse, LlmError> {
	Err(LlmError::new(
		"llama.cpp provider is not compiled. Rebuild with feature `llama-cpp` and set LLAMA_MODEL_PATH or choose a model path.",
	))
}

#[cfg(not(feature = "llama-cpp"))]
fn complete_llama_cpp_with_logprobs(
	_config: &LlmConfig,
	_request: &LlmRequest,
	_on_token: &mut dyn FnMut(&str),
	_on_logit: &mut dyn FnMut(&str, &[LogitEntry]),
) -> Result<LlmResponse, LlmError> {
	Err(LlmError::new(
		"llama.cpp provider is not compiled. Rebuild with feature `llama-cpp`.",
	))
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::io::Write;

	#[test]
	fn lm_studio_descriptor_restores_the_standard_placeholder_key() {
		let descriptor = ProviderDescriptor {
			id: "lmstudio:test".to_string(),
			provider_type: "lmstudio".to_string(),
			name: "LM Studio".to_string(),
			base_url: "http://127.0.0.1:1234".to_string(),
			model: "test-model".to_string(),
			api_key: String::new(),
			api_key_env: None,
			online: false,
			stream: true,
			virtual_item: false,
		};
		assert_eq!(descriptor.to_config().api_key, "lm-studio");
	}

	fn temp_dir(name: &str) -> std::path::PathBuf {
		let dir = std::env::temp_dir().join(format!("llm_sources_{}_{}", name, std::process::id()));
		let _ = std::fs::remove_dir_all(&dir);
		std::fs::create_dir_all(&dir).unwrap();
		dir
	}

	#[cfg(not(feature = "llama-cpp"))]
	#[test]
	fn no_ffi_means_no_gguf_in_folder_scan() {
		let dir = temp_dir("no_ffi");
		let mut gguf = std::fs::File::create(dir.join("model.gguf")).unwrap();
		gguf.write_all(b"fake").unwrap();
		let mut toml = std::fs::File::create(dir.join("model.gguf.toml")).unwrap();
		toml.write_all(b"model_path = \"model.gguf\"\n").unwrap();
		let mut json = std::fs::File::create(dir.join("provider.provider.json")).unwrap();
		json.write_all(b"{}").unwrap();

		assert!(!supports_gguf(), "default build must not advertise gguf");
		let items = discover_models_from_folder(&dir);
		let names: Vec<&str> = items.iter().map(|i| i.name.as_str()).collect();
		assert_eq!(names, vec!["provider.provider.json"], "only json usable without FFI: {names:?}");
	}

	#[cfg(feature = "llama-cpp")]
	#[test]
	fn with_ffi_folder_scan_includes_gguf() {
		let dir = temp_dir("with_ffi");
		let mut gguf = std::fs::File::create(dir.join("model.gguf")).unwrap();
		gguf.write_all(b"fake").unwrap();
		assert!(supports_gguf());
		let items = discover_models_from_folder(&dir);
		assert!(items.iter().any(|i| i.name == "model.gguf"));
	}

	#[test]
	fn supports_http_is_feature_gated() {
		// The function must exist and be internally consistent; the actual
		// value follows the cargo feature at compile time.
		let _ = supports_http();
	}
}
