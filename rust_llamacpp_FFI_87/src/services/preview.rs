use crate::common::llama_wrapper::{Chat, LlamaParams, Message, Role};
use crate::types::PreviewDoc;
use regex::Regex;

pub fn lang_for_ext(ext: &str) -> &'static str {
	match ext {
		"rs" => "rust",
		"py" => "python",
		"js" | "jsx" => "javascript",
		"ts" | "tsx" => "typescript",
		"html" | "htm" => "html",
		"css" => "css",
		"json" => "json",
		"toml" => "toml",
		"md" => "markdown",
		"sh" | "bash" => "bash",
		"c" => "c",
		"cpp" | "h" | "hpp" => "cpp",
		"cs" => "csharp",
		"go" => "go",
		_ => "",
	}
}

/// Map a filename role segment to a chat `Role` (case-insensitive).
pub fn role_from_str(s: &str) -> Option<Role> {
	match s.to_ascii_lowercase().as_str() {
		"system" | "sys" => Some(Role::System),
		"user" => Some(Role::User),
		"assistant" => Some(Role::Assistant),
		"tool" => Some(Role::Tool),
		_ => None,
	}
}

/// Parse the `<name>.<role>.<ext>` filename convention into a display label and optional `Role`.
pub fn parse_filename_role(file_name: &str) -> (String, Option<Role>) {
	let parts: Vec<&str> = file_name.split('.').collect();
	if parts.len() >= 3 {
		if let Some(role) = role_from_str(parts[parts.len() - 2]) {
			let ext = parts.last().unwrap();
			let name = &parts[..parts.len() - 2];
			let display = if name.is_empty() {
				format!(".{}", ext)
			} else {
				format!("{}.{}", name.join("."), ext)
			};
			return (display, Some(role));
		}
	}
	(file_name.to_string(), None)
}

/// Group the document's blocks into chat-message turns that `doc_to_chat` sends.
pub fn group_chat_blocks(
	doc: &PreviewDoc,
	merge_sequential: bool,
) -> Vec<(Role, Vec<gpui::EntityId>, String)> {
	use std::collections::HashMap;

	let mut groups: Vec<(Role, Vec<gpui::EntityId>, String)> = Vec::new();
	// Map a turn id to the group index it belongs to, so all blocks of one turn
	let mut turn_to_group: HashMap<usize, usize> = HashMap::new();

	for b in &doc.blocks {
		let role = b.role.unwrap_or(Role::User);
		let block_content = match b.section_kind {
			crate::types::SectionKind::Loose | crate::types::SectionKind::Raw => b.content.clone(),
			crate::types::SectionKind::Code => {
				let mut c = String::new();
				if !b.rel_path.is_empty() {
					c.push_str(&b.rel_path);
					c.push('\n');
				}
				c.push_str("```");
				c.push_str(&b.lang);
				c.push('\n');
				c.push_str(&b.content);
				if !b.content.ends_with('\n') {
					c.push('\n');
				}
				c.push_str("```\n");
				c
			}
		};

		// Resolve the group this block joins: a shared turn id always wins; blocks
		// without a turn id merge with the previous same-role group when `merge_sequential`
		// is on.
		let group_idx = match b.turn {
			Some(t) => {
				if let Some(&i) = turn_to_group.get(&t) {
					i
				} else {
					let i = groups.len();
					turn_to_group.insert(t, i);
					groups.push((role, vec![], String::new()));
					i
				}
			}
			None => {
				if merge_sequential {
					if let Some((r, _, _)) = groups.last() {
						if *r == role {
							groups.len() - 1
						} else {
							groups.push((role, vec![], String::new()));
							groups.len() - 1
						}
					} else {
						groups.push((role, vec![], String::new()));
						groups.len() - 1
					}
				} else {
					groups.push((role, vec![], String::new()));
					groups.len() - 1
				}
			}
		};

		let g = &mut groups[group_idx];
		if !g.2.is_empty() {
			g.2.push('\n');
		}
		g.2.push_str(&block_content);
		g.1.push(b.id);
	}

	// With `merge_sequential`, consecutive same-role groups collapse into one message.
	if merge_sequential {
		let mut merged: Vec<(Role, Vec<gpui::EntityId>, String)> = Vec::new();
		for g in groups {
			if let Some(last) = merged.last_mut() {
				if last.0 == g.0 {
					if !last.2.is_empty() {
						last.2.push('\n');
					}
					last.2.push_str(&g.2);
					last.1.extend(g.1);
					continue;
				}
			}
			merged.push(g);
		}
		groups = merged;
	}

	// Drop empty groups (mirrors `doc_to_chat`'s flush).
	groups.retain(|(_, _, content)| !content.trim().is_empty());
	groups
}

/// Render the document as a chat: system prompt + ascii tree, then each block
/// under its assigned role (default `User`). `Code` blocks are wrapped with their
/// `rel_path` + fence; `Loose` blocks are sent as-is.
pub fn doc_to_chat(doc: &PreviewDoc, params: &LlamaParams, merge_sequential: bool) -> Chat {
	let mut chat = Chat::new();

	let mut system = String::new();
	if let Some(p) = &params.system_prompt {
		system.push_str(p);
	}
	if let Some(tree) = &doc.ascii_tree {
		if !system.is_empty() {
			system.push_str("\n\n");
		}
		system.push_str("File structure:\n");
		system.push_str(tree);
	}
	if !system.trim().is_empty() {
		chat = chat.system(system);
	}

	// By default (merge_sequential == false) every block becomes its own chat
	// message; when on, consecutive same-role blocks are grouped.
	for (role, _ids, content) in group_chat_blocks(doc, merge_sequential) {
		chat = chat.push(Message {
			role,
			content,
			name: None,
			tool_call_id: None,
			tool_calls: None,
		});
	}

	chat
}

/// A section of the preview source markdown. Text / Blocks / ChatML previews
/// derive from this canonical representation, so content is byte-for-byte identical.
#[allow(dead_code)]
pub struct PreviewSection {
	pub caption: Option<String>,
	pub content: String,
	pub is_code: bool,
}

impl PreviewSection {
	#[allow(dead_code)]
	pub fn kind(&self) -> crate::types::SectionKind {
		if self.is_code {
			crate::types::SectionKind::Code
		} else {
			crate::types::SectionKind::Loose
		}
	}
}

