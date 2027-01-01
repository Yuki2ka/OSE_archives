//! Interactive numbered-menu system for the agent and for assistant-role
//! editor blocks.
//!
//! A [`Node`] is one step of an interaction:
//! - `Menu` — a numbered list of choices (each choice leads to another `Node`).
//! - `Ask` — a free-text step; its closure computes the *next* `Node` from the
//!   typed line. This is what makes branches dynamic (e.g. "file found" vs
//!   "file not found" decided at runtime).
//! - `Action` — a side effecting command, dispatched through the editor's
//!   main-thread `ToolHost` bridge. Closes the menu.
//! - `Done` — a terminal text result. Closes the menu.
//! - `Say` — a result that is shown but leaves the current menu open (so the
//!   user can issue another command).
//!
//! A [`MenuSession`] holds only the *current* screen (no back-stack): `@@`
//! opens it at the root, each following line is a number (menu) or free text
//! (`Ask`), and `Done`/`Action` close it. `feed(line)` is a pure step function
//! with no input source wired in — the streaming agent and the live editor
//! block both just call `feed` with one line at a time. That decoupling is what
//! lets the same menu be driven by the LLM token stream *or* by text the user
//! types into an assistant block.

use std::rc::Rc;

use crate::common::llama_wrapper::{file_estimate_exceeds_context, file_exceeds_context};

// ---------------------------------------------------------------------------
// Menu model
// ---------------------------------------------------------------------------

pub enum Node {
	/// Numbered choices. `options[n]` is selected by typing `n + 1`.
	Menu {
		prompt: String,
		options: Vec<(String, Node)>,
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
		next: Rc<dyn Fn(&str) -> Node>,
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
			Node::Menu { prompt, options } => Node::Menu {
				prompt: prompt.clone(),
				options: options.clone(),
			},
			Node::Ask { prompt, next, feed_empty } => Node::Ask {
				prompt: prompt.clone(),
				next: next.clone(),
				feed_empty: *feed_empty,
			},
			Node::Action { command, args } => Node::Action {
				command: command.clone(),
				args: args.clone(),
			},
			Node::Done(s) => Node::Done(s.clone()),
			Node::Say(s) => Node::Say(s.clone()),
		}
	}
}

// --- builders + a B-style `MenuBuilder` API --------------------------------

/// A terminal text result.
pub fn text(t: impl Into<String>) -> Node {
	Node::Done(t.into())
}

pub fn ask(prompt: &str, f: impl Fn(&str) -> Node + 'static) -> Node {
	Node::Ask {
		prompt: prompt.to_string(),
		next: Rc::new(f),
		feed_empty: false,
	}
}

/// A free-text step that also receives **blank** lines. Used by multi-line
/// accumulating steps whose list is terminated by an empty line.
pub fn ask_multiline(prompt: &str, f: impl Fn(&str) -> Node + 'static) -> Node {
	Node::Ask {
		prompt: prompt.to_string(),
		next: Rc::new(f),
		feed_empty: true,
	}
}

pub fn action(command: &str, args: &str) -> Node {
	Node::Action {
		command: command.to_string(),
		args: args.to_string(),
	}
}

/// Show a result but stay on the current menu.
pub fn say(msg: impl Into<String>) -> Node {
	Node::Say(msg.into())
}

/// A B-style `Menu::new().item()...` builder that desugars into `Node::Menu`.
pub struct MenuBuilder {
	prompt: String,
	options: Vec<(String, Node)>,
}

impl MenuBuilder {
	pub fn new(prompt: &str) -> Self {
		Self {
			prompt: prompt.to_string(),
			options: Vec::new(),
		}
	}

	/// Append a numbered item. `node` is what happens when it is chosen:
	/// a `Menu` (submenu), an `Ask` (free text), an `Action`, `Done`, `Say`.
	pub fn item(mut self, label: &str, node: Node) -> Self {
		self.options.push((label.to_string(), node));
		self
	}

	/// Append a free-text step: the chosen item asks `prompt`, then runs `f`.
	pub fn ask_item(self, label: &str, prompt: &str, f: impl Fn(&str) -> Node + 'static) -> Self {
		self.item(label, ask(prompt, f))
	}

	/// Append a "show a result and stay on this menu" item.
	pub fn say_item(self, label: &str, msg: &str) -> Self {
		self.item(label, say(msg))
	}

	pub fn build(self) -> Node {
		Node::Menu {
			prompt: self.prompt,
			options: self.options,
		}
	}
}

// ---------------------------------------------------------------------------
// Session (replaces the old scope stack)
// ---------------------------------------------------------------------------

enum Awaiting {
	Choice { prompt: String, options: Vec<(String, Node)> },
	Text { prompt: String, next: Rc<dyn Fn(&str) -> Node>, feed_empty: bool },
}

pub struct MenuSession {
	root: Node,
	current: Option<Awaiting>,
}

/// What `feed` produced: text to display, and whether the menu is now closed.
#[allow(dead_code)]
pub struct Step {
	pub text: String,
	pub closed: bool,
}

impl MenuSession {
	pub fn new(root: Node) -> Self {
		Self {
			root,
			current: None,
		}
	}

	/// Whether a menu is currently awaiting an answer.
	pub fn is_open(&self) -> bool {
		self.current.is_some()
	}

	/// Whether the currently-pending screen expects a **numbered** choice
	/// (the next line must be a whole number, e.g. `\n1` or a `1` at
	/// the start of the buffer) versus a free-text `Ask` (any line is
	/// accepted). Used by the command handler so an embedded token like
	/// `asd1` is rejected as a non-selection, mirroring the `@@` opener
	/// rule (only a line that is exactly `@@`).
	pub fn expects_number(&self) -> bool {
		matches!(self.current, Some(Awaiting::Choice { .. }))
	}

	/// The number of options on the currently-pending numbered `Choice`
	/// screen (0 if the screen is a free-text `Ask` or the menu is
	/// closed). Used to phrase bad-selection errors as
	/// "type a number 1..N".
	pub fn choice_count(&self) -> usize {
		match &self.current {
			Some(Awaiting::Choice { options, .. }) => options.len(),
			_ => 0,
		}
	}

	/// Whether the current step is a multi-line free-text `Ask` that wants
	/// **blank** lines delivered to it (its list is terminated by an empty
	/// line). When true, the editor must feed an empty line instead of
	/// ignoring it, so the step can see its terminator.
	pub fn wants_blank_lines(&self) -> bool {
		matches!(self.current, Some(Awaiting::Text { feed_empty: true, .. }))
	}

	/// (Re)open at the root. Returns the first screen (render via
	/// `render_current`).
	pub fn open(&mut self) {
		let root = self.root.clone();
		self.transition(root);
	}

	/// Feed one answer line. If the menu is closed, returns a hint.
	pub fn feed(&mut self, line: &str) -> Step {
		let line = line.trim();
		let prior = self.current.take();
		match prior {
			None => Step {
				text: "(no menu open — type @@ to open it)".to_string(),
				closed: true,
			},
			Some(Awaiting::Choice { prompt, mut options }) => match line.parse::<usize>() {
				Ok(n) if n >= 1 && n <= options.len() => {
					let (_label, node) = options.swap_remove(n - 1);
					self.transition_with(node, Some(Awaiting::Choice { prompt, options }))
				}
				_ => {
					// bad input: keep the same screen; the caller re-renders it
					// and this message is shown as the result of the bad entry.
					let len = options.len();
					self.current = Some(Awaiting::Choice { prompt, options });
					Step {
						text: format!("please type a number 1..{}", len),
						closed: false,
					}
				}
			},
			Some(Awaiting::Text { prompt, next, feed_empty }) => {
				let node = next(line);
				self.transition_with(node, Some(Awaiting::Text { prompt, next, feed_empty }))
			}
		}
	}

	fn transition_with(&mut self, node: Node, prior: Option<Awaiting>) -> Step {
		match node {
			// A `Say` keeps the menu we were on; restore the prior screen.
			Node::Say(s) => {
				self.current = prior;
				Step { text: s, closed: false }
			}
			other => {
				self.current = None;
				self.transition(other)
			}
		}
	}

	fn transition(&mut self, node: Node) -> Step {
		match node {
			Node::Menu { prompt, options } => {
				self.current = Some(Awaiting::Choice { prompt, options });
				Step { text: String::new(), closed: false }
			}
			Node::Ask { prompt, next, feed_empty } => {
				self.current = Some(Awaiting::Text { prompt, next, feed_empty });
				Step { text: String::new(), closed: false }
			}
			Node::Action { command, args } => {
				self.current = None;
				Step {
					text: format!("[action] {} {}", command, args),
					closed: true,
				}
			}
			Node::Done(s) => {
				self.current = None;
				Step { text: s, closed: true }
			}
			Node::Say(s) => Step { text: s, closed: false },
		}
	}

	/// Render the current screen (empty when closed). For a free-text `Ask`
	/// step the prompt *is* the screen.
	pub fn render_current(&self) -> String {
		match &self.current {
			Some(Awaiting::Choice { prompt, options }) => {
				let mut out = String::new();
				out.push_str(prompt);
				out.push('\n');
				for (i, (label, _)) in options.iter().enumerate() {
					out.push_str(&format!("  {} {}\n", i + 1, label));
				}
				out
			}
			Some(Awaiting::Text { prompt, .. }) => format!("{}\n", prompt),
			None => String::new(),
		}
	}
}

// ---------------------------------------------------------------------------
// The default menu tree
// ---------------------------------------------------------------------------

/// Files larger than this (in kiB) are treated as "big": opening them asks
/// the user to confirm a signatures-only view before dumping the full text.
const BIG_FILE_KB: u64 = 10;

fn size_kb(path: &str) -> String {
	let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
	if bytes < 1024 {
		format!("{} bytes", bytes)
	} else {
		format!("{} kb", bytes / 1024)
	}
}

