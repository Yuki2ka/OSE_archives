//! GUI + system stress scenario — a **backend- and GUI-independent** scripted
//! workload for the on-screen stress-test button.
//!
//! A [`StressScenario`] is just a list of [`StressOp`]s describing *typical*
//! editor/chat activities:
//!   - loading a document,
//!   - appending a big markdown message with several long code blocks,
//!   - LLM-style streaming (fast paste) into a fresh assistant message,
//!   - pasting into the middle of a message body,
//!   - editing inside a fenced code block,
//!   - reordering messages, deleting a message.
//!
//! It does **not** touch any backend or GUI type. The app's stress driver
//! (in `app.rs`) executes each op through `SingleTextApp`'s *real* edit methods
//! (`append_chat_message`, `apply_message_body_edit`, `apply_transaction`,
//! `move_message`, `delete_message`), so the exact same scenario runs on the
//! piece-table, slot, or message backend and produces comparable wall-time.
//!
//! A [`RefModel`] replays the same ops against a `ChatDocument` (the message
//! backend's canonical serializer) to predict the final ChatML text, giving a
//! strong end-to-end correctness check on whichever backend is selected.

use crate::chat_document::{ChatDocument, MessageRecord};
use crate::chatml_parser::{END, START};

// Keep the GUI stress button interactive.  Scale 1 now uses roughly half the
// streamed work and markdown-line iterations while preserving every edit class
// and the eight completed block cards expected by the GUI regression tests.
const CODE_LINES_PER_BLOCK: usize = 10;
const STREAM_TURNS_PER_SCALE: usize = 1;
const STREAM_CHUNKS_PER_TURN: usize = 6;
const FINAL_STREAM_CHUNKS: usize = 4;

/// A single scripted operation. `index` values refer to the message/block
/// position *at the time the op executes*; the driver keeps the app and the
/// reference model in lock-step so the indices always agree.
#[derive(Clone, Debug)]
pub enum StressOp {
	/// Replace the whole document with the given ChatML/Markdown text.
	Load(String),
	/// Append a new message (structural). `content` may contain markdown + fences.
	AppendMessage {
		role: String,
		content: String,
	},
	/// Stream chunks into the LAST message body — the same pattern LLM
	/// inference uses. `chunks` are appended in order.
	StreamIntoLast {
		chunks: Vec<String>,
	},
	/// Insert `text` at byte offset `at` inside a message body.
	EditMessage {
		index: usize,
		at: usize,
		text: String,
	},
	/// Insert `text` at byte offset `at` inside a fenced code block's body.
	EditBlockBody {
		index: usize,
		at: usize,
		text: String,
	},
	/// Move a message (by current index) up/down `by` positions.
	MoveMessage {
		index: usize,
		by: isize,
	},
	/// Delete a message (by current index).
	DeleteMessage {
		index: usize,
	},
}

/// A named, ordered stress scenario.
#[derive(Clone, Debug)]
pub struct StressScenario {
	pub label: String,
	pub ops: Vec<StressOp>,
}

impl StressScenario {
	/// Total number of discrete edit operations, counting each stream chunk as
	/// one edit. Used for per-op throughput reporting.
	pub fn total_edits(&self) -> usize {
		let mut n = 0usize;
		for op in &self.ops {
			n += match op {
				StressOp::StreamIntoLast { chunks } => chunks.len(),
				_ => 1,
			};
		}
		n
	}
}

