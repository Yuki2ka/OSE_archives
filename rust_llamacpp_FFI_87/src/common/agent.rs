//! Streaming coding-agent runtime driven by the interactive numbered menu.
//!
//! `Agent` drives a generator in a loop. Each segment is generated until
//! the model stops naturally, prints `@@` to open the menu (`GenOutcome::MenuOpen`),
//! or — while the menu is open — finishes an answer line (`GenOutcome::MenuLine`).
//! The agent feeds that line to a [`MenuSession`]; the resulting screen (or
//! action result) is echoed back as a tool message and generation resumes. This
//! is the "tools execute immediately, mid-stream" protocol: the model prints
//! `@@`, a numbered menu appears, and the model answers with a number (or free
//! text when the menu asks for it).
//!
//! Structured menu answers: while the menu is open the agent derives an
//! [`AnswerConstraint`] from the pending screen and passes it to the generator.
//! An FFI generator (llama.cpp) enforces it with a GBNF grammar sampler, so the
//! model can *only* produce a valid option number (e.g. `1`); an HTTP generator
//! sends a JSON-schema `response_format` and falls back to the menu's own
//! "please type a number" re-ask loop when a backend ignores it. Either way the
//! interaction is mode- and backend-independent.

use crate::common::llama_wrapper::{Chat, GenTurnMetrics, Role};
#[cfg(not(feature = "api-only"))]
use crate::common::llama_wrapper::{GenContext, LlamaSession};
use crate::common::menu::{MenuSession, Step};
use crate::common::stream_watch::{menu_open_pos, STOP_MARKER};
use crate::common::tools::ToolHost;
use anyhow::Result;

/// Result of one generation segment — the seam between any model backend
/// (local FFI decoding, OpenAI-compatible HTTP streaming, scripted mocks) and
/// the menu-driving [`Agent`] loop.
#[allow(dead_code)]
#[derive(Debug)]
pub enum GenOutcome {
	/// The model reached a natural stop (EOG / `<end_of_turn>`). `text` is the
	/// full assistant text emitted during this segment.
	Done { text: String },
	/// The model emitted `@@` on its own line, opening (or resetting) the
	/// interactive menu. `text` is the assistant text *before* the `@@`
	/// marker; the marker itself and everything streamed after it has been
	/// discarded (the segment stops immediately, garbage never reaches the
	/// transcript). The caller opens the menu at root and continues
	/// generation.
	MenuOpen { text: String },
	/// While the menu is active, the model emitted a completed line; generation
	/// stopped so the line can be fed to the menu session. `line` is the line to feed.
	MenuLine { line: String },
}

/// A hard constraint on what the model may produce *this* segment. Computed
/// per turn from the pending menu screen, so a numbered selector can only be
/// answered by one of the offered numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerConstraint {
	/// Free-form generation (menu closed, or a multi-line free-text step).
	None,
	/// The pending screen is a numbered selector with this many options; the
	/// model must answer with exactly one number in `1..=n`.
	Choice(usize),
	/// The pending step is a single-line free-text `Ask`; the answer is one
	/// line (no embedded newlines).
	Line,
}

impl Default for AnswerConstraint {
	fn default() -> Self {
		AnswerConstraint::None
	}
}

impl AnswerConstraint {
	/// GBNF grammar enforcing this constraint (llama.cpp grammar sampling).
	///
	/// For a numbered selector this is literally "one of these digit strings",
	/// e.g. for 3 options:
	///
	/// ```text
	/// root ::= choice
	/// choice ::= "1" | "2" | "3"
	/// ```
	///
	/// which lets llama.cpp mask every non-matching token: the model can only
	/// emit `1`, `2` or `3` (then EOG). `None` for unconstrained segments.
	pub fn gbnf(&self) -> Option<String> {
		match self {
			AnswerConstraint::None => None,
			AnswerConstraint::Choice(n) => {
				if *n == 0 {
					return None;
				}
				let alts = (1..=*n)
					.map(|i| format!("\"{i}\""))
					.collect::<Vec<_>>()
					.join(" | ");
				Some(format!("root ::= choice\nchoice ::= {alts}\n"))
			}
			// One answer line, never an embedded newline: this stops the model
			// from pouring its whole chain-of-thought into a single menu answer.
			AnswerConstraint::Line => Some("root ::= [^\\r\\n]*\n".to_string()),
		}
	}

	/// OpenAI-compatible structured-output payload (`response_format`) for
	/// backends that speak it (llama.cpp server, LM Studio, vLLM, OpenAI...).
	/// The menu's validate-and-re-ask loop below covers backends that ignore
	/// it, so the protocol stays correct (just less efficient) there.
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

