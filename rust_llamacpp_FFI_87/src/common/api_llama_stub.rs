//! API-only compatibility surface for the shared editor UI.
//!
//! This module deliberately contains *data types and pure formatting helpers*
//! only. There is no GGUF reader, llama.cpp symbol, CUDA type, or local model
//! loader here. API inference belongs to `crate::inference::openai`.
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CfgSel { Number(u32), Named(NamedCfg) }
impl Default for CfgSel { fn default() -> Self { Self::Number(2048) } }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NamedCfg { #[serde(rename = "maxGPU")] MaxGPU, #[serde(rename = "max")] Max }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OffSel { Number(u32), Named(NamedOff) }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NamedOff { #[serde(rename = "auto")] Auto, #[serde(rename = "max")] Max }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KVType { #[serde(rename = "f16")] F16, #[serde(rename = "q8_0")] Q8_0, #[serde(rename = "q4_0")] Q4_0 }

/// Kept shape-compatible with the shared editor settings file. In API mode
/// `model_path` is the selected remote model name; CUDA-specific fields remain
/// serializable so an existing settings file can be opened without loss.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlamaParams {
    pub model_path: String,
    /// OpenAI-compatible endpoint in API-only mode (for example http://127.0.0.1:1234).
    #[serde(default, skip_serializing_if = "Option::is_none")] pub api_base_url: Option<String>,
    /// Name of an environment variable containing the key. The secret itself is never persisted.
    #[serde(default, skip_serializing_if = "Option::is_none")] pub api_key_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub system_prompt: Option<String>,
    pub n_predict: u32, pub top_k: i32, pub top_p: f32, pub temp: f32, pub repeat_penalty: f32,
    #[serde(default)] pub ctx_size: CfgSel,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub offload: Option<OffSel>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub kv_cache_type: Option<KVType>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub flash_attn: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub seed: Option<u32>,
    #[serde(default)] pub lock_params: bool,
}
impl Default for LlamaParams {
    fn default() -> Self { Self {
        model_path: std::env::var("LLM_MODEL").unwrap_or_default(), api_base_url: std::env::var("LLM_BASE_URL").ok(), api_key_env: Some("LLM_API_KEY".into()), system_prompt: None,
        n_predict: 0, top_k: 40, top_p: 0.9, temp: 0.8, repeat_penalty: 1.1,
        ctx_size: CfgSel::Number(2048), offload: None, kv_cache_type: None,
        flash_attn: None, seed: None, lock_params: false,
    }}
}

