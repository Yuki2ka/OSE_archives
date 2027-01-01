//! OpenAI-compatible HTTP provider and discovery.
//!
//! Compiled only with the `http-api` feature so API-free builds do not pull
//! reqwest/rustls or network support.

use super::{LlmConfig, LlmError, LlmProvider, LlmProviderKind, LlmRequest, LlmResponse, LlmUsage, LogitEntry, MAX_LOGITS, ModelSourceItem, ProviderDescriptor};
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
		// LM Studio accepts the conventional placeholder token.  Python uses
		// the same value, and it avoids malformed empty Bearer headers on servers
		// that validate the Authorization syntax.
		api_key: if provider_type == "lmstudio" { "lm-studio".to_string() } else { String::new() },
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
	// Match the Python client: discovered local providers request their normal
	// SSE stream, while saved configs can explicitly opt out with stream=false.
	let mut req = client.post(&url).json(&json!({
		"model": config.model,
		"messages": messages,
		"stream": config.stream,
	}));
	// Kilo gateway parity with LLM_chat_hermes.py: no configured key -> the
	// anonymous bearer. Local providers must not receive `Authorization: Bearer
	// ` when they have no key; several OpenAI-compatible servers reject that
	// malformed empty token with HTTP 400.
	let is_kilo = config.base_url.starts_with(KILO_GATEWAY_URL)
		|| matches!(&config.provider, LlmProviderKind::OnlineApi(_));
	let resolved_key = if is_kilo {
		let key = resolve_api_key(config);
		if key.trim().is_empty() { "anonymous".to_string() } else { key }
	} else {
		resolve_api_key(config)
	};
	if !resolved_key.trim().is_empty() {
		req = req.bearer_auth(resolved_key);
	}
	if is_kilo {
		req = req.header("HTTP-Referer", "https://kilo.ai/").header("X-Title", "Kilo Code");
	}

	// Read the response body before treating non-2xx as an error. LM Studio and
	// llama.cpp place the useful validation message in this JSON body; surfacing
	// it makes provider/model incompatibilities actionable instead of reporting
	// only a generic `400 Bad Request`.
	let response = req
		.send()
		.map_err(|e| LlmError::new(format!("HTTP completion request failed: {e}")))?;
	let status = response.status();
	let body = response
		.text()
		.map_err(|e| LlmError::new(format!("HTTP completion body failed: {e}")))?;
	if !status.is_success() {
		let detail = http_error_detail(&body);
		let suffix = if detail.is_empty() { String::new() } else { format!(": {detail}") };
		return Err(LlmError::new(format!("HTTP completion failed ({status}) for {url}{suffix}")));
	}

	if config.stream {
		if let Some(streamed) = parse_sse_completion(&body, on_token) {
			return Ok(streamed);
		}
	}
	parse_json_completion(&body, on_token)
}

/// Like [`complete_http`] but also requests logprobs and forwards them
/// through `on_logit`. When `logprobs: true` is set, the provider returns
/// top-k alternatives per generated token in the streaming response.
pub fn complete_http_with_logprobs(
	config: &LlmConfig,
	request: &LlmRequest,
	on_token: &mut dyn FnMut(&str),
	on_logit: &mut dyn FnMut(&str, &[LogitEntry]),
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
	let mut body = json!({
		"model": config.model,
		"messages": messages,
		"stream": config.stream,
		"logprobs": true,
		"top_logprobs": MAX_LOGITS,
	});
	eprintln!("[logit-http] requesting logprobs=true top_logprobs={} stream={} url={}", MAX_LOGITS, config.stream, url);
	// Apply temperature / top_p / top_k when logit mode wants sampling
	if config.temperature > 0.0 {
		body["temperature"] = json!(config.temperature);
	}
	if config.top_p > 0.0 && config.top_p < 1.0 {
		body["top_p"] = json!(config.top_p);
	}
	let mut req = client.post(&url).json(&body);
	let is_kilo = config.base_url.starts_with(KILO_GATEWAY_URL)
		|| matches!(&config.provider, LlmProviderKind::OnlineApi(_));
	let resolved_key = if is_kilo {
		let key = resolve_api_key(config);
		if key.trim().is_empty() { "anonymous".to_string() } else { key }
	} else {
		resolve_api_key(config)
	};
	if !resolved_key.trim().is_empty() {
		req = req.bearer_auth(resolved_key);
	}
	if is_kilo {
		req = req.header("HTTP-Referer", "https://kilo.ai/").header("X-Title", "Kilo Code");
	}
	let response = req
		.send()
		.map_err(|e| LlmError::new(format!("HTTP completion request failed: {e}")))?;
	let status = response.status();
	let body_text = response
		.text()
		.map_err(|e| LlmError::new(format!("HTTP completion body failed: {e}")))?;
	if !status.is_success() {
		let detail = http_error_detail(&body_text);
		let suffix = if detail.is_empty() { String::new() } else { format!(": {detail}") };
		return Err(LlmError::new(format!("HTTP completion failed ({status}) for {url}{suffix}")));
	}
	if config.stream {
		if let Some(streamed) = parse_sse_completion_with_logprobs(&body_text, on_token, on_logit) {
			return Ok(streamed);
		}
	}
	// Fallback: JSON response (may also contain logprobs)
	parse_json_completion_with_logprobs(&body_text, on_token, on_logit)
}