	/// Whether `line` satisfies the constraint (used to sanity-check answers
	/// from backends that ignore structured output).
	pub fn accepts(&self, line: &str) -> bool {
		match self {
			AnswerConstraint::None => true,
			AnswerConstraint::Choice(n) => line
				.trim()
				.parse::<usize>()
				.map(|v| v >= 1 && v <= *n)
				.unwrap_or(false),
			AnswerConstraint::Line => !line.contains(['\n', '\r']),
		}
	}

	/// A one-line instruction reinforcing the constraint in plain text (shown
	/// under the selector so models — and humans — know exactly what to type).
	pub fn directive(&self) -> Option<String> {
		match self {
			AnswerConstraint::None => None,
			AnswerConstraint::Choice(n) if *n > 0 => {
				Some(format!("Reply with just the option number (1-{n})."))
			}
			AnswerConstraint::Line => Some("Reply with a single line of text.".to_string()),
			_ => None,
		}
	}
}

/// The constraint for the next segment, derived from the pending menu screen.
/// `None` while the menu is closed (free streaming — the only segments during
/// which `@@` can open the menu).
fn constraint_for(session: &MenuSession, menu_active: bool) -> AnswerConstraint {
	if !menu_active || !session.is_open() {
		return AnswerConstraint::None;
	}
	if session.expects_number() {
		AnswerConstraint::Choice(session.choice_count())
	} else if session.wants_blank_lines() {
		// Multi-line accumulator (blank-line terminated): cannot constrain.
		AnswerConstraint::None
	} else {
		AnswerConstraint::Line
	}
}

/// Render the current screen plus the plain-text directive for the model.
fn screen_with_directive(session: &MenuSession) -> String {
	let screen = session.render_current();
	match constraint_for(session, true).directive() {
		Some(d) => format!("{screen}{d}\n"),
		None => screen,
	}
}

/// A source of generation segments. The real agent uses a [`LlamaGenerator`]
/// that decodes a live model; an HTTP generator streams an OpenAI-compatible
/// endpoint; tests use a [`ScriptedGenerator`] that replays canned
/// [`GenOutcome`]s. This seam lets the menu-driving loop be exercised
/// end-to-end with no model on disk, and lets console, GUI, FFI and API builds
/// share one agent implementation.
pub trait Generator {
	/// Produce the next segment. `menu_active` tells the generator whether the
	/// menu is currently open (so it should stop on each completed line),
	/// `on_text` receives any streamed text, `constraint` describes what the
	/// answer must look like (structured output), and the returned
	/// [`GenOutcome`] drives the agent loop.
	fn generate(
		&mut self,
		chat: &Chat,
		menu_active: bool,
		on_text: &mut dyn FnMut(&str),
		constraint: &AnswerConstraint,
	) -> Result<GenOutcome>;

	/// Drain per-turn metrics (if any). Mock/HTTP generators report none.
	fn take_metrics(&mut self) -> Option<GenTurnMetrics> {
		None
	}
}

/// The production FFI generator: a thin wrapper over a live [`GenContext`].
#[cfg(not(feature = "api-only"))]
pub struct LlamaGenerator<'a> {
	ctx: GenContext<'a>,
}

#[cfg(not(feature = "api-only"))]
impl<'a> LlamaGenerator<'a> {
	pub fn new(session: &'a LlamaSession) -> Result<Self> {
		Ok(Self {
			ctx: session.start()?,
		})
	}
}

#[cfg(not(feature = "api-only"))]
impl Generator for LlamaGenerator<'_> {
	fn generate(
		&mut self,
		chat: &Chat,
		menu_active: bool,
		on_text: &mut dyn FnMut(&str),
		constraint: &AnswerConstraint,
	) -> Result<GenOutcome> {
		// GBNF grammar sampling enforces the constraint hard: for a numbered
		// selector only the digits `1..=n` can ever be sampled.
		let grammar = constraint.gbnf();
		self.ctx
			.generate(chat, menu_active, on_text, grammar.as_deref())
	}

	fn take_metrics(&mut self) -> Option<GenTurnMetrics> {
		self.ctx.take_last_metrics()
	}
}

/// A scripted mock model honoring the `MOCK_CHAT_REPLY` env var. The script
/// is replayed turn by turn with real backend semantics: at `@@` the segment
/// stops, the *rest of that line* (the junk a real model might stream before
/// we could stop it) is discarded, and replay resumes at the next line — so a
/// script like `"...\n@@junk that never appears\n7\n2\n2\nDone."` drives a
/// full menu interaction (`7`, `2`, `2` are the menu answers) with no model
/// and no network attached.
pub struct MockGenerator {
	script: String,
	pos: usize,
}

