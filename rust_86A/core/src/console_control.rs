//! Native console toggle and terminal REPL used by GUI builds.
//!
//! Windows can allocate/show/hide a process console. On non-Windows platforms
//! the toggle is a no-op with a visible status message, while the same protocol
//! hub remains usable by standalone console builds or future PTY bridges.

use crate::console_bridge::{parse_command_line, ConsoleHub, Envelope, Message};
use std::io::{self, BufRead, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Once;

static CONSOLE_VISIBLE: AtomicBool = AtomicBool::new(false);
static START_CONSOLE_THREAD: Once = Once::new();
static TTY_REQUEST: AtomicU64 = AtomicU64::new(1);
static TTY_COMMAND: AtomicU64 = AtomicU64::new(1);
static TERMINAL_MENU_OPEN: AtomicBool = AtomicBool::new(false);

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
	eprintln!("Console window toggle is only supported on Windows; use the console package/PTY on this platform.");
	false
}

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
		let _ = visible;
	}
}

pub fn toggle_console() {
	if is_console_visible() {
		hide_console();
	} else {
		show_console();
		if is_console_visible() {
			start_console_repl_once();
		}
	}
}

#[cfg(windows)]
pub fn show_console() {
	ensure_console();
	unsafe {
		#[link(name = "user32")]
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
	eprintln!("Console window toggle is only supported on Windows; use `build-and-run-console.py` here.");
	CONSOLE_VISIBLE.store(false, Ordering::SeqCst);
}

#[cfg(windows)]
pub fn hide_console() {
	unsafe {
		#[link(name = "user32")]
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
	CONSOLE_VISIBLE.store(false, Ordering::SeqCst);
}

pub fn is_console_visible() -> bool {
	CONSOLE_VISIBLE.load(Ordering::SeqCst)
}

fn start_console_repl_once() {
	START_CONSOLE_THREAD.call_once(|| {
		std::thread::spawn(run_forwarding_console_repl);
	});
}

fn run_forwarding_console_repl() {
	print_console_banner();
	let output = ConsoleHub::global().subscribe_output();
	std::thread::spawn(move || pump_output(output));

	let stdin = io::stdin();
	loop {
		print!("you> ");
		let _ = io::stdout().flush();
		let mut line = String::new();
		match stdin.lock().read_line(&mut line) {
			Ok(0) => break,
			Ok(_) => {
				let trimmed = line.trim();
				if trimmed.is_empty() {
					continue;
				}
				if matches!(trimmed.to_ascii_lowercase().as_str(), "exit" | "quit") {
					hide_console();
					break;
				}
				if let Err(err) = forward_terminal_line(trimmed) {
					eprintln!("[console-bridge] {err}");
				}
			}
			Err(err) => {
				eprintln!("[console] read error: {err}");
				break;
			}
		}
	}
}

fn print_console_banner() {
	println!("SingleText GUI console");
	println!("- type plain text to create a new user message and send it to the GUI LLM path");
	println!("- type @@ help / @@ open PATH / @@ save PATH / @@ provider PATH for core commands");
	println!("- type exit to hide the console window");
}

fn forward_terminal_line(trimmed: &str) -> Result<(), String> {
	if let Some(envelope) = parse_command_line(trimmed)? {
		ConsoleHub::global().publish_command(envelope);
		return Ok(());
	}

	// Exactly like the FFI console: `@@` opens the menu, and while the menu is
	// open every following line is a menu answer, not a user chat message.
	if trimmed.starts_with("@@") || TERMINAL_MENU_OPEN.load(Ordering::SeqCst) {
		if trimmed == "@@" {
			TERMINAL_MENU_OPEN.store(true, Ordering::SeqCst);
		}
		let id = format!("tty-cmd-{}", TTY_COMMAND.fetch_add(1, Ordering::Relaxed));
		ConsoleHub::global().publish_command(Envelope::new(Message::GuiCommand {
			id,
			command: trimmed.to_string(),
			args: serde_json::Value::Null,
		}));
		return Ok(());
	}

	let request = format!("tty-{}", TTY_REQUEST.fetch_add(1, Ordering::Relaxed));
	ConsoleHub::global().publish_command(Envelope::new(Message::ChatSubmit {
		request,
		text: trimmed.to_string(),
	}));
	println!("[→ GUI] user message created; answer streams below.");
	Ok(())
}

fn pump_output(rx: std::sync::mpsc::Receiver<Envelope>) {
	let mut streaming: std::collections::HashSet<String> = std::collections::HashSet::new();
	while let Ok(event) = rx.recv() {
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
				if ok {
					if !result.trim().is_empty() {
						println!("{result}");
					}
				} else {
					eprintln!("[-] {result}");
				}
			}
			Message::MenuState { open } => {
				TERMINAL_MENU_OPEN.store(open, Ordering::SeqCst);
			}
			Message::ChatSubmit { .. } | Message::GuiCommand { .. } => {}
		}
	}
}
