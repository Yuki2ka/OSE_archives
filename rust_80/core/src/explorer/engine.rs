//! Ports explorer_engine.py to Rust.
//! Handles attach/detach transitions, next mode calculations, folder aggregates, and manual deletions reconciliation.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::backend::SyncBackend;
use crate::chatml_parser::{Block, Message, Tree};
use super::store::{Attachment, AttachmentStore};
use super::file_blocks;
use super::signatures;

pub const MODE_NONE: &str = "none";
pub const MODE_FULL: &str = "full";
pub const MODE_SIGNATURE: &str = "signature";
pub const MODE_MIXED: &str = "...";

#[derive(Clone, Debug)]
pub struct OpResult {
    pub ok: bool,
    pub changed: bool,
    pub mode: String,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct ExplorerEngine {
    pub working_root: PathBuf,
    pub store: AttachmentStore,
}

fn digest(text: &str) -> String {
    let mut h = 0x811c9dc5u32;
    for b in text.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(0x01000193);
    }
    format!("{:x}", h)
}

impl ExplorerEngine {
    pub fn new(working_root: PathBuf, store: AttachmentStore) -> Self {
        Self { working_root, store }
    }

    pub fn set_working_root(&mut self, root: PathBuf) {
        self.working_root = root;
    }

    pub fn display_path(&self, path: &Path) -> String {
        if let Ok(rel) = path.strip_prefix(&self.working_root) {
            return rel.to_string_lossy().replace('\\', "/");
        }
        path.to_string_lossy().replace('\\', "/")
    }

    pub fn abs_path(&self, display: &str) -> PathBuf {
        let path = PathBuf::from(display);
        if path.is_absolute() {
            path
        } else {
            self.working_root.join(path)
        }
    }

    pub fn mode_for(&self, abs_path: &Path, message_id: &str) -> String {
        if message_id.is_empty() {
            return "".to_string();
        }
        let display = self.display_path(abs_path);
        match self.store.get(&display, message_id) {
            Some(record) if record.mode != MODE_NONE => record.mode,
            _ => "".to_string(),
        }
    }

    pub fn folder_mode(&self, abs_folder: &Path, message_id: &str) -> String {
        if message_id.is_empty() {
            return "".to_string();
        }
        let prefix = self.display_path(abs_folder);
        let mut modes = HashSet::new();
        let all = self.store.all();
        for record in all {
            if record.message_id != message_id || record.mode == MODE_NONE {
                continue;
            }
            if record.path == prefix || record.path.starts_with(&format!("{}/", prefix)) {
                modes.insert(record.mode);
                if modes.len() > 1 {
                    return MODE_MIXED.to_string();
                }
            }
        }
        if modes.len() == 1 {
            modes.into_iter().next().unwrap()
        } else {
            "".to_string()
        }
    }

    pub fn attachments_for_message(&self, message_id: &str) -> Vec<Attachment> {
        let all = self.store.all();
        all.into_iter().filter(|r| r.message_id == message_id).collect()
    }

    pub fn external_paths(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        let all = self.store.all();
        for record in all {
            let path = Path::new(&record.path);
            if path.is_absolute() {
                seen.insert(record.path.clone());
            }
        }
        let mut list: Vec<String> = seen.into_iter().collect();
        list.sort();
        list
    }

    pub fn reconcile(&self, tree: &Tree) -> bool {
        let mut changed = false;
        let text_for_names = String::new();
        let mut blocks_by_key = HashSet::new();
        for block in &tree.blocks {
            // `chatml_parser::Block.title` is the fence info string (`rust`, `py`, ...),
            // while explorer chunks use the previous line as the display path.
            // The old code matched on `title`, so it never found an attached
            // chunk and every click re-attached another copy instead of cycling
            // full -> signature -> none.  Reconciliation without source text is
            // conservative; live mode changes use `_find_block` with backend text.
            blocks_by_key.insert(format!("{}|{}", block.message_id, block.title));
            if let Some(name) = block_display_path(&text_for_names, block) {
                blocks_by_key.insert(format!("{}|{}", block.message_id, name));
            }
        }
        let message_ids: HashSet<String> = tree.messages.iter().map(|m| m.id.clone()).collect();
        let all = self.store.all();
        for mut record in all {
            if record.mode == MODE_NONE {
                continue;
            }
            let key = format!("{}|{}", record.message_id, record.path);
            if !blocks_by_key.contains(&key) || !message_ids.contains(&record.message_id) {
                record.mode = MODE_NONE.to_string();
                self.store.put(record);
                changed = true;
            }
        }
        changed
    }

