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

    assert!(backend.messages()[0].content.starts_with("FAST Intro"));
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

    assert!(backend.messages()[0].content.contains("// edited\nfn main"));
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
