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
		config.api_key = self.api_key.clone();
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

pub fn discover_models_from_folder(base: &Path) -> Vec<ModelSourceItem> {
	let mut out = Vec::new();
	let Ok(entries) = std::fs::read_dir(base) else { return out; };
	for entry in entries.flatten() {
		let path = entry.path();
		if !path.is_file() { continue; }
		let ext = path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase());
		let kind = match ext.as_deref() {
			Some("gguf") => "gguf",
			Some("toml") => "toml",
			Some("json") => "json",
			_ => continue,
		};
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
	out.extend(discover_models_from_folder(base));
	out.extend(http_provider::discover_local_server_sources());
	out.extend(http_provider::discover_online_sources());
	out.sort_by(|a, b| a.name.cmp(&b.name));
	out.dedup_by(|a, b| a.endpoint == b.endpoint);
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
	match &config.provider {
		LlmProviderKind::LlamaCpp => complete_llama_cpp(config, request, &mut on_token),
		LlmProviderKind::OpenAiCompat => complete_http(config, request, &mut on_token),
		LlmProviderKind::Mock => {
			let content = "(mock LLM provider: no model was invoked)".to_string();
			on_token(&content);
			Ok(LlmResponse { content, usage: None })
		}
		LlmProviderKind::OnlineApi(_) => complete_http(config, request, &mut on_token),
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

#[cfg(feature = "llama-cpp")]
fn complete_llama_cpp(
	config: &LlmConfig,
	request: &LlmRequest,
	on_token: &mut dyn FnMut(&str),
) -> Result<LlmResponse, LlmError> {
	llama_cpp::LlamaCppProvider::new(config.clone()).complete(request, on_token)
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