impl MockGenerator {
	pub fn new(script: impl Into<String>) -> Self {
		Self {
			script: script.into(),
			pos: 0,
		}
	}

	/// Read the script from `MOCK_CHAT_REPLY`, if set.
	pub fn from_env() -> Option<Self> {
		std::env::var("MOCK_CHAT_REPLY").ok().map(Self::new)
	}
}

impl Generator for MockGenerator {
	fn generate(
		&mut self,
		_chat: &Chat,
		menu_active: bool,
		on_text: &mut dyn FnMut(&str),
		_constraint: &AnswerConstraint,
	) -> Result<GenOutcome> {
		if self.pos >= self.script.len() {
			return Ok(GenOutcome::Done { text: String::new() });
		}
		let remaining = &self.script[self.pos..];

		if menu_active {
			// One answer line, exactly like the FFI stop-on-newline.
			return match remaining.find('\n') {
				Some(nl) => {
					let disp = &remaining[..=nl];
					on_text(disp);
					let line = remaining[..nl].to_string();
					self.pos += nl + 1;
					if line.trim() == "@@" {
						Ok(GenOutcome::MenuOpen { text: disp.to_string() })
					} else {
						Ok(GenOutcome::MenuLine { line })
					}
				}
				None => {
					on_text(remaining);
					let line = remaining.trim().to_string();
					self.pos = self.script.len();
					if line == "@@" {
						Ok(GenOutcome::MenuOpen {
							text: remaining.to_string(),
						})
					} else if line.is_empty() {
						Ok(GenOutcome::Done { text: String::new() })
					} else {
						Ok(GenOutcome::MenuLine { line })
					}
				}
			};
		}

		// Free streaming: stop immediately at a line-start `@@` (mirroring the
		// FFI immediate-stop + KV rewind). The rest of that interrupted line —
		// the junk the model was streaming when we stopped it — is discarded,
		// exactly like the FFI tokens are; the script resumes at the next line
		// (which, in a faithful script, is the menu answer written "after" the
		// model saw the injected selector screen).
		let menu_p = menu_open_pos(remaining, None);
		let stop_p = remaining.find(STOP_MARKER);
		match (menu_p, stop_p) {
			(Some(p), Some(s)) if s <= p => {
				let keep = &remaining[..s];
				if !keep.is_empty() {
					on_text(keep);
				}
				self.pos = self.script.len();
				Ok(GenOutcome::Done {
					text: keep.to_string(),
				})
			}
			(Some(p), _) => {
				let pre = &remaining[..p];
				if !pre.is_empty() {
					on_text(pre);
				}
				// Consume `@@` and drop the rest of its line: that tail is the
				// "streaming faster than we could stop" junk, which a real
				// backend discards (stream cut / KV rewind) — it must not come
				// back as a later menu answer.
				let after_marker = p + 2;
				let skip_to = remaining[after_marker..]
					.find('\n')
					.map(|nl| after_marker + nl + 1)
					.unwrap_or(self.script.len() - self.pos);
				self.pos += skip_to;
				Ok(GenOutcome::MenuOpen {
					text: pre.to_string(),
				})
			}
			(_, Some(s)) => {
				let keep = &remaining[..s];
				if !keep.is_empty() {
					on_text(keep);
				}
				self.pos = self.script.len();
				Ok(GenOutcome::Done {
					text: keep.to_string(),
				})
			}
			(None, None) => {
				on_text(remaining);
				self.pos = self.script.len();
				Ok(GenOutcome::Done {
					text: remaining.to_string(),
				})
			}
		}
	}
}

/// How the agent collapses the interactive menu's scaffolding back into the
/// prompt between turns. This is the knob the menu-trim benchmark flips.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MenuTrimMode {
	/// Benchmark variant A: after each selection, drop the previous screen and
	/// keep only the latest screen (the menu region is rebuilt from the anchor
	/// every turn), so the prompt never accumulates the whole navigation tree.
	/// Smaller context — the safe default for normal use.
	AsYouGo,
	/// The default for the interactive agent: append every screen during
	/// navigation (the prompt grows with the whole tree); only at menu EXIT
	/// truncate the entire menu region and replace it with the single final
	/// result. The final chat state is identical to [`AsYouGo`]; only the prompt
	/// size *during* navigation differs. Chosen as the default because keeping
	/// the full tree in the transcript makes the menu steps easy to inspect and
	/// debug.
	#[default]
	KeepTree,
}