/// Decode an OpenAI-compatible JSON response. Some local servers return a
/// normal JSON completion even when a stream was requested, so this is also
/// the fallback after SSE parsing.
fn parse_json_completion(body: &str, on_token: &mut dyn FnMut(&str)) -> Result<LlmResponse, LlmError> {
	let value: serde_json::Value = serde_json::from_str(body)
		.map_err(|e| LlmError::new(format!("HTTP completion returned invalid JSON: {e}; body: {}", compact_body(body))))?;
	if let Some(error) = value.get("error") {
		let detail = json_error_detail(error);
		if !detail.is_empty() {
			return Err(LlmError::new(format!("HTTP completion returned an error payload: {detail}")));
		}
	}
	let content = completion_content(&value, false);
	if !content.is_empty() {
		on_token(&content);
	}
	Ok(LlmResponse { content, usage: usage_from_value(&value) })
}

/// Decode a buffered Server-Sent Events completion. The blocking provider
/// currently buffers the response before forwarding deltas, but parsing the
/// standard SSE format keeps the request payload compatible with Python and
/// with LM Studio's default OpenAI endpoint.
fn parse_sse_completion(body: &str, on_token: &mut dyn FnMut(&str)) -> Option<LlmResponse> {
	let mut saw_event = false;
	let mut content = String::new();
	let mut usage = None;
	for raw_line in body.lines() {
		let line = raw_line.trim();
		let Some(data) = line.strip_prefix("data:") else { continue; };
		saw_event = true;
		let data = data.trim();
		if data == "[DONE]" {
			break;
		}
		let Ok(value) = serde_json::from_str::<serde_json::Value>(data) else {
			continue;
		};
		let delta = completion_content(&value, true);
		if !delta.is_empty() {
			on_token(&delta);
			content.push_str(&delta);
		}
		if usage.is_none() {
			usage = usage_from_value(&value);
		}
	}
	if saw_event {
		Some(LlmResponse { content, usage })
	} else {
		None
	}
}

fn completion_content(value: &serde_json::Value, stream_delta: bool) -> String {
	let Some(choice) = value.get("choices").and_then(|choices| choices.get(0)) else {
		return String::new();
	};
	let primary = if stream_delta {
		choice.get("delta").and_then(|delta| delta.get("content"))
	} else {
		choice.get("message").and_then(|message| message.get("content"))
	};
	let content = primary
		.or_else(|| choice.get("message").and_then(|message| message.get("content")))
		.or_else(|| choice.get("text"));
	content_to_text(content)
}

fn content_to_text(value: Option<&serde_json::Value>) -> String {
	match value {
		Some(serde_json::Value::String(text)) => text.clone(),
		Some(serde_json::Value::Array(parts)) => parts.iter().filter_map(|part| {
			part.get("text")
				.or_else(|| part.get("content"))
				.and_then(|text| text.as_str())
		}).collect(),
		_ => String::new(),
	}
}

// ---------- Logprobs-aware parsers ----------

/// Parse a single logprobs entry's `top_logprobs` field, which can be either:
/// - An array of single-key objects: `[{"Hello": -0.3}, {"Hi": -1.2}]`
/// - A flat object (map):            `{"Hello": -0.3, "Hi": -1.2}`
/// Returns up to MAX_LOGITS entries sorted by descending probability.
fn parse_top_logprobs(top: &serde_json::Value) -> Vec<LogitEntry> {
	let mut logits: Vec<LogitEntry> = Vec::with_capacity(MAX_LOGITS);
	match top {
		serde_json::Value::Array(arr) => {
			for item in arr.iter().take(MAX_LOGITS) {
				if let Some(obj) = item.as_object() {
					for (tok, val) in obj.iter().take(1) {
						let lp = val.as_f64().unwrap_or(0.0) as f32;
						logits.push(LogitEntry { token: tok.clone(), logprob: lp, prob: lp.exp() });
					}
				}
			}
		}
		serde_json::Value::Object(map) => {
			for (tok, val) in map.iter().take(MAX_LOGITS) {
				let lp = val.as_f64().unwrap_or(0.0) as f32;
				logits.push(LogitEntry { token: tok.clone(), logprob: lp, prob: lp.exp() });
			}
		}
		_ => {}
	}
	// Sort by descending probability so highest-prob token is first.
	logits.sort_by(|a, b| b.prob.partial_cmp(&a.prob).unwrap_or(std::cmp::Ordering::Equal));
	logits
}

