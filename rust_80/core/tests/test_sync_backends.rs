//! Unit tests ported from `test-sync-backends.test.mjs`.
//!
//! Every test runs against BOTH backends (piece and slot) and verifies
//! identical behaviour, so a future architecture change can be regression-checked.

use singletext_core::backend::SyncBackend;
use singletext_core::piece_backend::PieceBackend;
use singletext_core::slot_backend::SlotBackend;

/// Helper: create a backend by kind string.
fn make_piece() -> PieceBackend {
    PieceBackend::new("")
}
fn make_slot() -> SlotBackend {
    SlotBackend::new()
}

const DOC: &str = "Overview\n\nAlpha\n```\ncode A\n```\n\nBeta\n```\ncode B\n```\n";

// =========================================================================
// [1] prose / block offset mapping (no overlap, round-trip)
// =========================================================================
#[test]
fn t1_piece_block_offset_mapping() {
    block_offset_mapping(&mut make_piece(), "piece");
}
#[test]
fn t1_slot_block_offset_mapping() {
    block_offset_mapping(&mut make_slot(), "slot");
}
fn block_offset_mapping(b: &mut dyn SyncBackend, kind: &str) {
    b.reset(DOC);
    assert_eq!(b.text(), DOC, "{}: text round-trips", kind);
    let blocks = b.scan();
    assert_eq!(blocks.len(), 2, "{}: two blocks", kind);
    let a = &blocks[0];
    let bl = &blocks[1];
    assert!(
        a.body_start < a.body_end && bl.body_start < bl.body_end,
        "{}: positive body ranges",
        kind
    );
    assert!(
        a.body_end <= bl.body_start,
        "{}: blocks do not overlap",
        kind
    );
    let text = b.text();
    assert_eq!(
        &text[a.body_start..a.body_end],
        "code A",
        "{}: block A body correct",
        kind
    );
    assert_eq!(
        &text[bl.body_start..bl.body_end],
        "code B",
        "{}: block B body correct",
        kind
    );
}

// =========================================================================
// [2] live per-keystroke sync (block edit reflects in source)
// =========================================================================
#[test]
fn t2_piece_live_keystroke_sync() {
    live_keystroke_sync(&mut make_piece(), "piece");
}
#[test]
fn t2_slot_live_keystroke_sync() {
    live_keystroke_sync(&mut make_slot(), "slot");
}
fn live_keystroke_sync(b: &mut dyn SyncBackend, kind: &str) {
    b.reset(DOC);
    let mut log = Vec::new();
    for ch in "XYZ".chars() {
        let blocks = b.scan();
        let body_end = blocks[0].body_end;
        b.apply_edit(body_end, body_end, &ch.to_string());
        let blocks = b.scan();
        let text = b.text();
        log.push(text[blocks[0].body_start..blocks[0].body_end].to_string());
    }
    assert_eq!(
        log.join("|"),
        "code AX|code AXY|code AXYZ",
        "{}: progressive block->source",
        kind
    );
}

// =========================================================================
// [3] delete key sync (incl. equal-adjacent chars — the intermittent bug)
// =========================================================================
#[test]
fn t3_fallback_diff_equal_adjacent() {
    use singletext_core::app::SingleTextApp;
    let (start, end, inserted) = SingleTextApp::fallback_diff("book", "bok");
    assert_eq!(start, 2, "deriveDelta: delete at correct start");
    assert_eq!(end, 3, "deriveDelta: delete at correct end");
    assert_eq!(inserted, "", "deriveDelta: deletion has empty insert");
}

#[test]
fn t3_piece_delete_equal_adjacent_chars() {
    delete_equal_adjacent_chars(&mut make_piece(), "piece");
}
#[test]
fn t3_slot_delete_equal_adjacent_chars() {
    delete_equal_adjacent_chars(&mut make_slot(), "slot");
}
fn delete_equal_adjacent_chars(b: &mut dyn SyncBackend, kind: &str) {
    b.reset(DOC);
    let blocks = b.scan();
    let body_start = blocks[0].body_start;
    // delete the 2nd char of "code A" ('o' at body pos 1) -> must not be dropped
    b.apply_edit(body_start + 1, body_start + 2, "");
    let blocks = b.scan();
    let text = b.text();
    assert_eq!(
        &text[blocks[0].body_start..blocks[0].body_end],
        "cde A",
        "{}: delete equal-adjacent char syncs",
        kind
    );
}