/// Split markdown source into top-level sections (fenced code blocks and
/// loose text). Code block content is captured verbatim (including inner fences).
#[cfg(test)]
pub fn parse_sections(text: &str) -> Vec<PreviewSection> {
	let lines: Vec<&str> = text.lines().collect();
	let n = lines.len();
	let mut sections = Vec::new();
	let mut loose: Vec<String> = Vec::new();
	let mut i = 0;
	while i < n {
		if let Some(info) = fence_info(lines[i]) {
		let caption = if let Some(name) = &info {
			Some(name.clone())
		} else if i > 0 && !lines[i - 1].trim().is_empty() {
				let cap = lines[i - 1].to_string();
				// Consume that line from the loose buffer so it isn't duplicated.
				if loose.last().map(|l| l.as_str()) == Some(lines[i - 1]) {
					loose.pop();
				}
				Some(cap)
			} else {
				None
			};
			// Scan for the matching closing fence.
			let mut j = i + 1;
			while j < n {
				if let Some(ci) = fence_info(lines[j]) {
					if ci.is_none() {
						let content = lines[i + 1..j].join("\n");
						flush_loose(&mut loose, &mut sections);
					sections.push(PreviewSection {
						caption: caption.clone(),
						content,
						is_code: true,
					});
						i = j + 1;
						break;
					}
				}
				j += 1;
			}
			if j >= n {
				let content = lines[i + 1..n].join("\n");
				flush_loose(&mut loose, &mut sections);
				sections.push(PreviewSection {
					caption: caption.clone(),
					content,
					is_code: true,
				});
				i = n;
			}
		} else {
			loose.push(lines[i].to_string());
			i += 1;
		}
	}
	flush_loose(&mut loose, &mut sections);
	sections
}

#[allow(dead_code)]
fn flush_loose(loose: &mut Vec<String>, sections: &mut Vec<PreviewSection>) {
	if !loose.is_empty() && loose.iter().any(|l| !l.trim().is_empty()) {
		sections.push(PreviewSection {
			caption: None,
			content: loose.join("\n"),
			is_code: false,
		});
	}
	loose.clear();
}

/// Classify a line: `None` if it is not a fence; `Some(None)` if it is a bare
/// ` ``` ` (opening with no info, or a closing fence); `Some(Some(info))` if it
/// is an opening fence carrying an info-string (` ```name `).
#[allow(dead_code)]
fn fence_info(line: &str) -> Option<Option<String>> {
	let t = line.trim();
	if t.is_empty() {
		return None;
	}
	let bt = t.bytes().take_while(|&b| b == b'`').count();
	if bt < 3 {
		return None;
	}
	let rest = t[bt..].trim();
	if rest.is_empty() {
		Some(None)
	} else {
		Some(Some(rest.to_string()))
	}
}

/// Quick length computation of the combined text without allocating the full
/// string. Mirrors `doc_to_combined_text`'s layout so callers can drive UI
/// (e.g. a Copy button's enabled state) without building the whole preview.
#[allow(dead_code)]
pub fn compute_combined_text_len(doc: &PreviewDoc) -> usize {
	let mut len = 0usize;
	if let Some(tree) = &doc.ascii_tree {
		len += tree.len() + 1;
	}
	for b in &doc.blocks {
		len += b.rel_path.len() + 1; // rel_path + newline
		len += 3 + b.lang.len() + 1; // ``` + lang + newline
		len += b.content.len();
		if !b.content.ends_with('\n') {
			len += 1;
		}
		len += 4; // ```\n
	}
	len
}

// =============================================================================
// Reverse parsing — parse preview text back into blocks
// =============================================================================

/// Parse combined-text or ChatML preview into `(rel_path, content)` pairs.
///
/// Legacy/test-only: live preview → files sync uses `role_markdown_to_doc`.
/// Recognizes Format A (name-line + fence) and Format B (fence with path info-string).
/// Fence state machine: bare ``` opens a block when outside, closes when inside.
#[cfg(test)]
pub fn parse_preview_text(text: &str) -> Vec<(String, String)> {
	let mut results: Vec<(String, String)> = Vec::new();
	let mut current_path: Option<String> = None;
	let mut prev_non_empty: Option<String> = None;

	let fence_re = Regex::new(r"^```(.*)$").unwrap();

	for line in text.lines() {
		let line = line.trim_end();

		// Skip ChatML markers.
		if line.starts_with("<|im_start|>") || line == "<|im_end|>" {
			continue;
		}

		// Skip ascii tree lines (box-drawing characters indicate a tree).
		if line.contains('├') || line.contains('└') || line.contains('│') {
			continue;
		}

		if let Some(caps) = fence_re.captures(line) {
			let info = caps.get(1).map(|m| m.as_str().trim()).unwrap_or("");

			if info.is_empty() {
				// Bare fence: opening if outside a block, closing if inside.
				if current_path.is_some() {
					current_path = None;
				} else if let Some(ref name) = prev_non_empty {
					current_path = Some(name.clone());
				}
				continue;
			}

			// Non-empty info: a path (Format B) or a language hint (Format A).
			if looks_like_path(info) {
				current_path = Some(info.to_string());
				continue;
			}

			// Format A with a language hint: close the previous block (if any)
			// and open a new one named by the previous non-empty line.
			if current_path.is_some() {
				current_path = None;
			}
			if let Some(ref name) = prev_non_empty {
				current_path = Some(name.clone());
			}
			continue;
		}

		// Regular content line: collect it if we're inside a block.
		if let Some(ref path) = current_path {
			if let Some(existing) = results.iter_mut().find(|(p, _)| p == path) {
				existing.1.push_str(line);
				existing.1.push('\n');
			} else {
				results.push((path.clone(), format!("{}\n", line)));
			}
		}

		if !line.trim().is_empty() {
			prev_non_empty = Some(line.to_string());
		}
	}

	// Trim trailing newlines from each content block.
	for (_, content) in &mut results {
		while content.ends_with('\n') {
			content.pop();
		}
	}

	results
}

/// Whether a fence info-string should be read as a file path (contains `/`, `\`, or `.`).
pub fn looks_like_path(info: &str) -> bool {
	info.contains('/') || info.contains('\\') || info.contains('.')
}

