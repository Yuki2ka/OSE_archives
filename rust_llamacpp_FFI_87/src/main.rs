mod common;
pub use common::console_bridge; // compatibility for entrypoints using crate::console_bridge
mod console;
mod inference;

#[cfg(feature = "gui")]
mod editor_app;
#[cfg(feature = "gui")]
mod perf;
#[cfg(feature = "gui")]
mod services;
#[cfg(feature = "gui")]
mod sync_doc;
#[cfg(feature = "gui")]
mod types;
#[cfg(feature = "gui")]
mod ui;

use crate::console::run_console;
use std::io::Write;

#[cfg(feature = "gui")]
use gpui::AppContext;

fn main() {
	crate::common::llama_wrapper::configure_logging();

	std::panic::set_hook(Box::new(|info| {
		let bt = std::backtrace::Backtrace::force_capture();
		let msg = format!("PANIC: {info}\nBacktrace:\n{bt}\n");
		let _ = std::fs::OpenOptions::new()
			.create(true)
			.append(true)
			.open("crash_backtrace.txt")
			.and_then(|mut f| f.write_all(msg.as_bytes()));
		eprintln!("{msg}");
	}));

	let args: Vec<String> = std::env::args().collect();

	// `--verbose` / `--debug` turns on developer diagnostics (`dbg_log!`,
	// `[menu]` traces, `[resolve]` traces). Off by default so normal users
	// see a clean console; togglable at runtime from the GUI toolbar.
	if args.iter().any(|a| a == "--verbose" || a == "--debug") {
		crate::common::llama_wrapper::set_verbose(true);
	}

	#[cfg(all(feature = "server", not(feature = "api-only")))]
	if let Some(server_args) = crate::common::openai_server::parse_server_args(&args) {
		let model_path = match server_args.model_path {
			Some(p) => p,
			None => match std::env::var("LLAMA_MODEL_PATH") {
				Ok(p) if !p.trim().is_empty() => p,
				_ => {
					eprintln!("[server] No --model supplied; choose a local GGUF for the HTTP bridge.");
					let state = crate::console::ConsoleState::new(
						env!("CARGO_PKG_VERSION").to_string(),
						"server".to_string(),
					);
					crate::console::run_interactive_provider_selector(&state, true);
					let active = state.active_model.borrow().clone();
					match active {
						Some(item)
							if !item.endpoint.starts_with("http://")
								&& !item.endpoint.starts_with("https://") => item.endpoint,
						Some(item) => {
							eprintln!(
								"[server] The built-in bridge wraps a local GGUF, but `{}` is an HTTP provider. Choose a .gguf or pass --model <path>.",
								item.display_label
							);
							std::process::exit(2);
						}
						None => crate::common::llama_wrapper::LlamaParams::default().model_path,
					}
				}
			},
		};
		if let Err(err) = crate::common::openai_server::run_for_model(&model_path, server_args.port) {
			eprintln!("[server] {err}");
			std::process::exit(1);
		}
		return;
	}

	#[cfg(not(all(feature = "server", not(feature = "api-only"))))]
	if args.iter().any(|a| a == "--server" || a == "--http-server" || a == "server") {
		eprintln!("The HTTP bridge is not compiled in. Rebuild with `--features server`.");
		std::process::exit(2);
	}

	#[cfg(feature = "gui")]
	{
		if args.iter().any(|a| a == "--console") {
			run_console();
			return;
		}

		// On Windows a console-subsystem exe starts with a dead, black console
		// window attached. Hide it immediately unless the user asked to start
		// with the console open (`--console-visible` / `--show-console`); the
		// Console toolbar button always toggles it later.
		let console_visible = args
			.iter()
			.any(|a| a == "--console-visible" || a == "--show-console");
		crate::console::apply_console_startup_mode(console_visible);

		let app = gpui_platform::application();

		app.run(move |cx| {
			gpui_component::init(cx);

			cx.spawn(async move |cx| {
				cx.open_window(gpui::WindowOptions::default(), |window, cx| {
					let view = cx.new(|cx| editor_app::EditorApp::new(window, cx));
					cx.new(|cx| gpui_component::Root::new(view, window, cx))
				})
				.expect("Failed to open window");
			})
			.detach();
		});
	}

	#[cfg(not(feature = "gui"))]
	{
		run_console();
	}
}
