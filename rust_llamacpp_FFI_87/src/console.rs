use std::io::{self, BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Once;

static CONSOLE_VISIBLE: AtomicBool = AtomicBool::new(false);
static START_CONSOLE_THREAD: Once = Once::new();

#[cfg(windows)]
pub fn ensure_console() -> bool {
    unsafe {
        extern "system" {
            fn GetConsoleWindow() -> *mut std::ffi::c_void;
            fn AllocConsole() -> i32;
            fn GetStdHandle(nStdHandle: u32) -> *mut std::ffi::c_void;
            fn SetStdHandle(nStdHandle: u32, hHandle: *mut std::ffi::c_void) -> i32;
        }

        if GetConsoleWindow().is_null() {
            if AllocConsole() == 0 {
                return false;
            }

            let stdout_handle = GetStdHandle(11);
            if !stdout_handle.is_null() {
                SetStdHandle(1, stdout_handle);
            }

            let stderr_handle = GetStdHandle(2);
            if !stderr_handle.is_null() {
                SetStdHandle(2, stderr_handle);
            }

            let stdin_handle = GetStdHandle((-10i32) as u32);
            if !stdin_handle.is_null() {
                SetStdHandle((-10i32) as u32, stdin_handle);
            }
        }

        CONSOLE_VISIBLE.store(true, Ordering::SeqCst);
        true
    }
}

#[cfg(not(windows))]
pub fn ensure_console() -> bool {
    eprintln!("Console toggle is only supported on Windows.");
    false
}

#[cfg(windows)]
pub fn toggle_console() {
    if CONSOLE_VISIBLE.load(Ordering::SeqCst) {
        hide_console();
    } else {
        show_console();
        start_console_repl_once();
    }
}

#[cfg(not(windows))]
pub fn toggle_console() {
    eprintln!("Console toggle is only supported on Windows.");
}

/// Start the console REPL loop in a background thread once, so typing in the
/// allocated console window works.
#[cfg(windows)]
fn start_console_repl_once() {
    START_CONSOLE_THREAD.call_once(|| {
        std::thread::spawn(|| {
            run_console();
        });
    });
}

/// Apply the startup console policy (called once from the GUI entry point).
///
/// A console-subsystem executable always gets a console window from Windows,
/// even when the process is a GUI app — which is why a black, non-typing
/// terminal used to sit behind the editor until the Console button was
/// pressed. `visible == false` hides that window immediately (the Console
/// button shows it again on demand); `visible == true` shows it right away
/// AND starts the chat REPL so it is usable from the start.
pub fn apply_console_startup_mode(visible: bool) {
    #[cfg(windows)]
    {
        if visible {
            show_console();
            start_console_repl_once();
        } else {
            hide_console();
        }
    }
    #[cfg(not(windows))]
    {
        // No console window is auto-created outside Windows — nothing to hide.
        let _ = visible;
    }
}

#[cfg(windows)]
pub fn show_console() {
    ensure_console();
    unsafe {
        extern "system" {
            fn GetConsoleWindow() -> *mut std::ffi::c_void;
            fn ShowWindow(hwnd: *mut std::ffi::c_void, cmd: i32) -> i32;
        }
        let hwnd = GetConsoleWindow();
        if !hwnd.is_null() {
            ShowWindow(hwnd, 5);
        }
    }
    CONSOLE_VISIBLE.store(true, Ordering::SeqCst);
}

#[cfg(not(windows))]
pub fn show_console() {
    eprintln!("Console toggle is only supported on Windows.");
}

#[cfg(windows)]
pub fn hide_console() {
    unsafe {
        extern "system" {
            fn GetConsoleWindow() -> *mut std::ffi::c_void;
            fn ShowWindow(hwnd: *mut std::ffi::c_void, cmd: i32) -> i32;
        }
        let hwnd = GetConsoleWindow();
        if !hwnd.is_null() {
            ShowWindow(hwnd, 0);
        }
    }
    CONSOLE_VISIBLE.store(false, Ordering::SeqCst);
}

#[cfg(not(windows))]
pub fn hide_console() {
    eprintln!("Console toggle is only supported on Windows.");
}

pub fn is_console_visible() -> bool {
    CONSOLE_VISIBLE.load(Ordering::SeqCst)
}

pub struct ConsoleState {
    pub app_version: String,
    pub build_mode: String,
    pub menu: std::cell::RefCell<crate::common::menu::MenuSession>,
    pub active_model: std::cell::RefCell<Option<crate::common::menu::SelectableItem>>,
}

impl ConsoleState {
    pub fn new(app_version: String, build_mode: String) -> Self {
        Self {
            app_version,
            build_mode,
            menu: std::cell::RefCell::new(crate::common::menu::MenuSession::new(
                crate::common::menu::build_default_tree(),
            )),
            active_model: std::cell::RefCell::new(None),
        }
    }

    /// Send a user message through the **agent loop** (not a one-shot
    /// completion): the model may print `@@` mid-answer to open the
    /// interactive menu, pick options, and continue — with generation stopped
    /// immediately at `@@`, selector options injected, and menu answers
    /// constrained to the offered choices. Identical behavior for FFI
    /// (local GGUF), HTTP (any OpenAI-compatible endpoint) and mock
    /// (`MOCK_CHAT_REPLY`) providers. Returns everything streamed (including
    /// menu screens/results) so callers/tests can assert on it.
    pub fn send_chat(&self, user_message: &str) -> String {
        let active = self.active_model.borrow().clone();
        let chosen = match active {
            Some(item) => item,
            None => {
                let items = crate::common::menu::discover_selectable_providers(true);
                if let Some(first) = items.first() {
                    *self.active_model.borrow_mut() = Some(first.clone());
                    first.clone()
                } else {
                    println!("\n[-] No active model selected and no providers available.\n");
                    return String::new();
                }
            }
        };

        let before_rows = crate::common::llama_wrapper::speed_rows_collected_count();
        let started = std::time::Instant::now();

        let chat = crate::common::llama_wrapper::Chat::new()
            .system(crate::common::agent::AGENT_SYSTEM_HINT)
            .user(user_message);

        let mut out = String::new();
        // Live-stream to the console AND accumulate for the return value:
        // selector options appear the moment the model opens the menu.
        print!("\nassistant> ");
        let _ = io::stdout().flush();
        let mut on_text = |t: &str| {
            out.push_str(t);
            print!("{t}");
            let _ = io::stdout().flush();
        };

        let run: Result<(), String> = if let Some(mock) = crate::common::agent::MockGenerator::from_env() {
            let mut gen = mock;
            run_agent(&mut gen, self, chat, &mut on_text)
        } else if chosen.endpoint.starts_with("http://") || chosen.endpoint.starts_with("https://") {
            let mut gen = crate::common::http_gen::HttpGenerator::new(&chosen.endpoint, &chosen.model_name);
            run_agent(&mut gen, self, chat, &mut on_text)
        } else {
            #[cfg(not(feature = "api-only"))]
            {
                let mut params = crate::common::llama_wrapper::LlamaParams::default();
                params.model_path = chosen.endpoint.clone();
                crate::common::llama_wrapper::LlamaSession::new(&params)
                    .map_err(|e| format!("Failed to load GGUF model from {}: {}", chosen.endpoint, e))
                    .and_then(|session| {
                        crate::common::agent::LlamaGenerator::new(&session)
                            .map_err(|e| format!("Failed to start generator: {}", e))
                            .and_then(|mut gen| run_agent(&mut gen, self, chat, &mut on_text))
                    })
            }
            #[cfg(feature = "api-only")]
            {
                Err("API-only build accepts HTTP provider endpoints only.".to_string())
            }
        };
        println!();

        match run {
            Ok(()) => {
                if crate::common::llama_wrapper::speed_rows_collected_count() == before_rows {
                    record_console_fallback_speed(&chosen, user_message, &out, started.elapsed());
                }
                out
            }
            Err(err) => {
                eprintln!("\n[-] {}\n", err);
                out
            }
        }
    }
}

/// Drive one agent run to completion on the console: `host` executes menu
/// actions (open/save/model switching...) and `on_text` sees the model's
/// output interleaved with selector screens and results.
fn run_agent(
    gen: &mut dyn crate::common::agent::Generator,
    host: &dyn crate::common::tools::ToolHost,
    chat: crate::common::llama_wrapper::Chat,
    on_text: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let mut agent = crate::common::agent::Agent::new(gen, chat, 32);
    agent.run(host, on_text).map(|_| ()).map_err(|e| e.to_string())
}


fn record_console_fallback_speed(
    chosen: &crate::common::menu::SelectableItem,
    user_message: &str,
    reply: &str,
    elapsed: std::time::Duration,
) {
    if reply.trim().is_empty() {
        return;
    }
    let elapsed_ms = elapsed.as_secs_f64() * 1000.0;
    if elapsed_ms <= 0.0 {
        return;
    }
    let symbols = reply.chars().count();
    let symbols_s = symbols as f64 / elapsed.as_secs_f64().max(0.001);
    let provider = if chosen.endpoint.starts_with("http://") || chosen.endpoint.starts_with("https://") {
        if chosen.endpoint.contains("1232") {
            "gpui_text_editor_server"
        } else if chosen.endpoint.contains("1234") {
            "lmstudio"
        } else if chosen.endpoint.contains("11434") {
            "ollama"
        } else if chosen.endpoint.contains("8080") {
            "llamacpp_server"
        } else if chosen.endpoint.contains("kilo.ai") {
            "kilo_gateway"
        } else {
            "http_api"
        }
    } else {
        "console_fallback"
    };
    let row = crate::common::llama_wrapper::SpeedHistoryRow {
        ts: crate::common::llama_wrapper::now_secs(),
        model: chosen.model_name.clone(),
        quant: if chosen.endpoint.starts_with("http") { "api".to_string() } else { crate::common::llama_wrapper::quant_from_path(&chosen.endpoint) },
        provider: provider.to_string(),
        gpu_layers: 0,
        ctx: 0,
        peak_ctx: 0,
        kv_cache_type: None,
        flash_attn: false,
        reasoning: false,
        prefill_tokens: 0,
        gen_tokens: 0,
        t_decode_ms: elapsed_ms,
        tok_s: 0.0,
        symbols_s,
        chars_s: symbols_s,
        chars_per_tok: 0.0,
        prompt_chars: user_message.chars().count(),
        prompt_tokens: 0,
        extra_stats: Some(serde_json::json!({"fallback":"console_wall_time_no_provider_stats"}).to_string()),
    };
    if let Err(e) = crate::common::llama_wrapper::append_speed_row(row) {
        eprintln!("[speed] failed to collect fallback history: {e}");
    }
}

fn flush_speed_history() {
    if let Err(e) = crate::common::llama_wrapper::flush_speed_rows() {
        eprintln!("[speed] failed to write _benchmarks/speed_history.csv: {e}");
    }
}

impl crate::common::tools::ToolHost for ConsoleState {
    fn run_action(&self, command: &str, args: &str) -> String {
        match command {
            "select_provider_interactive" | "list_models" | "select_model" | "add_model" | "active_model" => {
                run_interactive_provider_selector(self, true);
                let active_desc = match self.active_model.borrow().as_ref() {
                    Some(it) => format!("{} ({})", it.model_name, it.provider_name),
                    None => "none".to_string(),
                };
                format!("switched active model to {}", active_desc)
            }
            "open" | "open_sig" => {
                match crate::common::menu::resolve_open_command(args.trim()) {
                    crate::common::menu::OpenCommandResult::Model { gguf_path } => {
                        let item = crate::common::menu::SelectableItem {
                            section_header: None,
                            display_label: format!("_models/{} — model: {}", gguf_path.display(), gguf_path.file_name().unwrap_or_default().to_string_lossy()),
                            endpoint: gguf_path.to_string_lossy().to_string(),
                            provider_name: "ffi".to_string(),
                            model_name: gguf_path.file_name().unwrap_or_default().to_string_lossy().to_string(),
                        };
                        *self.active_model.borrow_mut() = Some(item);
                        eprintln!("[console] Active model set to: {}", gguf_path.display());
                        format!("set {} as active model", gguf_path.display())
                    }
                    crate::common::menu::OpenCommandResult::OnlineModel { url, toml_path } => {
                        let item = crate::common::menu::SelectableItem {
                            section_header: None,
                            display_label: format!("online model in companion {}: {}", toml_path.display(), url),
                            endpoint: url.clone(),
                            provider_name: "online".to_string(),
                            model_name: url.clone(),
                        };
                        *self.active_model.borrow_mut() = Some(item);
                        eprintln!("[console] Active model set to online URL: {}", url);
                        format!("online model in companion {}: requires download from {}", toml_path.display(), url)
                    }
                    crate::common::menu::OpenCommandResult::Normal { path } => {
                        if path.exists() {
                            format!("opened {}", path.display())
                        } else {
                            format!("file not found: {}", path.display())
                        }
                    }
                    crate::common::menu::OpenCommandResult::Error(err) => err,
                    crate::common::menu::OpenCommandResult::FolderScanned { found } => {
                        let count = found.len();
                        eprintln!("[console] Scanned folder: found {} gguf model(s)", count);
                        format!("scanned folder: found {} gguf model(s)", count)
                    }
                }
            }
            "close" => "file closed".to_string(),
            "save" => "file saved".to_string(),
            "new_file" => {
                let name = args.trim();
                if name.is_empty() {
                    "new_file: missing name".to_string()
                } else {
                    format!("created new file: {}", name)
                }
            }
            "generate" => "agent started".to_string(),
            "speed_status" => {
                let in_mem = crate::common::llama_wrapper::speed_rows_collected_count();
                match crate::common::llama_wrapper::last_speed_save_point() {
                    Ok(Some(last)) => {
                        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(last.ts);
                        let dt = match t.duration_since(std::time::UNIX_EPOCH) {
                            Ok(d) => d,
                            Err(e) => std::time::Duration::from_secs(0),
                        };
                        let secs = dt.as_secs();
                        let ts_str = format!("{}s ago", secs);
                        format!(
                            "last saved: {} | provider={} model={} tok/s={:.1} sym/s={:.1} | in-memory={}",
                            ts_str, last.provider, last.model, last.tok_s, last.symbols_s, in_mem
                        )
                    }
                    Ok(None) => format!("no saved data yet | in-memory={}", in_mem),
                    Err(e) => format!("speed_status error: {e}"),
                }
            }
            "speed_flush" => {
                flush_speed_history();
                let in_mem = crate::common::llama_wrapper::speed_rows_collected_count();
                format!("flushed speed rows to CSV | remaining in-memory={}", in_mem)
            }
            "speed_discard" => {
                let n = crate::common::llama_wrapper::discard_speed_rows();
                format!("discarded {} in-memory speed rows", n)
            }
            _ => format!("[action] {} {}", command, args),
        }
    }
}

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

fn print_banner() {
    println!("╔══════════════════════════════════════╗");
    println!("║  gpui_text_editor v{} — Console Mode ║", APP_VERSION);
    println!("╚══════════════════════════════════════╝");
    println!("Type '@@' for interactive menu.");
    println!();
}



fn handle_command(state: &ConsoleState, input: &str) -> bool {
    // `@gpui {json}` is reserved for the shared GUI bridge. Ordinary text
    // keeps the existing console REPL behavior and is never interpreted as a
    // command merely because it happens to contain JSON.
    match crate::common::console_bridge::parse_command_line(input) {
        Ok(Some(envelope)) => {
            crate::common::console_bridge::ConsoleHub::global().publish_command_envelope(envelope);
            return true;
        }
        Err(err) => {
            eprintln!("[console-bridge] {err}");
            return true;
        }
        Ok(None) => {}
    }

    let trimmed = input.trim();
    if trimmed.is_empty() {
        return true;
    }

    if matches!(trimmed.to_ascii_lowercase().as_str(), "exit" | "quit") {
        return false;
    }

    if trimmed == "@@" {
        *state.menu.borrow_mut() = crate::common::menu::MenuSession::new(
            crate::common::menu::build_default_tree(),
        );
        state.menu.borrow_mut().open();
        print!("{}", state.menu.borrow().render_current());
        let _ = io::stdout().flush();
        return true;
    }

    if state.menu.borrow().is_open() {
        let step = state.menu.borrow_mut().feed(trimmed);
        if let Some(rest) = step.text.strip_prefix("[action] ") {
            let mut it = rest.splitn(2, ' ');
            let cmd = it.next().unwrap_or("").to_string();
            let args = it.next().unwrap_or("").to_string();
            let res = crate::common::tools::ToolHost::run_action(state, &cmd, &args);
            println!("{}", res);
        } else if !step.text.is_empty() {
            println!("{}", step.text);
        }

        if state.menu.borrow().is_open() {
            print!("{}", state.menu.borrow().render_current());
            let _ = io::stdout().flush();
        }
        return true;
    }

    // When a GUI bridge is live, plain chat typed in the terminal is
    // forwarded to the editor app instead of the legacy local REPL: the GUI
    // spawns a user card (block) for it, the whole canonical doc (chatML)
    // goes to the LLM, and the assistant answer card streams back — mirrored
    // into this console through the hub output pump. Menu/exit/`@@` stay
    // local so the terminal menu keeps working exactly as before.
    let hub = crate::common::console_bridge::ConsoleHub::global();
    if hub.has_command_subscribers() {
        static TTY_REQUEST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let request = format!("tty-{}", TTY_REQUEST.fetch_add(1, Ordering::Relaxed));
        hub.publish_command_envelope(crate::common::console_bridge::Envelope::new(
            crate::common::console_bridge::Message::ChatSubmit {
                request,
                text: trimmed.to_string(),
            },
        ));
        println!("[→ GUI] sent; the answer card streams below.");
        return true;
    }

    state.send_chat(trimmed);
    true
}

pub fn run_interactive_provider_selector(state: &ConsoleState, interactive: bool) {
    let mut include_online = true;
    if interactive {
        println!("[?] Include online providers (Kilo Gateway)?");
        println!("  [*] Yes");
        println!("  [2] No");
        print!("Select: ");
        let _ = io::stdout().flush();

        let mut resp1 = String::new();
        let _ = io::stdin().lock().read_line(&mut resp1);
        include_online = resp1.trim() != "2";
    }

    let items = crate::common::menu::discover_selectable_providers(include_online);
    crate::common::menu::print_provider_selector(&items);

    let idx = if interactive {
        print!("Select: ");
        let _ = io::stdout().flush();
        let mut resp2 = String::new();
        let _ = io::stdin().lock().read_line(&mut resp2);
        let sel = resp2.trim();
        if let Ok(num) = sel.parse::<usize>() {
            if num < items.len() {
                num
            } else {
                0
            }
        } else {
            0
        }
    } else {
        0
    };

    if let Some(chosen) = items.get(idx) {
        if chosen.provider_name == "custom" {
            print!("Enter model path (.gguf/.toml) or endpoint URL to add: ");
            let _ = io::stdout().flush();
            let mut custom_path = String::new();
            let _ = io::stdin().lock().read_line(&mut custom_path);
            let custom_str = custom_path.trim().trim_matches('"').trim_matches('\'');
            let model_name = if !custom_str.is_empty() {
                let result = crate::common::menu::resolve_open_command(custom_str);
                match result {
                    crate::common::menu::OpenCommandResult::Model { gguf_path } => {
                        let item = crate::common::menu::SelectableItem {
                            section_header: None,
                            display_label: gguf_path.file_name().unwrap_or_default().to_string_lossy().to_string(),
                            endpoint: gguf_path.to_string_lossy().to_string(),
                            provider_name: "ffi".to_string(),
                            model_name: gguf_path.file_name().unwrap_or_default().to_string_lossy().to_string(),
                        };
                        *state.active_model.borrow_mut() = Some(item);
                        gguf_path.file_name().unwrap_or_default().to_string_lossy().to_string()
                    }
                    crate::common::menu::OpenCommandResult::OnlineModel { url, .. } => {
                        let item = crate::common::menu::SelectableItem {
                            section_header: None,
                            display_label: url.clone(),
                            endpoint: url.clone(),
                            provider_name: "online".to_string(),
                            model_name: url.clone(),
                        };
                        *state.active_model.borrow_mut() = Some(item);
                        url.clone()
                    }
                    crate::common::menu::OpenCommandResult::FolderScanned { found } => {
                        let count = found.len();
                        eprintln!("[console] Scanned folder: found {} gguf model(s)", count);
                        if let Some(gguf_path) = found.first() {
                            let name = gguf_path.file_name().unwrap_or_default().to_string_lossy().to_string();
                            let item = crate::common::menu::SelectableItem {
                                section_header: None,
                                display_label: gguf_path.display().to_string(),
                                endpoint: gguf_path.to_string_lossy().to_string(),
                                provider_name: "custom".to_string(),
                                model_name: name.clone(),
                            };
                            *state.active_model.borrow_mut() = Some(item);
                            name
                        } else {
                            chosen.model_name.clone()
                        }
                    }
                    crate::common::menu::OpenCommandResult::Normal { path } => {
                        if path.exists() {
                            let disp = path.display().to_string();
                            let item = crate::common::menu::SelectableItem {
                                section_header: None,
                                display_label: disp.clone(),
                                endpoint: path.to_string_lossy().to_string(),
                                provider_name: "custom".to_string(),
                                model_name: disp.clone(),
                            };
                            *state.active_model.borrow_mut() = Some(item);
                            disp
                        } else {
                            eprintln!("file not found: {}", path.display());
                            chosen.model_name.clone()
                        }
                    }
                    crate::common::menu::OpenCommandResult::Error(err) => {
                        eprintln!("{}", err);
                        chosen.model_name.clone()
                    }
                }
            } else {
                *state.active_model.borrow_mut() = Some(chosen.clone());
                chosen.model_name.clone()
            };
            println!(
                "LM ready on `{}`\nWorking directory: {}\n",
                model_name,
                std::env::current_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "unknown".to_string())
            );
        } else {
            *state.active_model.borrow_mut() = Some(chosen.clone());
            println!(
                "LM ready on `{}`\nWorking directory: {}\n",
                chosen.model_name,
                std::env::current_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "unknown".to_string())
            );
        }
    }
}