/// Split into sections (loose text or fenced code). Loose text is preserved;
/// a bare fence's preceding line is treated as a filename only when `looks_like_path`.
///
/// Legacy/test-only: retained for round-trip tests. Phase 2 uses `role_markdown_to_doc`.
#[cfg(test)]
pub fn parse_preview_sections(text: &str) -> Vec<PreviewSection> {
	use regex::Regex;

	// Skip a leading ascii-tree block (lines with box-drawing chars, possibly
	// preceded by a bare root-name line), which is generated metadata and not
	// part of the editable content. The tree is always emitted at the very
	// start and followed by a blank line.
	let lines: Vec<&str> = text.lines().collect();
	let n = lines.len();
	let mut start = 0usize;
	let has_tree = lines
		.iter()
		.take_while(|l| !l.trim().is_empty())
		.any(|l| l.contains('├') || l.contains('└') || l.contains('│'));
	if has_tree {
		while start < n && !lines[start].trim().is_empty() {
			start += 1;
		}
		while start < n && lines[start].trim().is_empty() {
			start += 1;
		}
	}

	let fence_re = Regex::new(r"^```(.*)$").unwrap();
	let mut sections: Vec<PreviewSection> = Vec::new();
	// Lines of loose (non-fenced) text accumulated since the last section.
	let mut loose: Vec<String> = Vec::new();
	// The open code block, if any: (caption, content lines). `caption` is
	// `Some(name)` for a named block, `None` for an unnamed one.
	let mut current: Option<(Option<String>, Vec<String>)> = None;

	let flush_current = |current: &mut Option<(Option<String>, Vec<String>)>,
	                     sections: &mut Vec<PreviewSection>| {
		if let Some((caption, content)) = current.take() {
			sections.push(PreviewSection {
				caption,
				content: content.join("\n"),
				is_code: true,
			});
		}
	};

	let flush_loose = |loose: &mut Vec<String>, sections: &mut Vec<PreviewSection>| {
		let joined = loose.join("\n");
		let trimmed = joined.trim();
		if !trimmed.is_empty() {
			sections.push(PreviewSection {
				caption: None,
				content: trimmed.to_string(),
				is_code: false,
			});
		}
		loose.clear();
	};

	let last_name_line = |loose: &[String]| -> Option<String> {
		loose
			.iter()
			.rev()
			.find(|l| !l.trim().is_empty())
			.map(|s| s.trim().to_string())
	};
	let consume_name_line = |loose: &mut Vec<String>, name: &str| {
		if let Some(idx) = loose.iter().rposition(|l| l.trim() == name) {
			loose.remove(idx);
		}
	};

	let mut i = start;
	while i < n {
		let line = lines[i].trim_end();

		// Skip ChatML markers and any stray tree lines inside a message.
		if line.starts_with("<|im_start|>") || line == "<|im_end|>"
			|| line.contains('├') || line.contains('└') || line.contains('│')
		{
			if let Some((_, c)) = current.as_mut() {
				c.push(line.to_string());
			} else {
				loose.push(line.to_string());
			}
			i += 1;
			continue;
		}

		if let Some(caps) = fence_re.captures(line) {
			let info = caps.get(1).map(|m| m.as_str().trim()).unwrap_or("").to_string();
			if current.is_some() {
				// A second fence closes the open block.
				flush_current(&mut current, &mut sections);
				i += 1;
				continue;
			}
			// Opening fence — decide the caption.
			let caption = if looks_like_path(&info) {
				// Format B: ```` ```name ```` — the info-string is the path.
				Some(info)
			} else {
				// Bare fence or a language hint: the caption is the line
				// immediately preceding the fence ONLY when it looks like a
				// path. Otherwise the block is unnamed and that line stays
				// loose text.
				if let Some(name) = last_name_line(&loose) {
					if looks_like_path(&name) {
						consume_name_line(&mut loose, &name);
						Some(name)
					} else {
						None
					}
				} else {
					None
				}
			};
			// Whatever loose text precedes the block (and was not consumed as
			// its filename) becomes its own section, preserving source order.
			flush_loose(&mut loose, &mut sections);
			current = Some((caption, Vec::new()));
			i += 1;
			continue;
		}

		// Regular line: collect into the open block, else into loose text.
		if let Some((_, c)) = current.as_mut() {
			c.push(line.to_string());
		} else {
			loose.push(line.to_string());
		}
		i += 1;
	}

	flush_current(&mut current, &mut sections);
	flush_loose(&mut loose, &mut sections);

	sections
}

// ===========================================================================
// `# @role` chat grammar (Phase 1)
//
// The editable preview buffer is plain markdown with one addition: chat turns
// are delimited by `# @role` ATX headings (role ∈ system/user/assistant/tool).
// One turn maps to exactly one chat message. Per-block metadata rides in each
// fence's info-string. `serialize_chat_doc` is idempotent.
//
// NOTE: the module-level `#![allow(dead_code)]` is intentional — this is the
// Phase 1 foundation, consumed by the Phase 2 buffer wiring.
// ===========================================================================

pub mod chat_grammar {
	#![allow(dead_code)]
	use super::*;
	use crate::types::{DocBlock, PreviewDoc, SectionKind};
	use gpui::EntityId;

/// One chat turn: a role plus the verbatim markdown body under its heading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatTurn {
	pub role: Role,
	pub content: String,
}

/// A parsed chat document: text before the first `# @role` heading is `preamble`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatDoc {
	pub preamble: String,
	pub turns: Vec<ChatTurn>,
}

/// Match a `# @role` turn-delimiter line (1-6 `#` + whitespace + `@<role>`).
/// Returns the role only if it's a recognized role with no trailing tokens.
pub fn parse_role_heading(line: &str) -> Option<Role> {
	let t = line.trim_end();
	// Leading `#`s (1..=6), then required whitespace, then `@role`.
	let hashes = t.bytes().take_while(|&b| b == b'#').count();
	if hashes == 0 || hashes > 6 {
		return None;
	}
	let rest = &t[hashes..];
	let after_ws = rest.trim_start();
	if after_ws.len() == rest.len() {
		return None; // no whitespace between `#` and the rest
	}
	let word = after_ws.strip_prefix('@')?;
	// Nothing but the role word may follow. A role word with trailing tokens
	// is not a delimiter.
	if word.is_empty() || word.split_whitespace().count() != 1 {
		return None;
	}
	role_from_str(word)
}

/// Canonical `# @role` heading line for a turn.
pub fn role_heading(role: Role) -> String {
	format!("# @{}", role.as_str())
}

/// Parse a `# @role` markdown buffer into a `ChatDoc`. Fence-aware: a `# @role`
/// line inside a fence is body text, not a delimiter.
pub fn parse_chat_doc(text: &str) -> ChatDoc {
	let mut preamble_lines: Vec<&str> = Vec::new();
	let mut turns: Vec<ChatTurn> = Vec::new();
	let mut cur: Option<(Role, Vec<&str>)> = None;
	let mut in_fence = false;

	for line in text.lines() {
		// A ``` line toggles fenced state; while inside, headings are literal.
		if is_fence_line(line) {
			in_fence = !in_fence;
			match cur.as_mut() {
				Some((_, buf)) => buf.push(line),
				None => preamble_lines.push(line),
			}
			continue;
		}

		if !in_fence {
			if let Some(role) = parse_role_heading(line) {
				if let Some((r, buf)) = cur.take() {
					turns.push(ChatTurn { role: r, content: trim_blank_lines(&buf) });
				}
				cur = Some((role, Vec::new()));
				continue;
			}
		}

		match cur.as_mut() {
			Some((_, buf)) => buf.push(line),
			None => preamble_lines.push(line),
		}
	}

	if let Some((r, buf)) = cur.take() {
		turns.push(ChatTurn { role: r, content: trim_blank_lines(&buf) });
	}

	ChatDoc {
		preamble: trim_blank_lines(&preamble_lines),
		turns,
	}
}

/// Serialize a `ChatDoc` back to `# @role` markdown. Idempotent.
pub fn serialize_chat_doc(doc: &ChatDoc) -> String {
	let mut parts: Vec<String> = Vec::new();
	if !doc.preamble.trim().is_empty() {
		parts.push(doc.preamble.trim_matches('\n').to_string());
	}
	for turn in &doc.turns {
		let heading = role_heading(turn.role);
		let content = turn.content.trim_matches('\n');
		if content.is_empty() {
			parts.push(heading);
		} else {
			parts.push(format!("{}\n{}", heading, content));
		}
	}
	parts.join("\n\n")
}

