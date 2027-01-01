//! Hermes integration helpers for the console.
//!
//! Startup asks the same question as `examples/LLM_chat_hermes_ask.py`.
//! If the selected provider is already an HTTP/OpenAI-compatible API, Hermes is
//! pointed at that API. If the selected provider is a local GGUF and the `server`
//! feature is enabled, this module starts the Rust OpenAI-compatible HTTP bridge
//! on port 1232 and then points Hermes at it with:
//!
//! ```text
//! AIAgent(base_url="http://127.0.0.1:1232/v1", api_key="any", model="local", ...)
//! ```

use crate::common::menu::SelectableItem;
use std::io::{self, Write};
use std::process::{Command, Stdio};

#[cfg(all(feature = "server", not(feature = "api-only")))]
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
#[cfg(all(feature = "server", not(feature = "api-only")))]
use std::process::Child;
#[cfg(all(feature = "server", not(feature = "api-only")))]
use std::time::{Duration, Instant};

const DEFAULT_API_KEY: &str = "any";

pub fn ask_use_hermes() -> bool {
    if let Ok(cached) = std::env::var("DEV_HELPER_HERMES") {
        let c = cached.trim().to_ascii_lowercase();
        return matches!(c.as_str(), "1" | "true" | "yes" | "y" | "on");
    }

    println!("\n[?] Route this run through the Hermes autonomous agent?");
    println!("  [*] Yes (Hermes AIAgent drives the provider)");
    println!("  [2] No  (direct HTTP/provider chat, as usual)");
    print!("Select: ");
    let _ = io::stdout().flush();

    let mut resp = String::new();
    let _ = io::stdin().read_line(&mut resp);
    resp.trim() != "2"
}

/// Run Hermes against the selected provider.
///
/// HTTP providers (LM Studio / Ollama OpenAI bridge / llama.cpp server / this
/// app's 127.0.0.1:1232 server / Kilo Gateway) are used directly. Local GGUF
/// providers are converted to HTTP by spawning this executable with `--server`
/// when the `server` feature is compiled in.
pub fn run_hermes_for_item(item: &SelectableItem) -> Result<(), String> {
    let is_http = item.endpoint.starts_with("http://") || item.endpoint.starts_with("https://");

    if is_http {
        let api_key = if item.provider_name == "online" {
            std::env::var("KILO_API_KEY").unwrap_or_else(|_| "anonymous".to_string())
        } else {
            DEFAULT_API_KEY.to_string()
        };
        let model = if item.provider_name == "rust_server" {
            // Our bridge ignores the model field, but the documented Hermes
            // config uses `model="local"`.
            "local"
        } else {
            item.model_name.as_str()
        };
        println!(
            "\n[hermes] Starting Hermes on `{}` via {}\n",
            model, item.endpoint
        );
        return run_hermes_client(&item.endpoint, model, &api_key);
    }

    run_hermes_for_local_gguf(item)
}

#[cfg(all(feature = "server", not(feature = "api-only")))]
fn run_hermes_for_local_gguf(item: &SelectableItem) -> Result<(), String> {
    let port = crate::common::openai_server::DEFAULT_PORT;
    let base_url = format!("http://127.0.0.1:{port}");
    let model_name = "local";

    println!(
        "\n[hermes] Local GGUF selected; starting Rust HTTP bridge on {} ...",
        base_url
    );

    let mut child = if bridge_ready(port) {
        println!("[hermes] Reusing already-running bridge on {base_url}.");
        None
    } else {
        Some(spawn_bridge_child(&item.endpoint, port)?)
    };

    wait_for_bridge(port, child.as_mut())?;

    println!("\n[hermes] Bridge ready.");
    println!("[hermes] Hermes config:");
    println!("         base_url=\"{}/v1\"", base_url);
    println!("         api_key=\"{}\"", DEFAULT_API_KEY);
    println!("         model=\"{}\"\n", model_name);

    let result = run_hermes_client(&base_url, model_name, DEFAULT_API_KEY);

    if let Some(mut child) = child {
        let _ = child.kill();
        let _ = child.wait();
    }

    result
}

#[cfg(not(all(feature = "server", not(feature = "api-only"))))]
fn run_hermes_for_local_gguf(item: &SelectableItem) -> Result<(), String> {
    Err(format!(
        "Hermes needs HTTP. `{}` is a local GGUF; rebuild with `--features server` \
         or run `build-and-run-console-only-server.py --model {}` so Rust can expose /v1/chat/completions on port 1232.",
        item.display_label, item.endpoint
    ))
}

#[cfg(all(feature = "server", not(feature = "api-only")))]
fn spawn_bridge_child(model_path: &str, port: u16) -> Result<Child, String> {
    let exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
    Command::new(exe)
        .arg("--server")
        .arg("--model")
        .arg(model_path)
        .arg("--port")
        .arg(port.to_string())
        // Inherit stdio so model-load progress and server errors are visible.
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("failed to spawn bridge server child: {e}"))
}

#[cfg(all(feature = "server", not(feature = "api-only")))]
fn wait_for_bridge(port: u16, child: Option<&mut Child>) -> Result<(), String> {
    let start = Instant::now();
    let timeout = Duration::from_secs(
        std::env::var("RUST_HERMES_BRIDGE_TIMEOUT_SECS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1800),
    );

    let mut child = child;
    while start.elapsed() < timeout {
        if bridge_ready(port) {
            return Ok(());
        }
        if let Some(ch) = child.as_mut() {
            if let Ok(Some(status)) = (*ch).try_wait() {
                return Err(format!("bridge server exited before becoming ready: {status}"));
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(format!(
        "timed out waiting for bridge on 127.0.0.1:{port} after {}s",
        timeout.as_secs()
    ))
}

#[cfg(all(feature = "server", not(feature = "api-only")))]
fn bridge_ready(port: u16) -> bool {
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)), port);
    TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok()
}

fn run_hermes_client(base_url: &str, model: &str, api_key: &str) -> Result<(), String> {
    let script = find_hermes_script()?;
    let python = python_command();

    let status = Command::new(&python)
        .arg(&script)
        .env("RUST_HERMES_BASE_URL", base_url)
        .env("RUST_HERMES_MODEL", model)
        .env("RUST_HERMES_API_KEY", api_key)
        // Rust already asked the Hermes question; keep the Python side on Hermes.
        .env("DEV_HELPER_HERMES", "1")
        // Avoid internet-provider prompts when Rust supplied a concrete endpoint.
        .env("ONLINE", "false")
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .map_err(|e| format!("failed to launch {python} {}: {e}", script.display()))?;

    if status.success() {
        Ok(())
    } else {
        Err(format!("Hermes client exited with status {status}"))
    }
}

fn python_command() -> String {
    if let Ok(py) = std::env::var("PYTHON") {
        if !py.trim().is_empty() {
            return py;
        }
    }
    if cfg!(windows) {
        "python".to_string()
    } else {
        "python3".to_string()
    }
}

fn find_hermes_script() -> Result<std::path::PathBuf, String> {
    let rel = std::path::Path::new("examples").join("LLM_chat_hermes_ask.py");
    if rel.exists() {
        return Ok(rel);
    }

    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors() {
            let cand = ancestor.join("examples").join("LLM_chat_hermes_ask.py");
            if cand.exists() {
                return Ok(cand);
            }
        }
    }

    Err("could not find examples/LLM_chat_hermes_ask.py; run from the project root or keep examples/ next to the executable".to_string())
}
