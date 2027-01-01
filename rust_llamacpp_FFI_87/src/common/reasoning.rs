//! Reasoning / "think" tag parsing for local LLM families.
//!
//! Many instruct models emit their chain-of-thought reasoning wrapped in
//! special tags before producing the final answer. The tag format differs per
//! model family, and even within a family the opening tag is sometimes omitted
//! (e.g. Qwen-235B-Thinking-2507 streams reasoning inline and only emits a
//! closing `</think>`). This module keeps a registry that maps model families
//! to their reasoning-tag format and provides a streaming-friendly parser that
//! separates the reasoning trace ("think") from the final answer.
//!
//! ## Known formats (model family -> reasoning tags)
//!
//! | Family (keywords)            | Opening tag(s)        | Closing tag(s)         | Notes                                              |
//! | ---------------------------- | --------------------- | ---------------------- | -------------------------------------------------- |
//! | Qwen3 / QwQ / Qwen2.5-Thinking | `<think>`           | `</think>`             | Some sizes omit the opening tag.                   |
//! | DeepSeek R1 / V3.1+         | `<think>`             | `</think>`             | Also exposed via the `reasoning_content` field.    |
//! | Gemma 4 (Google)            | `<|think|>`, `<think>` | `</think|>`, `</think>` | `<|think|>` is the Gemma 4 control token.          |
//! | GLM / ChatGLM (Zhipu)       | `<think>`             | `</think>`             | Same `<think>` convention.                         |
//! | Generic fallback             | `<think>`             | `</think>`             | Used when the model family is not recognised.       |

/// A single reasoning-tag format.
#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub struct ReasoningFormat {
	pub name: &'static str,
	/// Substrings (lowercased) that identify this family inside a model path/name.
	pub families: &'static [&'static str],
	pub open: &'static [&'static str],
	pub close: &'static [&'static str],
}

/// Registry of known reasoning-tag formats. The first entry whose `families`
/// keyword matches the model path wins; otherwise the generic format is used.
pub const REASONING_FORMATS: &[ReasoningFormat] = &[
	ReasoningFormat {
		name: "Qwen3 / QwQ / Qwen2.5-Thinking",
		families: &["qwen", "qwq"],
		open: &["<think>"],
		close: &["</think>"],
	},
	ReasoningFormat {
		name: "DeepSeek R1 / V3.1+",
		families: &["deepseek", "r1", "v3"],
		open: &["<think>"],
		close: &["</think>"],
	},
	ReasoningFormat {
		name: "Gemma 4",
		families: &["gemma"],
		open: &["<|think|>", "<think>"],
		close: &["</think|>", "</think>"],
	},
	ReasoningFormat {
		name: "GLM / ChatGLM",
		families: &["glm", "chatglm"],
		open: &["<think>"],
		close: &["</think>"],
	},
	ReasoningFormat {
		name: "Nemotron",
		families: &["nemotron"],
		open: &["<think>"],
		close: &["</think>"],
	},
];

/// The generic fallback format: plain `<think>...</think>`.
pub const GENERIC_FORMAT: ReasoningFormat = ReasoningFormat {
	name: "Generic (<think>)",
	families: &[],
	open: &["<think>"],
	close: &["</think>"],
};

/// Pick the reasoning format for a model path/name by family keyword.
pub fn detect_format(model_path: &str) -> &'static ReasoningFormat {
	let lower = model_path.to_ascii_lowercase();
	for fmt in REASONING_FORMATS {
		if fmt.families.iter().any(|f| lower.contains(f)) {
			return fmt;
		}
	}
	&GENERIC_FORMAT
}

/// Result of splitting a model response into reasoning and answer parts.
pub struct ReasoningSplit {
	/// The reasoning / "think" trace (tags stripped).
	pub think: String,
	/// The final answer text (tags stripped).
	pub answer: String,
	#[allow(dead_code)]
	pub in_think: bool,
}

#[derive(PartialEq)]
enum Event {
	Open(usize, usize),  // (index, length)
	Close(usize, usize), // (index, length)
}

