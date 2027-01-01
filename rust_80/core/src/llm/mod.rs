//! Modular LLM provider boundary.
//!
//! The GUI/app layer talks only to the types and trait in this module.  Local
//! llama.cpp is one provider behind an optional Cargo feature; future providers
//! (HTTP/OpenAI-compatible APIs, mock/testing, etc.) can implement the same
//! trait without changing the chat/document architecture.

use std::fmt;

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

#[derive(Clone, Debug, Default)]
pub struct LlmResponse {
    pub content: String,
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
    pub api_key: String,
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
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl From<&str> for LlmError {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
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
        LlmProviderKind::OpenAiCompat => http_provider::complete_http(config, request, &mut on_token),
        LlmProviderKind::Mock => Ok(LlmResponse {
            content: "(mock LLM provider: no model was invoked)".to_string(),
        }),
        LlmProviderKind::OnlineApi(_) => http_provider::complete_http(config, request, &mut on_token),
    }
}

pub mod http_provider;
pub use http_provider::{discover_providers, ProviderDescriptor};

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