/// True when a line is a fence (3+ backticks, optionally with info-string).
pub fn is_fence_line(line: &str) -> bool {
	line.trim_start().bytes().take_while(|&b| b == b'`').count() >= 3
}

/// Join lines, trimming leading and trailing blank lines (interior blanks kept).
fn trim_blank_lines(lines: &[&str]) -> String {
	let mut start = 0;
	let mut end = lines.len();
	while start < end && lines[start].trim().is_empty() {
		start += 1;
	}
	while end > start && lines[end - 1].trim().is_empty() {
		end -= 1;
	}
	lines[start..end].join("\n")
}

// -----------------------------------------------------------------------------
// Fence info-string metadata: ```lang include=false
// -----------------------------------------------------------------------------

/// Parsed metadata of a fence's info-string. `lang` is the leading bare token
/// (a markdown language hint); the rest are `key=value` attributes. Unknown keys
/// are preserved in `extra` so serialization round-trips losslessly.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FenceInfo {
	pub lang: String,
	pub path: Option<String>,
	pub include: Option<bool>,
	pub raw: Option<bool>,
	pub extra: Vec<(String, String)>,
}

/// Parse a fence info-string into `FenceInfo`. First token without `=` is `lang`;
/// remaining `key=value` tokens fill `path` / `include` / `extra`.
pub fn parse_fence_info(info: &str) -> FenceInfo {
	let mut out = FenceInfo::default();
	let tokens = tokenize_info(info);
	let mut first = true;
	for tok in tokens {
		if let Some(eq) = tok.find('=') {
			let key = tok[..eq].to_string();
			let value = unquote(&tok[eq + 1..]);
			match key.as_str() {
				"path" => out.path = Some(value),
				"include" => out.include = Some(value != "false" && value != "0"),
				"raw" => out.raw = Some(value == "true" || value == "1"),
				_ => out.extra.push((key, value)),
			}
			first = false;
		} else if first {
			out.lang = tok;
			first = false;
		} else {
			// A bare token after the lang: keep it as a valueless extra so it
			// survives the round-trip.
			out.extra.push((tok, String::new()));
		}
	}
	out
}

/// Serialize `FenceInfo` back into an info-string (no leading backticks). Empty
/// when there is no lang and no attributes.
pub fn serialize_fence_info(fi: &FenceInfo) -> String {
	let mut parts: Vec<String> = Vec::new();
	if !fi.lang.is_empty() {
		parts.push(fi.lang.clone());
	}
	if let Some(path) = &fi.path {
		parts.push(format!("path={}", quote_if_needed(path)));
	}
	if let Some(include) = fi.include {
		parts.push(format!("include={}", include));
	}
	if let Some(raw) = fi.raw {
		parts.push(format!("raw={}", raw));
	}
	for (k, v) in &fi.extra {
		if v.is_empty() {
			parts.push(k.clone());
		} else {
			parts.push(format!("{}={}", k, quote_if_needed(v)));
		}
	}
	parts.join(" ")
}

/// Split an info-string into whitespace-separated tokens, keeping double-quoted
/// spans (which may contain spaces) intact.
fn tokenize_info(info: &str) -> Vec<String> {
	let mut tokens = Vec::new();
	let mut cur = String::new();
	let mut in_quotes = false;
	for ch in info.chars() {
		match ch {
			'"' => {
				in_quotes = !in_quotes;
				cur.push(ch);
			}
			c if c.is_whitespace() && !in_quotes => {
				if !cur.is_empty() {
					tokens.push(std::mem::take(&mut cur));
				}
			}
			c => cur.push(c),
		}
	}
	if !cur.is_empty() {
		tokens.push(cur);
	}
	tokens
}

fn unquote(s: &str) -> String {
	let t = s.trim();
	if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
		t[1..t.len() - 1].to_string()
	} else {
		t.to_string()
	}
}

fn quote_if_needed(s: &str) -> String {
	if s.chars().any(|c| c.is_whitespace()) {
		format!("\"{}\"", s)
	} else {
		s.to_string()
	}
}

// -----------------------------------------------------------------------------
// `PreviewDoc` <-> `# @role` markdown buffer (Phase 2)
// -----------------------------------------------------------------------------

/// True when a line is a closing ```` ``` ```` fence (3+ backticks, nothing but
/// whitespace after them). Used by `extract_tree`.
fn is_closing_fence(line: &str) -> bool {
	let t = line.trim_start();
	let bt = t.bytes().take_while(|&b| b == b'`').count();
	bt >= 3 && t[bt..].trim().is_empty()
}

/// Pull the ```tree``` block out of the preamble. Returns the tree body (if any)
/// and whatever preamble text remains after removing it.
pub fn extract_tree(preamble: &str) -> (Option<String>, String) {
	let lines: Vec<&str> = preamble.lines().collect();
	let n = lines.len();
	let mut rest: Vec<String> = Vec::new();
	let mut tree: Option<String> = None;
	let mut i = 0;
	while i < n {
		let t = lines[i].trim();
		if t == "```tree" {
			let mut body: Vec<String> = Vec::new();
			let mut j = i + 1;
			while j < n {
				if is_closing_fence(lines[j]) {
					tree = Some(body.join("\n"));
					i = j + 1;
					break;
				}
				body.push(lines[j].to_string());
				j += 1;
			}
			if j >= n {
				tree = Some(body.join("\n"));
				i = n;
			}
		} else {
			rest.push(lines[i].to_string());
			i += 1;
		}
	}
	(tree, rest.join("\n"))
}

/// One piece of a turn body: a fenced code block (with `FenceInfo` and/or Format-A
/// caption) or a loose prose section.
pub struct TurnSection {
	pub is_code: bool,
	pub info: Option<FenceInfo>,
	pub caption: Option<String>,
	pub raw: bool,
	pub content: String,
}