/// Pull a filename out of a `Content-Disposition` header (`filename*` wins over
/// `filename`). Returns the raw (still possibly quoted) name, or None.
fn filename_from_disposition(cd: &str) -> Option<String> {
	if cd.is_empty() {
		return None;
	}
	// Prefer RFC 5987 `filename*=charset'lang'value` (already URL-encoded).
	for part in cd.split(';') {
		let part = part.trim();
		if let Some(rest) = part.strip_prefix("filename*=") {
			if let Some((_, value)) = rest.split_once('\'') {
				if let Some((_, v)) = value.split_once('\'') {
					return Some(percent_decode(v));
				}
			}
		}
	}
	for part in cd.split(';') {
		let part = part.trim();
		if let Some(value) = part.strip_prefix("filename=") {
			return Some(value.trim_matches('"').to_string());
		}
	}
	None
}

/// The URL's last meaningful path segment, URL-decoded (e.g. `Main_Page`).
fn filename_from_url(url: &str) -> Option<String> {
	let path = url.split("://").nth(1).unwrap_or(url);
	let path = path.split(['?', '#']).next().unwrap_or(path);
	let seg = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
	if seg.is_empty() || seg.contains(':') {
		None
	} else {
		Some(percent_decode(seg))
	}
}

/// Extract the <title> text from an HTML/XML byte buffer (best-effort).
fn title_from_html(bytes: &[u8]) -> Option<String> {
	let hay = String::from_utf8_lossy(bytes);
	let start = hay[..hay.len().min(64 * 1024)].find("<title")?;
	let rest = &hay[start..];
	let open = rest.find('>')?;
	let close = rest[open..].find("</title>")?;
	let title = rest[open + 1..open + close].trim().to_string();
	if title.is_empty() {
		None
	} else {
		Some(title)
	}
}

/// URL-decode a `%XX` sequence (lossy: invalid sequences pass through).
fn percent_decode(s: &str) -> String {
	let bytes = s.as_bytes();
	let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
	let mut i = 0;
	while i < bytes.len() {
		if bytes[i] == b'%' && i + 2 < bytes.len() {
			let hi = (bytes[i + 1] as char).to_digit(16);
			let lo = (bytes[i + 2] as char).to_digit(16);
			if let (Some(h), Some(l)) = (hi, lo) {
				out.push((h * 16 + l) as u8);
				i += 3;
				continue;
			}
		}
		out.push(bytes[i]);
		i += 1;
	}
	String::from_utf8_lossy(&out).into_owned()
}

/// Strip characters that are illegal/invalid in filenames; collapse runs of
/// spaces/underscores; clamp length.
fn sanitize_filename(name: &str) -> String {
	let mut s: String = name
		.chars()
		.map(|c| if c.is_alphanumeric() || c == '.' || c == ' ' || c == '-' { c } else { '_' })
		.collect();
	while s.contains("__") {
		s = s.replace("__", "_");
	}
	while s.contains("  ") {
		s = s.replace("  ", " ");
	}
	let s = s.trim().to_string();
	if s.is_empty() {
		"download".to_string()
	} else if s.len() > 80 {
		s[..80].to_string()
	} else {
		s
	}
}

/// Pick an extension: keep one already present, else infer from content-type.
fn extension_for(name: &str, content_type: &str) -> String {
	if name.contains('.') {
		return String::new();
	}
	let ct = content_type.split(';').next().unwrap_or("").trim();
	match ct {
		"text/html" | "application/xhtml+xml" => ".html",
		"text/plain" => ".txt",
		"application/json" => ".json",
		"text/css" => ".css",
		"application/javascript" | "text/javascript" => ".js",
		"image/png" => ".png",
		"image/jpeg" => ".jpg",
		"image/gif" => ".gif",
		"image/svg+xml" => ".svg",
		"application/pdf" => ".pdf",
		"application/xml" | "text/xml" => ".xml",
		_ => "",
	}
	.to_string()
}

/// Download an `http(s)://` URL to a temp file, then route it through the same
/// size-gate + open-options flow as a local file. On any web error, print the
/// error and exit the menu (a `Done` node closes it).
fn download_url(url: &str) -> Node {
	let dir = std::env::temp_dir().join("gpui_downloads");

	eprintln!("[menu] download_url: {}", url);
	let resp = match reqwest::blocking::Client::builder()
		.user_agent("Mozilla/5.0 (gpui_text_editor)")
		.build()
		.and_then(|c| c.get(url).send())
	{
		Ok(r) => r,
		Err(e) => return text(format!("download error: {} — {}", url, e)),
	};
	if !resp.status().is_success() {
		return text(format!(
			"download error: {} returned status {}",
			url,
			resp.status()
		));
	}
	let content_type = resp
		.headers()
		.get(reqwest::header::CONTENT_TYPE)
		.and_then(|v| v.to_str().ok())
		.unwrap_or("")
		.to_string();
	let cd = resp
		.headers()
		.get(reqwest::header::CONTENT_DISPOSITION)
		.and_then(|v| v.to_str().ok())
		.unwrap_or("")
		.to_string();
	let bytes = match resp.bytes() {
		Ok(b) => b,
		Err(e) => return text(format!("download error (read body): {} — {}", url, e)),
	};

	let base_name = sanitize_filename(
		filename_from_disposition(&cd)
			.or_else(|| filename_from_url(url))
			.or_else(|| title_from_html(&bytes))
			.unwrap_or_else(|| {
				url.split("://")
					.nth(1)
					.map(|s| s.split('/').next().unwrap_or("download").to_string())
					.unwrap_or_else(|| "download".to_string())
			})
			.as_str(),
	);
	let ext = extension_for(&base_name, &content_type);
	let fname = format!("{}{}", base_name, ext);
	let dest = dir.join(&fname);
	if let Err(e) = std::fs::create_dir_all(&dir) {
		return text(format!("download error (mkdir {:?}): {}", dir, e));
	}
	if let Err(e) = std::fs::write(&dest, &bytes) {
		return text(format!("download error (write {:?}): {}", dest, e));
	}

	let dest_str = dest.to_string_lossy().into_owned();
	let kb = size_kb(&dest_str);
	let (warn, reason) = should_warn_sig(&dest_str);
	if warn {
		MenuBuilder::new(&format!(
			"downloaded {} ({}): {}. how to open it?",
			url, kb, reason
		))
		.item("include only signatures", action("open_sig", &dest_str))
		.item("full text", action("open", &dest_str))
		.build()
	} else {
		MenuBuilder::new(&format!("downloaded {} ({}).", url, kb))
			.item(&format!("open full text ({})", kb), action("open", &dest_str))
			.item("open as signatures", action("open_sig", &dest_str))
			.build()
	}
}
fn size_kib(path: &str) -> u64 {
	std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) / 1024
}

/// Decide whether opening `path` should prompt the user to choose signatures vs
/// full text. Returns `(warn, reason)` where `warn` means "show the prompt" and
/// `reason` is a short human-readable cause.
///
/// Triggers when EITHER:
///   * the file is larger than `BIG_FILE_KB` (byte heuristic), OR
///   * the file's ChatML token count would exceed the model context window.
///
/// The token check prefers the **resident** model's tokenizer (exact, no load).
/// If the model is not resident but has been loaded before in this session, it
/// falls back to the last recorded tokens-per-byte ratio + context size (the
/// same "previous statistics" the Stat view relies on) so the estimate stays
/// valid without triggering a multi-GB model load. Only the byte heuristic is
/// used when there are no token statistics at all.
fn should_warn_sig(path: &str) -> (bool, String) {
	let bytes_big = size_kib(path) > BIG_FILE_KB;
	if let Ok(text) = std::fs::read_to_string(path) {
		let byte_len = text.len();
		// Exact count with a resident model (never loads from disk).
		if let Some(exceeds) = file_exceeds_context(&text) {
			if exceeds {
				return (true, "it exceeds the loaded model's context window".to_string());
			}
		} else if let Some(exceeds) = file_estimate_exceeds_context(byte_len) {
			// No resident model, but we have previous token statistics.
			if exceeds {
				return (true, "it likely exceeds the model context".to_string());
			}
		}
	}
	if bytes_big {
		return (true, "it is large".to_string());
	}
	(false, String::new())
}

/// Strip surrounding quotes ("...", '...') and whitespace, and normalize path
/// separators so input like `"name.rs"`, `" name.rs "`, `a/b\c`, `a\\b//c`
/// resolves to a real path instead of failing.
fn trim_path(raw: &str) -> String {
	let mut s = raw.trim().to_string();
	while (s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')) {
		s = s[1..s.len().saturating_sub(1)].trim().to_string();
	}
	// Split off a URL/URI scheme (e.g. `http://`, `https://`, `file://`) so its
	// `//` (and any other `:`) is preserved verbatim; only the path portion after
	// the scheme gets separator normalization.
	let (scheme_prefix, rest) = match s.find("://") {
		Some(i) => (s[..i + 3].to_string(), &s[i + 3..]),
		None => (String::new(), s.as_str()),
	};
	// Collapse runs of both `\` and `/` (in the path portion) into the OS
	// separator, then trim leftover leading/trailing separators.
	let sep = std::path::MAIN_SEPARATOR;
	let mut out = String::new();
	let mut prev = '\0';
	for c in rest.chars() {
		if c == '\\' || c == '/' {
			if prev != sep {
				out.push(sep);
			}
			prev = sep;
		} else {
			out.push(c);
			prev = c;
		}
	}
	if cfg!(windows) {
		// leave drive-relative / UNC paths alone; only strip dangling separators
		format!("{}{}", scheme_prefix, out.trim_matches(sep))
	} else {
		// preserve a single leading '/' (root); drop trailing separators
		let trimmed = out.trim_end_matches(sep);
		format!("{}{}", scheme_prefix, trimmed)
	}
}

/// Parse one `read functions` line of the form `path/file.rs:function_name`
/// into `(path, function_name)`. The path may itself contain drive-letter
/// colons (`C:\...`) or a URL scheme (`http://`), so the split is taken at the
/// **last** colon whose right-hand side looks like a bare identifier (the
/// function name). Returns `None` when no such colon is present.
fn split_path_and_fn(raw: &str) -> Option<(String, String)> {
	let line = raw.trim();
	if line.is_empty() {
		return None;
	}
	// Search from the right for a `:` whose suffix is a valid function name
	// (identifier characters only). This skips `C:` / `http:` style colons that
	// belong to the path itself.
	let bytes = line.as_bytes();
	for (i, &b) in bytes.iter().enumerate().rev() {
		if b == b':' {
			let name = line[i + 1..].trim();
			let path = line[..i].trim();
			if !name.is_empty()
				&& !path.is_empty()
				&& name.chars().all(|c| c.is_alphanumeric() || c == '_')
			{
				return Some((path.to_string(), name.to_string()));
			}
		}
	}
	None
}