    pub fn next_mode(&self, abs_path: &Path, message_id: &str) -> String {
        let current = self.mode_for(abs_path, message_id);
        let ext = file_blocks::ext_for(&abs_path.to_string_lossy());
        let signature_ok = signatures::supports_signatures(&ext);
        
        if current.is_empty() || current == MODE_NONE {
            MODE_FULL.to_string()
        } else if current == MODE_FULL {
            if signature_ok {
                MODE_SIGNATURE.to_string()
            } else {
                MODE_NONE.to_string()
            }
        } else {
            MODE_NONE.to_string()
        }
    }

    pub fn cycle(
        &self,
        backend: &mut dyn SyncBackend,
        abs_path: &Path,
        tree: &Tree,
        message_id: &str,
        insert_at: Option<usize>,
    ) -> OpResult {
        let next = self.next_mode(abs_path, message_id);
        self.set_mode(backend, abs_path, tree, message_id, &next, insert_at)
    }

    pub fn set_mode(
        &self,
        backend: &mut dyn SyncBackend,
        abs_path: &Path,
        tree: &Tree,
        message_id: &str,
        target: &str,
        insert_at: Option<usize>,
    ) -> OpResult {
        if target != MODE_NONE && target != MODE_FULL && target != MODE_SIGNATURE {
            return OpResult {
                ok: false,
                changed: false,
                mode: MODE_NONE.to_string(),
                message: format!("unknown mode {}", target),
            };
        }
        let display = self.display_path(abs_path);
        let record = self.store.get(&display, message_id);
        let current = record.as_ref().map(|r| r.mode.as_str()).unwrap_or(MODE_NONE);
        if current == target {
            return OpResult {
                ok: true,
                changed: false,
                mode: target.to_string(),
                message: "".to_string(),
            };
        }

        let message = match tree.messages.iter().find(|m| m.id == message_id) {
            Some(m) => m,
            None => {
                return OpResult {
                    ok: false,
                    changed: false,
                    mode: current.to_string(),
                    message: "target message not found — click a message first".to_string(),
                }
            }
        };

        let text = backend.text();
        let block = self._find_block(tree, &text, message_id, &display);
        
        let res = if target == MODE_NONE {
            self._detach(backend, message, record, block)
        } else if current == MODE_NONE {
            self._attach(backend, tree, message, &display, abs_path, target, record, insert_at)
        } else {
            self._swap_body(backend, &display, abs_path, record, block, target)
        };
        res
    }

    fn _attach(
        &self,
        backend: &mut dyn SyncBackend,
        tree: &Tree,
        message: &Message,
        display: &str,
        abs_path: &Path,
        target: &str,
        record: Option<Attachment>,
        insert_at: Option<usize>,
    ) -> OpResult {
        let (content, source) = match self._load_content(abs_path, record.as_ref()) {
            (Some(c), s) => (c, s),
            _ => {
                return OpResult {
                    ok: false,
                    changed: false,
                    mode: MODE_NONE.to_string(),
                    message: format!("cannot read {} (missing or binary)", display),
                }
            }
        };
        let ext = file_blocks::ext_for(&abs_path.to_string_lossy());
        let body = if target == MODE_SIGNATURE {
            let (sigs, _) = signatures::extract_signatures(&content, &ext);
            if sigs.is_empty() {
                "(no signatures found)".to_string()
            } else {
                sigs.replace("````", "'''")
            }
        } else {
            content.clone()
        };
        let chunk = file_blocks::build_chunk(display, &body, &file_blocks::lang_for_ext(&ext));

        let text = backend.text();
        let body_start = message.body_start;
        let body_end = message.body_end;
        let mut position = if let Some(pos) = insert_at {
            pos
        } else if let Some(ref r) = record {
            body_start + std::cmp::min(r.anchor, std::cmp::max(0, body_end - body_start))
        } else {
            body_end
        };
        position = file_blocks::snap_outside_blocks(position, message, &tree.blocks, &text);
        let (final_pos, inserted, padded) = file_blocks::insertion_for(&text, position, &chunk);
        backend.apply_edit(final_pos, final_pos, &inserted);

        let mut updated = record.unwrap_or_else(|| Attachment {
            path: display.to_string(),
            message_id: message.id.clone(),
            mode: MODE_NONE.to_string(),
            anchor: 0,
            full_text: String::new(),
            disk_digest: String::new(),
            padded: false,
        });
        updated.mode = target.to_string();
        updated.full_text = content.clone();
        if source == "disk" {
            updated.disk_digest = digest(&content);
        }
        updated.anchor = final_pos - body_start;
        updated.padded = padded;
        self.store.put(updated);

        OpResult {
            ok: true,
            changed: true,
            mode: target.to_string(),
            message: format!("{} → {}", display, target),
        }
    }