/// Split a turn body into sections. Honors info-string fences and bare ``` whose
/// preceding line looks like a path (Format A). Nested fences are preserved.
pub fn split_turn_sections(body: &str) -> Vec<TurnSection> {
	let lines: Vec<&str> = body.lines().collect();
	let n = lines.len();
	let mut out: Vec<TurnSection> = Vec::new();
	let mut loose: Vec<String> = Vec::new();
	// (FenceInfo, Format-A caption, content lines, raw flag)
	let mut cur: Option<(Option<FenceInfo>, Option<String>, Vec<String>, bool)> = None;

	let fence_re = Regex::new(r"^(\s*`{3,})(.*)$").unwrap();

	let last_name = |loose: &[String]| -> Option<String> {
		loose
			.iter()
			.rev()
			.find(|l| !l.trim().is_empty())
			.map(|s| s.trim().to_string())
	};
	let consume_name = |loose: &mut Vec<String>, name: &str| {
		if let Some(idx) = loose.iter().rposition(|l| l.trim() == name) {
			loose.remove(idx);
		}
	};
		let flush_loose = |loose: &mut Vec<String>, out: &mut Vec<TurnSection>| {
		let joined = loose.join("\n");
		let t = joined.trim();
		if !t.is_empty() {
			out.push(TurnSection {
				is_code: false,
				info: None,
				caption: None,
				raw: false,
				content: t.to_string(),
			});
		}
		loose.clear();
	};

	let mut i = 0;
	while i < n {
		if let Some(caps) = fence_re.captures(lines[i]) {
			let info = caps.get(2).unwrap().as_str().trim();
			if cur.is_some() {
				// Closing fence: finish the current block.
				let (fin, cap, content, raw) = cur.take().unwrap();
				out.push(TurnSection {
					is_code: true,
					info: fin,
					caption: cap,
					raw,
					content: content.join("\n"),
				});
				i += 1;
				continue;
			}
			// Capture optional `raw` / `path` tag lines preceding the fence.
			let mut raw = false;
			let caption = if let Some(name) = last_name(&loose) {
				if looks_like_path(&name) {
					consume_name(&mut loose, &name);
					Some(name)
				} else {
					None
				}
			} else {
				None
			};
			if let Some(tag) = last_name(&loose) {
				if tag == "raw" {
					raw = true;
					consume_name(&mut loose, &tag);
				}
			}
			flush_loose(&mut loose, &mut out);
			if info.is_empty() {
				cur = Some((None, caption, Vec::new(), raw));
			} else {
				let fi = parse_fence_info(info);
				cur = Some((Some(fi), caption, Vec::new(), raw));
			}
			i += 1;
			continue;
		}
		if let Some((_, _, c, _)) = cur.as_mut() {
			c.push(lines[i].to_string());
		} else {
			loose.push(lines[i].to_string());
		}
		i += 1;
	}
	if let Some((fin, cap, content, raw)) = cur.take() {
		out.push(TurnSection {
			is_code: true,
			info: fin,
			caption: cap,
			raw,
			content: content.join("\n"),
		});
	}
	flush_loose(&mut loose, &mut out);
	out
}

} // mod chat_grammar

/// Convert a ChatML template render back into the canonical `# @role` markdown
/// buffer form. The `system` turn is dropped (regenerated from prompt + tree),
/// and role tags are rewritten.
pub fn chatml_to_role_markdown(chatml: &str) -> String {
	let mut out = String::new();
	let mut lines = chatml.lines().peekable();
	// Skip an initial `system` message (it is regenerated from the prompt /
	// tree, not stored in the editable source).
	let mut skip_system = false;
	while let Some(line) = lines.next() {
		let t = line.trim_end();
		if t.starts_with("<|im_start|>") {
			let role = t["<|im_start|>".len()..].trim();
			if role == "system" {
				skip_system = true;
				continue;
			}
			if !out.is_empty() {
				out.push_str("\n\n");
			}
			out.push_str(&format!("# @{}", role));
			// The body begins on the next line.
			if let Some(body) = lines.peek() {
				let first = *body;
				if !first.trim().is_empty() {
					out.push('\n');
				}
			}
			skip_system = false;
			continue;
		}
		if t == "<|im_end|>" {
			skip_system = false;
			continue;
		}
		if skip_system {
			continue;
		}
		out.push_str(line);
		out.push('\n');
	}
	out.trim_end().to_string()
}

// Re-export the grammar at the `preview` module root. Unused until Phase 2
// wires it into the editable buffer; the tests below already exercise it.
#[allow(unused_imports)]
pub use chat_grammar::*;

#[cfg(test)]
mod tests {
	use super::*;
	use crate::types::{DocBlock, SectionKind};

	fn make_block(rel_path: &str, content: &str) -> DocBlockStub {
		DocBlockStub {
			rel_path: rel_path.to_string(),
			content: content.to_string(),
		}
	}

	struct DocBlockStub {
		rel_path: String,
		content: String,
	}

	fn render_combined(blocks: &[DocBlockStub], tree: Option<&str>) -> String {
		let mut out = String::new();
		if let Some(t) = tree {
			out.push_str(t);
			out.push_str("\n\n");
		}
		for b in blocks {
			out.push_str(&b.rel_path);
			out.push('\n');
			out.push_str("```\n");
			out.push_str(&b.content);
			if !b.content.ends_with('\n') {
				out.push('\n');
			}
			out.push_str("```\n\n");
		}
		out.trim_end().to_string()
	}

	fn render_chatml(blocks: &[DocBlockStub], tree: Option<&str>) -> String {
		let mut out = String::new();
		if let Some(t) = tree {
			out.push_str("<|im_start|>system\n");
			out.push_str("File structure:\n");
			out.push_str(t);
			out.push_str("<|im_end|>\n");
		}
		for b in blocks {
			out.push_str("<|im_start|>user\n");
			out.push_str(&b.rel_path);
			out.push('\n');
			out.push_str("```\n");
			out.push_str(&b.content);
			if !b.content.ends_with('\n') {
				out.push('\n');
			}
			out.push_str("```\n");
			out.push_str("<|im_end|>\n");
		}
		out
	}

	#[test]
	fn test_parse_simple_fenced_blocks() {
		let input = "\
Untitled 1\n\
\n\
```\n\
123\n\
```\n\
\n\
1\\a.tool.txt\n\
\n\
```\n\
aa\n\
```\n\
\n\
1\\b.sys.txt\n\
\n\
```\n\
bb\n\
```\n\
\n\
2\\c.user.txt\n\
\n\
```\n\
cc\n\
```\n";

		let parsed = parse_preview_text(input);
		assert_eq!(parsed.len(), 4, "Expected 4 blocks, got {}", parsed.len());

		let paths: Vec<&str> = parsed.iter().map(|(p, _)| p.as_str()).collect();
		assert!(paths.contains(&"Untitled 1"));
		assert!(paths.contains(&"1\\a.tool.txt"));
		assert!(paths.contains(&"1\\b.sys.txt"));
		assert!(paths.contains(&"2\\c.user.txt"));

		for (path, content) in &parsed {
			match path.as_str() {
				"Untitled 1" => assert_eq!(content.trim(), "123"),
				"1\\a.tool.txt" => assert_eq!(content.trim(), "aa"),
				"1\\b.sys.txt" => assert_eq!(content.trim(), "bb"),
				"2\\c.user.txt" => assert_eq!(content.trim(), "cc"),
				_ => panic!("Unexpected path: {}", path),
			}
		}
	}

	#[test]
	fn test_round_trip_combined_text() {
		let blocks = vec![make_block("a.txt", "hello"), make_block("b.txt", "world")];
		let rendered = render_combined(&blocks, None);
		let parsed = parse_preview_text(&rendered);
		assert_eq!(parsed.len(), 2);
		let mut sorted: Vec<_> = parsed.iter().collect();
		sorted.sort_by(|a, b| a.0.cmp(&b.0));
		assert_eq!(sorted[0].0, "a.txt");
		assert_eq!(sorted[0].1.trim(), "hello");
		assert_eq!(sorted[1].0, "b.txt");
		assert_eq!(sorted[1].1.trim(), "world");
	}

