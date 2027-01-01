//! Message-first document model and backend adapter (v60).
//!
//! `ChatDocument` owns `MessageRecord[]` and treats ChatML as a serializer/view.
//! `MessageBackend` implements the existing `SyncBackend` trait so the current
//! app, explorer, and benchmarks can continue to use the old backend protocol.
//!
//! Rust strings and V8 strings are already fast for many realistic workloads;
//! this module therefore avoids over-engineering per-message piece/slot storage
//! until profiling proves it is necessary.  The main win is architectural:
//! edits are scoped to one message/block and expensive parse/render work can be
//! delayed by callers.

use crate::backend::{BackendKind, BackendStats, EditResult, SyncBackend};
use crate::chatml_parser::{parse as parse_chatml, Tree, END, START};
use crate::scanner::{scan_structure, FencedBlock};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessageRecord {
    pub id: String,
    pub role: String,
    pub content: String,
    pub blocks: Vec<String>,
    pub metadata: HashMap<String, String>,
    /// Text that followed this message's END marker in the source, before the
    /// next message began.  ChatML documents legitimately carry blank lines
    /// and commentary between turns; dropping it on every serialize would
    /// silently destroy the user's text and make MessageBackend disagree with
    /// the PieceTable and SyncPump backends, which preserve it.
    pub trailing: String,
}

