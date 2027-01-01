//! Regression tests for the slot-backend message-streaming fix.
//!
//! Previously the slot backend (SyncPump) could not correctly handle
//! message-first operations: streaming fenced-code markdown into an empty
//! assistant message corrupted the slot model (unclosed blocks / stale prose
//! slots), so subsequent edits truncated or mangled the document. The fix makes
//! the slot backend reconcile/rebuild from the canonical text when a prose slot
//! accumulates fenced-code markers.

use singletext_core::backend::SyncBackend;
use singletext_core::chatml_parser;
use singletext_core::slot_backend::SlotBackend;

fn count_messages(text: &str) -> usize {
	chatml_parser::parse(text, None).messages.len()
}

#[test]
fn stream_fenced_code_into_empty_assistant_then_append() {
	let mut b = SlotBackend::new();
	b.reset("<|im_start|>user\nhi\n<|im_end|>\n");

	// Append an empty assistant message.
	let end = b.length();
	b.apply_edit(end, end, "<|im_start|>assistant\n<|im_end|>\n");

	// Stream fenced-code markdown into the assistant body.
	let full = b.text();
	let tr = chatml_parser::parse(&full, None);
	let m = tr.messages.last().unwrap().clone();
	let abs = m.body_end;
	let stream = "The impl:\n```rust\nlet x = 1;\n```\nDone.\n";
	b.apply_edit(abs, abs, stream);

	let after_stream = b.text();
	assert_eq!(count_messages(&after_stream), 2, "user + assistant");
	assert!(
		after_stream.contains("```rust\nlet x = 1;\n```"),
		"fenced code survived streaming"
	);
	assert!(after_stream.contains("Done."), "trailing stream text survived");

	// Append a new user message; it must NOT be corrupted by the prior streaming.
	let end = b.length();
	b.apply_edit(end, end, "<|im_start|>user\nnext\n<|im_end|>\n");
	let final_text = b.text();
	assert_eq!(count_messages(&final_text), 3, "user + assistant + user");
	assert!(final_text.contains("next"), "appended message preserved");
}

#[test]
fn block_edit_after_streaming_does_not_truncate() {
	let mut b = SlotBackend::new();
	b.reset(
		"<|im_start|>user\n# H\n\n```rust\nlet a = 1;\n```\n\n```python\nx = 2\n```\n\nNote.\n<|im_end|>\n",
	);

	// Append an empty assistant and stream fenced content into it.
	let end = b.length();
	b.apply_edit(end, end, "<|im_start|>assistant\n<|im_end|>\n");
	let full = b.text();
	let tr = chatml_parser::parse(&full, None);
	let m = tr.messages.last().unwrap().clone();
	let stream = "More:\n```rust\nlet y = 2;\n```\nEnd.\n";
	b.apply_edit(m.body_end, m.body_end, stream);

	// Edit the first code block's body — must not truncate the document.
	let before_len = b.length();
	let blocks = b.scan();
	let b0 = blocks.first().expect("at least one block").clone();
	b.apply_edit(b0.body_start, b0.body_start, "// edited\n");

	let after = b.text();
	assert!(
		after.len() > before_len,
		"block edit must grow the doc (before={}, after={})",
		before_len,
		after.len()
	);
	assert!(after.contains("// edited"), "block edit applied");
	assert!(after.contains("End."), "streamed tail preserved");
	assert!(after.contains("<|im_start|>assistant"), "assistant message preserved");
}