	#[test]
	fn test_round_trip_chatml() {
		let blocks = vec![
			make_block("user.txt", "user content"),
			make_block("system.txt", "system content"),
		];
		let rendered = render_chatml(&blocks, None);
		let parsed = parse_preview_text(&rendered);
		assert_eq!(parsed.len(), 2);
		let mut sorted: Vec<_> = parsed.iter().collect();
		sorted.sort_by(|a, b| a.0.cmp(&b.0));
		assert_eq!(sorted[0].0, "system.txt");
		assert_eq!(sorted[0].1.trim(), "system content");
		assert_eq!(sorted[1].0, "user.txt");
		assert_eq!(sorted[1].1.trim(), "user content");
	}

	#[test]
	fn test_round_trip_with_tree() {
		let blocks = vec![make_block("dir/a.txt", "content A"), make_block("dir/b.txt", "content B")];
		let rendered = render_combined(&blocks, Some("├── a.txt\n└── b.txt\n"));
		let parsed = parse_preview_text(&rendered);
		assert_eq!(parsed.len(), 2, "Ascii tree should not be parsed as blocks");
		let paths: Vec<&str> = parsed.iter().map(|(p, _)| p.as_str()).collect();
		assert!(paths.contains(&"dir/a.txt"));
		assert!(paths.contains(&"dir/b.txt"));
	}

	#[test]
	fn test_round_trip_nested_paths() {
		let blocks = vec![
			make_block("a/b/c/d.txt", "deep"),
			make_block("a/b/e.txt", "shallow"),
			make_block("f.txt", "top"),
		];
		let rendered = render_combined(&blocks, None);
		let parsed = parse_preview_text(&rendered);
		assert_eq!(parsed.len(), 3);
		let paths: Vec<&str> = parsed.iter().map(|(p, _)| p.as_str()).collect();
		assert!(paths.contains(&"a/b/c/d.txt"));
		assert!(paths.contains(&"a/b/e.txt"));
		assert!(paths.contains(&"f.txt"));
	}

	#[test]
	fn test_round_trip_multiline() {
		let blocks = vec![make_block("code.rs", "fn main() {\n    println!(\"hi\");\n}\n")];
		let rendered = render_combined(&blocks, None);
		let parsed = parse_preview_text(&rendered);
		assert_eq!(parsed.len(), 1);
		assert_eq!(parsed[0].0, "code.rs");
		assert_eq!(parsed[0].1.trim(), "fn main() {\n    println!(\"hi\");\n}");
	}

	#[test]
	fn test_empty_text() {
		assert!(parse_preview_text("").is_empty());
	}

	#[test]
	fn test_no_blocks_text() {
		assert!(parse_preview_text("just some text\nno fences here").is_empty());
	}

	#[test]
	fn test_compute_combined_text_len() {
		let doc = PreviewDoc {
			ascii_tree: Some("tree\n".into()),
			blocks: vec![crate::types::DocBlock {
				id: gpui::EntityId::from(1u64),
				rel_path: "a.txt".into(),
				lang: "text".into(),
				content: "hello".into(),
				role: None,
				section_kind: crate::types::SectionKind::Code,
				turn: None,
			}],
		};
		let len = compute_combined_text_len(&doc);
		// tree(5)+1 + a.txt(5)+1 + ```text\n(8) + hello(5) + 1 + ```\n(4)
		assert_eq!(len, 5 + 1 + 5 + 1 + 8 + 5 + 1 + 4);
	}

	// =========================================================================
	// The new lossless section parser — this is what keeps every preview in
	// sync: the source text is split into sections (loose text + fenced code
	// blocks) and each preview renders those same sections, so content is
	// byte-for-byte identical across Text / Blocks / ChatML.
	// =========================================================================

	#[test]
	fn test_sections_user_exact_scenario() {
		// Exactly what the user pasted into the Text preview.
		let src = "\
234\n\
\n\
Untitled 1\n\
```\n\
123\n\
```\n\
\n\
567\n\
```\n\
```\
";
		let sections = parse_sections(src);
		assert_eq!(sections.len(), 3, "expected loose + 2 code blocks");
		assert!(matches!(sections[0].kind(), crate::types::SectionKind::Loose));
		assert_eq!(sections[0].content, "234\n");
		assert!(matches!(sections[1].kind(), crate::types::SectionKind::Code));
		assert_eq!(sections[1].caption.as_deref(), Some("Untitled 1"));
		assert_eq!(sections[1].content, "123");
		assert!(matches!(sections[2].kind(), crate::types::SectionKind::Code));
		assert_eq!(sections[2].caption.as_deref(), Some("567"));
		assert_eq!(sections[2].content, "");
	}

	#[test]
	fn test_sections_nested_fences_preserved() {
		// A code block whose content itself contains ``` must not be split.
		let src = "\
note\n\
\n\
main.rs\n\
```\n\
fn main() {\n    // a ``` fence inside a string\n}\n\
```\
";
		let sections = parse_sections(src);
		assert_eq!(sections.len(), 2);
		assert!(matches!(sections[0].kind(), crate::types::SectionKind::Loose));
		assert!(matches!(sections[1].kind(), crate::types::SectionKind::Code));
		assert_eq!(sections[1].caption.as_deref(), Some("main.rs"));
		assert!(sections[1].content.contains("``` fence inside"));
	}

	#[test]
	fn test_sections_format_b_info_string() {
		// ```filename (Format B) names the block via the info-string.
		let src = "\
```1\\a.tool.txt\n\
aa\n\
```\
";
		let sections = parse_sections(src);
		assert_eq!(sections.len(), 1);
		assert!(matches!(sections[0].kind(), crate::types::SectionKind::Code));
		assert_eq!(sections[0].caption.as_deref(), Some("1\\a.tool.txt"));
		assert_eq!(sections[0].content, "aa");
	}

