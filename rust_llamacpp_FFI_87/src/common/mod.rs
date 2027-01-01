pub mod signature_extractor;
pub mod speed_history;
#[cfg(feature = "api-only")]
#[path = "api_llama_stub.rs"]
pub mod llama_wrapper;
#[cfg(not(feature = "api-only"))]
pub mod llama_wrapper;
#[cfg(not(feature = "api-only"))]
pub mod offload;
pub mod reasoning;
// The agent core (menu protocol, constraints, mock/scripted generators) is
// backend-independent: only `LlamaGenerator` inside it requires llama.cpp.
pub mod agent;
pub mod stream_watch;
pub mod http_gen;
pub mod tools;
pub mod menu;
#[cfg(not(feature = "api-only"))]
pub mod benchmark;
#[cfg(all(feature = "server", not(feature = "api-only")))]
pub mod openai_server;
pub mod hermes_bridge;

// The console bridge is shared by every entry point (GUI, local console and
// API-only console). Keeping it below `common` prevents a binary-specific
// crate-root module declaration from being required.
#[path = "../console_bridge/mod.rs"]
pub mod console_bridge;