/// Accumulated measurements for one full agent job, drained by the benchmark
/// harness after [`Agent::run`].
pub struct BenchCollector {
	/// Per-turn generation metrics (prefill vs. decode), in turn order.
	pub turns: Vec<GenTurnMetrics>,
	/// The menu selection lines the model issued (e.g. `[\"7\", \"2\", \"2\"]`), in
	/// order. Used to confirm A and B took the identical path.
	pub path: Vec<String>,
	/// The text of the final collapsed menu result (e.g. `#aabbcc`).
	pub final_result: String,
}

/// System-message hint that teaches the model the interactive-menu protocol.
/// Prepended once when the agent starts so the model knows it can drive the menu.
pub const AGENT_SYSTEM_HINT: &str = "You are a coding agent running inside a file editor. \
You have an interactive menu of editor commands. To use it, print `@@` on its own line; a numbered \
menu will appear. Reply with just the number of the option you want (e.g. `1`). Some steps ask for \
text (a path or a query) — print that text on its own line. To restart the menu from the top, print \
`@@` again. Use the menu to open, inspect, search, and save files as needed.";

pub struct Agent<'a> {
	gen: &'a mut dyn Generator,
	chat: Chat,
	max_turns: usize,
	/// How the menu scaffolding is collapsed between turns. See [`MenuTrimMode`].
	pub trim_mode: MenuTrimMode,
	/// When `Some`, the agent records per-turn metrics + the menu path here
	/// instead of discarding them. Used by the menu-trim benchmark.
	pub bench: Option<BenchCollector>,
}

impl<'a> Agent<'a> {
	pub fn new(gen: &'a mut dyn Generator, chat: Chat, max_turns: usize) -> Self {
		Self {
			gen,
			chat,
			max_turns,
			trim_mode: MenuTrimMode::default(),
			bench: None,
		}
	}

	/// Borrow the conversation after a run, so a caller can inspect how the
	/// menu scaffolding collapsed into the prompt (e.g. the navigation tree is
	/// replaced by the single final result). Test-only today.
	#[cfg(test)]
	pub fn final_chat(&self) -> &Chat {
		&self.chat
	}