// =========================================================================
// [4] block name sync via source rename
// =========================================================================
#[test]
fn t4_piece_block_name_sync() {
    block_name_sync(&mut make_piece(), "piece");
}
#[test]
fn t4_slot_block_name_sync() {
    block_name_sync(&mut make_slot(), "slot");
}
fn block_name_sync(b: &mut dyn SyncBackend, kind: &str) {
    b.reset(DOC);
    let text = b.text();
    let i = text.find("Alpha").unwrap();
    b.apply_edit(i, i + 5, "Gamma");
    assert_eq!(
        b.text(),
        DOC.replace("Alpha", "Gamma"),
        "{}: rename keeps text correct",
        kind
    );
    let blocks = b.scan();
    assert_eq!(
        blocks[0].name, "Gamma",
        "{}: block name updated to Gamma",
        kind
    );
}

// =========================================================================
// [5] name length changes (shorten / lengthen)
// =========================================================================
#[test]
fn t5_piece_name_length_changes() {
    name_length_changes(&mut make_piece(), "piece");
}
#[test]
fn t5_slot_name_length_changes() {
    name_length_changes(&mut make_slot(), "slot");
}
fn name_length_changes(b: &mut dyn SyncBackend, kind: &str) {
    b.reset(DOC);

    // Alpha -> Z (shorten)
    let text = b.text();
    let i = text.find("Alpha").unwrap();
    b.apply_edit(i, i + 5, "Z");
    let blocks = b.scan();
    assert_eq!(blocks[0].name, "Z", "{}: name shorten Alpha->Z", kind);

    // Z -> Zebra (lengthen)
    let text = b.text();
    let i = text.find("Z\n").unwrap();
    b.apply_edit(i, i + 1, "Zebra");
    let blocks = b.scan();
    assert_eq!(blocks[0].name, "Zebra", "{}: name lengthen Z->Zebra", kind);

    // body edit still works after renames
    let blocks = b.scan();
    let body_start = blocks[0].body_start;
    b.apply_edit(body_start, body_start, "X");
    let blocks = b.scan();
    let text = b.text();
    assert_eq!(
        &text[blocks[0].body_start..blocks[0].body_end],
        "Xcode A",
        "{}: body edit still works after renames",
        kind
    );
}

// =========================================================================
// [6] unnamed -> set new name (the reintroduced bug)
// =========================================================================
#[test]
fn t6_piece_unnamed_set_new_name() {
    unnamed_set_new_name(&mut make_piece(), "piece");
}
#[test]
fn t6_slot_unnamed_set_new_name() {
    unnamed_set_new_name(&mut make_slot(), "slot");
}
fn unnamed_set_new_name(b: &mut dyn SyncBackend, kind: &str) {
    b.reset(DOC);
    // delete whole name line incl trailing newline -> block becomes unnamed
    let text = b.text();
    let i = text.find("Alpha").unwrap();
    b.apply_edit(i, i + 6, "");
    let blocks = b.scan();
    assert_eq!(
        blocks[0].unnamed, true,
        "{}: block becomes unnamed after name delete",
        kind
    );

    // insert new name before fence
    let text = b.text();
    let fence = text.find("```").unwrap();
    b.apply_edit(fence, fence, "Gamma\n");
    let blocks = b.scan();
    assert_eq!(
        blocks[0].name, "Gamma",
        "{}: new name set on previously-unnamed block",
        kind
    );
    assert!(
        b.text().starts_with("Overview\n\nGamma\n```"),
        "{}: new name placed before fence (got: {:?})",
        kind,
        &b.text()[..30.min(b.text().len())]
    );
}

// =========================================================================
// [7] delete touching name/fence boundary
// =========================================================================
#[test]
fn t7_piece_delete_touching_boundary() {
    delete_touching_boundary(&mut make_piece(), "piece");
}
#[test]
fn t7_slot_delete_touching_boundary() {
    delete_touching_boundary(&mut make_slot(), "slot");
}
fn delete_touching_boundary(b: &mut dyn SyncBackend, kind: &str) {
    // delete last char of name "Alpha" -> "Alph"
    b.reset(DOC);
    b.apply_edit(14, 15, "");
    let blocks = b.scan();
    assert_eq!(
        blocks[0].name, "Alph",
        "{}: delete last char of name -> name Alph",
        kind
    );

    // delete newline before name (offset 9..10)
    b.reset(DOC);
    b.apply_edit(9, 10, "");
    let blocks = b.scan();
    assert_eq!(
        blocks[0].name, "Alpha",
        "{}: delete newline before name -> name Alpha",
        kind
    );
}