	#[test]
	fn test_sections_round_trip_identity() {
		// Parsing -> rendering (combined text) -> parsing must reproduce the
		// same sections, so the three previews can never drift.
		let src = "\
234\n\
\n\
a.txt\n\
```\n\
123\n\
```\n\
\n\
b.txt\n\
```\n\
```\
";
		let sections = parse_sections(src);
		let doc = PreviewDoc {
			ascii_tree: None,
			blocks: sections
				.iter()
				.map(|s| crate::types::DocBlock {
					id: gpui::EntityId::from(0u64),
					rel_path: s.caption.clone().unwrap_or_default(),
					lang: String::new(),
					content: s.content.clone(),
					role: None,
					section_kind: s.kind(),
					turn: None,
				})
				.collect(),
		};
		let rendered = local_combined_text(&doc);
		let reparsed = parse_sections(&rendered);
		assert_eq!(reparsed.len(), sections.len());
		for (a, b) in sections.iter().zip(reparsed.iter()) {
			assert_eq!(a.kind(), b.kind(), "section kind must survive round-trip");
			// Only path-like captions survive the combined-text round-trip;
			// that is the whole point of the new parser (a paragraph like
			// `1` stays loose text instead of being swallowed as a filename).
			assert_eq!(a.caption, b.caption, "caption must survive round-trip");
			assert_eq!(a.content, b.content, "content must survive round-trip");
		}

		// Loose text and an unnamed ``` fence must round-trip without the
		// loose line being mistaken for a code-block filename.
		let src2 = "\
1\n\
\n\
```\n\
123\n\
```\
";
		let sections2 = parse_preview_sections(src2);
		assert_eq!(sections2.len(), 2);
		assert!(!sections2[0].is_code);
		assert_eq!(sections2[0].content, "1");
		assert!(sections2[1].is_code);
		assert_eq!(sections2[1].caption, None);
		assert_eq!(sections2[1].content, "123");
		let doc2 = PreviewDoc {
			ascii_tree: None,
			blocks: sections2
				.iter()
				.map(|s| crate::types::DocBlock {
					id: gpui::EntityId::from(0u64),
					rel_path: s.caption.clone().unwrap_or_default(),
					lang: String::new(),
					content: s.content.clone(),
					role: None,
					section_kind: if s.is_code {
						crate::types::SectionKind::Code
					} else {
						crate::types::SectionKind::Loose
					},
					turn: None,
				})
				.collect(),
		};
		let rendered2 = local_combined_text(&doc2);
		let reparsed2 = parse_preview_sections(&rendered2);
		assert_eq!(reparsed2.len(), sections2.len());
		assert_eq!(reparsed2[0].content, "1");
		assert!(reparsed2[1].is_code);
		assert_eq!(reparsed2[1].caption, None);
		assert_eq!(reparsed2[1].content, "123");
	}

	#[test]
	fn test_sections_empty() {
		assert!(parse_sections("").is_empty());
		assert!(parse_sections("just plain text with no fences").len() == 1);
	}

	#[test]
	fn test_doc_to_chat_groups_consecutive_roles() {
		// Consecutive blocks of the same role collapse into one message; the
		// initial system prompt stays its own message.
		let doc = PreviewDoc {
			ascii_tree: None,
			blocks: vec![
				block("a.rs", "rust", "a", Some(Role::User), SectionKind::Code),
				block("b.rs", "rust", "b", Some(Role::User), SectionKind::Code),
				block("c.py", "python", "c", Some(Role::Assistant), SectionKind::Code),
			],
		};
		let params = LlamaParams::default();
		let chat = doc_to_chat(&doc, &params, true);
		// No system prompt -> 2 messages (one user group, one assistant).
		assert_eq!(chat.messages.len(), 2, "two user blocks -> one user message");
		assert_eq!(chat.messages[0].role, Role::User);
		assert_eq!(chat.messages[1].role, Role::Assistant);
		// The user message bundles both code blocks.
		assert!(chat.messages[0].content.contains("a.rs"));
		assert!(chat.messages[0].content.contains("b.rs"));
	}

	#[test]
	fn test_doc_to_chat_keeps_separate_blocks_when_not_merging() {
		// merge_sequential == false: consecutive same-role blocks stay separate.
		let doc = PreviewDoc {
			ascii_tree: None,
			blocks: vec![
				block("a.rs", "rust", "a", Some(Role::User), SectionKind::Code),
				block("b.rs", "rust", "b", Some(Role::User), SectionKind::Code),
				block("c.py", "python", "c", Some(Role::Assistant), SectionKind::Code),
			],
		};
		let params = LlamaParams::default();
		let chat = doc_to_chat(&doc, &params, false);
		// Each block is its own message: 3 messages.
		assert_eq!(chat.messages.len(), 3, "no merge -> one message per block");
		assert_eq!(chat.messages[0].role, Role::User);
		assert_eq!(chat.messages[1].role, Role::User);
		assert_eq!(chat.messages[2].role, Role::Assistant);
		// The two user messages are separate.
		assert!(chat.messages[0].content.contains("a.rs"));
		assert!(chat.messages[1].content.contains("b.rs"));
		assert!(!chat.messages[0].content.contains("b.rs"));
	}

	#[test]
	fn test_doc_to_chat_keeps_text_and_code_in_one_turn() {
		// A single `# @user` turn that mixes loose text and a code block must
		// stay one chat message even with merge_sequential off — regressing
		// would split "qweqwe" into its own message (see bug report).
		let doc = PreviewDoc {
			ascii_tree: None,
			blocks: vec![
				crate::types::DocBlock {
					id: gpui::EntityId::from(0u64),
					rel_path: String::new(),
					lang: String::new(),
					content: "qweqwe".into(),
					role: Some(Role::User),
					section_kind: crate::types::SectionKind::Loose,
					// Both sections share the same turn id.
					turn: Some(0),
				},
				crate::types::DocBlock {
					id: gpui::EntityId::from(1u64),
					rel_path: "test_message.user.txt".into(),
					lang: String::new(),
					content: "123".into(),
					role: Some(Role::User),
					section_kind: crate::types::SectionKind::Code,
					turn: Some(0),
				},
			],
		};
		let params = LlamaParams::default();
		// Default (merge off): the turn still collapses into one message.
		let chat = doc_to_chat(&doc, &params, false);
		assert_eq!(chat.messages.len(), 1, "text + code in one turn -> one message");
		assert_eq!(chat.messages[0].role, Role::User);
		assert!(chat.messages[0].content.contains("qweqwe"));
		assert!(chat.messages[0].content.contains("test_message.user.txt"));
		assert!(chat.messages[0].content.contains("123"));
	}

	// =========================================================================
	// `# @role` chat grammar (Phase 1)
	// =========================================================================

	#[test]
	fn test_role_heading_matcher() {
		assert_eq!(parse_role_heading("# @user"), Some(Role::User));
		assert_eq!(parse_role_heading("# @system"), Some(Role::System));
		assert_eq!(parse_role_heading("# @assistant  "), Some(Role::Assistant));
		assert_eq!(parse_role_heading("## @tool"), Some(Role::Tool));
		assert_eq!(parse_role_heading("# @sys"), Some(Role::System)); // alias
		// Not delimiters:
		assert_eq!(parse_role_heading("# Notes"), None);
		assert_eq!(parse_role_heading("#@user"), None); // no space
		assert_eq!(parse_role_heading("# @mention hi"), None); // trailing tokens
		assert_eq!(parse_role_heading("# @nope"), None); // unknown role
		assert_eq!(parse_role_heading("plain text"), None);
	}

	#[test]
	fn test_parse_chat_doc_basic() {
		let src = "\
# @system
You are helpful.

# @user
Refactor this:

src/foo.rs
```rust
fn main() {}
```

# @assistant
Done.";
		let doc = parse_chat_doc(src);
		assert_eq!(doc.preamble, "");
		assert_eq!(doc.turns.len(), 3);
		assert_eq!(doc.turns[0].role, Role::System);
		assert_eq!(doc.turns[0].content, "You are helpful.");
		assert_eq!(doc.turns[1].role, Role::User);
		assert!(doc.turns[1].content.contains("src/foo.rs\n```rust"));
		assert!(doc.turns[1].content.contains("fn main() {}"));
		assert_eq!(doc.turns[2].role, Role::Assistant);
		assert_eq!(doc.turns[2].content, "Done.");
	}

