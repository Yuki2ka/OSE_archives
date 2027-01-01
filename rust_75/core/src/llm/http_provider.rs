//! OpenAI-compatible HTTP provider and discovery.
//!
//! This ports the provider side of `LLM_chat_hermes.py` without Hermes/FFI:
//! probe LM Studio, Ollama, llama.cpp server, and optional Kilo Gateway, then
//! use `/v1/chat/completions`.

use super::{LlmConfig, LlmError, LlmProvider, LlmProviderKind, LlmRequest, LlmResponse};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;

pub const KILO_GATEWAY_URL: &str = "https://api.kilo.ai/api/gateway";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderDescriptor {
    pub id: String,
    pub provider_type: String,
    pub name: String,
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub api_key: String,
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
        config.provider = LlmProviderKind::OpenAiCompat;
        config.base_url = self.base_url.clone();
        config.model = self.model.clone();
        config.api_key = self.api_key.clone();
        config.stream = self.stream;
        config
    }
}

pub struct OpenAiCompatibleProvider {
    config: LlmConfig,
}

impl OpenAiCompatibleProvider {
    pub fn new(config: LlmConfig) -> Self {
        Self { config }
    }
}

impl LlmProvider for OpenAiCompatibleProvider {
    fn name(&self) -> &str {
        "OpenAI-compatible HTTP"
    }

    fn complete(
        &mut self,
        request: &LlmRequest,
        on_token: &mut dyn FnMut(&str),
    ) -> Result<LlmResponse, LlmError> {
        complete_http(&self.config, request, on_token)
    }
}

pub fn discover_providers(include_online: bool) -> Vec<ProviderDescriptor> {
    let mut out = Vec::new();
    for (ptype, name, base, endpoint) in [
        ("lmstudio", "LM Studio", "http://127.0.0.1:1234", "/v1/models"),
        ("llamacpp", "llama.cpp server", "http://127.0.0.1:8080", "/v1/models"),
        ("ollama", "Ollama", "http://127.0.0.1:11434", "/api/tags"),
    ] {
        out.extend(probe_local(ptype, name, base, endpoint));
    }
    if include_online {
        out.extend(kilo_models());
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out.dedup_by(|a, b| a.id == b.id);
    out
}

fn probe_local(provider_type: &str, name: &str, base: &str, endpoint: &str) -> Vec<ProviderDescriptor> {
    let client = match reqwest::blocking::Client::builder().timeout(Duration::from_millis(900)).build() {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };
    let url = format!("{}{}", base.trim_end_matches('/'), endpoint);
    let Ok(value) = client.get(url).send().and_then(|r| r.error_for_status()).and_then(|r| r.json::<serde_json::Value>()) else {
        return Vec::new();
    };
    let models: Vec<String> = if provider_type == "ollama" {
        value.get("models").and_then(|v| v.as_array()).into_iter().flatten()
            .filter_map(|m| m.get("name").or_else(|| m.get("model")).and_then(|v| v.as_str()).map(str::to_string))
            .collect()
    } else {
        value.get("data").and_then(|v| v.as_array()).into_iter().flatten()
            .filter_map(|m| m.get("id").and_then(|v| v.as_str()).map(str::to_string))
            .collect()
    };
    models.into_iter().filter(|m| !m.is_empty()).map(|model| ProviderDescriptor {
        id: format!("{provider_type}:{model}"),
        provider_type: provider_type.to_string(),
        name: name.to_string(),
        base_url: base.to_string(),
        model,
        api_key: "lm-studio".to_string(),
        online: false,
        stream: true,
        virtual_item: true,
    }).collect()
}

fn kilo_models() -> Vec<ProviderDescriptor> {
    let api_key = std::env::var("KILO_API_KEY").unwrap_or_else(|_| "anonymous".to_string());
    let client = match reqwest::blocking::Client::builder().timeout(Duration::from_secs(4)).build() {
        Ok(c) => c,
        Err(_) => return fallback_kilo(api_key),
    };
    let url = format!("{}/models", KILO_GATEWAY_URL.trim_end_matches('/'));
    let response = client
        .get(url)
        .header("HTTP-Referer", "https://kilo.ai/")
        .header("X-Title", "Kilo Code")
        .bearer_auth(&api_key)
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.json::<serde_json::Value>());
    let Ok(value) = response else { return fallback_kilo(api_key); };
    let models: Vec<String> = value.get("data").and_then(|v| v.as_array()).into_iter().flatten()
        .filter(|m| m.get("isFree").and_then(|v| v.as_bool()).unwrap_or(true))
        .filter_map(|m| m.get("id").and_then(|v| v.as_str()).map(str::to_string))
        .collect();
    models.into_iter().filter(|m| !m.is_empty()).map(|model| kilo_descriptor(model, &api_key)).collect()
}

fn fallback_kilo(api_key: String) -> Vec<ProviderDescriptor> {
    vec![kilo_descriptor(std::env::var("KILO_MODEL").unwrap_or_else(|_| "tencent/hy3:free".to_string()), &api_key)]
}

fn kilo_descriptor(model: String, api_key: &str) -> ProviderDescriptor {
    ProviderDescriptor {
        id: format!("kilo:{model}"),
        provider_type: "online".to_string(),
        name: "Kilo Gateway".to_string(),
        base_url: KILO_GATEWAY_URL.to_string(),
        model,
        api_key: api_key.to_string(),
        online: true,
        stream: true,
        virtual_item: true,
    }
}

pub fn complete_http(
    config: &LlmConfig,
    request: &LlmRequest,
    on_token: &mut dyn FnMut(&str),
) -> Result<LlmResponse, LlmError> {
    if config.base_url.trim().is_empty() || config.model.trim().is_empty() {
        return Err(LlmError::new("HTTP provider needs base_url and model"));
    }
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(180))
        .build()
        .map_err(|e| LlmError::new(e.to_string()))?;
    let url = format!("{}/v1/chat/completions", config.base_url.trim_end_matches('/'));
    let messages: Vec<_> = request.messages.iter().map(|m| json!({
        "role": m.role.as_str(),
        "content": m.content,
    })).collect();
    let mut req = client.post(url).json(&json!({
        "model": config.model,
        "messages": messages,
        "stream": false,
    }));
    if !config.api_key.trim().is_empty() {
        req = req.bearer_auth(&config.api_key);
    }
    if config.base_url.starts_with(KILO_GATEWAY_URL) || matches!(&config.provider, LlmProviderKind::OnlineApi(_)) {
        req = req.header("HTTP-Referer", "https://kilo.ai/").header("X-Title", "Kilo Code");
    }
    let value: serde_json::Value = req
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.json())
        .map_err(|e| LlmError::new(format!("HTTP completion failed: {e}")))?;
    let content = value
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or("")
        .to_string();
    if !content.is_empty() {
        on_token(&content);
    }
    Ok(LlmResponse { content })
}
