use singletext_core::app::SingleTextApp;
use singletext_core::llm::{LlmConfig, LlmProviderKind};
use singletext_core::chatml_parser::{START, END};
use std::time::{Duration, Instant};

fn main() {
    println!("singletext-console: stage 1 minimal executable");

    // 1. Load default settings
    let mut app = SingleTextApp::new(&format!("{}system\nYou are a concise assistant.\n{}\n{}user\nExplain console mode.\n{}\n", START, END, START, END));
    println!("Default settings loaded: provider={:?}", app.llm_config.provider);

    // 2. Select mock provider (no external model needed)
    app.llm_config.provider = LlmProviderKind::Mock;
    app.llm_config.model = "mock".into();
    println!("Provider set to Mock (no llama-cpp / HTTP required)");

    // 3. Open document already loaded; show revision
    println!("Document revision: {} backend: {:?}", app.revision, app.backend_kind);

    // 4. Submit one chat request
    println!("Submitting chat request...");
    app.start_llm_chat();

    // 5. Receive streamed events via tick (bounded drain)
    let start = Instant::now();
    loop {
        let now = Instant::now();
        app.tick(now);
        if !app.llm_busy {
            println!("Stream finished. Status: {}", app.llm_status);
            println!("Stream preview length: {} chars", app.llm_stream_preview.len());
            break;
        }
        if start.elapsed() > Duration::from_secs(5) {
            println!("Timeout: LLM did not finish within 5s (expected for mock)");
            break;
        }
    }

    println!("Console stage 1 complete. @@ command requires stage 5.");
}
