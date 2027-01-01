//! OpenAI-compatible HTTP provider and discovery.
//!
//! Compiled only with the `http-api` feature so API-free builds do not pull
//! reqwest/rustls or network support.

use super::{LlmConfig, LlmError, LlmProvider, LlmProviderKind, LlmRequest, LlmResponse, LlmUsage, ModelSourceItem, ProviderDescriptor};
use serde_json::json;
use std::net::TcpStream;
use std::sync::OnceLock;
use std::time::Duration;

pub const KILO_GATEWAY_URL: &str = "https://api.kilo.ai/api/gateway";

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
		api_key: String::new(),
		api_key_env: None,
		online: false,
		stream: true,
		virtual_item: true,
	}).collect()
}

fn kilo_models() -> Vec<ProviderDescriptor> {
	let api_key_env = Some("KILO_API_KEY".to_string());
	let api_key = std::env::var("KILO_API_KEY").unwrap_or_default();
	let client = match reqwest::blocking::Client::builder().timeout(Duration::from_secs(4)).build() {
		Ok(c) => c,
		Err(_) => return Vec::new(),
	};
	let url = format!("{}/models", KILO_GATEWAY_URL.trim_end_matches('/'));
	let mut req = client
		.get(url)
		.header("HTTP-Referer", "https://kilo.ai/")
		.header("X-Title", "Kilo Code");
	if !api_key.is_empty() {
		req = req.bearer_auth(api_key);
	}
	let value = req
		.send()
		.and_then(|r| r.error_for_status())
		.and_then(|r| r.json::<serde_json::Value>());
	match value {
		Ok(json) => {
			// Hermes-style strict filter: only models tagged `isFree` are
			// listed/called (this version tests with free models only).
			let models: Vec<String> = json
				.get("data")
				.or_else(|| json.get("models"))
				.and_then(|v| v.as_array())
				.into_iter()
				.flatten()
				.filter(|m| m.get("isFree").and_then(|v| v.as_bool()) == Some(true))
				.filter_map(|m| {
					m.get("id")
						.or_else(|| m.get("name"))
						.or_else(|| m.get("model"))
						.and_then(|v| v.as_str())
						.map(str::to_string)
				})
				.collect();
			if models.is_empty() {
				Vec::new() // like hermes: no free models reachable -> list nothing
			} else {
				models.into_iter().map(|model| ProviderDescriptor {
					id: format!("kilo:{model}"),
					provider_type: "kilo".to_string(),
					name: "Kilo Gateway".to_string(),
					base_url: KILO_GATEWAY_URL.to_string(),
					model,
					api_key: String::new(),
					api_key_env: api_key_env.clone(),
					online: true,
					stream: true,
					virtual_item: true,
				}).collect()
			}
		}
		Err(_) => Vec::new(),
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
		// The provider boundary already exposes a token callback. This first
		// port keeps HTTP non-streaming and sends the final content as one
		// delta; the core still consumes it through ProviderEvent::Delta.
		"stream": false,
	}));
	// Kilo gateway parity with LLM_chat_hermes.py: no configured key -> the
	// anonymous bearer (the gateway accepts it; empty/absent also works, but
	// anonymous matches the reference exactly).
	let is_kilo = config.base_url.starts_with(KILO_GATEWAY_URL)
		|| matches!(&config.provider, LlmProviderKind::OnlineApi(_));
	let resolved_key = if is_kilo {
		let key = resolve_api_key(config);
		if key.trim().is_empty() { "anonymous".to_string() } else { key }
	} else {
		resolve_api_key(config)
	};
	req = req.bearer_auth(resolved_key);
	if is_kilo {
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
	let usage = value.get("usage").map(|u| LlmUsage {
		prompt_tokens: u.get("prompt_tokens").and_then(|v| v.as_u64()).map(|v| v as usize),
		completion_tokens: u.get("completion_tokens").and_then(|v| v.as_u64()).map(|v| v as usize),
		total_tokens: u.get("total_tokens").and_then(|v| v.as_u64()).map(|v| v as usize),
		source: "provider_reported".to_string(),
	});
	Ok(LlmResponse { content, usage })
}

fn resolve_api_key(config: &LlmConfig) -> String {
	if let Some(env_name) = config.api_key_env.as_ref().filter(|s| !s.trim().is_empty()) {
		return std::env::var(env_name.trim()).unwrap_or_default();
	}
	config.api_key.clone()
}