// =========================================================================
// [8] backend parity on a mixed edit sequence
// =========================================================================
#[test]
fn t8_backend_parity_mixed_sequence() {
    let piece_result = mixed_sequence(&mut make_piece());
    let slot_result = mixed_sequence(&mut make_slot());
    assert_eq!(
        piece_result, slot_result,
        "slot and piece identical on mixed sequence\npiece: {}\nslot:  {}",
        piece_result, slot_result
    );
}
fn mixed_sequence(b: &mut dyn SyncBackend) -> String {
    b.reset(DOC);

    // insert XY at body start
    let blocks = b.scan();
    let body_start = blocks[0].body_start;
    b.apply_edit(body_start, body_start, "XY");

    // delete first char of body
    let blocks = b.scan();
    let body_start = blocks[0].body_start;
    b.apply_edit(body_start, body_start + 1, "");

    // rename Alpha -> Zeta
    let text = b.text();
    let i = text.find("Alpha").unwrap();
    b.apply_edit(i, i + 5, "Zeta");

    // shorten Zeta -> Zet
    let text = b.text();
    let i = text.find("Zeta").unwrap();
    b.apply_edit(i + 3, i + 4, "");

    let blocks = b.scan();
    let text = b.text();
    blocks
        .iter()
        .map(|s| {
            let body = &text[s.body_start..s.body_end];
            format!("{}={}", s.name, body)
        })
        .collect::<Vec<_>>()
        .join("  ")
}

// =========================================================================
// [10] Unicode and Multilingual Script Handling
// =========================================================================
const UNI_DOC: &str = "Привет\n\n中文ブロック\n```\ncontent: 中国、日本、한국\n```\n\nمرحبا\n```\ncontent: السلام عليكم\n```\n";

#[test]
fn t10_piece_unicode_round_trip() {
    unicode_round_trip(&mut make_piece(), "piece");
}
#[test]
fn t10_slot_unicode_round_trip() {
    unicode_round_trip(&mut make_slot(), "slot");
}
fn unicode_round_trip(b: &mut dyn SyncBackend, kind: &str) {
    b.reset(UNI_DOC);
    assert_eq!(b.text(), UNI_DOC, "{}: multilingual text round-trips", kind);
    let blocks = b.scan();
    assert_eq!(blocks.len(), 2, "{}: two multilingual blocks scanned", kind);
    assert_eq!(blocks[0].name, "中文ブロック", "{}: scanned block 0 name is correct", kind);
    assert_eq!(blocks[1].name, "مرحبا", "{}: scanned block 1 name is correct", kind);

    let text = b.text();
    assert_eq!(&text[blocks[0].body_start..blocks[0].body_end], "content: 中国、日本、한국", "{}: block 0 body correct", kind);
    assert_eq!(&text[blocks[1].body_start..blocks[1].body_end], "content: السلام عليكم", "{}: block 1 body correct", kind);
}

// =========================================================================
// [11] Splitting/Bisection Safety with Multi-byte Characters (Emoji)
// =========================================================================
#[test]
fn t11_piece_multibyte_split_safety() {
    multibyte_split_safety(&mut make_piece(), "piece");
}
#[test]
fn t11_slot_multibyte_split_safety() {
    multibyte_split_safety(&mut make_slot(), "slot");
}
fn multibyte_split_safety(b: &mut dyn SyncBackend, kind: &str) {
    let emoji_doc = "hello 😀 world";
    b.reset(emoji_doc);

    let idx = emoji_doc.find("😀").unwrap();
    // Index inside the 4-byte UTF-8 emoji: idx + 1
    // Any edit inside must snap safely and not panic, preserving the emoji.
    b.apply_edit(idx + 1, idx + 1, "X");
    
    let result = b.text();
    assert!(result.contains("😀"), "{}: emoji must stay fully intact", kind);
    assert!(result.contains("X"), "{}: insertion must be applied", kind);
}