	/// Run the agent to completion. `on_text` receives every visible piece of
	/// text — model output *and* menu results — so the UI can render it. Returns
	/// the final assistant answer (the text of the last natural stop).
	pub fn run(&mut self, host: &dyn ToolHost, on_text: &mut dyn FnMut(&str)) -> Result<String> {
		// Run any menu interactions the user typed directly into existing
		// assistant blocks before generation starts, so a manually-authored
		// `@@` line behaves exactly like one the model streams.
		self.expand_menu_commands(host, on_text)?;

		let mut turns = 0usize;
		let mut last_answer = String::new();
		let mut session = MenuSession::new(crate::common::menu::build_default_tree());
		let mut menu_active = false;
		// Index in `self.chat.messages` where the current menu's scaffolding
		// begins (the slot holding the latest screen). While the menu is open we
		// keep ONLY the latest screen there: each new screen first truncates back
		// to this anchor (trim-as-you-go, #2). When the menu closes, the whole
		// scaffolding is replaced by the single final result (#1). `None` when no
		// menu is open.
		let mut menu_anchor: Option<usize> = None;

		// One persistent generation context for the whole run: its KV cache is
		// reused across every menu turn, so each `generate` only prefills the
		// newly appended text instead of re-decoding the growing conversation.
		loop {
			turns += 1;
			if turns > self.max_turns {
				on_text("\n[agent] reached maximum number of turns; stopping.");
				break;
			}

			// Structured output: constrain this segment to exactly what the
			// pending menu screen accepts (e.g. only `1..=N` for a selector).
			let constraint = constraint_for(&session, menu_active);

			let outcome = self.gen.generate(
				&self.chat,
				menu_active,
				&mut |t: &str| on_text(t),
				&constraint,
			)?;
			if let Some(b) = self.bench.as_mut() {
				if let Some(m) = self.gen.take_metrics() {
					b.turns.push(m);
				}
			}

			// A constrained segment ends with EOG right after the answer (no
			// trailing newline): while the menu is open, treat that trailing
			// line as the menu answer and keep driving instead of finishing.
			let outcome = match outcome {
				GenOutcome::Done { text }
					if menu_active && session.is_open() && !text.trim().is_empty() =>
				{
					GenOutcome::MenuLine {
						line: text.trim().to_string(),
					}
				}
				other => other,
			};

			match outcome {
				GenOutcome::Done { text } => {
					if !text.trim().is_empty() {
						self.chat = self.chat.clone().assistant(text.clone());
						last_answer = text;
					}
					break;
				}
				GenOutcome::MenuOpen { text } => {
					menu_active = true;
					match menu_anchor {
						None => {
							// Fresh open: keep any reasoning that preceded `@@`
							// (minus the marker) as permanent context, then anchor
							// the menu scaffolding right after it.
							let reasoning = strip_trailing_menu_marker(&text);
							if !reasoning.trim().is_empty() {
								self.chat = self.chat.clone().assistant(reasoning);
							}
							menu_anchor = Some(self.chat.messages.len());
						}
						Some(a) => {
							// Re-open at root (`@@` again mid-menu): drop the
							// current screen; navigation text is not persisted.
							self.chat.messages.truncate(a);
						}
					}
					session.open();
					let screen = screen_with_directive(&session);
					let result = format!("menu opened:\n{}", screen);
					on_text(&result);
					self.chat = self.chat.clone().tool_result("agent".to_string(), result);
				}
				GenOutcome::MenuLine { line } => {
					// The selection line is streamed to the UI inside `generate`
					// and consumed here; it is not persisted, since the whole menu
					// interaction collapses to just its result.
					let step = session.feed(&line);
					let consumed = Self::handle_step(&mut session, step, host, on_text);

					if !menu_active {
						// Menu was already closed (e.g. a line arrived after the
						// previous menu finished). Treat it as normal text and
						// continue generating — do not break out of the loop.
						on_text(&consumed);
						self.chat = self.chat.clone().tool_result("agent".to_string(), consumed);
					} else if session.is_open() {
						// Still navigating. In `AsYouGo` mode keep ONLY the
						// latest screen: drop the previous screen (back to the
						// anchor) before recording the new one, so the prompt
						// never accumulates the whole tree. In `KeepTree` mode
						// skip the truncate so every screen is appended and the
						// prompt grows with the full navigation tree.
						if let Some(b) = self.bench.as_mut() {
							b.path.push(line.clone());
						}
						let screen = screen_with_directive(&session);
						let result = if consumed.is_empty() {
							screen
						} else {
							format!("{}\n{}", consumed, screen)
						};
						on_text(&result);
						if self.trim_mode == MenuTrimMode::AsYouGo {
							self.chat.messages.truncate(menu_anchor.unwrap_or(self.chat.messages.len()));
						}
						self.chat = self.chat.clone().tool_result("agent".to_string(), result);
					} else {
						// Menu closed: replace ALL scaffolding with the single
						// final result. Both variants end in the identical final
						// chat state. Record this (closing) selection too so the
						// benchmark path is complete (e.g. `[\"7\",\"2\",\"2\"]`).
						if let Some(b) = self.bench.as_mut() {
							b.path.push(line.clone());
							b.final_result = consumed.clone();
						}
						on_text(&consumed);
						self.chat.messages.truncate(menu_anchor.unwrap_or(self.chat.messages.len()));
						self.chat = self.chat.clone().tool_result("agent".to_string(), consumed);

						// Reset menu state so the agent can continue generating.
						menu_active = false;
						menu_anchor = None;
					}
				}
			}
		}

		Ok(last_answer)
	}

	/// Turn a `Step` into text to feed back: an `Action` step carries an
	/// `[action] cmd args` marker — dispatch it to the host and return its
	/// result. `Say`/`Done` steps already hold the right text.
	fn handle_step(_session: &mut MenuSession, step: Step, host: &dyn ToolHost, _on_text: &mut dyn FnMut(&str)) -> String {
		let Step { text, closed: _ } = step;
		if let Some(rest) = text.strip_prefix("[action] ") {
			let mut it = rest.splitn(2, ' ');
			let cmd = it.next().unwrap_or("").to_string();
			let args = it.next().unwrap_or("").to_string();
			host.run_action(&cmd, &args)
		} else {
			text
		}
	}

	/// Execute menu interactions found in assistant messages that already exist
	/// in the conversation (i.e. ones the user typed, not ones the model
	/// streamed). Each assistant message is walked line by line: `@@` opens the
	/// menu, each following line is fed to the session, and the final screen /
	/// result is recorded as a `tool` message. This makes manually-authored
	/// assistant blocks drive the same menu loop as streamed model output.
	fn expand_menu_commands(
		&mut self,
		host: &dyn ToolHost,
		on_text: &mut dyn FnMut(&str),
	) -> Result<()> {
		let mut session = MenuSession::new(crate::common::menu::build_default_tree());
		let mut out = Chat::new();
		for m in self.chat.messages.clone() {
			if m.role != Role::Assistant {
				out = out.push(m);
				continue;
			}
			let mut text_lines: Vec<&str> = Vec::new();
			let mut fed_any = false;
			// Collect the last consumed result so we can report it instead of
			// the generic "menu closed" when the menu finishes with an action.
			let mut last_result: Option<String> = None;
			for line in m.content.split('\n') {
				let trimmed = line.trim();
				if trimmed.starts_with("@@") {
					if !text_lines.is_empty() {
						let text = text_lines.join("\n");
						if !text.trim().is_empty() {
							out = out.assistant(text);
						}
						text_lines.clear();
					}
					session.open();
					fed_any = true;
				} else if session.is_open() {
					let step = session.feed(trimmed);
					let result = Self::handle_step(&mut session, step, host, on_text);
					on_text(&result);
					last_result = Some(result);
					fed_any = true;
				} else {
					text_lines.push(line);
				}
			}
			if !text_lines.is_empty() {
				let text = text_lines.join("\n");
				if !text.trim().is_empty() {
					out = out.assistant(text);
				}
			}
			if fed_any {
				let result = if session.is_open() {
					format!("menu:\n{}", session.render_current())
				} else if let Some(r) = last_result.take() {
					r
				} else {
					"menu closed".to_string()
				};
				out = out.tool_result("agent".to_string(), result);
			}
		}
		self.chat = out;
		Ok(())
	}
}