pub fn run_console() {
    #[cfg(windows)]
    ensure_console();

    print_banner();

    // Console output is a subscription to the shared hub, not a second GUI
    // renderer. It lets GUI-originated stream events appear here immediately.
    // On a human terminal the events are rendered as a plain-text assistant
    // transcript (`assistant> ...`); when stdout is a pipe the versioned
    // `@gpui {json}` line protocol is kept for a PTY/machine bridge.
    let console_events = crate::common::console_bridge::ConsoleHub::global().subscribe_output();
    let stdout_is_tty = std::io::IsTerminal::is_terminal(&io::stdout());
    std::thread::spawn(move || {
        use crate::common::console_bridge::Message;
        let mut streaming: std::collections::HashSet<String> = std::collections::HashSet::new();
        while let Ok(event) = console_events.recv() {
            if !stdout_is_tty {
                match event.to_line() {
                    Ok(line) => { println!("{line}"); let _ = io::stdout().flush(); }
                    Err(err) => eprintln!("[console-bridge] failed to encode event: {err}"),
                }
                continue;
            }
            match event.message {
                Message::ChatDelta { request, text } => {
                    if streaming.insert(request) {
                        print!("\nassistant> ");
                    }
                    print!("{text}");
                    let _ = io::stdout().flush();
                }
                Message::ChatFinished { request } => {
                    if streaming.remove(&request) {
                        println!();
                    }
                    let _ = io::stdout().flush();
                }
                Message::ChatFailed { request, message } => {
                    if streaming.remove(&request) {
                        println!();
                    }
                    eprintln!("[-] {message}");
                }
                Message::GuiResult { ok, result, .. } => {
                    if !ok {
                        eprintln!("[-] {result}");
                    } else if !result.trim().is_empty() {
                        println!("{result}");
                    }
                }
                // ChatSubmit is our own forward (or the GUI user typing) —
                // the prompt itself is already visible; nothing to print.
                Message::ChatSubmit { .. } | Message::GuiCommand { .. } => {}
            }
        }
    });

    let stdin = io::stdin();
    let mut running = true;

    let build_mode = "console";
    let state = ConsoleState::new(APP_VERSION.to_string(), build_mode.to_string());

    run_interactive_provider_selector(&state, true);

    if crate::common::hermes_bridge::ask_use_hermes() {
        let active = state.active_model.borrow().clone();
        if let Some(active) = active {
            match crate::common::hermes_bridge::run_hermes_for_item(&active) {
                Ok(()) => {
                    flush_speed_history();
                    return;
                }
                Err(err) => {
                    eprintln!("\n[-] Hermes failed: {}", err);
                    eprintln!("[*] Continuing in direct console mode.\n");
                }
            }
        } else {
            eprintln!("\n[-] No active model/provider was selected for Hermes. Continuing in direct console mode.\n");
        }
    }

    while running {
        print!("you> ");
        let _ = io::stdout().flush();

        let mut line = String::new();
        match stdin.lock().read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                let line = line.trim().to_string();
                if line.is_empty() {
                    continue;
                }
                running = handle_command(&state, &line);
            }
            Err(e) => {
                eprintln!("Error reading input: {}", e);
                break;
            }
        }
    }

    flush_speed_history();

    // In the GUI flavor the REPL runs on a background thread while the editor
    // keeps going: hide the allocated console window on `exit` instead of
    // leaving a dead, non-typing terminal behind. A standalone console
    // process has no GUI bridge (no command subscribers) and is about to
    // exit anyway, so its window is left alone.
    #[cfg(windows)]
    if crate::common::console_bridge::ConsoleHub::global().has_command_subscribers() {
        hide_console();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `MOCK_CHAT_REPLY` is a process-wide env knob; tests that use it must
    /// not race each other (cargo runs tests on threads).
    static MOCK_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn test_console_agent_drives_menu_from_model_output() {
        // The model's own chat output invokes `@@`: inference stops at the
        // marker, selector options are injected, the mock answers each
        // selector with a number, and the run finishes with a normal answer.
        let _g = MOCK_ENV_LOCK.lock().unwrap();
        std::env::set_var(
            "MOCK_CHAT_REPLY",
            "I will open the menu.\n@@junk the model streamed past our stop\n7\n2\n2\nThe hex color is #aabbcc.",
        );
        let state = ConsoleState::new("test".to_string(), "console".to_string());
        let out = state.send_chat("pick a random hex color via the menu");
        std::env::remove_var("MOCK_CHAT_REPLY");
        assert!(out.contains("menu opened:"), "menu must open mid-answer:\n{out}");
        assert!(
            !out.contains("junk the model streamed past our stop"),
            "everything after @@ must be discarded:\n{out}"
        );
        assert!(
            out.contains("type a number to select command:"),
            "selector options must be injected:\n{out}"
        );
        assert!(
            out.contains("Reply with just the option number (1-12)."),
            "structured-answer directive missing:\n{out}"
        );
        assert!(out.contains("#aabbcc"), "menu result missing:\n{out}");
        assert!(
            out.contains("The hex color is #aabbcc."),
            "final answer missing:\n{out}"
        );
        // Raw menu markers never survive into the transcript.
        assert!(!out.contains("@@"), "marker must be consumed:\n{out}");
    }

    #[cfg(not(feature = "api-only"))]
    #[test]
    fn test_console_interactive_menu_and_open() {
        let dir = std::env::temp_dir();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let gguf_path = dir.join(format!("console_test_{}.gguf", nanos));
        let toml_path = dir.join("_models").join(format!("console_test_{}.toml", nanos));

        std::fs::write(&gguf_path, "test model").unwrap();

        let state = ConsoleState::new("test".to_string(), "console".to_string());

        // Open @@ menu
        assert!(handle_command(&state, "@@"));
        assert!(state.menu.borrow().is_open());

        // Choose open (1)
        assert!(handle_command(&state, "1"));
        assert!(state.menu.borrow().is_open());

        // Enter gguf path
        assert!(handle_command(&state, gguf_path.to_str().unwrap()));
        assert_eq!(
            state.active_model.borrow().as_ref().map(|it| it.endpoint.as_str()),
            Some(gguf_path.to_str().unwrap())
        );
        assert!(toml_path.exists());

        // Now test open through @@ menu
        let state2 = ConsoleState::new("test".to_string(), "console".to_string());
        assert!(handle_command(&state2, "@@"));
        assert!(handle_command(&state2, "1"));
        assert!(handle_command(&state2, toml_path.to_str().unwrap()));
        assert_eq!(
            state2.active_model.borrow().as_ref().map(|it| it.endpoint.as_str()),
            Some(gguf_path.to_str().unwrap())
        );
    }

    #[test]
    fn test_console_chat_and_model_switching_3_sources() {
        let _g = MOCK_ENV_LOCK.lock().unwrap();
        std::env::set_var("MOCK_CHAT_REPLY", "mock reply");
        let state = ConsoleState::new("test".to_string(), "console".to_string());
        run_interactive_provider_selector(&state, false);
        assert!(state.active_model.borrow().is_some());

        // regular text is chat
        assert!(handle_command(&state, "Hello! Tell me a joke."));

        // only @@ opens the menu at top level
        assert!(handle_command(&state, "@@"));
        assert!(state.menu.borrow().is_open());

        // choose model (9) from menu -> action closes menu
        assert!(handle_command(&state, "9"));
        assert!(!state.menu.borrow().is_open());

        // top-level commands like "models" are no longer exposed; they fall through to chat
        assert!(handle_command(&state, "models"));
        assert!(!state.menu.borrow().is_open());

        // open via @@ menu
        let dir = std::env::temp_dir();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let gguf_path = dir.join(format!("chat_test_{}.gguf", nanos));
        std::fs::write(&gguf_path, "gguf data").unwrap();

        assert!(handle_command(&state, "@@"));
        assert!(state.menu.borrow().is_open());
        assert!(handle_command(&state, "1")); // open
        assert!(state.menu.borrow().is_open());
        assert!(handle_command(&state, gguf_path.to_str().unwrap()));
        assert_eq!(
            state.active_model.borrow().as_ref().map(|it| it.endpoint.as_str()),
            Some(gguf_path.to_str().unwrap())
        );

        // chat with the newly switched model
        assert!(handle_command(&state, "How are you?"));
        std::env::remove_var("MOCK_CHAT_REPLY");
    }
}