/// Extract the *whole text* of the function named `name` from `content`.
///
/// Two strategies are used depending on the source language:
///   * brace-delimited languages (Rust, C/C++, Java, JS/TS, Go, C#, PHP, …):
///     find the declaration line that names the function, then return from the
///     start of that declaration through the matching closing `}` (balanced,
///     string/char/comment aware).
///   * indentation-delimited Python (`.py`): find the `def name(` line, then
///     return it plus every following line more-indented than the `def`.
///
/// Returns `None` when no function with that name is found.
fn extract_function_body(content: &str, ext: &str, name: &str) -> Option<String> {
	if ext.eq_ignore_ascii_case("py") {
		extract_python_function(content, name)
	} else {
		extract_braced_function(content, name)
	}
}

/// Python: return the `def name(...)` block by indentation.
fn extract_python_function(content: &str, name: &str) -> Option<String> {
	let lines: Vec<&str> = content.lines().collect();
	let needle_def = format!("def {}", name);
	for (start, line) in lines.iter().enumerate() {
		let trimmed = line.trim_start();
		let is_def = trimmed.starts_with(&needle_def)
			&& trimmed[needle_def.len()..]
				.trim_start()
				.starts_with('(');
		if !is_def {
			continue;
		}
		let base_indent = line.len() - trimmed.len();
		let mut end = start + 1;
		while end < lines.len() {
			let l = lines[end];
			if l.trim().is_empty() {
				end += 1;
				continue;
			}
			let indent = l.len() - l.trim_start().len();
			if indent <= base_indent {
				break;
			}
			end += 1;
		}
		// Trim trailing blank lines from the captured block.
		while end > start + 1 && lines[end - 1].trim().is_empty() {
			end -= 1;
		}
		return Some(lines[start..end].join("\n"));
	}
	None
}

/// Brace-delimited languages: find the declaration line that both names the
/// function and opens a `{ ... }` body, then return through the matching brace.
fn extract_braced_function(content: &str, name: &str) -> Option<String> {
	// Find a byte offset where the identifier `name` appears as a whole word
	// and is followed (after optional generics/space) by a `(` — i.e. a call or
	// declaration site. We then require the enclosing statement to reach a `{`.
	let bytes = content.as_bytes();
	let mut search_from = 0usize;
	while let Some(rel) = content[search_from..].find(name) {
		let idx = search_from + rel;
		search_from = idx + name.len();
		// whole-word check
		let before_ok = idx == 0 || !is_ident_char(bytes[idx - 1]);
		let after = idx + name.len();
		let after_ok = after >= bytes.len() || !is_ident_char(bytes[after]);
		if !(before_ok && after_ok) {
			continue;
		}
		// After the name (skipping whitespace) we expect `(` for a function.
		let mut j = after;
		while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
			j += 1;
		}
		if j >= bytes.len() || bytes[j] != b'(' {
			continue;
		}
		// The declaration line must be one that eventually opens a body `{`
		// before hitting a `;` (skip forward-declarations / call sites). Find
		// the first `{` after the name that is not inside the parameter parens.
		let decl_start = line_start_byte(content, idx);
		if let Some(open_brace) = find_body_open_brace(content, j) {
			// A call site like `foo();` won't have a `{` before `;` at depth 0.
			if let Some(close) = matching_brace(content, open_brace) {
				return Some(content[decl_start..=close].to_string());
			}
		}
	}
	None
}

fn is_ident_char(b: u8) -> bool {
	b == b'_' || b.is_ascii_alphanumeric()
}

/// Byte offset of the start of the line containing `pos`.
fn line_start_byte(s: &str, pos: usize) -> usize {
	s[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0)
}

/// Starting at the `(` of the parameter list (`paren` points at it), scan to the
/// matching `)`, then return the offset of the first `{` that opens the body.
/// Returns `None` if a `;` (declaration terminator) is reached first.
fn find_body_open_brace(s: &str, paren: usize) -> Option<usize> {
	let bytes = s.as_bytes();
	let mut i = paren;
	let mut depth = 0i32;
	// Walk the parameter parens to their close.
	while i < bytes.len() {
		match bytes[i] {
			b'(' => depth += 1,
			b')' => {
				depth -= 1;
				if depth == 0 {
					i += 1;
					break;
				}
			}
			_ => {}
		}
		i += 1;
	}
	// After the params, the next significant char should be `{` (allowing a
	// return type / where-clause in between). Bail at `;` (no body).
	while i < bytes.len() {
		match bytes[i] {
			b'{' => return Some(i),
			b';' => return None,
			_ => i += 1,
		}
	}
	None
}

/// Given the offset of an opening `{`, return the offset of its matching `}`,
/// skipping braces inside strings, chars, and comments. `None` if unbalanced.
fn matching_brace(s: &str, open: usize) -> Option<usize> {
	let bytes = s.as_bytes();
	let mut i = open;
	let mut depth = 0i32;
	while i < bytes.len() {
		let c = bytes[i];
		match c {
			b'"' | b'\'' => {
				// skip string / char literal
				let quote = c;
				i += 1;
				while i < bytes.len() {
					if bytes[i] == b'\\' {
						i += 2;
						continue;
					}
					if bytes[i] == quote {
						break;
					}
					i += 1;
				}
			}
			b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'/' => {
				// line comment
				while i < bytes.len() && bytes[i] != b'\n' {
					i += 1;
				}
			}
			b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
				// block comment
				i += 2;
				while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
					i += 1;
				}
				i += 1;
			}
			b'{' => depth += 1,
			b'}' => {
				depth -= 1;
				if depth == 0 {
					return Some(i);
				}
			}
			_ => {}
		}
		i += 1;
	}
	None
}

/// Build the multi-line "read functions" `Ask` step.
///
/// The list is entered one `path/file.rs:function_name` per line and is
/// **terminated** by either a blank line (two newlines) or a line whose
/// function cannot be resolved (bad format or function not found). While lines
/// keep resolving to real functions the step returns `Say` (the menu stays
/// open and each accepted name is acknowledged); on termination it returns
/// `Done` with the collected function texts plus a note about any invalid name
/// that ended the list.
///
/// A fresh accumulator is captured per call, so every `build_default_tree()`
/// gets an independent list buffer.
fn read_functions_ask() -> Node {
	// Accumulated `(path, name)` for functions successfully resolved so far,
	// and their extracted bodies. Shared across the repeated closure calls of
	// this one `Ask` step via interior mutability (the closure is `Fn`).
	let acc: Rc<std::cell::RefCell<Vec<String>>> = Rc::new(std::cell::RefCell::new(Vec::new()));

	ask_multiline(
		"To read functions, provide a list in format path/file.rs:function_name, one per line. end of list is two new lines.",
		move |line| {
			let line = line.trim();

			// Terminator #1: a blank line ends the list.
			if line.is_empty() {
				return finish_read_functions(&acc, None);
			}

			// Parse `path:function`.
			let (path, name) = match split_path_and_fn(line) {
				Some(v) => v,
				// Terminator #2: an invalid line format ends the list.
				None => {
					return finish_read_functions(
						&acc,
						Some(format!(
							"'{}' (expected path/file.rs:function_name)",
							line
						)),
					)
				}
			};

			let path = trim_path(&path);
			let content = match std::fs::read_to_string(&path) {
				Ok(c) => c,
				// Unreadable file -> treat as an invalid entry, end the list.
				Err(e) => {
					return finish_read_functions(
						&acc,
						Some(format!("{} (cannot read {}: {})", name, path, e)),
					)
				}
			};
			let ext = std::path::Path::new(&path)
				.extension()
				.and_then(|e| e.to_str())
				.unwrap_or("");

			match extract_function_body(&content, ext, &name) {
				Some(body) => {
					acc.borrow_mut().push(format!("// {}:{}\n{}", path, name, body));
					say(format!("added {}:{} (blank line to finish)", path, name))
				}
				// Function not found -> invalid name, end the list.
				None => finish_read_functions(
					&acc,
					Some(format!("{} (function `{}` not found in {})", name, name, path)),
				),
			}
		},
	)
}

/// Produce the terminal `Done` for the "read functions" step: join every
/// collected function body, append a note about the `invalid` entry (if the
/// list ended on one), then clear the accumulator for a possible next run.
fn finish_read_functions(
	acc: &Rc<std::cell::RefCell<Vec<String>>>,
	invalid: Option<String>,
) -> Node {
	let bodies = acc.borrow().clone();
	acc.borrow_mut().clear();

	let mut out = String::new();
	if bodies.is_empty() {
		out.push_str("read functions: no valid functions were provided");
	} else {
		out.push_str(&bodies.join("\n\n"));
	}
	if let Some(msg) = invalid {
		out.push_str(&format!("\n\n[invalid entry ended the list: {}]", msg));
	}
	text(out)
}

/// True if `path` has a `.gguf` extension (case-insensitive).
pub fn is_gguf_path(path: &std::path::Path) -> bool {
	path.extension()
		.and_then(|e| e.to_str())
		.map(|e| e.eq_ignore_ascii_case("gguf"))
		.unwrap_or(false)
}

/// True if `path` has a `.toml` extension (case-insensitive).
pub fn is_toml_path(path: &std::path::Path) -> bool {
	path.extension()
		.and_then(|e| e.to_str())
		.map(|e| e.eq_ignore_ascii_case("toml"))
		.unwrap_or(false)
}

