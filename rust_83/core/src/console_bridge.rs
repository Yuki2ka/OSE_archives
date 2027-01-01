//! Shared console/GUI bridge.
//!
//! This is intentionally GUI-framework independent. A terminal thread publishes
//! typed chat/commands into `ConsoleHub::commands`; `SingleTextApp::tick` drains
//! that queue and mutates the canonical document through normal core actions.
//! Provider deltas are mirrored back through `ConsoleHub::outputs`.

use serde::{Deserialize, Serialize};
use std::sync::{mpsc, Arc, Mutex, OnceLock};

pub const PREFIX: &str = "@gpui ";
pub const VERSION: u8 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
	ChatSubmit { request: String, text: String },
	ChatDelta { request: String, text: String },
	ChatFinished { request: String },
	ChatFailed { request: String, message: String },
	GuiCommand { id: String, command: String, #[serde(default)] args: serde_json::Value },
	GuiResult { id: String, ok: bool, result: String },
	MenuState { open: bool },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Envelope {
	pub v: u8,
	#[serde(flatten)]
	pub message: Message,
}

impl Envelope {
	pub fn new(message: Message) -> Self {
		Self { v: VERSION, message }
	}

	pub fn to_line(&self) -> Result<String, serde_json::Error> {
		Ok(format!("{PREFIX}{}", serde_json::to_string(self)?))
	}
}

/// Parse only explicitly prefixed protocol lines. Ordinary user chat is never
/// interpreted as JSON merely because it looks like JSON.
pub fn parse_command_line(line: &str) -> Result<Option<Envelope>, String> {
	let trimmed = line.trim();
	let Some(json) = trimmed.strip_prefix(PREFIX) else { return Ok(None); };
	let env: Envelope = serde_json::from_str(json).map_err(|e| format!("invalid @gpui JSON: {e}"))?;
	if env.v != VERSION {
		return Err(format!("unsupported @gpui protocol version: {}", env.v));
	}
	match env.message {
		Message::GuiCommand { .. } | Message::ChatSubmit { .. } => Ok(Some(env)),
		_ => Err("terminal accepts only gui_command or chat_submit messages".into()),
	}
}

#[derive(Default)]
pub struct ConsoleHub {
	outputs: Mutex<Vec<mpsc::Sender<Envelope>>>,
	commands: Mutex<Vec<mpsc::Sender<Envelope>>>,
}

impl ConsoleHub {
	pub fn global() -> &'static Arc<Self> {
		static HUB: OnceLock<Arc<ConsoleHub>> = OnceLock::new();
		HUB.get_or_init(|| Arc::new(ConsoleHub::default()))
	}

	pub fn subscribe_output(&self) -> mpsc::Receiver<Envelope> {
		self.subscribe(&self.outputs)
	}

	pub fn subscribe_command(&self) -> mpsc::Receiver<Envelope> {
		self.subscribe(&self.commands)
	}

	fn subscribe(&self, list: &Mutex<Vec<mpsc::Sender<Envelope>>>) -> mpsc::Receiver<Envelope> {
		let (tx, rx) = mpsc::channel();
		list.lock().expect("console hub lock").push(tx);
		rx
	}

	pub fn publish_output(&self, message: Message) {
		self.publish(&self.outputs, Envelope::new(message));
	}

	pub fn publish_command(&self, envelope: Envelope) {
		self.publish(&self.commands, envelope);
	}

	pub fn has_command_subscribers(&self) -> bool {
		!self.commands.lock().expect("console hub lock").is_empty()
	}

	pub fn has_output_subscribers(&self) -> bool {
		!self.outputs.lock().expect("console hub lock").is_empty()
	}

	fn publish(&self, list: &Mutex<Vec<mpsc::Sender<Envelope>>>, env: Envelope) {
		let mut sinks = list.lock().expect("console hub lock");
		sinks.retain(|tx| tx.send(env.clone()).is_ok());
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn ordinary_text_is_not_protocol() {
		assert_eq!(parse_command_line("{\"type\":\"gui_command\"}").unwrap(), None);
	}

	#[test]
	fn forwarded_console_chat_reaches_command_subscriber() {
		let hub = ConsoleHub::default();
		let rx = hub.subscribe_command();
		hub.publish_command(Envelope::new(Message::ChatSubmit {
			request: "tty-1".into(),
			text: "hello".into(),
		}));
		match rx.recv().unwrap().message {
			Message::ChatSubmit { request, text } => {
				assert_eq!(request, "tty-1");
				assert_eq!(text, "hello");
			}
			other => panic!("unexpected message {other:?}"),
		}
	}
}
