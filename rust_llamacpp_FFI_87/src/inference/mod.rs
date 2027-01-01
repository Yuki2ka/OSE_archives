//! Backend-neutral chat types. GUI and console consume these events rather
//! than calling llama.cpp or HTTP helpers directly.
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage { pub role: String, pub content: String }
#[derive(Debug, Clone)]
pub struct ChatRequest { pub id: String, pub model: String, pub messages: Vec<ChatMessage> }
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatEvent { Started { request: String }, Delta { request: String, text: String }, Finished { request: String }, Failed { request: String, message: String } }
pub type ChatSink = Arc<dyn Fn(ChatEvent) + Send + Sync>;
pub trait ChatBackend: Send + Sync { fn stream(&self, request: ChatRequest, sink: ChatSink); }

#[cfg(feature = "api")]
pub mod openai;
