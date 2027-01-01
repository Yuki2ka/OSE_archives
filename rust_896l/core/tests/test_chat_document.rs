use singletext_core::backend::SyncBackend;
use singletext_core::chat_document::MessageBackend;
use singletext_core::chatml_parser::{END, START};

fn sample() -> String {
	format!(
		"{START}system\nIntro\n\nmain.rs\n```rust\nfn main() {{}}\n```\n{END}\n{START}user\nRun it\n{END}\n"
	)
}

#[test]
fn message_document_is_source_of_truth() {
	let mut backend = MessageBackend::new(&sample());
	assert_eq!(backend.messages().len(), 2);
	let first = backend.messages()[0].id.clone();

	backend.edit_message_content(&first, 0, 0, "FAST ");

	assert!(backend.messages()[0].content_str().starts_with("FAST Intro"));
	assert!(backend.text().contains("FAST Intro"));
	assert_eq!(backend.document.tree().messages[0].id, first);
}

#[test]
fn message_edits_do_not_parse_until_view_requested() {
	let mut backend = MessageBackend::new(&sample());
	let first = backend.messages()[0].id.clone();
	let _ = backend.document.tree();
	let parses = backend.document.stats.tree_parses;

	for _ in 0..20 {
		backend.edit_message_content(&first, 0, 0, "x");
	}

	assert_eq!(backend.document.stats.tree_parses, parses);
	let _ = backend.document.tree();
	assert_eq!(backend.document.stats.tree_parses, parses + 1);
}

#[test]
fn block_body_edits_write_back_to_owning_message() {
	let mut backend = MessageBackend::new(&sample());
	let block = backend.scan()[0].clone();
	let parses = backend.document.stats.tree_parses;

	backend.edit_block_body(&block.id, 0, 0, "// edited\n");

	assert!(backend.messages()[0].content_str().contains("// edited\nfn main"));
	assert_eq!(backend.document.stats.tree_parses, parses);
}

#[test]
fn role_move_delete_preserve_ids() {
	let mut backend = MessageBackend::new(&sample());
	let first = backend.messages()[0].id.clone();
	let second = backend.messages()[1].id.clone();

	assert!(backend.set_message_role(&first, "assistant"));
	assert!(backend.move_message(&first, 1));
	assert_eq!(backend.messages()[1].id, first);
	assert_eq!(backend.document.tree().messages[1].role, "assistant");

	assert!(backend.delete_message(&second));
	assert_eq!(backend.messages().len(), 1);
	assert_eq!(backend.messages()[0].id, first);
	assert!(!backend.text().contains("Run it"));
}

/// The absolute-offset `apply_edit` fast path must route into a message's gap
/// buffer without serializing or re-parsing the whole document — this is the
/// core perf property of Option A.
#[test]
fn generic_apply_edit_routes_into_message_without_serialize() {
	let mut backend = MessageBackend::new(&sample());
	// Warm up the tree so we can read the first message's body range.
	let tree = backend.document.tree();
	let first = &tree.messages[0];
	let body_start = first.body_start;

	let serializes = backend.document.stats.serializes;
	let parses = backend.document.stats.tree_parses;

	// 50 keystrokes typed in the middle of the first message, driven through
	// the generic trait path.
	let mut pos = body_start + 2;
	for ch in "ABCDEFGHIJKLMNOPQRSTUVWXYZ".chars().cycle().take(50) {
		backend.apply_edit(pos, pos, &ch.to_string());
		pos += ch.len_utf8();
	}

	assert_eq!(backend.document.stats.serializes, serializes, "no full serialize on message-body edits");
	assert_eq!(backend.document.stats.tree_parses, parses, "no re-parse on message-body edits");
	let text = backend.text();
	assert!(text.contains("AB"), "inserted keystrokes appear in serialized doc");
	assert!(
		text[body_start + 2..].starts_with("AB"),
		"insert landed at the caret position"
	);
}

/// LLM-style streaming: appending tokens to the end of the last message must
/// stay inside that message and grow its gap buffer without full re-serialization
/// per token.
#[test]
fn streaming_append_stays_in_last_message() {
	let mut backend = MessageBackend::new(&sample());
	let tree = backend.document.tree();
	let last = tree.messages.last().unwrap();
	let last_id = last.id.clone();
	let mut body_end = last.body_end;

	let serializes = backend.document.stats.serializes;
	let parses = backend.document.stats.tree_parses;

	let snippet = "streamed token chunk\n";
	for _ in 0..40 {
		backend.apply_edit(body_end, body_end, snippet);
		body_end += snippet.len();
	}

	assert_eq!(backend.document.stats.serializes, serializes, "no full serialize per streamed token");
	assert_eq!(backend.document.stats.tree_parses, parses, "no re-parse per streamed token");
	assert!(backend.messages()[1].content_str().contains("streamed token chunk"));
	assert!(backend.text().contains("streamed token chunk"));
}

/// Deleting text within a message body (the non-insert case) must also avoid a
/// full-document serialize.
#[test]
fn message_deletion_does_not_serialize() {
	let mut backend = MessageBackend::new(&sample());
	let first = backend.messages()[0].id.clone();
	backend.edit_message_content(&first, 0, 5, "");
	let serializes = backend.document.stats.serializes;
	let parses = backend.document.stats.tree_parses;

	for _ in 0..10 {
		backend.edit_message_content(&first, 0, 1, "");
	}

	assert_eq!(backend.document.stats.serializes, serializes);
	assert_eq!(backend.document.stats.tree_parses, parses);
	assert!(!backend.messages()[0].content_str().starts_with("Intro"));
}
