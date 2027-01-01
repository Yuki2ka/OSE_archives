use singletext_core::app::{sample_text, EditOrigin, SingleTextApp};
use singletext_core::llm::LlmProviderKind;
use std::env;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn print_help() {
	println!("SingleText console (GUI/Zed-free)");
	println!("Usage:");
	println!("  singletext-console [--file PATH] [--mock] [--send TEXT]");
	println!("  singletext-console --api BASE_URL MODEL [--api-key-env ENV] [--send TEXT]");
	println!("  singletext-console --provider-file _models/name.provider.json [--send TEXT]");
	println!("  singletext-console --interactive");
	println!("Commands in interactive mode:");
	println!("  /send TEXT     append a user turn and generate");
	println!("  /show          print current ChatML document");
	println!("  /save PATH     save current ChatML document");
	println!("  @@...          execute the same core @@ command path as editors");
}

#[derive(Default)]
struct Args {
	file: Option<PathBuf>,
	send: Option<String>,
	interactive: bool,
	mock: bool,
	api: Option<(String, String)>,
	api_key_env: Option<String>,
	provider_file: Option<PathBuf>,
	server: bool,
	help: bool,
}

fn parse_args() -> Args {
	let mut out = Args::default();
	let mut args = env::args().skip(1).peekable();
	while let Some(arg) = args.next() {
		match arg.as_str() {
			"-h" | "--help" => out.help = true,
			"--file" => out.file = args.next().map(PathBuf::from),
			"--send" => out.send = args.next(),
			"--interactive" | "-i" => out.interactive = true,
			"--mock" => out.mock = true,
			"--api" => {
				if let (Some(base), Some(model)) = (args.next(), args.next()) {
					out.api = Some((base, model));
				}
			}
			"--api-key-env" => out.api_key_env = args.next(),
			"--provider-file" => out.provider_file = args.next().map(PathBuf::from),
			"--server" => out.server = true,
			other => {
				if out.send.is_none() {
					out.send = Some(other.to_string());
				}
			}
		}
	}
	out
}

fn main() {
	let args = parse_args();
	if args.help {
		print_help();
		return;
	}
	if args.server {
		#[cfg(feature = "local-server")]
		println!("local-server feature is enabled; OpenAI bridge wiring is not yet exposed by rust_80 console");
		#[cfg(not(feature = "local-server"))]
		println!("local server unavailable: rebuild with --features local-server (this also enables llama-cpp)");
		return;
	}

	let initial = args.file.as_ref()
		.and_then(|p| std::fs::read_to_string(p).ok())
		.unwrap_or_else(sample_text);
	let mut app = SingleTextApp::new(&initial);

	if args.mock {
		app.llm_config.provider = LlmProviderKind::Mock;
		app.llm_status = "mock provider selected".to_string();
	}
	if let Some((base_url, model)) = args.api {
		app.llm_config.provider = LlmProviderKind::OpenAiCompat;
		app.llm_config.base_url = base_url;
		app.llm_config.model = model;
		app.llm_config.api_key_env = args.api_key_env;
		app.llm_status = "HTTP API provider selected".to_string();
	}
	if let Some(path) = args.provider_file.as_ref() {
		app.select_provider_file(path);
	}

	if let Some(text) = args.send.as_ref() {
		append_user_or_command(&mut app, text);
		run_generation(&mut app);
		println!("{}", app.serialize_document());
		app.persist_new_request_stats();
	}

	if args.interactive || args.send.is_none() {
		interactive(app);
	} else {
		app.persist_new_request_stats();
	}
}

fn append_user_or_command(app: &mut SingleTextApp, text: &str) {
	if text.trim_start().starts_with("@@") {
		let result = app.execute_command_line(text);
		println!("{result}");
	} else {
		app.append_chat_message("user", text, EditOrigin::System("console".to_string()));
	}
}

fn run_generation(app: &mut SingleTextApp) {
	app.start_llm_chat();
	while app.llm_busy {
		app.tick(Instant::now());
		std::thread::sleep(Duration::from_millis(16));
	}
	app.tick(Instant::now());
	eprintln!("{}", app.llm_status);
	if !app.request_stats.is_empty() {
		eprintln!("{}", app.stats_status);
	}
}

fn interactive(mut app: SingleTextApp) {
	println!("SingleText console ready. /help for commands.");
	// A reader thread feeds committed lines into a channel so the main loop
	// can (a) keep the app ticking while waiting for input and (b) DISCARD
	// lines typed while a blocking fetch is running (model scan / server
	// discovery) — without this, impatient keystrokes queue up and get applied
	// to the next menu screen, which the user does not expect.
	let (tx, rx) = mpsc::channel::<String>();
	{
		let stdin = io::stdin();
		std::thread::spawn(move || {
			for line in stdin.lock().lines() {
				let Ok(line) = line else { break; };
				if tx.send(line).is_err() {
					break;
				}
			}
		});
	}
	let interactive_tty = io::stdin().is_terminal();
	let mut stdout = io::stdout();
	loop {
		let line = match rx.recv_timeout(Duration::from_millis(120)) {
			Ok(line) => line,
			Err(mpsc::RecvTimeoutError::Timeout) => {
				// No input: keep the app live (background model scan, LLM
				// events). When the scan lands while the models submenu is
				// open, re-render it so the label shows the real count.
				if app.poll_model_scan().is_some() && app.command_menu.is_open() {
					println!("{}", app.menu_screen());
				}
				app.tick(Instant::now());
				continue;
			}
			Err(mpsc::RecvTimeoutError::Disconnected) => break,
		};
		let trimmed = line.trim();
		if trimmed == "/quit" || trimmed == "/exit" {
			break;
		} else if trimmed == "/help" {
			print_help();
		} else if trimmed == "/show" {
			println!("{}", app.serialize_document());
		} else if let Some(path) = trimmed.strip_prefix("/save ") {
			match std::fs::write(path.trim(), app.serialize_document()) {
				Ok(_) => println!("saved {}", path.trim()),
				Err(err) => println!("save failed: {err}"),
			}
		} else if let Some(text) = trimmed.strip_prefix("/send ") {
			append_user_or_command(&mut app, text);
			run_generation(&mut app);
			println!("{}", app.serialize_document());
		} else if trimmed.starts_with("@@") || app.command_menu.is_open() {
			// Before handling the line, drain a finished background model
			// scan: once discovery lands, re-print the current screen so the
			// models submenu label shows the real count (not "scanning...").
			if app.poll_model_scan().is_some() && app.command_menu.is_open() {
				println!("{}", app.menu_screen());
			}
			let result = app.execute_command_line(trimmed);
			// If the action blocked on a fetch, discard any lines typed during
			// that window (interactive terminal only — piped scripts keep
			// working, e.g. `printf '1\n1\n' | console`).
			if app.take_scan_wait() && interactive_tty {
				while rx.try_recv().is_ok() {}
			}
			if !result.trim().is_empty() {
				println!("{result}");
			}
		} else if !trimmed.is_empty() {
			// Match the GUI-toggled console behavior: ordinary terminal input
			// becomes a fresh user message and immediately enters the same
			// core LLM path as pressing SEND in the editor.
			app.append_chat_message("user", &line, EditOrigin::System("console".to_string()));
			run_generation(&mut app);
			println!("{}", app.serialize_document());
		}
		let _ = stdout.flush();
	}
	app.persist_new_request_stats();
}
