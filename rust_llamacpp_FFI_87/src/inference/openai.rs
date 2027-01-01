//! OpenAI-compatible backend. It is intentionally independent of GUI and
//! llama.cpp; API-only builds use this module exclusively.
use super::{ChatBackend, ChatEvent, ChatRequest, ChatSink};
use reqwest::blocking::Client;
use serde_json::json;
use std::{env, io::{BufRead, BufReader}, time::Duration};

pub struct OpenAiBackend { base_url: String, api_key: Option<String> }
impl OpenAiBackend {
    pub fn from_env() -> Self { Self { base_url: env::var("LLM_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:1234".into()).trim_end_matches('/').into(), api_key: env::var("LLM_API_KEY").ok().filter(|v| !v.is_empty()) } }
    pub fn new(base_url: impl Into<String>, api_key: Option<String>) -> Self { Self { base_url: base_url.into().trim_end_matches('/').into(), api_key } }
}
impl ChatBackend for OpenAiBackend {
    fn stream(&self, request: ChatRequest, sink: ChatSink) {
        let base_url = self.base_url.clone(); let key = self.api_key.clone();
        std::thread::spawn(move || {
            sink(ChatEvent::Started { request: request.id.clone() });
            let client = match Client::builder().timeout(Duration::from_secs(300)).build() { Ok(c) => c, Err(e) => { sink(ChatEvent::Failed { request: request.id, message: e.to_string() }); return; } };
            let body = json!({"model": request.model, "messages": request.messages.iter().map(|m| json!({"role":m.role,"content":m.content})).collect::<Vec<_>>(), "stream": true});
            let mut call = client.post(format!("{base_url}/v1/chat/completions")).json(&body);
            if let Some(k) = key { call = call.bearer_auth(k); }
            let response = match call.send() { Ok(r) if r.status().is_success() => r, Ok(r) => { sink(ChatEvent::Failed { request: request.id, message: format!("API returned HTTP {}", r.status()) }); return; }, Err(e) => { sink(ChatEvent::Failed { request: request.id, message: e.to_string() }); return; } };
            for line in BufReader::new(response).lines().map_while(Result::ok) {
                let Some(data) = line.strip_prefix("data: ") else { continue };
                if data == "[DONE]" { sink(ChatEvent::Finished { request: request.id.clone() }); return; }
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(data) {
                    if let Some(text) = v.pointer("/choices/0/delta/content").and_then(|x| x.as_str()) { sink(ChatEvent::Delta { request: request.id.clone(), text: text.to_owned() }); }
                }
            }
            sink(ChatEvent::Finished { request: request.id });
        });
    }
}