/// Strip a trailing `@@` menu-open marker — its own line, or the whole string
/// when it is nothing but `@@` — while keeping any reasoning the model emitted
/// before it. Used so the reasoning that precedes an `@@` is persisted as
/// context without carrying the raw marker into the collapsed menu result.
fn strip_trailing_menu_marker(text: &str) -> String {
	let trimmed = text.trim_end();
	match trimmed.rfind('\n') {
		Some(idx) if trimmed[idx + 1..].trim() == "@@" => trimmed[..idx].trim_end().to_string(),
		None if trimmed.trim() == "@@" => String::new(),
		_ => trimmed.to_string(),
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::common::llama_wrapper::Chat;
	use crate::common::tools::ToolHost;

	/// A `ToolHost` that performs no side effects; menu paths that hit an
	/// `Action` node return an empty result so the run stays deterministic.
		struct NullToolHost;

		impl ToolHost for NullToolHost {
			fn run_action(&self, _command: &str, _args: &str) -> String {
				String::new()
			}
		}

		/// A test generator that replays a fixed script of [`GenOutcome`]s. Each
		/// `generate` call returns the next outcome; once the script is exhausted
		/// it returns `Done { text: \"\" }` so the agent loop terminates safely.
		struct ScriptedGenerator {
			script: Vec<GenOutcome>,
			idx: usize,
			/// Every constraint the agent passed in, in turn order — lets tests
			/// assert the structured-output wiring (e.g. `Choice(12)` at root).
			constraints: Vec<AnswerConstraint>,
		}

		impl ScriptedGenerator {
			/// Build from explicit outcomes. A typical menu-driving script opens
			/// the menu (`MenuOpen`), then feeds each selection line (`MenuLine`)
			/// until the menu closes, ending with a final `Done`.
			fn new(script: Vec<GenOutcome>) -> Self {
				Self { script, idx: 0, constraints: Vec::new() }
			}

			/// Build a script that opens the menu and feeds each `line` verbatim
			/// (no pre-`@@` reasoning text).
			fn from_menu_lines(lines: &[&str]) -> Self {
				let mut script = vec![GenOutcome::MenuOpen { text: "@@".to_string() }];
				for l in lines {
					script.push(GenOutcome::MenuLine { line: l.to_string() });
				}
				script.push(GenOutcome::Done { text: String::new() });
				Self::new(script)
			}
		}

		impl Generator for ScriptedGenerator {
			fn generate(
				&mut self,
				_chat: &Chat,
				_menu_active: bool,
				on_text: &mut dyn FnMut(&str),
				constraint: &AnswerConstraint,
			) -> Result<GenOutcome> {
				self.constraints.push(constraint.clone());
				if self.idx < self.script.len() {
					// Stream the outcome's text to the UI (mirrors the real
					// generator, which streams as it decodes).
					match &self.script[self.idx] {
						GenOutcome::MenuOpen { text } | GenOutcome::Done { text } => {
							on_text(text)
						}
						GenOutcome::MenuLine { line } => on_text(line),
					}
					let outcome = self.script.remove(0);
					Ok(outcome)
				} else {
					Ok(GenOutcome::Done { text: String::new() })
				}
			}
		}

	/// Build the canonical job chat (system hint + task) the app would feed the
	/// agent, so the scripted run sees the same shape as a real one.
	fn job_chat() -> Chat {
		Chat::new()
			.system(AGENT_SYSTEM_HINT)
			.user("Use the menu to generate a random color in hex, then report only that hex value.")
	}

	/// Run the agent and return `(streamed_text, final_prompt_text)`. The
	/// streamed text is what the UI would show (menu screens included); the
	/// final prompt text is the collapsed chat after the run, used to assert
	/// that navigation scaffolding was removed from the conversation.
	fn run_capture(gen: &mut dyn Generator) -> (String, String) {
		let mut out = String::new();
		let mut agent = Agent::new(gen, job_chat(), 32);
		agent
			.run(&NullToolHost, &mut |t: &str| out.push_str(t))
			.unwrap();
		let prompt: String = agent
			.final_chat()
			.messages
			.iter()
			.map(|m| m.content.clone())
			.collect::<Vec<_>>()
			.join("\n");
		(out, prompt)
	}

	#[test]
	fn scripted_menu_opens_and_drives_to_hex() {
		// Canonical path: rand (7) -> color (2) -> hex (2) collapses to `#aabbcc`.
		let script = ScriptedGenerator::from_menu_lines(&["7", "2", "2"]);
		let (log, prompt) = run_capture(Box::leak(Box::new(script)));

		// The menu must have opened and shown its root screen in the stream.
		assert!(log.contains("menu opened:"), "menu should open; log:\n{log}");
		assert!(log.contains("type a number to select command:"), "root screen missing:\n{log}");
		// The final result is reached.
		assert!(log.contains("#aabbcc"), "expected #aabbcc in output:\n{log}");
		// The collapsed prompt keeps ONLY the final result — the navigation
		// tree (submenu questions) must be gone.
		assert!(prompt.contains("#aabbcc"), "final result missing from prompt:\n{prompt}");
		assert!(!prompt.contains("what random?"), "menu scaffolding must collapse away:\n{prompt}");
		assert!(!prompt.contains("format?"), "menu scaffolding must collapse away:\n{prompt}");
	}

	#[test]
	fn scripted_menu_with_reasoning_before_at_at() {
		// The model may emit reasoning, then `@@` on its own line. The runner
		// must keep the reasoning as context and not leak the raw marker into
		// the collapsed prompt.
		let script = vec![
			GenOutcome::MenuOpen {
				text: "Let me open the menu.\n@@".to_string(),
			},
			GenOutcome::MenuLine { line: "7".to_string() },
			GenOutcome::MenuLine { line: "2".to_string() },
			GenOutcome::MenuLine { line: "1".to_string() }, // str -> "yellow"
			GenOutcome::Done { text: "yellow".to_string() },
		];
		let (log, prompt) = run_capture(Box::leak(Box::new(ScriptedGenerator::new(script))));

		assert!(log.contains("menu opened:"), "menu should open:\n{log}");
		assert!(log.contains("yellow"), "expected the str color result:\n{log}");
		// Reasoning survives in the collapsed prompt...
		assert!(prompt.contains("Let me open the menu."), "reasoning must survive:\n{prompt}");
		// ...and the `@@` the model printed is stripped from its own line (it is
		// not present as a standalone token between the reasoning and the result).
		let stripped = prompt.replace("Let me open the menu.\n", "");
		assert!(!stripped.starts_with("@@"), "raw menu marker must not survive:\n{prompt}");
	}

	#[test]
	fn scripted_menu_exhausted_script_terminates() {
		// A script with no final `Done` must still terminate via the guard
		// outcome, not loop forever or panic.
		let script = ScriptedGenerator::from_menu_lines(&["7", "2"]);
		let (log, _prompt) = run_capture(Box::leak(Box::new(script)));
		assert!(log.contains("menu opened:"), "menu should open:\n{log}");
	}

	#[test]
	fn scripted_menu_bad_selection_is_rejected() {
		// Feeding a non-numeric line while on the root choice screen keeps the
		// menu open (no collapse) and asks for a number.
		let script = vec![
			GenOutcome::MenuOpen { text: "@@".to_string() },
			GenOutcome::MenuLine { line: "banana".to_string() },
			GenOutcome::MenuLine { line: "7".to_string() },
			GenOutcome::MenuLine { line: "2".to_string() },
			GenOutcome::MenuLine { line: "2".to_string() },
			GenOutcome::Done { text: String::new() },
		];
		let (log, _prompt) = run_capture(Box::leak(Box::new(ScriptedGenerator::new(script))));
		assert!(log.contains("please type a number"), "bad input must be rejected:\n{log}");
		assert!(log.contains("#aabbcc"), "the valid path should still complete:\n{log}");
	}

	#[test]
	fn choice_constraint_reaches_the_generator() {
		// The root selector has 12 options: while it is pending the agent must
		// constrain the model to `1..=12` (structured output), and the segment
		// before any `@@` must be unconstrained.
		let script = ScriptedGenerator::from_menu_lines(&["7", "2", "2"]);
		let gen = Box::leak(Box::new(script));
		let mut out = String::new();
		let mut agent = Agent::new(gen, job_chat(), 32);
		agent
			.run(&NullToolHost, &mut |t: &str| out.push_str(t))
			.unwrap();
		let constraints = &gen.constraints;
		assert_eq!(constraints.len(), 5, "one constraint per turn: {constraints:?}");
		assert_eq!(constraints[0], AnswerConstraint::None, "first turn is free streaming");
		assert_eq!(constraints[1], AnswerConstraint::Choice(12), "root selector: 12 options");
		// rand submenu = [float, color]; color submenu = [str, hex] -> both 2 options.
		assert_eq!(constraints[2], AnswerConstraint::Choice(2), "rand submenu");
		assert_eq!(constraints[3], AnswerConstraint::Choice(2), "color submenu");
		assert_eq!(constraints[4], AnswerConstraint::None, "closed menu is free again");
		assert!(out.contains("#aabbcc"), "log:\n{out}");
	}

	#[test]
	fn done_text_while_menu_active_is_consumed_as_menu_line() {
		// With grammar sampling the answer turn ends at EOG right after the
		// digits — no trailing newline. That `Done` carrying text while the
		// menu is open must be treated as the menu answer, not as the final
		// answer: the full `7 2 2` path still collapses to `#aabbcc`.
		let script = vec![
			GenOutcome::MenuOpen { text: "@@".to_string() },
			GenOutcome::Done { text: "7".to_string() }, // <- structured-answer stop (EOG)
			GenOutcome::Done { text: "2".to_string() },
			GenOutcome::Done { text: "2".to_string() },
			GenOutcome::Done { text: "The hex color is #aabbcc.".to_string() },
		];
		let (log, prompt) = run_capture(Box::leak(Box::new(ScriptedGenerator::new(script))));
		assert!(log.contains("menu opened:"), "menu should open:\n{log}");
		assert!(log.contains("#aabbcc"), "path must reach the hex result:\n{log}");
		assert!(log.contains("The hex color is #aabbcc."), "final answer missing:\n{log}");
		assert!(!prompt.contains("what random?"), "menu scaffolding must collapse:\n{prompt}");
	}

	#[test]
	fn selector_screens_carry_a_plain_directive() {
		// The selector text the model sees asks for exactly one number, so even
		// backends without structured output know what to type.
		let script = ScriptedGenerator::from_menu_lines(&["7", "2", "2"]);
		let (log, _prompt) = run_capture(Box::leak(Box::new(script)));
		assert!(
			log.contains("Reply with just the option number (1-12)."),
			"directive missing under the root selector:\n{log}"
		);
	}

	#[test]
	fn mock_generator_replays_a_full_menu_session() {
		// The env-driven mock model: one script drives the whole interaction,
		// `@@` stops the segment and the tail (`7 2 2 ...`) is replayed across
		// later turns exactly like a real interrupted/resumed model stream.
		let mut mock = MockGenerator::new(
			"I'll open the menu.\n@@garbage that must never appear\n7\n2\n2\nThe hex color is #aabbcc.",
		);
		let mut out = String::new();
		let mut agent = Agent::new(&mut mock, job_chat(), 32);
		let answer = agent
			.run(&NullToolHost, &mut |t: &str| out.push_str(t))
			.unwrap();
		assert!(out.contains("menu opened:"), "menu should open:\n{out}");
		// The junk the model streamed after `@@` is discarded, never replayed.
		assert!(
			!out.contains("garbage that must never appear"),
			"post-@@ junk must be discarded:\n{out}"
		);
		assert!(out.contains("#aabbcc"), "menu result must reach the output:\n{out}");
		assert_eq!(answer, "The hex color is #aabbcc.");
	}

	#[test]
	fn answer_constraint_gbnf_accepts_only_the_offered_numbers() {
		let c = AnswerConstraint::Choice(3);
		let g = c.gbnf().expect("grammar");
		assert!(g.contains("root ::= choice"), "{g}");
		assert!(g.contains("\"1\" | \"2\" | \"3\""), "{g}");
		for (line, ok) in [("1", true), ("3", true), ("0", false), ("4", false), ("one", false), ("1 ", true)] {
			assert_eq!(c.accepts(line), ok, "accepts({line:?})");
		}
		// The JSON schema lists exactly the offered options.
		let rf = c.json_response_format().expect("response_format");
		let options = rf["json_schema"]["schema"]["enum"].as_array().unwrap();
		assert_eq!(options.len(), 3);
		assert_eq!(options[0].as_str().unwrap(), "1");
		assert_eq!(AnswerConstraint::None.json_response_format(), None);
	}
}