/// Extract logprobs entries from a choices[0].logprobs.content array.
/// Calls `on_logit(token, logits)` for each entry that has valid top_logprobs.
fn extract_logit_entries(
	logprobs_content: &serde_json::Value,
	on_logit: &mut dyn FnMut(&str, &[LogitEntry]),
) {
	let Some(entries) = logprobs_content.as_array() else { return; };
	for entry in entries {
		let token = entry.get("token").and_then(|t| t.as_str()).unwrap_or("");
		let logits = entry.get("top_logprobs").map(parse_top_logprobs).unwrap_or_default();
		if !logits.is_empty() && !token.is_empty() {
			eprintln!("[logit-provider] token={:?} logits={} top={:?}({:.1}%)",
				token, logits.len(), logits[0].token, logits[0].prob * 100.0);
			on_logit(token, &logits);
		}
	}
}

/// Parse SSE completion with logprobs. Same structure as `parse_sse_completion`
/// but also extracts `logprobs.content[*].top_logprobs` for each chunk.
fn parse_sse_completion_with_logprobs(
	body: &str,
	on_token: &mut dyn FnMut(&str),
	on_logit: &mut dyn FnMut(&str, &[LogitEntry]),
) -> Option<LlmResponse> {
	let mut saw_event = false;
	let mut content = String::new();
	let mut usage = None;
	let mut logit_chunk_count = 0usize;
	for raw_line in body.lines() {
		let line = raw_line.trim();
		let Some(data) = line.strip_prefix("data:") else { continue; };
		saw_event = true;
		let data = data.trim();
		if data == "[DONE]" { break; }
		let Ok(value) = serde_json::from_str::<serde_json::Value>(data) else { continue; };
		let delta = completion_content(&value, true);
		// Extract logprobs from the chunk
		let logprobs_content = value
			.get("choices").and_then(|c| c.get(0))
			.and_then(|c| c.get("logprobs"))
			.and_then(|lp| lp.get("content"));
		if let Some(lp_content) = logprobs_content {
			let before = logit_chunk_count;
			extract_logit_entries(lp_content, on_logit);
			// Count how many on_logit calls happened (approximate by counting entries)
			if let Some(arr) = lp_content.as_array() {
				logit_chunk_count += arr.len();
			}
			if logit_chunk_count > before {
				eprintln!("[logit-sse] chunk has logprobs (total frames so far: {})", logit_chunk_count);
			}
		}
		if !delta.is_empty() {
			on_token(&delta);
			content.push_str(&delta);
		}
		if usage.is_none() { usage = usage_from_value(&value); }
	}
	eprintln!("[logit-sse] done: saw_event={} total_content_len={} logit_frames={}", saw_event, content.len(), logit_chunk_count);
	if saw_event { Some(LlmResponse { content, usage }) } else { None }
}

/// Parse a JSON (non-streaming) completion with logprobs.
fn parse_json_completion_with_logprobs(
	body: &str,
	on_token: &mut dyn FnMut(&str),
	on_logit: &mut dyn FnMut(&str, &[LogitEntry]),
) -> Result<LlmResponse, LlmError> {
	let value: serde_json::Value = serde_json::from_str(body)
		.map_err(|e| LlmError::new(format!("HTTP completion returned invalid JSON: {e}; body: {}", compact_body(body))))?;
	if let Some(error) = value.get("error") {
		let detail = json_error_detail(error);
		if !detail.is_empty() {
			return Err(LlmError::new(format!("HTTP completion returned an error payload: {detail}")));
		}
	}
	let content = completion_content(&value, false);
	// Extract logprobs from JSON response
	let logprobs_content = value
		.get("choices").and_then(|c| c.get(0))
		.and_then(|c| c.get("logprobs"))
		.and_then(|lp| lp.get("content"));
	if let Some(lp_content) = logprobs_content {
		eprintln!("[logit-json] found logprobs in JSON response");
		extract_logit_entries(lp_content, on_logit);
	} else {
		eprintln!("[logit-json] no logprobs found in JSON response (provider may not support them)");
	}
	if !content.is_empty() { on_token(&content); }
	Ok(LlmResponse { content, usage: usage_from_value(&value) })
}

fn usage_from_value(value: &serde_json::Value) -> Option<LlmUsage> {
	value.get("usage").map(|usage| LlmUsage {
		prompt_tokens: usage.get("prompt_tokens").and_then(|v| v.as_u64()).map(|v| v as usize),
		completion_tokens: usage.get("completion_tokens").and_then(|v| v.as_u64()).map(|v| v as usize),
		total_tokens: usage.get("total_tokens").and_then(|v| v.as_u64()).map(|v| v as usize),
		source: "provider_reported".to_string(),
	})
}

fn http_error_detail(body: &str) -> String {
	let parsed = serde_json::from_str::<serde_json::Value>(body).ok();
	let detail = parsed.as_ref().and_then(|value| {
		value.get("error")
			.and_then(|error| error.get("message").and_then(|message| message.as_str()).or_else(|| error.as_str()))
			.or_else(|| value.get("message").and_then(|message| message.as_str()))
	}).unwrap_or(body);
	compact_body(detail)
}

fn json_error_detail(error: &serde_json::Value) -> String {
	error.get("message").and_then(|message| message.as_str())
		.or_else(|| error.as_str())
		.map(compact_body)
		.unwrap_or_default()
}

fn compact_body(body: &str) -> String {
	let compact = body.split_whitespace().collect::<Vec<_>>().join(" ");
	compact.chars().take(800).collect()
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
