use std::fs;
use std::path::PathBuf;

use singletext_core::backend::SyncBackend;
use singletext_core::chatml_parser::{parse, START, END};
use singletext_core::piece_backend::PieceBackend;
use singletext_core::explorer::file_blocks::{
    self, build_chunk, chunk_span, ext_for, fence_for, insertion_for, lang_for_ext,
    snap_outside_blocks,
};
use singletext_core::explorer::signatures::supports_signatures;
use singletext_core::explorer::store::AttachmentStore;
use singletext_core::explorer::{ExplorerEngine, MODE_FULL, MODE_MIXED, MODE_NONE, MODE_SIGNATURE};

fn doc(role: &str, body: &str) -> String {
    format!("{}{}\n{}\n{}\n", START, role, body, END)
}

const PY_SOURCE: &str = "def alpha(x):\n\treturn x\n\nclass Beta:\n\tdef gamma(self):\n\t\tpass\n";

#[test]
fn test_file_blocks_helpers() {
    assert_eq!(ext_for("a/b/x.PY"), "py");
    assert_eq!(ext_for("Makefile"), "makefile");
    assert_eq!(ext_for("archive.tar.gz"), "gz");

    assert_eq!(lang_for_ext("py"), "py");
    assert_eq!(lang_for_ext("unknown"), "");

    assert_eq!(fence_for("plain"), "```");
    assert_eq!(fence_for("uses ``` inside"), "````");
    assert_eq!(fence_for("````"), "`````");
}

#[test]
fn test_insert_delete_roundtrips() {
    let chunk = build_chunk("src/a.py", "print(1)", "py");
    let base = doc("user", "hello");
    let tree = parse(&base, None);
    let message = &tree.messages[0];
    
    let (pos, inserted, padded) = insertion_for(&base, message.body_end, &chunk);
    let edited = format!("{}{}{}", &base[..pos], inserted, &base[pos..]);
    
    let tree2 = parse(&edited, Some(&tree));
    let block = tree2.blocks.iter().find(|b| b.title == "src/a.py").expect("block not found");
    
    let span = chunk_span(&edited, block);
    let mut start = span.start;
    if padded && edited.as_bytes().get(start - 1) == Some(&b'\n') && edited.as_bytes().get(start - 2) == Some(&b'\n') {
        start -= 1;
    }
    let restored = format!("{}{}", &edited[..start], &edited[span.end..]);
    assert_eq!(restored, base);
}

#[test]
fn test_snap_outside_blocks() {
    let chunk = build_chunk("a.py", "print(1)", "py");
    let text = doc("user", &format!("top\n\n{}\n\nbottom", chunk));
    let tree = parse(&text, None);
    let message = &tree.messages[0];
    let block = &tree.blocks[0];
    
    let inside = (block.body_start + block.body_end) / 2;
    let snapped = snap_outside_blocks(inside, message, &tree.blocks, &text);
    let span = chunk_span(&text, block);
    assert_eq!(snapped, span.end);
    
    assert_eq!(
        snap_outside_blocks(message.body_start, message, &tree.blocks, &text),
        message.body_start
    );
}

#[test]
fn test_explorer_engine_cycles() {
    let temp_dir = std::env::temp_dir().join(format!("test_explorer_{}", fastrand::u64(..)));
    fs::create_dir_all(&temp_dir).unwrap();
    
    let py_file = temp_dir.join("mod.py");
    fs::write(&py_file, PY_SOURCE).unwrap();
    
    let sample = format!("{}{}\nterse\n{}\n{}{}\nlook at files\n{}\n", START, "system", END, START, "user", END);
    let mut backend = PieceBackend::new(&sample);
    
    let store_path = temp_dir.join("attachments.json");
    let store = AttachmentStore::new(Some(store_path));
    let engine = ExplorerEngine::new(temp_dir.clone(), store);
    
    let tree = parse(&backend.text(), None);
    let user_id = tree.messages.iter().find(|m| m.role == "user").unwrap().id.clone();
    
    // 1. none -> full
    let res = engine.set_mode(&mut backend, &py_file, &tree, &user_id, MODE_FULL, None);
    assert!(res.ok);
    assert_eq!(res.mode, MODE_FULL);
    assert_eq!(engine.mode_for(&py_file, &user_id), MODE_FULL);
    
    let tree_full = parse(&backend.text(), Some(&tree));
    let block = tree_full.blocks.iter().find(|b| b.title == "mod.py").unwrap();
    assert_eq!(backend.slice(block.body_start, block.body_end), PY_SOURCE);
    
    // 2. full -> signature
    let res_sig = engine.set_mode(&mut backend, &py_file, &tree_full, &user_id, MODE_SIGNATURE, None);
    assert!(res_sig.ok);
    assert_eq!(res_sig.mode, MODE_SIGNATURE);
    
    let text_sig = backend.text();
    assert!(text_sig.contains("def alpha(x)"));
    assert!(!text_sig.contains("return x"));
    
    // 3. signature -> none
    let tree_sig = parse(&backend.text(), Some(&tree_full));
    let res_none = engine.set_mode(&mut backend, &py_file, &tree_sig, &user_id, MODE_NONE, None);
    assert!(res_none.ok);
    assert_eq!(res_none.mode, MODE_NONE);
    assert_eq!(backend.text(), sample);
    
    // Clean up
    let _ = fs::remove_dir_all(temp_dir);
}
