//! Core interactive `@@` menu.
//!
//! This mirrors the important behaviour from `rust_llamacpp_FFI`: typing a line
//! that is exactly `@@` opens a numbered menu; the next lines are either numbers
//! or free text prompts; actions are returned as typed command requests for the
//! app to execute on the main/core owner.

use std::path::Path;
use std::sync::Arc;

use crate::llm::{discover_all_model_sources, ModelSourceItem};

pub enum Node {
	Menu { prompt: String, options: Vec<(String, Node)> },
	Ask { prompt: String, next: Arc<dyn Fn(&str) -> Node + Send + Sync>, feed_empty: bool },
	Action { command: String, args: String },
	Done(String),
	Say(String),
}

impl Clone for Node {
	fn clone(&self) -> Self {
		match self {
			Node::Menu { prompt, options } => Node::Menu { prompt: prompt.clone(), options: options.clone() },
			Node::Ask { prompt, next, feed_empty } => Node::Ask { prompt: prompt.clone(), next: next.clone(), feed_empty: *feed_empty },
			Node::Action { command, args } => Node::Action { command: command.clone(), args: args.clone() },
			Node::Done(text) => Node::Done(text.clone()),
			Node::Say(text) => Node::Say(text.clone()),
		}
	}
}

pub fn text(value: impl Into<String>) -> Node { Node::Done(value.into()) }
pub fn say(value: impl Into<String>) -> Node { Node::Say(value.into()) }
pub fn action(command: &str, args: &str) -> Node { Node::Action { command: command.into(), args: args.into() } }
pub fn ask(prompt: &str, f: impl Fn(&str) -> Node + Send + Sync + 'static) -> Node {
	Node::Ask { prompt: prompt.into(), next: Arc::new(f), feed_empty: false }
}

pub struct MenuBuilder {
	prompt: String,
	options: Vec<(String, Node)>,
}

impl MenuBuilder {
	pub fn new(prompt: &str) -> Self { Self { prompt: prompt.into(), options: Vec::new() } }
	pub fn item(mut self, label: &str, node: Node) -> Self { self.options.push((label.into(), node)); self }
	pub fn ask_item(self, label: &str, prompt: &str, f: impl Fn(&str) -> Node + Send + Sync + 'static) -> Self {
		self.item(label, ask(prompt, f))
	}
	pub fn say_item(self, label: &str, value: &str) -> Self { self.item(label, say(value)) }
	pub fn build(self) -> Node { Node::Menu { prompt: self.prompt, options: self.options } }
}

enum Awaiting {
	Choice { prompt: String, options: Vec<(String, Node)> },
	Text { prompt: String, next: Arc<dyn Fn(&str) -> Node + Send + Sync>, feed_empty: bool },
}

pub struct MenuSession {
	root: Node,
	current: Option<Awaiting>,
}

pub struct Step {
	pub text: String,
	pub closed: bool,
}


#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerConstraint {
	None,
	Choice(usize),
	Line,
}

impl AnswerConstraint {
	pub fn gbnf(&self) -> Option<String> {
		match self {
			AnswerConstraint::None => None,
			AnswerConstraint::Choice(n) if *n > 0 => {
				let alts = (1..=*n).map(|i| format!("\"{i}\"")).collect::<Vec<_>>().join(" | ");
				Some(format!("root ::= choice\nchoice ::= {alts}\n"))
			}
			AnswerConstraint::Choice(_) => None,
			AnswerConstraint::Line => Some("root ::= [^\\r\\n]*\n".to_string()),
		}
	}

	pub fn json_response_format(&self) -> Option<serde_json::Value> {
		match self {
			AnswerConstraint::Choice(n) if *n > 0 => {
				let options: Vec<String> = (1..=*n).map(|i| i.to_string()).collect();
				Some(serde_json::json!({
					"type": "json_schema",
					"json_schema": {
						"name": "menu_choice",
						"strict": true,
						"schema": { "type": "string", "enum": options }
					}
				}))
			}
			_ => None,
		}
	}

	pub fn accepts(&self, line: &str) -> bool {
		match self {
			AnswerConstraint::None => true,
			AnswerConstraint::Choice(n) => line.trim().parse::<usize>().map(|v| v >= 1 && v <= *n).unwrap_or(false),
			AnswerConstraint::Line => !line.contains('\n') && !line.contains('\r'),
		}
	}

