//! Versioned JSON-lines protocol used by the native console/PTY bridge.
//! Only `@gpui {json}` input is interpreted as a GUI command.
use serde::{Deserialize, Serialize};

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
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Envelope {
    pub v: u8,
    #[serde(flatten)]
    pub message: Message,
}

impl Envelope {
    pub fn new(message: Message) -> Self { Self { v: VERSION, message } }
    pub fn to_line(&self) -> Result<String, serde_json::Error> {
        Ok(format!("{PREFIX}{}", serde_json::to_string(self)?))
    }
}

/// Parses only explicitly prefixed protocol lines. Ordinary terminal input is
/// deliberately never parsed as JSON or treated as an application command.
pub fn parse_command_line(line: &str) -> Result<Option<Envelope>, String> {
    let trimmed = line.trim();
    let Some(json) = trimmed.strip_prefix(PREFIX) else { return Ok(None) };
    let env: Envelope = serde_json::from_str(json).map_err(|e| format!("invalid @gpui JSON: {e}"))?;
    if env.v != VERSION { return Err(format!("unsupported @gpui protocol version: {}", env.v)); }
    match env.message {
        Message::GuiCommand { .. } | Message::ChatSubmit { .. } => Ok(Some(env)),
        _ => Err("terminal accepts only gui_command or chat_submit messages".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn does_not_interpret_ordinary_text() { assert_eq!(parse_command_line("{\"type\":\"gui_command\"}").unwrap(), None); }
    #[test] fn round_trip_command() {
        let input = Envelope::new(Message::GuiCommand { id: "7".into(), command: "open".into(), args: serde_json::json!({"path":"a.md"}) });
        assert_eq!(parse_command_line(&input.to_line().unwrap()).unwrap(), Some(input));
    }
}