	#[test]
	fn test_parse_chat_doc_preamble() {
		let src = "\
```tree
proj
└── a.rs
```

# @user
hi";
		let doc = parse_chat_doc(src);
		assert!(doc.preamble.contains("```tree"));
		assert!(doc.preamble.contains("└── a.rs"));
		assert_eq!(doc.turns.len(), 1);
		assert_eq!(doc.turns[0].content, "hi");
	}

	#[test]
	fn test_chat_doc_ignores_heading_inside_fence() {
		// A `# @user` line inside a code fence must NOT split a turn.
		let src = "\
# @user
Here is a doc example:

```md
# @assistant
not a real turn
```

still the user turn";
		let doc = parse_chat_doc(src);
		assert_eq!(doc.turns.len(), 1, "fence-interior heading must not split");
		assert_eq!(doc.turns[0].role, Role::User);
		assert!(doc.turns[0].content.contains("# @assistant"));
		assert!(doc.turns[0].content.contains("still the user turn"));
	}

	#[test]
	fn test_chat_doc_round_trip_idempotent() {
		let src = "\
```tree
proj
└── a.rs
```

# @system
sys prompt

# @user
question

src/a.rs
```rust
let x = 1;
```

# @assistant
answer";
		let doc = parse_chat_doc(src);
		let out = serialize_chat_doc(&doc);
		// Serialize -> parse -> serialize is stable.
		let doc2 = parse_chat_doc(&out);
		let out2 = serialize_chat_doc(&doc2);
		assert_eq!(out, out2, "serialization must be idempotent");
		assert_eq!(doc, doc2, "doc must round-trip through text");
	}

	#[test]
	fn test_chat_doc_empty() {
		let doc = parse_chat_doc("");
		assert_eq!(doc.preamble, "");
		assert!(doc.turns.is_empty());
		assert_eq!(serialize_chat_doc(&doc), "");
	}

	// -------------------------------------------------------------------------
	// Fence info-string metadata
	// -------------------------------------------------------------------------

	#[test]
	fn test_parse_fence_info() {
		let fi = parse_fence_info("rust path=src/foo.rs include=false");
		assert_eq!(fi.lang, "rust");
		assert_eq!(fi.path.as_deref(), Some("src/foo.rs"));
		assert_eq!(fi.include, Some(false));
		assert!(fi.extra.is_empty());
	}

	#[test]
	fn test_parse_fence_info_quoted_path() {
		let fi = parse_fence_info("python path=\"my folder/a b.py\"");
		assert_eq!(fi.lang, "python");
		assert_eq!(fi.path.as_deref(), Some("my folder/a b.py"));
	}

	#[test]
	fn test_parse_fence_info_lang_only_and_empty() {
		assert_eq!(parse_fence_info("rust").lang, "rust");
		assert_eq!(parse_fence_info(""), FenceInfo::default());
	}

	#[test]
	fn test_fence_info_round_trip() {
		for info in [
			"rust path=src/foo.rs include=false",
			"python path=\"a b.py\"",
			"toml path=Cargo.toml",
			"rust",
			"",
			"tree",
		] {
			let fi = parse_fence_info(info);
			let out = serialize_fence_info(&fi);
			let fi2 = parse_fence_info(&out);
			assert_eq!(fi, fi2, "fence info must round-trip: {:?}", info);
		}
	}

	#[test]
	fn test_fence_info_include_true() {
		let fi = parse_fence_info("rust path=a.rs include=true");
		assert_eq!(fi.include, Some(true));
		assert_eq!(serialize_fence_info(&fi), "rust path=a.rs include=true");
	}

	#[test]
	fn test_fence_info_raw_parsing() {
		let fi = parse_fence_info("rust path=a.rs raw=true");
		assert_eq!(fi.raw, Some(true));
		assert_eq!(serialize_fence_info(&fi), "rust path=a.rs raw=true");

		let fi = parse_fence_info("rust path=b.rs raw=false");
		assert_eq!(fi.raw, Some(false));
		assert_eq!(serialize_fence_info(&fi), "rust path=b.rs raw=false");

		let fi = parse_fence_info("rust path=c.rs");
		assert_eq!(fi.raw, None); // not present -> None
	}

	// -------------------------------------------------------------------------
	// `PreviewDoc` <-> `# @role` markdown buffer (Phase 2)
	// -------------------------------------------------------------------------

	fn block(
		rel_path: &str,
		lang: &str,
		content: &str,
		role: Option<Role>,
		kind: SectionKind,
	) -> DocBlock {
		DocBlock {
			id: gpui::EntityId::from(0u64),
			rel_path: rel_path.to_string(),
			lang: lang.to_string(),
			content: content.to_string(),
			role,
			section_kind: kind,
			turn: None,
		}
	}

	// Local mirror of the removed `doc_to_combined_text`, kept so the section
	// round-trip regression test still exercises the combined-text layout.
	fn local_combined_text(doc: &PreviewDoc) -> String {
		let mut out = String::new();
		if let Some(tree) = &doc.ascii_tree {
			out.push_str(tree);
			out.push_str("\n\n");
		}
		let mut first = true;
		for b in &doc.blocks {
			if !first {
				out.push('\n');
			}
			first = false;
			match b.section_kind {
				crate::types::SectionKind::Loose | crate::types::SectionKind::Raw => {
					out.push_str(&b.content);
				}
				crate::types::SectionKind::Code => {
					let named =
						!b.rel_path.is_empty() && crate::services::preview::looks_like_path(&b.rel_path);
					if named {
						out.push_str(&b.rel_path);
						out.push('\n');
					}
					out.push_str("```");
					out.push_str(&b.lang);
					out.push('\n');
					out.push_str(&b.content);
					if !b.content.ends_with('\n') {
						out.push('\n');
					}
					out.push_str("```\n");
				}
			}
		}
		out.trim_end().to_string()
	}

	#[test]
	fn test_doc_to_chat_raw_mode() {
		// A block with `SectionKind::Raw` outputs content only (no path/fence).
		let doc = PreviewDoc {
			ascii_tree: None,
			blocks: vec![
				DocBlock {
					id: gpui::EntityId::from(0u64),
					rel_path: "system_prompt.txt".into(),
					lang: String::new(),
					content: "You are translator".into(),
					role: Some(Role::System),
					section_kind: SectionKind::Raw,
					turn: None,
				},
			],
		};
		let params = LlamaParams::default();
		let chat = doc_to_chat(&doc, &params, false);
		// Content should be raw (no path/fence wrapper).
		assert_eq!(chat.messages[0].content, "You are translator");
		assert!(!chat.messages[0].content.contains("```"));
		assert!(!chat.messages[0].content.contains("system_prompt.txt"));
	}
}