	pub fn directive(&self) -> Option<String> {
		match self {
			AnswerConstraint::None => None,
			AnswerConstraint::Choice(n) if *n > 0 => Some(format!("Reply with just the option number (1-{n}).")),
			AnswerConstraint::Line => Some("Reply with a single line of text.".to_string()),
			_ => None,
		}
	}
}

impl MenuSession {
	pub fn new(root: Node) -> Self { Self { root, current: None } }
	pub fn default_tree() -> Self { Self::new(build_default_tree()) }
	pub fn is_open(&self) -> bool { self.current.is_some() }
	pub fn expects_number(&self) -> bool { matches!(self.current, Some(Awaiting::Choice { .. })) }
	pub fn choice_count(&self) -> usize {
		match &self.current { Some(Awaiting::Choice { options, .. }) => options.len(), _ => 0 }
	}
	pub fn wants_blank_lines(&self) -> bool { matches!(self.current, Some(Awaiting::Text { feed_empty: true, .. })) }

	pub fn answer_constraint(&self) -> AnswerConstraint {
		if !self.is_open() {
			AnswerConstraint::None
		} else if self.expects_number() {
			AnswerConstraint::Choice(self.choice_count())
		} else if self.wants_blank_lines() {
			AnswerConstraint::None
		} else {
			AnswerConstraint::Line
		}
	}

	pub fn render_current_with_directive(&self) -> String {
		let screen = self.render_current();
		match self.answer_constraint().directive() {
			Some(d) => format!("{screen}{d}\n"),
			None => screen,
		}
	}

	pub fn open(&mut self) -> Step {
		let root = self.root.clone();
		self.transition(root)
	}

	pub fn feed(&mut self, line: &str) -> Step {
		let raw_line = line;
		let line = line.trim();
		let prior = self.current.take();
		match prior {
			None => Step { text: "(no menu open — type @@ to open it)".into(), closed: true },
			Some(Awaiting::Choice { prompt, mut options }) => match line.parse::<usize>() {
				Ok(n) if n >= 1 && n <= options.len() => {
					let (_label, node) = options.swap_remove(n - 1);
					self.transition_with(node, Some(Awaiting::Choice { prompt, options }))
				}
				_ => {
					let len = options.len();
					self.current = Some(Awaiting::Choice { prompt, options });
					Step { text: format!("please type a number 1..{len}"), closed: false }
				}
			},
			Some(Awaiting::Text { prompt, next, feed_empty }) => {
				let input = if feed_empty { raw_line } else { line };
				let node = next(input);
				self.transition_with(node, Some(Awaiting::Text { prompt, next, feed_empty }))
			}
		}
	}

	fn transition_with(&mut self, node: Node, prior: Option<Awaiting>) -> Step {
		match node {
			Node::Say(s) => { self.current = prior; Step { text: s, closed: false } }
			other => { self.current = None; self.transition(other) }
		}
	}

	fn transition(&mut self, node: Node) -> Step {
		match node {
			Node::Menu { prompt, options } => { self.current = Some(Awaiting::Choice { prompt, options }); Step { text: String::new(), closed: false } }
			Node::Ask { prompt, next, feed_empty } => { self.current = Some(Awaiting::Text { prompt, next, feed_empty }); Step { text: String::new(), closed: false } }
			Node::Action { command, args } => { self.current = None; Step { text: format!("[action] {command} {args}"), closed: true } }
			Node::Done(s) => { self.current = None; Step { text: s, closed: true } }
			Node::Say(s) => Step { text: s, closed: false },
		}
	}

	pub fn render_current(&self) -> String {
		match &self.current {
			Some(Awaiting::Choice { prompt, options }) => {
				let mut out = String::new();
				out.push_str(prompt);
				out.push('\n');
				for (i, (label, _)) in options.iter().enumerate() {
					if label.starts_with('[') {
						out.push_str(&format!("  {}\n", label));
					} else {
						out.push_str(&format!("  [{}] {}\n", i + 1, label));
					}
				}
				out
			}
			Some(Awaiting::Text { prompt, .. }) => format!("{}\n", prompt),
			None => String::new(),
		}
	}
}

fn trim_path(raw: &str) -> String {
	let mut s = raw.trim().to_string();
	while s.len() >= 2 && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\''))) {
		s = s[1..s.len() - 1].trim().to_string();
	}
	s
}