/// Check if a `.toml` file is in the same format as our gguf companion and resolve
/// the `.gguf` path it corresponds to.
///
/// Looks for a `model_path` string entry in the TOML table first, then falls back
/// to checking whether a `<stem>.gguf` file exists next to the `.toml` file.
pub fn resolve_companion_gguf_path(toml_path: &std::path::Path) -> Option<std::path::PathBuf> {
	if !is_toml_path(toml_path) {
		return None;
	}

	if let Ok(content) = std::fs::read_to_string(toml_path) {
		if let Ok(val) = toml::from_str::<toml::Value>(&content) {
			if let Some(m_str) = find_model_path_in_toml(&val) {
				let m_path = std::path::Path::new(m_str);
				if m_path.is_absolute() {
					return Some(m_path.to_path_buf());
				} else {
					let parent = toml_path.parent().unwrap_or(std::path::Path::new(""));
					let parent = if parent.as_os_str().is_empty() {
						std::path::Path::new(".")
					} else {
						parent
					};
					let resolved = parent.join(m_path);
					if resolved.exists() {
						return Some(resolved);
					}
					return Some(m_path.to_path_buf());
				}
			}
		}
	}

	let toml_str = toml_path.to_string_lossy();
	if toml_str.ends_with(".gguf.toml") {
		let candidate = std::path::PathBuf::from(&toml_str[..toml_str.len() - 5]);
		if candidate.exists() {
			return Some(candidate);
		}
	} else if toml_str.ends_with(".toml") {
		let candidate =
			std::path::PathBuf::from(format!("{}.gguf", &toml_str[..toml_str.len() - 5]));
		if candidate.exists() {
			return Some(candidate);
		}
	}

	None
}

fn find_model_path_in_toml<'a>(val: &'a toml::Value) -> Option<&'a str> {
	if let Some(m) = val.get("model_path").and_then(|v| v.as_str()) {
		return Some(m);
	}
	if let Some(tbl) = val.as_table() {
		for (_, v) in tbl {
			if let Some(m) = find_model_path_in_toml(v) {
				return Some(m);
			}
		}
	}
	None
}

