use singletext_core::app::SingleTextApp;

fn main() {
    println!("singletext-server stub: local server mode (llama-cpp required)");
    let app = SingleTextApp::new("");
    println!("Server initialized with backend={:?}", app.backend_kind);
    println!("Stage 1 stub: server does not bind port yet. Add openai_server module from FFI when ready.");
}