/// Build a deterministic "all typical activities" scenario.
///
/// `scale` (1–5) controls volume: number of code blocks, message appends and
/// compact streamed chunks.
///
/// The big markdown with code blocks is placed in the *initial load* rather
/// than only appended, because the slot backend recognizes blocks created at
/// reset (and on reconcile) but not fences appended into a prose slot. Placing
/// it in the initial document guarantees every backend scans the same block
/// ordering, so the block-edit op targets the same block on all backends. The
/// append activity is still exercised by appending further messages (including
/// a second big-markdown message).
pub fn build_full_scenario(scale: usize) -> StressScenario {
	let scale = scale.max(1).min(5);
	let mut ops: Vec<StressOp> = Vec::new();

	// 1. Load a ChatML document whose first user message carries big markdown
	//    with several long fenced code blocks.
	ops.push(StressOp::Load(initial_doc(scale)));

	// 2. Append a second big-markdown message (exercises large append).
	ops.push(StressOp::AppendMessage {
		role: "user".to_string(),
		content: build_big_markdown(scale),
	});

	// 3. One compact assistant turn per scale, streamed like LLM inference.
	for turn in 0..(STREAM_TURNS_PER_SCALE * scale) {
		ops.push(StressOp::AppendMessage {
			role: "user".to_string(),
			content: format!(
				"Prompt {turn}: summarize the code above and list the three biggest bottlenecks."
			),
		});
		ops.push(StressOp::AppendMessage {
			role: "assistant".to_string(),
			content: String::new(),
		});
		let mut chunks = Vec::new();
		for c in 0..(STREAM_CHUNKS_PER_TURN * scale) {
			chunks.push(stream_snippet(c));
		}
		ops.push(StressOp::StreamIntoLast { chunks });
	}

	// 4. Paste a line into the middle of an existing message body (the initial
	//    big-markdown user message).
	ops.push(StressOp::EditMessage {
		index: 1,
		at: 3,
		text: "// NOTE: pasted into middle\n".to_string(),
	});

	// 5. Edit inside the first fenced code block (recognized by all backends).
	ops.push(StressOp::EditBlockBody {
		index: 0,
		at: 0,
		text: "// edited block body\n".to_string(),
	});

	// 6. Reorder: move an early message down one position.
	ops.push(StressOp::MoveMessage { index: 1, by: 1 });

	// 7. Compact final streamed answer, then delete a middle message.
	ops.push(StressOp::AppendMessage {
		role: "user".to_string(),
		content: "Wrap up: give the final verdict.".to_string(),
	});
	ops.push(StressOp::AppendMessage {
		role: "assistant".to_string(),
		content: String::new(),
	});
	let mut final_chunks = Vec::new();
	for c in 0..(FINAL_STREAM_CHUNKS * scale) {
		final_chunks.push(final_stream_snippet(c));
	}
	ops.push(StressOp::StreamIntoLast { chunks: final_chunks });
	ops.push(StressOp::DeleteMessage { index: 3 });

	let label = format!("full-{:?} (scale {})", ops.len(), scale);
	StressScenario { label, ops }
}

/// Initial ChatML document: a system message + a user message containing big
/// markdown with `scale`×3 long code blocks (present at reset so all backends
/// recognize them).
fn initial_doc(scale: usize) -> String {
	format!(
		"{START}system\nYou are a concise, careful assistant.\n{END}\n{START}user\n{big}\n{END}\n",
		big = build_big_markdown(scale),
	)
}

/// Big markdown with `scale` rounds × 3 languages, each with long code blocks.
fn build_big_markdown(scale: usize) -> String {
	let mut s = String::from("# System Setup Guide\n\n");
	for (lang, title) in [("rust", "Rust backend"), ("python", "Python pipeline"), ("js", "JS frontend")] {
		for b in 0..scale {
			s.push_str(&format!("## {title} — component {b}\n\n"));
			s.push_str("Below is the reference implementation plus review notes.\n\n");
			s.push_str(&format!("```{lang}\n"));
			for i in 0..(CODE_LINES_PER_BLOCK * scale) {
				s.push_str(&code_line(lang, i));
			}
			s.push_str("```\n\n");
		}
	}
	s.push_str("## Conclusion\n\nAll systems reviewed; see per-component notes.\n");
	s
}

fn code_line(lang: &str, i: usize) -> String {
	match lang {
		"rust" => format!("    let value_{i} = compute(&ctx); // record {i}\n"),
		"python" => {
			format!(
				"    result_{i} = process(items[{i}], config=cfg, verbose=True)  # item {i}\n"
			)
		}
		_ => format!("  const item{i} = await store.get({i}, {{ recursive: true }}); // {i}\n"),
	}
}

/// A compact LLM streaming chunk (prose plus two complete fenced blocks per
/// six-chunk response). This preserves the scale-1 final visible block count
/// while cutting visual stream updates in half.
fn stream_snippet(i: usize) -> String {
	const LINES: [&str; 6] = [
		"The implementation looks correct overall.\n",
		"I found a few bottlenecks worth addressing:\n\n",
		"  1. The inner loop recomputes the hash every iteration.\n  2. Memory is re-allocated per batch instead of pooled.\n",
		"  3. The fallback path is quadratic in the worst case.\n\nHere is a compact revised hot path:\n```rust\npub fn fast(items: &[Item]) -> Vec<&Item> {\n    items.iter().filter(|it| it.active).collect()\n}\n```\n\n",
		"A matching small Python path:\n```python\ndef fast(items):\n    return [item for item in items if item.active]\n```\n\n",
		"Let me know if you'd like it tuned to your data size.\n",
	];
	LINES[i % LINES.len()].to_string()
}

