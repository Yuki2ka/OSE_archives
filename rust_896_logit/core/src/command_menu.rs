//! Core interactive `@@` menu.
//!
//! This mirrors the important behaviour from `rust_llamacpp_FFI`: typing a line
//! that is exactly `@@` opens a numbered menu; the next lines are either numbers
//! or free text prompts; actions are returned as typed command requests for the
//! app to execute on the main/core owner.

use std::sync::Arc;

use crate::llm::ModelSourceItem;

/// A numbered choice entry. `section` is an optional separator header printed
/// above the entry; consecutive entries sharing a section only print it once
/// (e.g. `------ online - Kilo Gateway ------`).
#[derive(Clone)]
pub struct MenuOption {
	pub label: String,
	pub section: Option<String>,
	pub node: Node,
}

pub enum Node {
	/// Numbered choices. `options[n]` is selected by typing `n + 1`.
	///
	/// `fallback` (an option index, usually `0`) makes the *first* option the
	/// any-key default: a blank line or any non-numeric answer selects it
	/// instead of erroring ("[*] ..." convention). `None` keeps the strict
	/// "please type a number 1..N" behavior.
	///
	/// `id` optionally tags the menu (e.g. `"models"`) so the app can rebuild
	/// its options in place (live counts / dynamic labels) via
	/// [`MenuSession::refresh_models_menu`].
	Menu {
		prompt: String,
		options: Vec<MenuOption>,
		id: Option<String>,
		fallback: Option<usize>,
	},
	/// Free-text step. `next(line)` computes the next node (may branch on the
	/// input — that is what makes the tree dynamic).
	///
	/// `feed_empty` controls whether a **blank** line is delivered to `next`.
	/// Normally blank lines are ignored (the editor never feeds them), but a
	/// multi-line accumulating step (e.g. "read functions", terminated by a
	/// blank line) sets this so it can see the empty terminator.
	Ask {
		prompt: String,
		next: Arc<dyn Fn(&str) -> Node + Send + Sync>,
		feed_empty: bool,
	},
	/// A side effect, dispatched to the host (e.g. open/save/close). Closes.
	Action { command: String, args: String },
	/// Terminal text, inserted as the result. Closes.
	Done(String),
	/// A result that is shown but does NOT leave the current menu.
	Say(String),
}