impl MessageRecord {
    pub fn new(id: impl Into<String>, role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            role: role.into(),
            content: content.into(),
            blocks: Vec::new(),
            metadata: HashMap::new(),
            trailing: String::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MessageRange {
    body_start: usize,
    body_end: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BlockRange {
    message_id: String,
    rel_body_start: usize,
    rel_body_end: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatDocumentStats {
    pub message_edits: usize,
    pub chatml_edits: usize,
    pub tree_parses: usize,
    pub serializes: usize,
}

#[derive(Clone, Debug)]
pub struct ChatDocument {
    pub messages: Vec<MessageRecord>,
    pub revision: u64,
    pub stats: ChatDocumentStats,
    /// Any text preceding the first message opener.
    pub prologue: String,
    raw_text: Option<String>,
    seq: usize,
    chatml_cache: Option<(u64, String)>,
    tree_cache: Option<(u64, Tree)>,
    previous_tree: Option<Tree>,
    message_ranges: HashMap<String, MessageRange>,
    block_ranges: HashMap<String, BlockRange>,
}

impl Default for ChatDocument {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl ChatDocument {
    pub fn new(messages: Vec<MessageRecord>) -> Self {
        let mut this = Self {
            messages,
            revision: 0,
            stats: ChatDocumentStats::default(),
            prologue: String::new(),
            raw_text: None,
            seq: 1,
            chatml_cache: None,
            tree_cache: None,
            previous_tree: None,
            message_ranges: HashMap::new(),
            block_ranges: HashMap::new(),
        };
        this.ensure_unique_message_ids();
        this
    }

    pub fn from_chatml(text: &str) -> Self {
        let mut doc = Self::default();
        doc.reset_chatml(text);
        doc
    }

    pub fn reset_chatml(&mut self, text: &str) {
        let tree = parse_chatml(text, self.previous_tree.as_ref());
        if tree.messages.is_empty() && !text.is_empty() {
            self.messages.clear();
            self.raw_text = Some(text.to_string());
            self.previous_tree = Some(tree);
            self.revision += 1;
            self.invalidate(true);
            return;
        }

        self.raw_text = None;
        // Anything before the first opener is a document prologue.
        self.prologue = tree
            .messages
            .first()
            .and_then(|msg| text.get(..msg.open_start))
            .unwrap_or_default()
            .to_string();
        self.messages = tree
            .messages
            .iter()
            .enumerate()
            .map(|(index, msg)| {
                let body = text
                    .get(msg.body_start..msg.body_end)
                    .unwrap_or_default()
                    .to_string();
                let mut record = MessageRecord::new(msg.id.clone(), msg.role.clone(), body);
                // Everything between this message's end and the next one's start.
                let gap_start = if msg.closed {
                    msg.close_end.unwrap_or(msg.body_end)
                } else {
                    msg.body_end
                };
                let gap_end = tree
                    .messages
                    .get(index + 1)
                    .map(|next| next.open_start)
                    .unwrap_or_else(|| text.len());
                if gap_end > gap_start {
                    record.trailing = text.get(gap_start..gap_end).unwrap_or_default().to_string();
                }
                record
            })
            .collect();
        self.ensure_unique_message_ids();
        self.previous_tree = Some(tree);
        self.revision += 1;
        self.invalidate(false);
    }

    pub fn to_chatml(&mut self) -> String {
        if let Some(raw) = &self.raw_text {
            return raw.clone();
        }
        if let Some((rev, cached)) = &self.chatml_cache {
            if *rev == self.revision {
                return cached.clone();
            }
        }

        let mut text = String::new();
        let mut ranges = HashMap::new();
        text.push_str(&self.prologue);
        for message in &self.messages {
            let role = if message.role.trim().is_empty() {
                "user"
            } else {
                message.role.trim()
            };
            text.push_str(START);
            text.push_str(role);
            text.push('\n');
            let body_start = text.len();
            text.push_str(&message.content);
            let body_end = body_start + message.content.len();
            if !message.content.is_empty()
                && !message.content.ends_with('\n')
                && !message.content.ends_with('\r')
            {
                // This newline belongs to the ChatML view, not Message.content.
                text.push('\n');
            }
            text.push_str(END);
            text.push('\n');
            text.push_str(&message.trailing);
            ranges.insert(message.id.clone(), MessageRange { body_start, body_end });
        }
        self.message_ranges = ranges;
        self.chatml_cache = Some((self.revision, text.clone()));
        self.stats.serializes += 1;
        text
    }

    pub fn tree(&mut self) -> Tree {
        if let Some((rev, cached)) = &self.tree_cache {
            if *rev == self.revision {
                return cached.clone();
            }
        }
        let text = self.to_chatml();
        let mut tree = parse_chatml(&text, self.previous_tree.as_ref());
        self.stats.tree_parses += 1;
        if self.raw_text.is_none() {
            self.overlay_message_ids(&mut tree);
            self.attach_blocks_to_messages(&tree);
        }
        self.rebuild_ranges(&tree);
        self.previous_tree = Some(tree.clone());
        self.tree_cache = Some((self.revision, tree.clone()));
        tree
    }

    pub fn scan_blocks(&mut self) -> Vec<FencedBlock> {
        let text = self.to_chatml();
        let tree = self.tree();
        let mut blocks = scan_structure(&text);
        for (index, block) in blocks.iter_mut().enumerate() {
            if let Some(tree_block) = tree.blocks.iter().find(|b| {
                b.open_start == block.open_start
                    && b.body_start == block.body_start
                    && b.body_end == block.body_end
            }) {
                block.id = tree_block.id.clone();
            } else {
                block.id = format!("message-block-{index}");
            }
            block.mapping_valid = true;
            block._index = index;
        }
        blocks
    }

    pub fn edit_message_content(
        &mut self,
        message_id: &str,
        start: usize,
        end: usize,
        inserted: &str,
    ) -> EditResult {
        let idx = self.message_index(message_id);
        let len = self.messages[idx].content.len();
        let (s, e) = clamp_str_range(&self.messages[idx].content, start, end);
        let removed = self.messages[idx].content[s..e].to_string();
        if s == e && inserted.is_empty() {
            return edit_result(s, e, inserted, removed, true);
        }
        self.messages[idx].content.replace_range(s..e, inserted);
        let delta = inserted.len() as isize - (e as isize - s as isize);
        debug_assert!(self.messages[idx].content.len() == (len as isize + delta) as usize);
        self.shift_block_ranges_for_message_edit(message_id, s, e, delta);
        self.shift_message_ranges_for_edit(message_id, delta);
        self.revision += 1;
        self.stats.message_edits += 1;
        self.invalidate_views_only();
        edit_result(s, e, inserted, removed, true)
    }

    pub fn edit_block_body(
        &mut self,
        block_id: &str,
        start: usize,
        end: usize,
        inserted: &str,
    ) -> Option<EditResult> {
        if !self.block_ranges.contains_key(block_id) {
            let _ = self.tree();
        }
        let info = self.block_ranges.get(block_id)?.clone();
        let block_len = info.rel_body_end.saturating_sub(info.rel_body_start);
        let s = start.min(block_len);
        let e = end.clamp(s, block_len);
        let result = self.edit_message_content(
            &info.message_id,
            info.rel_body_start + s,
            info.rel_body_start + e,
            inserted,
        );
        if let Some(current) = self.block_ranges.get_mut(block_id) {
            current.rel_body_start = info.rel_body_start;
            current.rel_body_end = add_signed(info.rel_body_end, result.delta);
        }
        Some(EditResult { start: s, end: e, ..result })
    }

    pub fn apply_chatml_edit(&mut self, start: usize, end: usize, inserted: &str) -> EditResult {
        let old = self.to_chatml();
        let (s, e) = clamp_str_range(&old, start, end);
        let removed = old[s..e].to_string();
        if s == e && inserted.is_empty() {
            return edit_result(s, e, inserted, removed, true);
        }
        if let Some((message_id, body_start)) = self.message_for_text_range(s, e) {
            return self.edit_message_content(&message_id, s - body_start, e - body_start, inserted);
        }
        let mut new_text = String::with_capacity(old.len() + inserted.len());
        new_text.push_str(&old[..s]);
        new_text.push_str(inserted);
        new_text.push_str(&old[e..]);
        self.reset_chatml(&new_text);
        self.stats.chatml_edits += 1;
        edit_result(s, e, inserted, removed, true)
    }

    pub fn set_message_role(&mut self, message_id: &str, role: &str) -> bool {
        let idx = match self.messages.iter().position(|m| m.id == message_id) {
            Some(i) => i,
            None => return false,
        };
        self.messages[idx].role = if role.trim().is_empty() {
            "user".to_string()
        } else {
            role.trim().to_string()
        };
        self.revision += 1;
        self.invalidate_views_only();
        true
    }

    pub fn move_message(&mut self, message_id: &str, direction: isize) -> bool {
        let index = match self.messages.iter().position(|m| m.id == message_id) {
            Some(i) => i,
            None => return false,
        };
        let other = index as isize + direction;
        if other < 0 || other >= self.messages.len() as isize {
            return false;
        }
        self.messages.swap(index, other as usize);
        self.revision += 1;
        self.invalidate_views_only();
        true
    }

    pub fn delete_message(&mut self, message_id: &str) -> bool {
        let index = match self.messages.iter().position(|m| m.id == message_id) {
            Some(i) => i,
            None => return false,
        };
        self.messages.remove(index);
        self.revision += 1;
        self.invalidate_views_only();
        true
    }

    fn message_index(&self, message_id: &str) -> usize {
        self.messages
            .iter()
            .position(|m| m.id == message_id)
            .unwrap_or_else(|| panic!("unknown message id {message_id}"))
    }

    fn message_for_text_range(&mut self, start: usize, end: usize) -> Option<(String, usize)> {
        if self.raw_text.is_some() || self.messages.is_empty() {
            return None;
        }
        if self.message_ranges.is_empty() {
            let _ = self.to_chatml();
        }
        let ids: HashSet<&str> = self.messages.iter().map(|m| m.id.as_str()).collect();
        for (message_id, span) in &self.message_ranges {
            if start >= span.body_start && end <= span.body_end && ids.contains(message_id.as_str()) {
                return Some((message_id.clone(), span.body_start));
            }
        }
        let tree = self.tree();
        for (idx, msg) in tree.messages.iter().enumerate() {
            if idx < self.messages.len() && start >= msg.body_start && end <= msg.body_end {
                return Some((self.messages[idx].id.clone(), msg.body_start));
            }
        }
        None
    }

    fn overlay_message_ids(&mut self, tree: &mut Tree) {
        let mut old_to_new = HashMap::new();
        for (idx, parsed) in tree.messages.iter_mut().enumerate() {
            if let Some(message) = self.messages.get(idx) {
                old_to_new.insert(parsed.id.clone(), message.id.clone());
                parsed.id = message.id.clone();
                parsed.role = message.role.clone();
            }
        }
        for block in &mut tree.blocks {
            if let Some(new_id) = old_to_new.get(&block.message_id) {
                block.message_id = new_id.clone();
            }
            block.id = format!("{}:b:{}", block.message_id, block.index);
            block.message_role = tree
                .messages
                .iter()
                .find(|m| m.id == block.message_id)
                .map(|m| m.role.clone())
                .unwrap_or_else(|| block.message_role.clone());
        }
    }

    fn attach_blocks_to_messages(&mut self, tree: &Tree) {
        for message in &mut self.messages {
            message.blocks.clear();
        }
        for block in &tree.blocks {
            if let Some(message) = self.messages.iter_mut().find(|m| m.id == block.message_id) {
                message.blocks.push(block.id.clone());
            }
        }
    }

    fn rebuild_ranges(&mut self, tree: &Tree) {
        self.message_ranges.clear();
        let mut message_starts = HashMap::new();
        for message in &tree.messages {
            message_starts.insert(message.id.clone(), message.body_start);
            self.message_ranges.insert(
                message.id.clone(),
                MessageRange {
                    body_start: message.body_start,
                    body_end: message.body_end,
                },
            );
        }
        self.block_ranges.clear();
        for block in &tree.blocks {
            if let Some(body_start) = message_starts.get(&block.message_id) {
                self.block_ranges.insert(
                    block.id.clone(),
                    BlockRange {
                        message_id: block.message_id.clone(),
                        rel_body_start: block.body_start.saturating_sub(*body_start),
                        rel_body_end: block.body_end.saturating_sub(*body_start),
                    },
                );
            }
        }
    }

    fn shift_block_ranges_for_message_edit(
        &mut self,
        message_id: &str,
        start: usize,
        end: usize,
        delta: isize,
    ) {
        if delta == 0 || self.block_ranges.is_empty() {
            return;
        }
        for info in self.block_ranges.values_mut() {
            if info.message_id != message_id {
                continue;
            }
            if end <= info.rel_body_start {
                info.rel_body_start = add_signed(info.rel_body_start, delta);
                info.rel_body_end = add_signed(info.rel_body_end, delta);
            } else if start >= info.rel_body_end {
                // unchanged
            } else {
                info.rel_body_end = add_signed(info.rel_body_end, delta).max(info.rel_body_start);
            }
        }
    }

    fn shift_message_ranges_for_edit(&mut self, message_id: &str, delta: isize) {
        if delta == 0 || self.message_ranges.is_empty() {
            return;
        }
        let old_end = match self.message_ranges.get(message_id) {
            Some(span) => span.body_end,
            None => return,
        };
        for (id, span) in self.message_ranges.iter_mut() {
            if id == message_id {
                span.body_end = add_signed(span.body_end, delta).max(span.body_start);
            } else if span.body_start >= old_end {
                span.body_start = add_signed(span.body_start, delta);
                span.body_end = add_signed(span.body_end, delta);
            }
        }
    }

    fn invalidate(&mut self, keep_raw: bool) {
        if !keep_raw && self.raw_text.is_some() && !self.messages.is_empty() {
            self.raw_text = None;
        }
        self.chatml_cache = None;
        self.tree_cache = None;
        self.message_ranges.clear();
        self.block_ranges.clear();
    }

    fn invalidate_views_only(&mut self) {
        self.chatml_cache = None;
        self.tree_cache = None;
    }

    fn ensure_unique_message_ids(&mut self) {
        let mut used = HashSet::new();
        for index in 0..self.messages.len() {
            if self.messages[index].id.is_empty() || used.contains(&self.messages[index].id) {
                let role = self.messages[index].role.clone();
                self.messages[index].id = self.new_message_id(&role, &used);
            }
            used.insert(self.messages[index].id.clone());
        }
    }

    fn new_message_id(&mut self, role: &str, used: &HashSet<String>) -> String {
        let role = if role.trim().is_empty() { "user" } else { role.trim() };
        loop {
            let candidate = format!("m:{role}:{}", self.seq);
            self.seq += 1;
            if !used.contains(&candidate) {
                return candidate;
            }
        }
    }
}

fn add_signed(value: usize, delta: isize) -> usize {
    if delta >= 0 {
        value.saturating_add(delta as usize)
    } else {
        value.saturating_sub((-delta) as usize)
    }
}

fn clamp_str_range(text: &str, start: usize, end: usize) -> (usize, usize) {
    let mut s = start.min(text.len());
    while s > 0 && !text.is_char_boundary(s) {
        s -= 1;
    }
    let mut e = end.clamp(s, text.len());
    while e < text.len() && !text.is_char_boundary(e) {
        e += 1;
    }
    (s, e)
}

fn edit_result(start: usize, end: usize, inserted: &str, removed: String, ok: bool) -> EditResult {
    EditResult {
        start,
        end,
        inserted: inserted.to_string(),
        delta: inserted.len() as isize - (end as isize - start as isize),
        removed,
        ok,
    }
}

pub struct MessageBackend {
    pub document: ChatDocument,
    stats: BackendStats,
    cached_scan: Vec<FencedBlock>,
    cached_scan_revision: u64,
}

impl Default for MessageBackend {
    fn default() -> Self {
        Self::new("")
    }
}

impl MessageBackend {
    pub fn new(text: &str) -> Self {
        let mut document = ChatDocument::default();
        document.reset_chatml(text);
        Self {
            document,
            stats: BackendStats::default(),
            cached_scan: Vec::new(),
            cached_scan_revision: u64::MAX,
        }
    }

    pub fn messages(&self) -> &[MessageRecord] {
        &self.document.messages
    }

    fn record_result(&mut self, result: EditResult) -> EditResult {
        self.stats.offered += 1;
        if result.ok {
            self.stats.applied += 1;
        } else {
            self.stats.dropped += 1;
        }
        self.stats.ops += 1;
        result
    }
}

impl SyncBackend for MessageBackend {
    fn name(&self) -> &str {
        "MessageStore (Message[] authority)"
    }

    fn kind(&self) -> BackendKind {
        BackendKind::MessageStore
    }

    fn length(&self) -> usize {
        let mut clone = self.document.clone();
        clone.to_chatml().len()
    }

    fn text(&self) -> String {
        let mut clone = self.document.clone();
        clone.to_chatml()
    }

    fn slice(&self, start: usize, end: usize) -> String {
        let text = self.text();
        let (s, e) = clamp_str_range(&text, start, end);
        text[s..e].to_string()
    }

    fn reset(&mut self, text: &str) {
        self.document.reset_chatml(text);
        self.cached_scan_revision = u64::MAX;
    }

    fn scan(&mut self) -> Vec<FencedBlock> {
        if self.cached_scan_revision != self.document.revision {
            self.cached_scan = self.document.scan_blocks();
            self.cached_scan_revision = self.document.revision;
        }
        self.cached_scan.clone()
    }

    fn apply_edit(&mut self, start: usize, end: usize, inserted: &str) -> EditResult {
        let result = self.document.apply_chatml_edit(start, end, inserted);
        self.cached_scan_revision = u64::MAX;
        self.record_result(result)
    }

    fn stats(&self) -> BackendStats {
        self.stats.clone()
    }

    fn edit_message_content(
        &mut self,
        message_id: &str,
        start: usize,
        end: usize,
        inserted: &str,
    ) -> Option<EditResult> {
        let result = self.document.edit_message_content(message_id, start, end, inserted);
        self.cached_scan_revision = u64::MAX;
        Some(self.record_result(result))
    }

    fn edit_block_body(
        &mut self,
        block_id: &str,
        start: usize,
        end: usize,
        inserted: &str,
    ) -> Option<EditResult> {
        let result = self.document.edit_block_body(block_id, start, end, inserted)?;
        self.cached_scan_revision = u64::MAX;
        Some(self.record_result(result))
    }

    fn set_message_role(&mut self, message_id: &str, role: &str) -> bool {
        if self.document.set_message_role(message_id, role) {
            self.cached_scan_revision = u64::MAX;
            self.stats.ops += 1;
            true
        } else {
            false
        }
    }

    fn move_message(&mut self, message_id: &str, direction: isize) -> bool {
        if self.document.move_message(message_id, direction) {
            self.cached_scan_revision = u64::MAX;
            self.stats.ops += 1;
            true
        } else {
            false
        }
    }

    fn delete_message(&mut self, message_id: &str) -> bool {
        if self.document.delete_message(message_id) {
            self.cached_scan_revision = u64::MAX;
            self.stats.ops += 1;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chatml_parser::{END, START};

    fn sample() -> String {
        format!(
            "{START}system\nIntro\n\nmain.rs\n```rust\nfn main() {{}}\n```\n{END}\n{START}user\nRun it\n{END}\n"
        )
    }

    #[test]
    fn message_edits_are_lazy() {
        let mut backend = MessageBackend::new(&sample());
        let first = backend.document.messages[0].id.clone();
        let _ = backend.document.tree();
        let parses = backend.document.stats.tree_parses;
        backend.edit_message_content(&first, 0, 0, "FAST ");
        assert!(backend.document.messages[0].content.starts_with("FAST Intro"));
        assert_eq!(backend.document.stats.tree_parses, parses);
        assert!(backend.text().contains("FAST Intro"));
    }

    #[test]
    fn block_edits_write_back_to_message() {
        let mut backend = MessageBackend::new(&sample());
        let block = backend.scan()[0].clone();
        let parses = backend.document.stats.tree_parses;
        backend.edit_block_body(&block.id, 0, 0, "// edited\n");
        assert!(backend.document.messages[0].content.contains("// edited\nfn main"));
        assert_eq!(backend.document.stats.tree_parses, parses);
    }

    #[test]
    fn role_move_delete_keep_ids() {
        let mut backend = MessageBackend::new(&sample());
        let first = backend.document.messages[0].id.clone();
        let second = backend.document.messages[1].id.clone();
        assert!(backend.set_message_role(&first, "assistant"));
        assert!(backend.move_message(&first, 1));
        assert_eq!(backend.document.messages[1].id, first);
        assert_eq!(backend.document.tree().messages[1].role, "assistant");
        assert!(backend.delete_message(&second));
        assert_eq!(backend.document.messages.len(), 1);
        assert_eq!(backend.document.messages[0].id, first);
    }
}
