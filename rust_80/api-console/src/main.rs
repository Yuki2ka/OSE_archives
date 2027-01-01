use singletext_core::app::SingleTextApp;

fn main() {
    println!("singletext-api-console: HTTP provider enabled, no llama-cpp default");
    let mut app = SingleTextApp::new("");
    println!("App created: backend={:?} revision={} buffer_status={}", app.backend_kind, app.revision, app.buffer_status);
    println!("API console ready. Provider: {:?}", app.llm_config.provider);
    println!("Use build-and-run-api-console.py to rebuild with updated settings.");
}