#[derive(Debug, Default, Serialize, Deserialize, Clone)]
pub struct ModelPreset {
    #[serde(default, skip_serializing_if = "Option::is_none")] pub temp: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub top_k: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub top_p: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub repeat_penalty: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub n_predict: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub ctx_size: Option<CfgSel>,
}
impl ModelPreset {
    pub fn is_empty(&self) -> bool { self.temp.is_none() && self.top_k.is_none() && self.top_p.is_none() && self.repeat_penalty.is_none() && self.n_predict.is_none() && self.ctx_size.is_none() }
    pub fn from_params(p: &LlamaParams) -> Self { Self { temp: Some(p.temp), top_k: Some(p.top_k), top_p: Some(p.top_p), repeat_penalty: Some(p.repeat_penalty), n_predict: Some(p.n_predict), ctx_size: Some(p.ctx_size) } }
    pub fn overlay_preserving(&self, p: &mut LlamaParams) { if let Some(v)=self.temp {p.temp=v}; if let Some(v)=self.top_k {p.top_k=v}; if let Some(v)=self.top_p {p.top_p=v}; if let Some(v)=self.repeat_penalty {p.repeat_penalty=v}; if let Some(v)=self.n_predict {p.n_predict=v}; if let Some(v)=self.ctx_size {p.ctx_size=v}; }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum Role { System, User, Assistant, Tool }
impl Role { pub fn as_str(self) -> &'static str { match self { Self::System=>"system", Self::User=>"user", Self::Assistant=>"assistant", Self::Tool=>"tool" } } }
#[derive(Debug, Clone)] pub struct ToolCall { pub id: String, pub name: String, pub arguments_json: String }
#[derive(Debug, Clone)] pub struct Message { pub role: Role, pub content: String, pub name: Option<String>, pub tool_call_id: Option<String>, pub tool_calls: Option<Vec<ToolCall>> }
impl Message { pub fn new(role: Role, content: impl Into<String>) -> Self { Self { role, content: content.into(), name: None, tool_call_id: None, tool_calls: None } } }
#[derive(Debug, Clone, Default)] pub struct Chat { pub messages: Vec<Message> }
impl Chat { pub fn new() -> Self { Self::default() } pub fn push(mut self,m:Message)->Self {self.messages.push(m);self} pub fn system(self,s:impl Into<String>)->Self {self.push(Message::new(Role::System,s))} pub fn user(self,s:impl Into<String>)->Self {self.push(Message::new(Role::User,s))} pub fn assistant(self,s:impl Into<String>)->Self {self.push(Message::new(Role::Assistant,s))} /// Append a tool result (menu screen / action result) — same shape as the FFI `Chat::tool_result`.
pub fn tool_result(self,tool_call_id:impl Into<String>,content:impl Into<String>)->Self {self.push(Message{role:Role::Tool,content:content.into(),name:None,tool_call_id:Some(tool_call_id.into()),tool_calls:None})} }

#[derive(Debug, Clone, Default)] pub struct GenTurnMetrics { pub n_tokens: usize, pub new_len: usize, pub gen_tokens: usize, pub t_decode_ms: f64, pub prompt_chars: usize, pub ctx: u32, pub gpu_layers: u32 }
pub struct LlamaSession;
// Debug-output toggle shared with the FFI build (`dbg_log!` sites in `common`
// consult `verbose_enabled()`), so `--verbose` / a UI toggle behave the same
// in API-only mode even though there is no llama.cpp log to silence.
static VERBOSE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn configure_logging() {
    let verbose = std::env::var("LLAMA_VERBOSE")
        .map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes"))
        .unwrap_or(false);
    VERBOSE.store(verbose, std::sync::atomic::Ordering::Relaxed);
}
pub fn verbose_enabled() -> bool { VERBOSE.load(std::sync::atomic::Ordering::Relaxed) }
pub fn set_verbose(v: bool) { VERBOSE.store(v, std::sync::atomic::Ordering::Relaxed); }

pub fn fuzzy_preset_for(_: &str) -> Option<ModelPreset> { None }
pub fn read_companion_preset(_: &str) -> ModelPreset { ModelPreset::default() }
pub fn read_gguf_preset(_: &str) -> ModelPreset { ModelPreset::default() }
pub fn loaded_model_path() -> Option<String> { None }
pub fn loaded_model_ctx() -> Option<u32> { None }
pub fn unload_model() {}
pub fn now_secs() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) }
pub fn quant_from_path(_: &str) -> String { "api".to_string() }
pub fn is_model_url(_: &str) -> bool { false }
pub fn resolve_model_url(_: &str, _: &std::path::Path) -> Result<String, String> { Err("Model downloads/GGUF are unavailable in API-only mode".into()) }
pub fn file_exceeds_context(_: &str) -> Option<bool> { None }
pub fn file_estimate_exceeds_context(_: usize) -> Option<bool> { None }

pub use crate::common::speed_history::{SpeedHistoryRow, append_speed_row, discard_speed_rows, flush_speed_rows, last_speed_save_point, speed_rows_collected_count};

pub fn load_cached_template(_: &str) -> Option<String> { None }
/// Generic role transcript used by ChatML/Stat in API mode. Remote providers
/// own their actual templates, so presenting it as an estimate avoids claiming
/// byte-for-byte fidelity while preserving the same preview/card UI.
pub fn render_chat_preview(chat: &Chat, _: &LlamaParams) -> Result<String, String> {
    Ok(chat.messages.iter().map(|m| format!("<|{}|>\n{}\n",m.role.as_str(),m.content)).collect())
}
pub fn render_chat_preview_cached(chat: &Chat, params: &LlamaParams) -> Option<String> { render_chat_preview(chat,params).ok() }
/// Conservative API-mode token estimate. It is intentionally labelled as an
/// estimate by the UI because server tokenizers can differ from this ratio.
pub fn count_chat_tokens(chat: &Chat, params: &LlamaParams) -> Result<usize, String> {
    Ok(render_chat_preview(chat,params)?.chars().count().div_ceil(4))
}
pub fn record_token_stats(_: u32, _: usize, _: usize, _: usize, _: &str, _: bool) {}
pub fn run_llama_ffi<F: FnMut(String)>(_: &Chat, _: &LlamaParams, _: F) -> Result<(String, GenTurnMetrics), String> { Err("llama.cpp is not compiled into API mode".into()) }
pub fn chat_exceeds_context(_: &Chat, _: &LlamaParams, _: u32) -> Option<bool> { None }