/// Handle an `"open"` command for a path across both console and GUI modes:
/// - If `path_str` is a `.gguf` file:
///   Looks for its companion `.toml` (`<stem>.toml` or `<name>.toml`).
///   If not found, creates `<stem>.toml` with `model_path = "<path>"`.
///   Calls `set_active_model` with the `.gguf` path.
/// - Or if `path_str` is a `.toml` file in the same format as our gguf companion:
///   Looks for its `.gguf` path and calls `set_active_model`.
/// - Otherwise falls back to `on_normal_open`.
#[derive(Debug, PartialEq)]
pub enum OpenCommandResult {
	Model { gguf_path: std::path::PathBuf },
	OnlineModel { url: String, toml_path: std::path::PathBuf },
	FolderScanned { found: Vec<std::path::PathBuf> },
	Normal { path: std::path::PathBuf },
	Error(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum CompanionModelTarget {
	LocalFile(std::path::PathBuf),
	OnlineUrl(String),
}

pub fn resolve_companion_target(toml_path: &std::path::Path) -> Option<CompanionModelTarget> {
	if !is_toml_path(toml_path) {
		return None;
	}

	if let Ok(content) = std::fs::read_to_string(toml_path) {
		if let Ok(val) = toml::from_str::<toml::Value>(&content) {
			if let Some(m_str) = find_model_path_in_toml(&val) {
				let m_str = m_str.trim();
				if m_str.starts_with("http://") || m_str.starts_with("https://") {
					return Some(CompanionModelTarget::OnlineUrl(m_str.to_string()));
				}
				let m_path = std::path::Path::new(m_str);
				if m_path.is_absolute() {
					if m_path.exists() {
						return Some(CompanionModelTarget::LocalFile(m_path.to_path_buf()));
					}
					return None;
				} else {
					let parent = toml_path.parent().unwrap_or(std::path::Path::new(""));
					let parent = if parent.as_os_str().is_empty() {
						std::path::Path::new(".")
					} else {
						parent
					};
					let resolved = parent.join(m_path);
					if resolved.exists() {
						return Some(CompanionModelTarget::LocalFile(resolved));
					}
					if m_path.exists() {
						return Some(CompanionModelTarget::LocalFile(m_path.to_path_buf()));
					}
					return None;
				}
			}
		}
	}

	let toml_str = toml_path.to_string_lossy();
	if toml_str.ends_with(".gguf.toml") {
		let candidate = std::path::PathBuf::from(&toml_str[..toml_str.len() - 5]);
		if candidate.exists() {
			return Some(CompanionModelTarget::LocalFile(candidate));
		}
	} else if toml_str.ends_with(".toml") {
		let candidate =
			std::path::PathBuf::from(format!("{}.gguf", &toml_str[..toml_str.len() - 5]));
		if candidate.exists() {
			return Some(CompanionModelTarget::LocalFile(candidate));
		}
	}

	None
}

fn spawn_toml_for_gguf(gguf_path: &std::path::Path) {
	let name = gguf_path
		.file_name()
		.map(|n| n.to_string_lossy().to_string())
		.unwrap_or_default();
	let toml_name = if name.to_lowercase().ends_with(".gguf") {
		format!("{}.toml", name)
	} else {
		format!("{}.gguf.toml", name)
	};
	let toml_path = std::path::PathBuf::from("_models").join(toml_name);
	if !toml_path.exists() {
		let _ = std::fs::create_dir_all("_models");
		let path_str = gguf_path.to_string_lossy().to_string();
		let preset = crate::common::llama_wrapper::fuzzy_preset_for(&path_str)
			.unwrap_or_default();
		let mut content =
			format!("# Model config for {}\nmodel_path = {:?}\n", name, path_str);
		if let Ok(preset_toml) = toml::to_string(&preset) {
			content.push_str(&preset_toml);
		}
		let _ = std::fs::write(&toml_path, content);
	}
}

fn scan_folder_for_gguf(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
	let mut found = Vec::new();
	let mut stack = vec![dir.to_path_buf()];
	while let Some(current) = stack.pop() {
		if let Ok(entries) = std::fs::read_dir(&current) {
			for entry in entries.flatten() {
				let path = entry.path();
				if path.is_dir() {
					stack.push(path);
				} else if is_gguf_path(&path) {
					spawn_toml_for_gguf(&path);
					found.push(path);
				}
			}
		}
	}
	found
}

pub fn resolve_open_command(path_str: &str) -> OpenCommandResult {
	let path_str = path_str.trim().trim_matches('"').trim_matches('\'');
	if path_str.is_empty() {
		return OpenCommandResult::Error("open: missing path argument".to_string());
	}
	let path_buf = std::path::PathBuf::from(path_str);

	if is_gguf_path(&path_buf) {
		let name = path_buf
			.file_name()
			.map(|n| n.to_string_lossy().to_string())
			.unwrap_or_default();
		let toml_name = if name.to_lowercase().ends_with(".gguf") {
			format!("{}.toml", name)
		} else {
			format!("{}.gguf.toml", name)
		};
		let toml_path = std::path::PathBuf::from("_models").join(toml_name);
		if !toml_path.exists() {
			let _ = std::fs::create_dir_all("_models");
			let preset = crate::common::llama_wrapper::fuzzy_preset_for(path_str)
				.unwrap_or_default();
			let mut content =
				format!("# Model config for {}\nmodel_path = {:?}\n", name, path_str);
			if let Ok(preset_toml) = toml::to_string(&preset) {
				content.push_str(&preset_toml);
			}
			let _ = std::fs::write(&toml_path, content);
		}
		OpenCommandResult::Model { gguf_path: path_buf }
	} else if is_toml_path(&path_buf) {
		match resolve_companion_target(&path_buf) {
			Some(CompanionModelTarget::LocalFile(gguf_path)) => {
				OpenCommandResult::Model { gguf_path }
			}
			Some(CompanionModelTarget::OnlineUrl(url)) => {
				OpenCommandResult::OnlineModel {
					url,
					toml_path: path_buf,
				}
			}
			None => OpenCommandResult::Normal { path: path_buf },
		}
	} else if path_buf.is_dir() {
		let found = scan_folder_for_gguf(&path_buf);
		OpenCommandResult::FolderScanned { found }
	} else {
		OpenCommandResult::Normal { path: path_buf }
	}
}

pub fn handle_open_command(
	path_str: &str,
	mut set_active_model: impl FnMut(&std::path::Path),
	mut on_normal_open: impl FnMut(&std::path::Path) -> String,
) -> String {
	match resolve_open_command(path_str) {
		OpenCommandResult::Model { gguf_path } => {
			set_active_model(&gguf_path);
			format!("set {} as active model", gguf_path.display())
		}
		OpenCommandResult::OnlineModel { url, toml_path } => {
			let p = std::path::PathBuf::from(&url);
			set_active_model(&p);
			format!(
				"online model in companion {}: requires download from {}",
				toml_path.display(),
				url
			)
		}
		OpenCommandResult::FolderScanned { found } => {
			let count = found.len();
			format!("scanned folder: found {} gguf model(s)", count)
		}
		OpenCommandResult::Normal { path } => on_normal_open(&path),
		OpenCommandResult::Error(err) => err,
	}
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelSourceItem {
	pub source: String,   // "_models folder", "local API server", "remote gateway"
	pub name: String,     // e.g. "LM Studio", "Kilo Gateway", "1.gguf"
	pub endpoint: String, // e.g. "http://127.0.0.1:1234", "https://api.kilo.ai/api/gateway", "_models/1.gguf"
	pub detail: String,   // additional model tag or companion info
}

/// Discover models across the 3 sources:
/// 1) `_models` folder with `.gguf`/`.toml`
/// 2) Discovered local API servers like `lmstudio`
/// 3) Remote gateway (Kilo Gateway)
pub fn discover_all_model_sources() -> Vec<ModelSourceItem> {
	let mut items = Vec::new();

	// 1) _models folder (gguf/toml)
	if let Ok(entries) = std::fs::read_dir("_models") {
		for entry in entries.flatten() {
			let path = entry.path();
			if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
				if is_gguf_path(&path) {
					items.push(ModelSourceItem {
						source: "_models folder (gguf/toml)".to_string(),
						name: name.to_string(),
						endpoint: path.to_string_lossy().to_string(),
						detail: "GGUF model file".to_string(),
					});
				} else if is_toml_path(&path) {
					items.push(ModelSourceItem {
						source: "_models folder (gguf/toml)".to_string(),
						name: name.to_string(),
						endpoint: path.to_string_lossy().to_string(),
						detail: "TOML model/provider config".to_string(),
					});
				}
			}
		}
	}

	// 2) Discovered local API servers like lmstudio
	let local_probes = [
		("gpui_text_editor server", "http://127.0.0.1:1232", "/v1/models"),
		("LM Studio", "http://127.0.0.1:1234", "/v1/models"),
		("Ollama", "http://127.0.0.1:11434", "/api/tags"),
		("llama.cpp server", "http://127.0.0.1:8080", "/v1/models"),
	];
	for (name, base, ep) in local_probes {
		items.push(ModelSourceItem {
			source: "discovered local api servers".to_string(),
			name: name.to_string(),
			endpoint: base.to_string(),
			detail: ep.to_string(),
		});
	}

	// 3) Remote Gateway
	items.push(ModelSourceItem {
		source: "remote gateway".to_string(),
		name: "Kilo Gateway".to_string(),
		endpoint: "https://api.kilo.ai/api/gateway".to_string(),
		detail: "OpenAI-compatible online gateway".to_string(),
	});

	items
}

/// Format a human-readable list of models across the 3 sources.
pub fn format_model_sources_list() -> String {
	let items = discover_all_model_sources();
	let mut out = String::new();
	out.push_str("Available Models across 3 sources:\n\n");
	out.push_str("1. _models folder (gguf/toml):\n");
	let models_folder: Vec<_> = items
		.iter()
		.filter(|i| i.source.starts_with("_models"))
		.collect();
	if models_folder.is_empty() {
		out.push_str("   (no .gguf or .toml files currently in _models/)\n");
	} else {
		for m in models_folder {
			out.push_str(&format!("   * {} ({}) - {}\n", m.name, m.endpoint, m.detail));
		}
	}
	out.push_str("\n2. Discovered local API servers:\n");
	for m in items.iter().filter(|i| i.source.contains("local api")) {
		out.push_str(&format!("   * {} ({}) - {}\n", m.name, m.endpoint, m.detail));
	}
	out.push_str("\n3. Remote Gateway:\n");
	for m in items.iter().filter(|i| i.source.contains("remote gateway")) {
		out.push_str(&format!("   * {} ({}) - {}\n", m.name, m.endpoint, m.detail));
	}
	out
}

/// Handle a model-related action (`"list_models"`, `"select_model"`, `"add_model"`, `"active_model"`).
pub fn handle_model_action(
	command: &str,
	args: &str,
	mut set_active: impl FnMut(&str),
) -> String {
	let args = args.trim();
	match command {
		"list_models" => format_model_sources_list(),
		"active_model" => "current active model displayed in status/chat".to_string(),
		"select_model" | "add_model" => {
			if args.is_empty() {
				return format!("{}: missing model identifier", command);
			}
			let lower = args.to_lowercase();
			if lower == "rust" || lower == "gpui" || lower.contains("1232") {
				set_active("http://127.0.0.1:1232");
				"activated local API server: gpui_text_editor server (http://127.0.0.1:1232)".to_string()
			} else if lower == "lmstudio" || lower.contains("1234") {
				set_active("http://127.0.0.1:1234");
				"activated local API server: LM Studio (http://127.0.0.1:1234)".to_string()
			} else if lower == "ollama" || lower.contains("11434") {
				set_active("http://127.0.0.1:11434");
				"activated local API server: Ollama (http://127.0.0.1:11434)".to_string()
			} else if lower == "llamacpp" || lower.contains("8080") {
				set_active("http://127.0.0.1:8080");
				"activated local API server: llama.cpp server (http://127.0.0.1:8080)".to_string()
			} else if lower == "online"
				|| lower == "kilo"
				|| lower == "gateway"
				|| lower.contains("kilo.ai")
			{
				set_active("https://api.kilo.ai/api/gateway");
				"activated remote gateway: Kilo Gateway (https://api.kilo.ai/api/gateway)".to_string()
			} else {
				match resolve_open_command(args) {
					OpenCommandResult::Model { gguf_path } => {
						let s = gguf_path.to_string_lossy();
						set_active(&s);
						format!("set {} as active model", s)
					}
					OpenCommandResult::OnlineModel { url, toml_path } => {
						set_active(&url);
						format!(
							"online model in companion {}: requires download from {}",
							toml_path.display(),
							url
						)
					}
				OpenCommandResult::FolderScanned { found } => {
					let count = found.len();
					format!("scanned folder: found {} gguf model(s)", count)
				}
				OpenCommandResult::Normal { path } => {
					let s = path.to_string_lossy();
					set_active(&s);
					format!("set {} as active model", s)
				}
				OpenCommandResult::Error(err) => err,
				}
			}
		}
		_ => format!("[model-action] {} {}", command, args),
	}
}

#[derive(Debug, Clone, PartialEq)]
pub struct SelectableItem {
	pub section_header: Option<String>,
	pub display_label: String,
	pub endpoint: String,
	pub provider_name: String,
	pub model_name: String,
}

/// Label for a local file entry in the provider selector.
///
/// * No `_models/` folder prefix — every entry from the models dir used to be
///   prefixed with it, which is noise.
/// * No duplicated name: when the file already carries the model name (the
///   default companion, `<model>.gguf.toml`, or the GGUF itself), show just the
///   file name; only append `— model: <model>` when the names genuinely differ
///   (e.g. a hand-named `2.toml` pointing at a big GGUF).
pub(crate) fn local_file_label(file_name: &str, model_name: &str) -> String {
	// Tolerate legacy labels that baked the folder into the name.
	let clean = file_name.strip_prefix("_models/").unwrap_or(file_name);
	let stem = clean.strip_suffix(".toml").unwrap_or(clean);
	if clean == model_name || stem == model_name {
		clean.to_string()
	} else {
		format!("{} — model: {}", clean, model_name)
	}
}

fn can_connect_tcp(port: u16) -> bool {
	std::net::TcpStream::connect_timeout(
		&std::net::SocketAddr::new(
			std::net::IpAddr::V4(std::net::Ipv4Addr::new(127, 0, 0, 1)),
			port,
		),
		std::time::Duration::from_millis(200),
	)
	.is_ok()
}

fn probe_local_server(port: u16, default_model: &str, url_path: &str) -> Option<String> {
	if !can_connect_tcp(port) {
		return None;
	}
	let url = format!("http://127.0.0.1:{}{}", port, url_path);
	if let Ok(resp) = reqwest::blocking::Client::builder()
		.timeout(std::time::Duration::from_millis(400))
		.build()
		.and_then(|c| c.get(&url).send())
	{
		if let Ok(val) = resp.json::<serde_json::Value>() {
			if port == 11434 {
				if let Some(name) = val["models"][0]["name"].as_str() {
					return Some(name.to_string());
				}
			} else if let Some(id) = val["data"][0]["id"].as_str() {
				return Some(id.to_string());
			}
		}
	}
	Some(default_model.to_string())
}

use std::sync::{Mutex, OnceLock};

static ONLINE_MODELS_CACHE: OnceLock<Mutex<Option<Vec<String>>>> = OnceLock::new();

pub fn get_online_free_models() -> Vec<String> {
	let cache_mutex = ONLINE_MODELS_CACHE.get_or_init(|| Mutex::new(None));
	if let Ok(guard) = cache_mutex.lock() {
		if let Some(ref cached) = *guard {
			return cached.clone();
		}
	}

	let mut models = Vec::new();
	if let Ok(client) = reqwest::blocking::Client::builder()
		.timeout(std::time::Duration::from_secs(9))
		.build()
	{
		if let Ok(resp) = client
			.get("https://api.kilo.ai/api/gateway/models")
			.header("HTTP-Referer", "https://kilo.ai/")
			.header("X-Title", "Kilo Code")
			.send()
		{
			if let Ok(val) = resp.json::<serde_json::Value>() {
				if let Some(arr) = val["data"].as_array() {
					for item in arr {
						if item["isFree"].as_bool() == Some(true) {
							if let Some(id) = item["id"].as_str() {
								models.push(id.to_string());
							}
						}
					}
				}
			}
		}
	}

	if !models.is_empty() {
		if let Ok(mut guard) = cache_mutex.lock() {
			*guard = Some(models.clone());
		}
	}
	models
}

pub fn discover_selectable_providers(include_online: bool) -> Vec<SelectableItem> {
	let mut local_files: Vec<(String, String, String, String)> = Vec::new();

	// 1) local FFI (.gguf / companion .toml) - only include files that actually exist on disk!
	// API-only uses this same selector, but leaves this section empty.
	#[cfg(not(feature = "api-only"))]
	for dir in ["_models", "."] {
		if let Ok(entries) = std::fs::read_dir(dir) {
			let mut sorted_entries: Vec<_> = entries.flatten().collect();
			sorted_entries.sort_by_key(|e| e.path());
			for entry in sorted_entries {
				let path = entry.path();
				if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
					if is_gguf_path(&path) && path.exists() {
						local_files.push((
							local_file_label(name, name),
							path.to_string_lossy().to_string(),
							"ffi".to_string(),
							name.to_string(),
						));
					} else if is_toml_path(&path)
						&& name != "Cargo.toml"
						&& name != "gpui_editor_settings.toml"
					{
						if let Some(CompanionModelTarget::LocalFile(m_path)) =
							resolve_companion_target(&path)
						{
							let m_name = m_path
								.file_name()
								.map(|n| n.to_string_lossy().to_string())
								.unwrap_or_else(|| name.to_string());
							local_files.push((
								local_file_label(name, &m_name),
								m_path.to_string_lossy().to_string(),
								"ffi".to_string(),
								m_name,
							));
						}
					}
				}
			}
		}
	}

	// 2) offline local servers
	let mut local_servers = Vec::new();
	if let Ok(mock_model) = std::env::var("MOCK_LMSTUDIO_MODEL") {
		local_servers.push((
			"LMSTUDIO (http://127.0.0.1:1234)".to_string(),
			mock_model.clone(),
			"http://127.0.0.1:1234".to_string(),
			"lmstudio".to_string(),
			mock_model,
		));
	} else {
		if let Some(m) = probe_local_server(1232, "local", "/v1/models") {
			local_servers.push((
				"GPUI_TEXT_EDITOR SERVER (http://127.0.0.1:1232)".to_string(),
				m.clone(),
				"http://127.0.0.1:1232".to_string(),
				"rust_server".to_string(),
				"local".to_string(),
			));
		}
		if let Some(m) = probe_local_server(1234, "qwen3.5-0.8b", "/v1/models") {
			local_servers.push((
				"LMSTUDIO (http://127.0.0.1:1234)".to_string(),
				m.clone(),
				"http://127.0.0.1:1234".to_string(),
				"lmstudio".to_string(),
				m,
			));
		}
		if let Some(m) = probe_local_server(11434, "ollama-local", "/api/tags") {
			local_servers.push((
				"OLLAMA (http://127.0.0.1:11434)".to_string(),
				m.clone(),
				"http://127.0.0.1:11434".to_string(),
				"ollama".to_string(),
				m,
			));
		}
		if let Some(m) = probe_local_server(8080, "llama.cpp", "/v1/models") {
			local_servers.push((
				"LLAMACPP (http://127.0.0.1:8080)".to_string(),
				m.clone(),
				"http://127.0.0.1:8080".to_string(),
				"llamacpp".to_string(),
				m,
			));
		}
	}

	// 3) online models
	let online_models = if include_online {
		get_online_free_models()
	} else {
		Vec::new()
	};

	let mut items = Vec::new();

	// Item [*]: Suggested / active model
	let (sug_label, sug_ep, sug_pn, sug_mn) = if let Some((header, m, ep, pn, _mn)) =
		local_servers.first()
	{
		(
			format!("{} — model: {}", header, m),
			ep.clone(),
			pn.clone(),
			m.clone(),
		)
	} else if let Some((label, ep, pn, mn)) = local_files.first() {
		(label.clone(), ep.clone(), pn.clone(), mn.clone())
	} else if let Some(first_online) = online_models.first() {
		(
			format!("online — {} (Kilo Gateway)", first_online),
			"https://api.kilo.ai/api/gateway".to_string(),
			"online".to_string(),
			first_online.clone(),
		)
	} else {
		(
			"LMSTUDIO (http://127.0.0.1:1234) — (no model loaded)".to_string(),
			"http://127.0.0.1:1234".to_string(),
			"lmstudio".to_string(),
			"default".to_string(),
		)
	};

	items.push(SelectableItem {
		section_header: None,
		display_label: sug_label,
		endpoint: sug_ep,
		provider_name: sug_pn,
		model_name: sug_mn,
	});

	// Item [1]: + add custom model path or endpoint...
	items.push(SelectableItem {
		section_header: None,
		display_label: "+ add custom model path or endpoint...".to_string(),
		endpoint: "".to_string(),
		provider_name: "custom".to_string(),
		model_name: "custom".to_string(),
	});

	// Section "local" (only if local_files is not empty)
	if !local_files.is_empty() {
		for (idx, (label, ep, pn, mn)) in local_files.into_iter().enumerate() {
			items.push(SelectableItem {
				section_header: if idx == 0 {
					Some("local".to_string())
				} else {
					None
				},
				display_label: label,
				endpoint: ep,
				provider_name: pn,
				model_name: mn,
			});
		}
	}

	// Sections for local servers
	for (header, model, ep, pn, mn) in local_servers {
		items.push(SelectableItem {
			section_header: Some(header),
			display_label: model,
			endpoint: ep,
			provider_name: pn,
			model_name: mn,
		});
	}

	// Section "online" (only if online_models is not empty)
	if !online_models.is_empty() {
		for (idx, model) in online_models.into_iter().enumerate() {
			items.push(SelectableItem {
				section_header: if idx == 0 {
					Some("online".to_string())
				} else {
					None
				},
				display_label: model.clone(),
				endpoint: "https://api.kilo.ai/api/gateway".to_string(),
				provider_name: "online".to_string(),
				model_name: model,
			});
		}
	}

	items
}

pub fn print_provider_selector(items: &[SelectableItem]) {
	println!("\n[?] Choose provider:");
	let mut last_header = String::new();
	for (i, item) in items.iter().enumerate() {
		if let Some(ref header) = item.section_header {
			if header != &last_header {
				println!("  ------ {} ------", header);
				last_header = header.clone();
			}
		}
		let marker = if i == 0 {
			"[*]".to_string()
		} else {
			format!("[{}]", i)
		};
		println!("  {} {}", marker, item.display_label);
	}
}

pub fn build_models_menu() -> Node {
	action("select_provider_interactive", "")
}


#[derive(Debug, Clone, Default)]
struct CompletionStats {
	prompt_tokens: usize,
	completion_tokens: usize,
	decode_ms: f64,
	tok_s: f64,
	extra_stats: Option<String>,
}

fn provider_label(base_url: &str) -> String {
	let lower = base_url.to_ascii_lowercase();
	if lower.contains("kilo.ai") {
		"kilo_gateway".to_string()
	} else if lower.contains("127.0.0.1:1232") || lower.contains("localhost:1232") {
		"gpui_text_editor_server".to_string()
	} else if lower.contains("11434") {
		"ollama".to_string()
	} else if lower.contains("1234") {
		"lmstudio".to_string()
	} else if lower.contains("8080") {
		"llamacpp_server".to_string()
	} else if lower.starts_with("http") {
		"http_api".to_string()
	} else {
		"unknown".to_string()
	}
}

fn json_usize(v: &serde_json::Value, ptrs: &[&str]) -> usize {
	for ptr in ptrs {
		if let Some(x) = v.pointer(ptr) {
			if let Some(n) = x.as_u64() {
				return n as usize;
			}
			if let Some(n) = x.as_f64() {
				if n.is_finite() && n > 0.0 {
					return n.round() as usize;
				}
			}
		}
	}
	0
}

fn json_f64(v: &serde_json::Value, ptrs: &[&str]) -> f64 {
	for ptr in ptrs {
		if let Some(x) = v.pointer(ptr) {
			if let Some(n) = x.as_f64() {
				if n.is_finite() && n > 0.0 {
					return n;
				}
			}
			if let Some(n) = x.as_u64() {
				if n > 0 {
					return n as f64;
				}
			}
		}
	}
	0.0
}

fn parse_speed_number_before(text: &str, markers: &[&str]) -> f64 {
	let lower = text.to_ascii_lowercase();
	for marker in markers {
		let mut search_from = 0usize;
		while let Some(pos_rel) = lower[search_from..].find(marker) {
			let pos = search_from + pos_rel;
			let before = &lower[..pos];
			let mut token = String::new();
			for ch in before.chars().rev() {
				if ch.is_ascii_digit() || ch == '.' {
					token.insert(0, ch);
				} else if token.is_empty() && ch.is_ascii_whitespace() {
					continue;
				} else if !token.is_empty() {
					break;
				} else {
					break;
				}
			}
			if let Ok(n) = token.parse::<f64>() {
				if n.is_finite() && n > 0.0 {
					return n;
				}
			}
			search_from = pos + marker.len();
		}
	}
	0.0
}

fn completion_stats_from_response(
	val: &serde_json::Value,
	assistant_text: &str,
	elapsed_ms: f64,
) -> CompletionStats {
	let prompt_tokens = json_usize(val, &["/usage/prompt_tokens", "/usage/input_tokens", "/timings/prompt_n", "/prompt_eval_count"]);
	let completion_tokens = json_usize(val, &["/usage/completion_tokens", "/usage/output_tokens", "/timings/predicted_n", "/eval_count", "/tokens_predicted"]);

	let mut decode_ms = json_f64(val, &["/timings/predicted_ms", "/eval_duration_ms", "/decode_ms"]);
	let eval_duration_ns = json_f64(val, &["/eval_duration"]);
	if decode_ms <= 0.0 && eval_duration_ns > 1_000_000.0 {
		decode_ms = eval_duration_ns / 1_000_000.0;
	}
	if decode_ms <= 0.0 {
		decode_ms = elapsed_ms;
	}

	let mut tok_s = json_f64(val, &["/timings/predicted_per_second", "/tokens_per_second", "/tok_s"]);
	if tok_s <= 0.0 {
		tok_s = parse_speed_number_before(assistant_text, &["tokens/s", "token/s", "tokens/sec", "token/sec", "tok/s", "tok/sec", "t/s"]);
	}
	if tok_s <= 0.0 && completion_tokens > 0 && decode_ms > 0.0 {
		tok_s = completion_tokens as f64 / (decode_ms / 1000.0);
	}

	let parsed_symbols_s = parse_speed_number_before(assistant_text, &["symbols/s", "symbol/s", "symbols/sec", "symbol/sec", "chars/s", "char/s", "chars/sec", "char/sec", "characters/s", "characters/sec"]);
	let mut extra = serde_json::Map::new();
	extra.insert("measured_elapsed_ms".to_string(), serde_json::json!(elapsed_ms));
	extra.insert("decode_ms_used".to_string(), serde_json::json!(decode_ms));
	if let Some(u) = val.get("usage") {
		extra.insert("usage".to_string(), u.clone());
	}
	if let Some(t) = val.get("timings") {
		extra.insert("timings".to_string(), t.clone());
	}
	if parsed_symbols_s > 0.0 {
		extra.insert("parsed_symbols_s".to_string(), serde_json::json!(parsed_symbols_s));
	}
	if tok_s > 0.0 && completion_tokens == 0 {
		extra.insert("parsed_or_provider_tok_s".to_string(), serde_json::json!(tok_s));
	}

	CompletionStats {
		prompt_tokens,
		completion_tokens,
		decode_ms,
		tok_s,
		extra_stats: if extra.is_empty() { None } else { Some(serde_json::Value::Object(extra).to_string()) },
	}
}

fn record_completion_speed(
	provider: &str,
	model: &str,
	prompt_chars: usize,
	assistant_text: &str,
	stats: CompletionStats,
) {
	let symbols = assistant_text.chars().count();
	let secs = if stats.decode_ms > 0.0 { stats.decode_ms / 1000.0 } else { 0.0 };
	let symbols_s = if secs > 0.0 { symbols as f64 / secs } else { 0.0 };
	let chars_per_tok = if stats.completion_tokens > 0 {
		symbols as f64 / stats.completion_tokens as f64
	} else {
		0.0
	};
	let row = crate::common::llama_wrapper::SpeedHistoryRow {
		ts: crate::common::llama_wrapper::now_secs(),
		model: model.to_string(),
		quant: "api".to_string(),
		provider: provider.to_string(),
		gpu_layers: 0,
		ctx: 0,
		peak_ctx: (stats.prompt_tokens + stats.completion_tokens) as u32,
		kv_cache_type: None,
		flash_attn: false,
		reasoning: false,
		prefill_tokens: stats.prompt_tokens,
		gen_tokens: stats.completion_tokens,
		t_decode_ms: stats.decode_ms,
		tok_s: stats.tok_s,
		symbols_s,
		chars_s: symbols_s,
		chars_per_tok,
		prompt_chars,
		prompt_tokens: stats.prompt_tokens,
		extra_stats: stats.extra_stats,
	};
	if let Err(e) = crate::common::llama_wrapper::append_speed_row(row) {
		eprintln!("[speed] failed to write history: {e}");
	}
}

pub fn send_http_chat_completion(
	base_url: &str,
	model: &str,
	user_msg: &str,
) -> Result<String, String> {
	if let Ok(mock) = std::env::var("MOCK_CHAT_REPLY") {
		return Ok(mock);
	}

	let base = base_url.trim_end_matches('/');
	let url = if base.ends_with("/v1") {
		format!("{}/chat/completions", base)
	} else {
		format!("{}/v1/chat/completions", base)
	};

	let payload = serde_json::json!({
		"model": model,
		"messages": [
			{
				"role": "user",
				"content": user_msg
			}
		],
		"temperature": 0.7
	});

	let client = reqwest::blocking::Client::builder()
		.timeout(std::time::Duration::from_secs(30))
		.build()
		.map_err(|e| format!("Client builder error: {}", e))?;

	let mut req = client
		.post(&url)
		.header("Content-Type", "application/json")
		.json(&payload);

	if base_url.contains("kilo.ai") {
		let api_key = std::env::var("KILO_API_KEY").unwrap_or_else(|_| "anonymous".to_string());
		req = req
			.header("Authorization", format!("Bearer {}", api_key))
			.header("HTTP-Referer", "https://kilo.ai/")
			.header("X-Title", "Kilo Code");
	}

	let started = std::time::Instant::now();
	let resp = req
		.send()
		.map_err(|e| format!("HTTP request failed to {}: {}", url, e))?;
	let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;

	let status = resp.status();
	let text = resp
		.text()
		.map_err(|e| format!("Failed to read response body: {}", e))?;

	if !status.is_success() {
		return Err(format!("Server returned HTTP {}: {}", status, text));
	}

	let val: serde_json::Value =
		serde_json::from_str(&text).map_err(|e| format!("Invalid JSON response: {}", e))?;

	if let Some(content) = val["choices"][0]["message"]["content"].as_str() {
		let reply = content.trim().to_string();
		let stats = completion_stats_from_response(&val, &reply, elapsed_ms);
		record_completion_speed(&provider_label(base_url), model, user_msg.chars().count(), &reply, stats);
		return Ok(reply);
	}

	Err(format!("Could not extract choices[0].message.content from JSON: {}", text))
}

#[cfg(not(feature = "api-only"))]
pub fn send_ffi_chat_completion(
	gguf_path: &str,
	user_msg: &str,
) -> Result<String, String> {
	if let Ok(mock) = std::env::var("MOCK_CHAT_REPLY") {
		return Ok(mock);
	}

	let mut params = crate::common::llama_wrapper::LlamaParams::default();
	params.model_path = gguf_path.to_string();

	let session = crate::common::llama_wrapper::LlamaSession::new(&params)
		.map_err(|e| format!("Failed to load GGUF model from {}: {}", gguf_path, e))?;
	let mut gen = crate::common::agent::LlamaGenerator::new(&session)
		.map_err(|e| format!("Failed to start generator: {}", e))?;

	let mut chat = crate::common::llama_wrapper::Chat::new();
	chat = chat.user(user_msg);

	let mut out = String::new();
	let _ = crate::common::agent::Generator::generate(
		&mut gen,
		&chat,
		false,
		&mut |token| out.push_str(token),
		&crate::common::agent::AnswerConstraint::None,
	)
	.map_err(|e| format!("Generation failed: {}", e))?;

	if let Some(metrics) = crate::common::agent::Generator::take_metrics(&mut gen) {
		if metrics.gen_tokens > 0 && metrics.t_decode_ms > 0.0 {
			let symbols = out.chars().count();
			let secs = metrics.t_decode_ms / 1000.0;
			let symbols_s = symbols as f64 / secs;
			let tok_s = metrics.gen_tokens as f64 / secs;
			let row = crate::common::llama_wrapper::SpeedHistoryRow {
				ts: crate::common::llama_wrapper::now_secs(),
				model: std::path::Path::new(gguf_path)
					.file_stem()
					.and_then(|s| s.to_str())
					.unwrap_or("local")
					.to_string(),
				quant: crate::common::llama_wrapper::quant_from_path(gguf_path),
				provider: "llama_cpp_console".to_string(),
				gpu_layers: metrics.gpu_layers,
				ctx: metrics.ctx,
				peak_ctx: (metrics.n_tokens + metrics.gen_tokens) as u32,
				kv_cache_type: None,
				flash_attn: false,
				reasoning: false,
				prefill_tokens: metrics.new_len,
				gen_tokens: metrics.gen_tokens,
				t_decode_ms: metrics.t_decode_ms,
				tok_s,
				symbols_s,
				chars_s: symbols_s,
				chars_per_tok: symbols as f64 / metrics.gen_tokens as f64,
				prompt_chars: metrics.prompt_chars,
				prompt_tokens: metrics.n_tokens,
				extra_stats: None,
			};
			if let Err(e) = crate::common::llama_wrapper::append_speed_row(row) {
				eprintln!("[speed] failed to write history: {e}");
			}
		}
	}

	Ok(out.trim().to_string())
}

/// Build the default interactive menu tree. This is the single place where the
/// menu hierarchy is authored.
pub fn build_default_tree() -> Node {
	MenuBuilder::new("type a number to select command:")
		.item(
			"open",
			ask("Path or file name to open or create:", move |path| {
				if path.is_empty() {
					return text("open: missing path");
				}
				let path = trim_path(path);
				if path.starts_with("http://") || path.starts_with("https://") {
					return download_url(&path);
				}
				let p = std::path::Path::new(&path);
				if is_gguf_path(p) || is_toml_path(p) {
					return action("open", &path);
				}
			if std::path::Path::new(&path).exists() {
				let (warn, reason) = should_warn_sig(&path);
				if warn {
					let kb = size_kb(&path);
					// Big / over-context file: confirm signatures-only vs full text.
					MenuBuilder::new(&format!(
						"this file is big ({}): {}. how to open it?",
						kb, reason
					))
					.item("include only signatures", action("open_sig", &path))
					.item("full text", action("open", &path))
					.build()
				} else {
					// Small file (and fits context): just open full text.
					action("open", &path)
				}
			} else {
					// Not on disk: create a new empty file with this name, open
					// it in the editor, and add it to the preview.
					MenuBuilder::new(&format!("'{}' not found — create a new file?", path))
						.item("create new file", action("new_file", &path))
						.item("cancel", text("cancelled"))
						.build()
				}
			}),
		)
		.item("close", action("close", ""))
		.item("save", action("save", ""))
		.say_item("ping", "pong (still on the menu)")
		.ask_item("search", "search query:", |q| {
			text(format!("searching for `{}`", q))
		})
		.item("generate", action("generate", ""))
		.item(
			"rand",
			MenuBuilder::new("what random?")
				.ask_item("float", "scale (max)?", |s| {
						let mx: f64 = s.trim().parse().unwrap_or(1.0);
						let frac = (std::time::SystemTime::now()
							.duration_since(std::time::UNIX_EPOCH)
							.map(|d| d.as_nanos())
							.unwrap_or(0)
							% 1_000_000_000) as f64
							/ 1_000_000_000.0;
						text(format!("{:.6}", frac * mx))
					})
					.item(
						"color",
						MenuBuilder::new("format?")
							.item("str", text("yellow"))
							.item("hex", text("#aabbcc"))
							.build(),
					)
					.build(),
			)
		.item("read functions", read_functions_ask())
		.item("model", build_models_menu())
		.item("speed status", action("speed_status", ""))
		.item("speed flush", action("speed_flush", ""))
		.item("speed discard", action("speed_discard", ""))
		.build()
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::io::Write;

	/// Write `content` to a unique temp file with the given extension and return
	/// its path. Kept under the OS temp dir so tests don't touch the repo.
	fn temp_source(ext: &str, content: &str) -> String {
		let dir = std::env::temp_dir();
		let nanos = std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.unwrap()
			.as_nanos();
		let path = dir.join(format!("menu_readfn_{}.{}", nanos, ext));
		let mut f = std::fs::File::create(&path).unwrap();
		f.write_all(content.as_bytes()).unwrap();
		path.to_string_lossy().into_owned()
	}

	#[test]
	fn read_functions_splits_path_and_name() {
		assert_eq!(
			split_path_and_fn("src/a.rs:foo"),
			Some(("src/a.rs".to_string(), "foo".to_string()))
		);
		// drive-letter colon must not be treated as the separator
		assert_eq!(
			split_path_and_fn(r"C:\src\a.rs:bar"),
			Some((r"C:\src\a.rs".to_string(), "bar".to_string()))
		);
		// URL scheme colon must not be treated as the separator
		assert_eq!(
			split_path_and_fn("https://x/y.rs:baz"),
			Some(("https://x/y.rs".to_string(), "baz".to_string()))
		);
		// no function name
		assert_eq!(split_path_and_fn("src/a.rs"), None);
	}

	#[test]
	fn extract_whole_rust_function_with_brace_in_string() {
		let src = "pub fn foo(a: i32) -> i32 {\n    let s = \"}\";\n    if a > 0 { a } else { -a }\n}\n";
		let body = extract_function_body(src, "rs", "foo").unwrap();
		assert!(body.starts_with("pub fn foo"));
		assert!(body.trim_end().ends_with('}'));
		// the `}` inside the string literal must not have ended the function
		assert!(body.contains("if a > 0 { a } else { -a }"), "body was: {body}");
	}

	#[test]
	fn extract_python_function_by_indentation() {
		let src = "def foo(a):\n    if a:\n        return a\n    return 0\n\ndef bar():\n    pass\n";
		let body = extract_function_body(src, "py", "foo").unwrap();
		assert_eq!(body, "def foo(a):\n    if a:\n        return a\n    return 0");
	}

	/// Feed a fresh multi-line "read functions" step line by line and return the
	/// last non-empty step text (the terminal result).
	fn drive_read_functions(lines: &[&str]) -> (String, bool) {
		let mut session = MenuSession::new(
			MenuBuilder::new("root")
				.item("read functions", read_functions_ask())
				.build(),
		);
		session.open();
		session.feed("1"); // enter the read-functions step
		assert!(session.wants_blank_lines(), "step should accept blank lines");
		let mut last = Step { text: String::new(), closed: false };
		for l in lines {
			last = session.feed(l);
		}
		(last.text, last.closed)
	}

	#[test]
	fn read_functions_accumulates_until_blank_line() {
		let p1 = temp_source("rs", "fn alpha() {\n    let x = 1;\n}\n");
		let p2 = temp_source("rs", "fn beta(y: i32) -> i32 {\n    y * 2\n}\n");

		let (result, closed) = drive_read_functions(&[
			&format!("{}:alpha", p1),
			&format!("{}:beta", p2),
			"", // blank line terminates
		]);
		assert!(closed, "blank line must close the menu");
		assert!(result.contains("fn alpha()"), "alpha body present: {result}");
		assert!(result.contains("fn beta(y: i32)"), "beta body present: {result}");
		assert!(!result.contains("invalid entry"), "no invalid note expected: {result}");
	}

	#[test]
	fn read_functions_terminates_on_invalid_name_and_reports() {
		let p1 = temp_source("rs", "fn alpha() {\n    let x = 1;\n}\n");

		let (result, closed) = drive_read_functions(&[
			&format!("{}:alpha", p1),
			&format!("{}:does_not_exist", p1), // invalid -> terminate
		]);
		assert!(closed, "invalid name must close the menu");
		assert!(result.contains("fn alpha()"), "valid function still returned: {result}");
		assert!(
			result.contains("invalid entry ended the list"),
			"invalid name reported: {result}"
		);
		assert!(result.contains("does_not_exist"), "names the invalid entry: {result}");
	}

	#[test]
	fn read_functions_blank_first_line_reports_nothing() {
		let (result, closed) = drive_read_functions(&[""]);
		assert!(closed);
		assert!(
			result.contains("no valid functions"),
			"empty list message: {result}"
		);
	}

	/// Mirrors the pasted-list example: two `path:function` lines fed together
	/// (as the live editor does after a multi-line paste), then a blank line to
	/// finish. Both whole functions must be returned, in order.
	#[test]
	fn read_functions_pasted_multi_line_list() {
		let p = temp_source(
			"rs",
			"fn run() {\n    let a = 1;\n}\n\nfn handle_step() {\n    let b = 2;\n}\n",
		);
		let (result, closed) = drive_read_functions(&[
			&format!("{}:run", p),
			&format!("{}:handle_step", p),
			"", // blank line ends the list
		]);
		assert!(closed, "list must close after blank terminator");
		let i_run = result.find("fn run()").unwrap();
		let i_handle = result.find("fn handle_step()").unwrap();
		assert!(i_run < i_handle, "run before handle_step: {result}");
		assert!(result.contains("let a = 1;"), "run body: {result}");
		assert!(result.contains("let b = 2;"), "handle_step body: {result}");
		assert!(!result.contains("invalid entry"), "no invalid note: {result}");
	}

	#[cfg(not(feature = "api-only"))]
	#[test]
	fn test_handle_open_command_gguf_and_toml() {
		let dir = std::env::temp_dir();
		let nanos = std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.unwrap()
			.as_nanos();
		let gguf_path = dir.join(format!("test_model_{}.gguf", nanos));
		let toml_path = dir.join(format!("test_model_{}.toml", nanos));

		std::fs::write(&gguf_path, "fake gguf content").unwrap();

		let mut active = None;
		let res = handle_open_command(
			gguf_path.to_str().unwrap(),
			|p| active = Some(p.to_path_buf()),
			|_| "normal".to_string(),
		);

		assert_eq!(res, format!("set {} as active model", gguf_path.display()));
		assert_eq!(active, Some(gguf_path.clone()));
		assert!(toml_path.exists(), "1.toml must be created");

		let content = std::fs::read_to_string(&toml_path).unwrap();
		assert!(
			content.contains("model_path = "),
			"1.toml must contain model_path: {content}"
		);

		// Now test opening 1.toml
		let mut active2 = None;
		let res2 = handle_open_command(
			toml_path.to_str().unwrap(),
			|p| active2 = Some(p.to_path_buf()),
			|_| "normal".to_string(),
		);

		assert_eq!(res2, format!("set {} as active model", gguf_path.display()));
		assert_eq!(active2, Some(gguf_path.clone()));
	}

	#[test]
	fn test_handle_open_command_strips_quotes() {
		let dir = std::env::temp_dir();
		let nanos = std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.unwrap()
			.as_nanos();
		let gguf_path = dir.join(format!("quote_test_{}.gguf", nanos));
		std::fs::write(&gguf_path, "fake gguf content").unwrap();

		let quoted = format!("\"{}\"", gguf_path.display());
		let mut active = None;
		let res = handle_open_command(
			&quoted,
			|p| active = Some(p.to_path_buf()),
			|_| "normal".to_string(),
		);

		assert_eq!(res, format!("set {} as active model", gguf_path.display()));
		assert_eq!(active, Some(gguf_path.clone()));
	}

	#[cfg(not(feature = "api-only"))]
	#[test]
	fn test_resolve_open_command_scans_folder() {
		let base = std::env::temp_dir().join(format!("gguf_folder_scan_{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
		let sub1 = base.join("sub1");
		let sub2 = base.join("sub2");
		let _ = std::fs::create_dir_all(&sub1);
		let _ = std::fs::create_dir_all(&sub2);

		let gguf1 = sub1.join("a.gguf");
		let gguf2 = sub2.join("b.GGUF");
		std::fs::write(&gguf1, "fake gguf content").unwrap();
		std::fs::write(&gguf2, "fake gguf content").unwrap();

		let res = resolve_open_command(base.to_str().unwrap());

		match res {
			crate::common::menu::OpenCommandResult::FolderScanned { found } => {
				assert_eq!(found.len(), 2);
				assert!(found.contains(&gguf1));
				assert!(found.contains(&gguf2));
			}
			other => panic!("expected FolderScanned, got {:?}", other),
		}

		let toml1 = std::path::PathBuf::from("_models").join("a.toml");
		let toml2 = std::path::PathBuf::from("_models").join("b.toml");
		assert!(toml1.exists());
		assert!(toml2.exists());

		let content1 = std::fs::read_to_string(&toml1).unwrap();
		assert!(content1.contains("model_path = "));
		let content2 = std::fs::read_to_string(&toml2).unwrap();
		assert!(content2.contains("model_path = "));
	}

	#[test]
	fn local_file_label_hides_redundant_folder_and_name() {
		// Default companion TOML carries the model name -> show it once, no
		// `_models/` prefix, no `— model:` duplication.
		assert_eq!(
			local_file_label("Qwen3.5-0.8B-Q4_K_M.gguf.toml", "Qwen3.5-0.8B-Q4_K_M.gguf"),
			"Qwen3.5-0.8B-Q4_K_M.gguf.toml"
		);
		// Raw GGUF: name == model -> just the file name.
		assert_eq!(
			local_file_label("Qwen3.5-0.8B-Q4_K_M.gguf", "Qwen3.5-0.8B-Q4_K_M.gguf"),
			"Qwen3.5-0.8B-Q4_K_M.gguf"
		);
		// Hand-named companion: names differ -> keep the `— model:` suffix.
		assert_eq!(
			local_file_label("2.toml", "Qwen3.5-0.8B-Q4_K_M.gguf"),
			"2.toml — model: Qwen3.5-0.8B-Q4_K_M.gguf"
		);
		// Legacy prefix is stripped even when the names differ.
		assert_eq!(
			local_file_label("_models/2.toml", "tiny.gguf"),
			"2.toml — model: tiny.gguf"
		);
	}

	#[test]
	fn test_model_sources_3_sources_and_menu() {
		let list_str = format_model_sources_list();
		assert!(
			list_str.contains("1. _models folder"),
			"must list _models folder"
		);
		assert!(
			list_str.contains("2. Discovered local API servers"),
			"must list local API servers"
		);
		assert!(
			list_str.contains("3. Remote Gateway"),
			"must list remote gateway"
		);

		let mut active = String::new();
		let res = handle_model_action("select_model", "lmstudio", |m| active = m.to_string());
		assert!(res.contains("LM Studio"));
		assert_eq!(active, "http://127.0.0.1:1234");
	}

	#[test]
	fn test_handle_open_command_online_toml_companion() {
		let dir = std::env::temp_dir();
		let nanos = std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.unwrap()
			.as_nanos();
		let toml_path = dir.join(format!("test_online_{}.toml", nanos));
		std::fs::write(&toml_path, "model_path = \"https://huggingface.co/test/model.gguf\"\n").unwrap();

		let mut active = None;
		let res = handle_open_command(
			toml_path.to_str().unwrap(),
			|p| active = Some(p.to_path_buf()),
			|_| "normal".to_string(),
		);

		assert!(res.contains("requires download from https://huggingface.co/test/model.gguf"), "result message: {res}");
		assert_eq!(active, Some(std::path::PathBuf::from("https://huggingface.co/test/model.gguf")));
	}
}