impl Clone for Node {
	fn clone(&self) -> Self {
		match self {
			Node::Menu { prompt, options, id, fallback } => Node::Menu {
				prompt: prompt.clone(),
				options: options.clone(),
				id: id.clone(),
				fallback: *fallback,
			},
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
	options: Vec<MenuOption>,
	id: Option<String>,
	fallback: Option<usize>,
}

impl MenuBuilder {
	pub fn new(prompt: &str) -> Self { Self { prompt: prompt.into(), options: Vec::new(), id: None, fallback: None } }
	pub fn item(mut self, label: impl Into<String>, node: Node) -> Self { self.options.push(MenuOption { label: label.into(), section: None, node }); self }
	/// Append an entry under a section separator header (rendered as
	/// `  ------ <section> ------` before the first entry of that section).
	pub fn item_in_section(mut self, section: &str, label: impl Into<String>, node: Node) -> Self {
		self.options.push(MenuOption { label: label.into(), section: Some(section.to_string()), node });
		self
	}
	/// Tag the menu with an id so the host can rebuild its options in place.
	pub fn id(mut self, id: &str) -> Self { self.id = Some(id.into()); self }
	/// Make the option at `index` (usually 0) the any-key fallback: blank or
	/// non-numeric input selects it instead of erroring.
	pub fn fallback(mut self, index: usize) -> Self { self.fallback = Some(index); self }
	pub fn ask_item(self, label: &str, prompt: &str, f: impl Fn(&str) -> Node + Send + Sync + 'static) -> Self {
		self.item(label, ask(prompt, f))
	}
	pub fn say_item(self, label: &str, value: &str) -> Self { self.item(label, say(value)) }
	pub fn build(self) -> Node {
		Node::Menu { prompt: self.prompt, options: self.options, id: self.id, fallback: self.fallback }
	}
}

enum Awaiting {
	Choice { prompt: String, options: Vec<MenuOption>, id: Option<String>, fallback: Option<usize> },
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
	/// A numbered choice. `any_key` means the *first* option is the any-key
	/// default (blank / non-numeric answers select it) — the "[*]" convention.
	Choice { count: usize, any_key: bool },
	Line,
}

impl AnswerConstraint {
	pub fn gbnf(&self) -> Option<String> {
		match self {
			AnswerConstraint::None => None,
			AnswerConstraint::Choice { count, .. } if *count > 0 => {
				let alts = (1..=*count).map(|i| format!("\"{i}\"")).collect::<Vec<_>>().join(" | ");
				Some(format!("root ::= choice\nchoice ::= {alts}\n"))
			}
			AnswerConstraint::Choice { .. } => None,
			AnswerConstraint::Line => Some("root ::= [^\\r\\n]*\n".to_string()),
		}
	}

	pub fn json_response_format(&self) -> Option<serde_json::Value> {
		match self {
			AnswerConstraint::Choice { count, .. } if *count > 0 => {
				let options: Vec<String> = (1..=*count).map(|i| i.to_string()).collect();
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
			AnswerConstraint::Choice { count, any_key } => {
				if line.trim().parse::<usize>().map(|v| v >= 1 && v <= *count).unwrap_or(false) {
					return true;
				}
				// Any-key fallback: the answer still maps to option 1.
				*any_key && !line.trim().is_empty()
			}
			AnswerConstraint::Line => !line.contains('\n') && !line.contains('\r'),
		}
	}

	pub fn directive(&self) -> Option<String> {
		match self {
			AnswerConstraint::None => None,
			AnswerConstraint::Choice { count, any_key } if *count > 0 => {
				if *any_key {
					Some(format!("Reply with the option number (1-{count}) or any key for option 1."))
				} else {
					Some(format!("Reply with just the option number (1-{count})."))
				}
			}
			AnswerConstraint::Choice { .. } => None,
			AnswerConstraint::Line => Some("Reply with a single line of text.".to_string()),
		}
	}
}

impl MenuSession {
	pub fn new(root: Node) -> Self { Self { root, current: None } }
	pub fn default_tree() -> Self { Self::new(build_default_tree()) }
	/// Tree with live model-menu state (cached discover count + server flag).
	/// The models submenu shows its count and enable/disable label from these;
	/// `scanning` appends the "{scanning... wait for scan end}" hint.
	pub fn tree_for(model_count: usize, server_enabled: bool, scanning: bool) -> Self {
		Self::new(build_default_tree_with(model_count, server_enabled, scanning))
	}
	pub fn is_open(&self) -> bool { self.current.is_some() }
	pub fn expects_number(&self) -> bool { matches!(self.current, Some(Awaiting::Choice { .. })) }
	pub fn choice_count(&self) -> usize {
		match &self.current { Some(Awaiting::Choice { options, .. }) => options.len(), _ => 0 }
	}
	/// Whether the pending numbered screen uses the "[*]" any-key fallback
	/// (blank / non-numeric input selects option 1 instead of erroring).
	pub fn any_key_fallback(&self) -> bool {
		matches!(&self.current, Some(Awaiting::Choice { fallback: Some(_), .. }))
	}
	pub fn wants_blank_lines(&self) -> bool { matches!(self.current, Some(Awaiting::Text { feed_empty: true, .. })) }

	/// Rebuild the models submenu's options in place (used by the app when a
	/// background discovery updates the model count, or the server toggle
	/// flips). No-op — returns false — unless the models submenu is the
	/// currently-awaiting screen.
	pub fn refresh_models_menu(&mut self, count: usize, server_enabled: bool, scanning: bool) -> bool {
		let is_models = matches!(
			&self.current,
			Some(Awaiting::Choice { id: Some(id), .. }) if id == "models"
		);
		if !is_models {
			return false;
		}
		let options = match build_models_menu(count, server_enabled, scanning) {
			Node::Menu { options, .. } => options,
			_ => return false,
		};
		if let Some(Awaiting::Choice { options: current, .. }) = &mut self.current {
			*current = options;
		}
		true
	}

	/// Swap the currently-awaiting screen for a different node (used by the
	/// app to open a dynamically-built submenu, e.g. the models list). The
	/// returned step keeps the menu open so the caller re-renders the screen.
	pub fn replace_current(&mut self, node: Node) -> Step {
		self.current = None;
		self.transition(node)
	}

	pub fn answer_constraint(&self) -> AnswerConstraint {
		if !self.is_open() {
			AnswerConstraint::None
		} else if self.expects_number() {
			match &self.current {
				Some(Awaiting::Choice { options, fallback, .. }) => AnswerConstraint::Choice {
					count: options.len(),
					any_key: fallback.is_some(),
				},
				_ => AnswerConstraint::None,
			}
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
			Some(Awaiting::Choice { prompt, mut options, id, fallback }) => {
				match line.parse::<usize>() {
					Ok(n) if n >= 1 && n <= options.len() => {
						let node = options.swap_remove(n - 1).node;
						self.transition_with(node, Some(Awaiting::Choice { prompt, options, id, fallback }))
					}
					_ => {
						// Any-key fallback: blank / non-numeric input selects the
						// fallback option (the "[*]" default), else keep the
						// screen and explain.
						if let Some(fb) = fallback {
							if fb < options.len() {
								let node = options.swap_remove(fb).node;
								return self.transition_with(node, Some(Awaiting::Choice { prompt, options, id, fallback }));
							}
						}
						let len = options.len();
						self.current = Some(Awaiting::Choice { prompt, options, id, fallback });
						Step { text: format!("please type a number 1..{len}"), closed: false }
					}
				}
			}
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
			Node::Menu { prompt, options, id, fallback } => { self.current = Some(Awaiting::Choice { prompt, options, id, fallback }); Step { text: String::new(), closed: false } }
			Node::Ask { prompt, next, feed_empty } => { self.current = Some(Awaiting::Text { prompt, next, feed_empty }); Step { text: String::new(), closed: false } }
			Node::Action { command, args } => { self.current = None; Step { text: format!("[action] {command} {args}"), closed: true } }
			Node::Done(s) => { self.current = None; Step { text: s, closed: true } }
			Node::Say(s) => Step { text: s, closed: false },
		}
	}

	pub fn render_current(&self) -> String {
		match &self.current {
			Some(Awaiting::Choice { prompt, options, fallback, .. }) => {
				let mut out = String::new();
				out.push_str(prompt);
				out.push('\n');
				// The first entry is the "[*]" any-key default only when the
				// screen actually has a fallback (blank/non-numeric selects it).
				let any_key = fallback.is_some();
				let mut last_section: Option<String> = None;
				for (i, option) in options.iter().enumerate() {
					if let Some(sec) = option.section.as_ref() {
						if last_section.as_deref() != Some(sec.as_str()) {
							out.push_str(&format!("  ------ {} ------\n\n", sec));
							last_section = Some(sec.clone());
						}
					}
					if option.label.starts_with('[') {
						// Pre-numbered label (e.g. "[*]  list models (…)").
						out.push_str(&format!("  {}\n", option.label));
					} else if i == 0 && any_key {
						// First selectable entry is the "[*]" any-key default.
						out.push_str(&format!("  [*] {}\n", option.label));
					} else {
						out.push_str(&format!("  [{}] {}\n", i + 1, option.label));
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

/// The models submenu — the expected `model command:` screen:
///
/// ```text
/// model command:
///   [*]  list models (N found)
///   [2] add model by path
///   [3] enable server        (or "disable server" while a server is active)
/// ```
///
/// While the background discovery is still running, `scanning` appends a hint
/// so the user knows option 1 will wait for it:
///
/// ```text
///   [*]  list models (0 found {scanning... wait for scan end})
/// ```
///
/// `count` is the (possibly cached / background-refreshed) number of
/// discovered model sources; `server_enabled` flips item 3's label/action.
///
/// The submenu is tagged `id = "models"` so the app can rebuild its options in
/// place (live count updates) and `fallback = 0` so any key (or Enter) runs
/// option 1 — "list models".
pub fn build_models_menu(count: usize, server_enabled: bool, scanning: bool) -> Node {
	let ext_hint = if crate::llm::supports_gguf() {
		"model .json/.toml/.gguf path:"
	} else {
		"provider .json path (no local gguf support in this build):"
	};
	let server_label = if server_enabled { "[3] disable server" } else { "[3] enable server" };
	let server_action = if server_enabled { "disable_server" } else { "enable_server" };
	let list_label = if scanning {
		format!("[*]  list models ({} found {{scanning... wait for scan end}})", count)
	} else {
		format!("[*]  list models ({} found)", count)
	};
	MenuBuilder::new("model command:")
		.id("models")
		.fallback(0)
		.item(list_label, action("list_models", ""))
		.item("[2] add model by path", ask(ext_hint, |p| action("model", &trim_path(p))))
		.item(server_label, action(server_action, ""))
		.build()
}

/// The selectable models list opened by "list models" — the noise-free,
/// sectioned chooser (mirrors `rust_llamacpp_FFI`'s provider selector):
///
/// ```text
/// Available models (12 found):
///
///   ------ online - Kilo Gateway ------
///
///   [*] kilo-auto/free
///   [2] stepfun/step-3.7-flash:free
/// ```
///
/// Each entry maps to an action: folder model files -> `model <path>`,
/// providers (local servers / gateway) -> `select_source <base>\n<model>`.
pub fn build_models_list_submenu(sources: &[ModelSourceItem]) -> Node {
	let count = sources.len();
	let mut builder = MenuBuilder::new(&format!("Available models ({count} found):"));
	for source in sources {
		let (section, label, node) = match source.source.as_str() {
			"folder" => (
				"local".to_string(),
				source.name.clone(),
				action("model", &source.endpoint),
			),
			"kilo" => (
				"online - Kilo Gateway".to_string(),
				source.detail.clone(),
				action("select_source", &format!("{}\n{}", source.endpoint, source.detail)),
			),
			s if s.starts_with("local:") => (
				format!("local - {} ({})", source.name, source.endpoint),
				source.detail.clone(),
				action("select_source", &format!("{}\n{}", source.endpoint, source.detail)),
			),
			other => (
				format!("local - {other}"),
				source.detail.clone(),
				action("select_source", &format!("{}\n{}", source.endpoint, source.detail)),
			),
		};
		builder = builder.item_in_section(&section, label, node);
	}
	builder.fallback(0).id("model_list").build()
}

pub fn build_default_tree() -> Node {
	build_default_tree_with(0, false, false)
}

/// Default tree with live model-menu state injected (cached discover count and
/// server toggle). `build_default_tree()` keeps its no-arg form for callers
/// that do not track state; `MenuSession::tree_for` and the app pass the real
/// values so the models submenu renders its count/labels up to date.
pub fn build_default_tree_with(model_count: usize, server_enabled: bool, scanning: bool) -> Node {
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
		.item("model", build_models_menu(model_count, server_enabled, scanning))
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