fn is_model_config(path: &std::path::Path) -> bool {
	path.extension().and_then(|e| e.to_str()).map_or(false, |e| {
		e.eq_ignore_ascii_case("gguf") || e.eq_ignore_ascii_case("toml") || e.eq_ignore_ascii_case("json")
	})
}

pub fn build_models_menu() -> Node {
	let base = Path::new("_models");
	let sources = discover_all_model_sources(base);
	let count = sources.len();
	let mut options = Vec::new();
	options.push((format!("[*]  list models ({count} found)"), build_model_list_submenu(&sources)));
	options.push(( "[2] add model by path".to_string(), ask("model .json/.toml/.gguf path:", |p| action("model", &trim_path(p))) ));
	options.push(( "[3] enable server".to_string(), action("discover_providers", "")));
	Node::Menu {
		prompt: "model command:".to_string(),
		options,
	}
}

fn build_model_list_submenu(sources: &[ModelSourceItem]) -> Node {
    let mut files = Vec::new();
    let mut servers = Vec::new();
    let mut online = Vec::new();
    for source in sources {
        match source.source.as_str() {
            "folder" => files.push(source),
            s if s.starts_with("local:") => servers.push(source),
            "kilo" => online.push(source),
            _ => files.push(source),
        }
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    servers.sort_by(|a, b| a.name.cmp(&b.name));
    online.sort_by(|a, b| a.name.cmp(&b.name));

    let mut options = Vec::new();
    let mut is_first = true;
    for source in files.iter().chain(servers.iter()).chain(online.iter()) {
        let label = if is_first {
            is_first = false;
            format!("[*] {} ({})", source.name, source.detail)
        } else {
            format!("{} ({})", source.name, source.detail)
        };
        let node = if source.source == "folder" {
            action("model", &source.endpoint)
        } else {
            say(format!("{}: {} ({})", source.source, source.name, source.endpoint))
        };
        options.push((label, node));
    }
    if options.is_empty() {
        options.push(("(no models found)".to_string(), say("no models found")));
    }
    Node::Menu {
        prompt: format!("{} model(s):", sources.len()),
        options,
    }
}

pub fn build_default_tree() -> Node {
	MenuBuilder::new("type a number to select command:")
		.item("open", ask("Path or file name to open or create:", |path| {
			if path.trim().is_empty() { return text("open: missing path"); }
			let path = trim_path(path);
			let p = std::path::Path::new(&path);
			if is_model_config(p) { return action("open", &path); }
			if p.exists() { action("open", &path) } else {
				MenuBuilder::new(&format!("'{path}' not found — create a new file?"))
					.item("create new file", action("new_file", &path))
					.item("cancel", text("cancelled"))
					.build()
			}
		}))
		.item("close", action("close", ""))
		.item("save", action("save", ""))
		.say_item("ping", "pong (still on the menu)")
		.ask_item("search", "search query:", |q| text(format!("searching for `{}`", q)))
		.item("generate", action("generate", ""))
		.item("rand", MenuBuilder::new("what random?")
			.ask_item("float", "scale (max)?", |s| {
				let mx: f64 = s.trim().parse().unwrap_or(1.0);
				let frac = (std::time::SystemTime::now()
					.duration_since(std::time::UNIX_EPOCH)
					.map(|d| d.as_nanos())
					.unwrap_or(0) % 1_000_000_000) as f64 / 1_000_000_000.0;
				text(format!("{:.6}", frac * mx))
			})
			.item("color", MenuBuilder::new("format?")
				.item("str", text("yellow"))
				.item("hex", text("#aabbcc"))
				.build())
			.build())
		.item("model", build_models_menu())
		.item("speed status", action("speed_status", ""))
		.item("speed flush", action("speed_flush", ""))
		.item("speed discard", action("speed_discard", ""))
		.build()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn menu_opens_and_rejects_bad_choice() {
		let mut s = MenuSession::default_tree();
		s.open();
		assert!(s.render_current().contains("type a number"));
		let step = s.feed("asd1");
		assert!(step.text.contains("please type a number"));
		assert!(s.is_open());
	}

	#[test]
	fn ping_says_and_stays_open() {
		let mut s = MenuSession::default_tree();
		s.open();
		let step = s.feed("4");
		assert_eq!(step.text, "pong (still on the menu)");
		assert!(!step.closed);
		assert!(s.is_open());
	}
}