    fn _detach(
        &self,
        backend: &mut dyn SyncBackend,
        message: &Message,
        record_opt: Option<Attachment>,
        block_opt: Option<&Block>,
    ) -> OpResult {
        let mut record = match record_opt {
            Some(r) => r,
            None => {
                return OpResult {
                    ok: true,
                    changed: false,
                    mode: MODE_NONE.to_string(),
                    message: "".to_string(),
                }
            }
        };
        let block = match block_opt {
            Some(b) => b,
            None => {
                record.mode = MODE_NONE.to_string();
                self.store.put(record);
                return OpResult {
                    ok: true,
                    changed: false,
                    mode: MODE_NONE.to_string(),
                    message: "".to_string(),
                };
            }
        };
        let text = backend.text();
        if record.mode == MODE_FULL {
            record.full_text = text[block.body_start..block.body_end].to_string();
        }
        let span = file_blocks::chunk_span(&text, block);
        let mut start = span.start;
        if record.padded 
            && start >= 2 
            && text.as_bytes().get(start - 1) == Some(&b'\n') 
            && text.as_bytes().get(start - 2) == Some(&b'\n') 
        {
            start -= 1;
        }
        backend.apply_edit(start, span.end, "");
        record.mode = MODE_NONE.to_string();
        record.anchor = start - message.body_start;
        self.store.put(record.clone());

        OpResult {
            ok: true,
            changed: true,
            mode: MODE_NONE.to_string(),
            message: format!("{} → none (link kept)", record.path),
        }
    }

    fn _swap_body(
        &self,
        backend: &mut dyn SyncBackend,
        display: &str,
        abs_path: &Path,
        record_opt: Option<Attachment>,
        block_opt: Option<&Block>,
        target: &str,
    ) -> OpResult {
        let mut record = match record_opt {
            Some(r) => r,
            None => {
                return OpResult {
                    ok: false,
                    changed: false,
                    mode: MODE_NONE.to_string(),
                    message: "chunk not found".to_string(),
                }
            }
        };
        let block = match block_opt {
            Some(b) => b,
            None => {
                return OpResult {
                    ok: false,
                    changed: false,
                    mode: MODE_NONE.to_string(),
                    message: "chunk not found".to_string(),
                }
            }
        };
        let text = backend.text();
        let current_body = &text[block.body_start..block.body_end];
        if record.mode == MODE_FULL {
            record.full_text = current_body.to_string();
        }
        let ext = file_blocks::ext_for(&abs_path.to_string_lossy());
        let new_body = if target == MODE_SIGNATURE {
            let (sigs, _) = signatures::extract_signatures(&record.full_text, &ext);
            if sigs.is_empty() {
                "(no signatures found)".to_string()
            } else {
                sigs.replace("````", "'''")
            }
        } else {
            record.full_text.clone()
        };
        backend.apply_edit(block.body_start, block.body_end, &new_body);
        record.mode = target.to_string();
        self.store.put(record);

        OpResult {
            ok: true,
            changed: true,
            mode: target.to_string(),
            message: format!("{} → {}", display, target),
        }
    }

    fn _load_content(&self, abs_path: &Path, record: Option<&Attachment>) -> (Option<String>, String) {
        if let Some(r) = record {
            if !r.full_text.is_empty() {
                return (Some(r.full_text.clone()), "cache".to_string());
            }
        }
        if !abs_path.is_file() {
            return (None, "disk".to_string());
        }
        if let Ok(bytes) = fs::read(abs_path) {
            if file_blocks::is_binary_content(&bytes) {
                return (None, "disk".to_string());
            }
            if let Ok(content) = String::from_utf8(bytes) {
                let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
                return (Some(normalized), "disk".to_string());
            }
        }
        (None, "disk".to_string())
    }

    fn _find_block<'a>(&self, tree: &'a Tree, text: &str, message_id: &str, display: &str) -> Option<&'a Block> {
        tree.blocks.iter().find(|b| {
            b.message_id == message_id
                && (b.title == display || block_display_path(text, b).as_deref() == Some(display))
        })
    }
}

fn block_display_path(text: &str, block: &Block) -> Option<String> {
    if text.is_empty() || block.open_start == 0 || block.open_start > text.len() {
        return None;
    }
    let before_open = &text[..block.open_start];
    let previous_line_end = before_open.trim_end_matches(['\r', '\n']).len();
    if previous_line_end == 0 {
        return None;
    }
    let previous = &text[..previous_line_end];
    let line_start = previous.rfind('\n').map(|idx| idx + 1).unwrap_or(0);
    let candidate = previous[line_start..].trim();
    if candidate.is_empty() || candidate.starts_with("```") || candidate.starts_with("~~~") {
        None
    } else {
        Some(candidate.to_string())
    }
}