/// The final answer remains fence-free so the document ends with exactly the
/// completed cards that were exercised by the main streamed reply.
fn final_stream_snippet(i: usize) -> String {
	const LINES: [&str; 4] = [
		"Final summary: the structure is sound.\n",
		"Prioritize the hot loop and allocation path first.\n",
		"Measure the fallback path before changing its API.\n",
		"Verdict: optimize incrementally and keep the current tests.\n",
	];
	LINES[i % LINES.len()].to_string()
}

// ─── Reference model ─────────────────────────────────────────────────────────

/// Replays a scenario against a `ChatDocument` (the message backend's canonical
/// serializer) to predict the exact final ChatML text. The driver compares this
/// to `backend.text()` after the run for an end-to-end correctness check.
pub struct RefModel {
	doc: ChatDocument,
}

impl RefModel {
	pub fn new() -> Self {
		Self {
			doc: ChatDocument::default(),
		}
	}

	/// Apply one scenario op to the reference model.
	pub fn apply(&mut self, op: &StressOp) {
		match op {
			StressOp::Load(text) => self.doc.reset_chatml(text),

			StressOp::AppendMessage { role, content } => {
				let id = format!("m:ref:{}", self.doc.messages.len());
				self.doc.messages.push(MessageRecord::new(id, role.clone(), content.clone()));
				self.doc.revision += 1;
			}

			StressOp::StreamIntoLast { chunks } => {
				let Some(id) = self.doc.messages.last().map(|m| m.id.clone()) else {
					return;
				};
				let mut at = self.doc.messages.last().map(|m| m.content_len()).unwrap_or(0);
				for chunk in chunks {
					self.doc.edit_message_content(&id, at, at, chunk);
					at += chunk.len();
				}
			}

			StressOp::EditMessage { index, at, text } => {
				let Some(id) = self.doc.messages.get(*index).map(|m| m.id.clone()) else {
					return;
				};
				let at = (*at).min(self.doc.messages[*index].content_len());
				self.doc.edit_message_content(&id, at, at, text);
			}

			StressOp::EditBlockBody { index, at, text } => {
				let blocks = self.doc.scan_blocks();
				let Some(id) = blocks.get(*index).map(|b| b.id.clone()) else {
					return;
				};
				let _ = self.doc.edit_block_body(&id, *at, *at, text);
			}

			StressOp::MoveMessage { index, by } => {
				let Some(id) = self.doc.messages.get(*index).map(|m| m.id.clone()) else {
					return;
				};
				self.doc.move_message(&id, *by);
			}

			StressOp::DeleteMessage { index } => {
				let Some(id) = self.doc.messages.get(*index).map(|m| m.id.clone()) else {
					return;
				};
				self.doc.delete_message(&id);
			}
		}
	}

	/// Serialize the reference model to ChatML.
	pub fn serialize(&mut self) -> String {
		self.doc.to_chatml()
	}
}

impl Default for RefModel {
	fn default() -> Self {
		Self::new()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn scenario_is_nonempty_and_valid_indices() {
		for scale in 1..=3 {
			let sc = build_full_scenario(scale);
			assert!(!sc.ops.is_empty());
			// Every op must leave the reference model parseable.
			let mut refs = RefModel::new();
			for op in &sc.ops {
				refs.apply(op);
			}
			let out = refs.serialize();
			assert!(!out.is_empty(), "scale {scale} serializes non-empty");
			assert!(out.contains(START) && out.contains(END), "valid ChatML");
		}
	}

	#[test]
	fn streaming_into_last_message_grows_it() {
		let mut refs = RefModel::new();
		refs.apply(&StressOp::Load(initial_doc(1)));
		refs.apply(&StressOp::AppendMessage {
			role: "assistant".to_string(),
			content: String::new(),
		});
		let before = refs.doc.messages.last().unwrap().content_len();
		refs.apply(&StressOp::StreamIntoLast {
			chunks: vec!["a".to_string(), "b".to_string(), "c".to_string()],
		});
		let after = refs.doc.messages.last().unwrap().content_len();
		assert_eq!(after, before + 3);
	}
}