/// Find the earliest open/close tag in `text` for the given format.
fn next_event(text: &str, format: &ReasoningFormat) -> Option<Event> {
	let lower = text.to_lowercase();
	let mut best_open: Option<(usize, usize)> = None;
	for tag in format.open {
		if let Some(pos) = lower.find(tag) {
			let len = tag.chars().count();
			if best_open.map(|(p, _)| pos < p).unwrap_or(true) {
				best_open = Some((pos, len));
			}
		}
	}
	let mut best_close: Option<(usize, usize)> = None;
	for tag in format.close {
		if let Some(pos) = lower.find(tag) {
			let len = tag.chars().count();
			if best_close.map(|(p, _)| pos < p).unwrap_or(true) {
				best_close = Some((pos, len));
			}
		}
	}

	match (best_open, best_close) {
		(Some(o), Some(c)) => {
			if o.0 <= c.0 {
				Some(Event::Open(o.0, o.1))
			} else {
				Some(Event::Close(c.0, c.1))
			}
		}
		(Some(o), None) => Some(Event::Open(o.0, o.1)),
		(None, Some(c)) => Some(Event::Close(c.0, c.1)),
		(None, None) => None,
	}
}

/// Split a (possibly partial, streaming) model response into reasoning and
/// answer text, stripping the reasoning tags.
///
/// The full text is reprocessed on every call, which is fine for streamed
/// responses: as soon as a complete tag arrives it is placed correctly. A
/// trailing partial tag (e.g. `<thi`) is left in the output of the current
/// phase and corrected on the next tick once the rest of the tag arrives.
pub fn split_reasoning(text: &str, format: &ReasoningFormat) -> ReasoningSplit {
	let mut think = String::new();
	let mut answer = String::new();
	let mut in_think = false;
	let mut cursor = 0usize;
	let bytes = text.len();

	while cursor < bytes {
		let rest = &text[cursor..];
		match next_event(rest, format) {
			None => {
				// No more tags: dump the remainder to the active section.
				if in_think {
					think.push_str(rest);
				} else {
					answer.push_str(rest);
				}
				cursor = bytes;
			}
			Some(Event::Open(pos, len)) => {
				let before = &rest[..pos];
				if in_think {
					think.push_str(before);
				} else {
					answer.push_str(before);
				}
				cursor += pos + len;
				in_think = true;
			}
			Some(Event::Close(pos, len)) => {
				let before = &rest[..pos];
				// Closing-only case: reasoning began without an opening tag
				// (e.g. Qwen-235B-Thinking-2507). Everything before is reasoning.
				if in_think {
					think.push_str(before);
				} else {
					think.push_str(before);
				}
				cursor += pos + len;
				in_think = false;
			}
		}
	}

	ReasoningSplit {
		think: strip_list_markers(&think),
		answer,
		in_think,
	}
}

/// Strip markdown list markers (`* `, `- `, `+ `) from the start of each
/// line. Used to clean reasoning text before display so bullet markers
/// from the model's markdown output don't leak into the think block.
fn strip_list_markers(text: &str) -> String {
	let mut out = String::with_capacity(text.len());
	let mut lines = text.lines().peekable();
	while let Some(line) = lines.next() {
		let cleaned = strip_list_marker(line);
		if lines.peek().is_some() {
			out.push_str(cleaned);
			out.push('\n');
		} else {
			out.push_str(cleaned);
		}
	}
	out
}

/// Strip a single markdown list marker (`* `, `- `, `+ `) from the
/// start of a line, preserving any remaining indentation.
fn strip_list_marker(line: &str) -> &str {
	let trimmed = line.trim_start();
	let rest = trimmed.strip_prefix("* ")
		.or_else(|| trimmed.strip_prefix("- "))
		.or_else(|| trimmed.strip_prefix("+ "));
	match rest {
		Some(r) => {
			let leading_ws = line.len() - trimmed.len();
			let marker_len = trimmed.len() - r.len();
			&line[leading_ws + marker_len..]
		}
		None => line,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn test_strip_list_markers_removes_asterisk() {
		let input = "*   Input: \"test\"\n*   Context: nothing";
		let result = strip_list_markers(input);
		assert_eq!(result, "  Input: \"test\"\n  Context: nothing");
	}

	#[test]
	fn test_strip_list_markers_removes_dash() {
		let input = "- item one\n- item two";
		let result = strip_list_markers(input);
		assert_eq!(result, "item one\nitem two");
	}

	#[test]
	fn test_strip_list_markers_removes_plus() {
		let input = "+ first\n+ second";
		let result = strip_list_markers(input);
		assert_eq!(result, "first\nsecond");
	}

	#[test]
	fn test_strip_list_markers_preserves_non_list_lines() {
		let input = "Hello world\n* a list item\nJust text";
		let result = strip_list_markers(input);
		assert_eq!(result, "Hello world\na list item\nJust text");
	}

	#[test]
	fn test_strip_list_markers_preserves_indentation() {
		let input = "    *   indented item";
		let result = strip_list_markers(input);
		assert_eq!(result, "  indented item");
	}

	#[test]
	fn test_strip_list_markers_empty_input() {
		assert_eq!(strip_list_markers(""), "");
	}
}