/// Probe a local server by TCP connect and HTTP GET.
/// Returns a `ModelSourceItem` if the server responds with a successful status.
///
/// `endpoint` is the clean base URL (no `/v1/models` suffix) so the models
/// list can show `local - {name} ({base})` without path noise; `detail` is
/// the first loaded model name.
#[cfg(feature = "http-api")]
pub fn probe_local_server(name: &str, port: u16, default_model: &str, url_path: &str) -> Option<ModelSourceItem> {
	let addr = format!("127.0.0.1:{}", port);
	let Ok(_stream) = TcpStream::connect(&addr) else {
		return None;
	};
	let client = match reqwest::blocking::Client::builder().timeout(Duration::from_millis(900)).build() {
		Ok(c) => c,
		Err(_) => return None,
	};
	let url = format!("http://127.0.0.1:{}{}", port, url_path);
	let Ok(value) = client.get(&url).send().and_then(|r| r.error_for_status()).and_then(|r| r.json::<serde_json::Value>()) else {
		return None;
	};
	let models: Vec<String> = value.get("data").and_then(|v| v.as_array()).into_iter().flatten()
		.filter_map(|m| m.get("id").and_then(|v| v.as_str()).map(str::to_string))
		.collect();
	let model = models.first().cloned().unwrap_or_else(|| default_model.to_string());
	Some(ModelSourceItem {
		source: format!("local:{}", port),
		name: name.to_string(),
		endpoint: format!("http://127.0.0.1:{}", port),
		detail: model,
	})
}

/// Probe known local LLM servers and return discovered sources.
#[cfg(feature = "http-api")]
pub fn discover_local_server_sources() -> Vec<ModelSourceItem> {
	let mut out = Vec::new();
	for (name, port, default_model, path) in [
		("LM Studio", 1234, "lmstudio-model", "/v1/models"),
		("Ollama", 11434, "ollama-model", "/api/tags"),
		("llama.cpp server", 8080, "llama-model", "/v1/models"),
		("gpui server", 1232, "gpui-model", "/v1/models"),
	] {
		if let Some(item) = probe_local_server(name, port, default_model, path) {
			out.push(item);
		}
	}
	out
}

/// Fetch free models from the Kilo Gateway, cached per process via `OnceLock`.
#[cfg(feature = "http-api")]
pub fn discover_online_sources() -> Vec<ModelSourceItem> {
	static CACHE: OnceLock<Vec<ModelSourceItem>> = OnceLock::new();
	CACHE.get_or_init(|| {
		let api_key = std::env::var("KILO_API_KEY").unwrap_or_default();
		let client = match reqwest::blocking::Client::builder().timeout(Duration::from_secs(4)).build() {
			Ok(c) => c,
			Err(_) => return Vec::new(),
		};
		let url = format!("{}/models", KILO_GATEWAY_URL.trim_end_matches('/'));
		let mut req = client
			.get(url)
			.header("HTTP-Referer", "https://kilo.ai/")
			.header("X-Title", "Kilo Code");
		if !api_key.is_empty() {
			req = req.bearer_auth(api_key);
		}
		let value = req
			.send()
			.and_then(|r| r.error_for_status())
			.and_then(|r| r.json::<serde_json::Value>());
		match value {
			Ok(json) => {
				// Hermes-style strict filter: free models only.
				let models: Vec<String> = json
					.get("data")
					.or_else(|| json.get("models"))
					.and_then(|v| v.as_array())
					.into_iter()
					.flatten()
					.filter(|m| m.get("isFree").and_then(|v| v.as_bool()) == Some(true))
					.filter_map(|m| {
						m.get("id")
							.or_else(|| m.get("name"))
							.or_else(|| m.get("model"))
							.and_then(|v| v.as_str())
							.map(str::to_string)
					})
					.collect();
				models.into_iter().map(|model| ModelSourceItem {
					source: "kilo".to_string(),
					name: format!("Kilo Gateway / {}", model),
					endpoint: KILO_GATEWAY_URL.to_string(),
					detail: model,
				}).collect()
			}
			// Like hermes: on failure list nothing (no fake/paid fallback).
			Err(_) => Vec::new(),
		}
	}).clone()
}
