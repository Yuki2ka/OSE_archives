//! SlotBackend — "SyncPump (slot)" engine.
//!
//! An ordered map of independent Slots, each backed by its own `GapBuffer`.
//! `SyncPump`: bounded queue with REAL backpressure (`offer()` -> false on
//! saturation), append coalescing, byte-capped batches, applied inside a
//! `transaction()` lock.

use crate::backend::{BackendKind, BackendStats, EditResult, SyncBackend};
use crate::scanner::FencedBlock;
use std::collections::{HashMap, VecDeque};

// ─── Unicode boundary helpers ────────────────────────────────────────────────

fn snap_down_bytes(text: &[u8], mut index: usize) -> usize {
    let s = unsafe { std::str::from_utf8_unchecked(text) };
    let len = s.len();
    if index > len {
        index = len;
    }
    while index > 0 && !s.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn snap_up_bytes(text: &[u8], mut index: usize) -> usize {
    let s = unsafe { std::str::from_utf8_unchecked(text) };
    let len = s.len();
    while index < len && !s.is_char_boundary(index) {
        index += 1;
    }
    if index > len {
        index = len;
    }
    index
}

// ─── GapBuffer ──────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct GapBuffer {
    buf: Vec<u8>,
    gap_start: usize,
    gap_end: usize,
    has_multibyte: bool,
}

impl GapBuffer {
    const GAP_SHRINK_THRESHOLD: usize = 8192;

    pub fn new(initial: &str) -> Self {
        let mut buf = initial.as_bytes().to_vec();
        let gap_size = 128.max(initial.len().min(1024));
        buf.resize(buf.len() + gap_size, 0);
        let gap_start = initial.len();
        let gap_end = buf.len();
        Self {
            buf,
            gap_start,
            gap_end,
            has_multibyte: !initial.is_ascii(),
        }
    }

    fn gap_size(&self) -> usize {
        self.gap_end - self.gap_start
    }

    fn move_gap(&mut self, pos: usize) {
        if pos == self.gap_start {
            return;
        }
        if pos < self.gap_start {
            let delta = self.gap_start - pos;
            self.buf.copy_within(
                self.gap_start - delta..self.gap_start,
                self.gap_end - delta,
            );
            self.gap_start -= delta;
            self.gap_end -= delta;
        } else {
            let delta = pos - self.gap_start;
            let needed = self.gap_end + delta;
            if needed > self.buf.len() {
                self.buf.resize(needed.max(self.buf.len() * 2), 0);
            }
            self.buf.copy_within(
                self.gap_end..self.gap_end + delta,
                self.gap_start,
            );
            self.gap_start += delta;
            self.gap_end += delta;
        }
    }

    fn ensure_gap(&mut self, min_size: usize) {
        if self.gap_size() >= min_size {
            return;
        }
        let new_gap = min_size.max(self.gap_size() * 2).max(128);
        let after_len = self.buf.len() - self.gap_end;
        self.buf.resize(self.gap_start + new_gap + after_len, 0);
        self.buf.copy_within(
            self.gap_end..self.gap_end + after_len,
            self.gap_start + new_gap,
        );
        self.gap_end = self.gap_start + new_gap;
    }

    fn shrink_gap(&mut self) {
        if self.gap_size() <= Self::GAP_SHRINK_THRESHOLD {
            return;
        }
        let after_len = self.buf.len() - self.gap_end;
        self.buf.copy_within(
            self.gap_end..self.gap_end + after_len,
            self.gap_start,
        );
        self.gap_start += after_len;
        self.gap_end = self.gap_start;
        self.buf.truncate(self.gap_start);
        self.buf.resize(self.gap_start + 128, 0);
        self.gap_end = self.buf.len();
    }

    pub fn length(&self) -> usize {
        self.gap_start + (self.buf.len() - self.gap_end)
    }

    pub fn splice(&mut self, mut pos: usize, delete_count: usize, insert: &str) {
        let len = self.length();
        pos = pos.min(len);
        let mut del = delete_count.min(len - pos);

        if self.has_multibyte {
            if del == 0 {
                pos = snap_down_bytes(&self.buf, pos);
                del = 0;
            } else {
                pos = snap_down_bytes(&self.buf, pos);
                let end = snap_up_bytes(&self.buf, pos + del);
                del = end.saturating_sub(pos);
            }
        }

        if !insert.is_ascii() {
            self.has_multibyte = true;
        }

        if del == 0 && insert.is_empty() {
            return;
        }

        self.move_gap(pos);

        if del > 0 {
            let actual_del = del.min(self.buf.len() - self.gap_end);
            self.gap_end += actual_del;
        }

        if !insert.is_empty() {
            let insert_bytes = insert.as_bytes();
            self.ensure_gap(insert_bytes.len());
            self.buf[self.gap_start..self.gap_start + insert_bytes.len()]
                .copy_from_slice(insert_bytes);
            self.gap_start += insert_bytes.len();
        }

        self.shrink_gap();
    }

    pub fn set(&mut self, text: &str) {
        let text_bytes = text.as_bytes().to_vec();
        let gap_size = 128.max(text.len().min(1024));
        self.buf = text_bytes;
        self.buf.resize(self.buf.len() + gap_size, 0);
        self.gap_start = text.len();
        self.gap_end = self.buf.len();
        self.has_multibyte = !text.is_ascii();
    }

    pub fn to_string(&self) -> String {
        let content_len = self.gap_start + (self.buf.len() - self.gap_end);
        let mut result = String::with_capacity(content_len);
        result.push_str(unsafe {
            std::str::from_utf8_unchecked(&self.buf[..self.gap_start])
        });
        result.push_str(unsafe {
            std::str::from_utf8_unchecked(&self.buf[self.gap_end..])
        });
        result
    }
}

// ─── Slot ───────────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct Slot {
    pub id: String,
    pub kind: SlotKind,
    pub name: String,
    pub has_name_line: bool,
    pub role: String,
    pub open_line: String,
    pub closed: bool,
    pub close_line: String,
    pub cache: String,
    pub content_is_empty: bool,
    pub status: String,
    pub revision: u64,
    pub buf: GapBuffer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotKind {
    Prose,
    Block,
}

impl Slot {
    pub fn new(id: &str, spec: SlotSpec) -> Self {
        let cache = spec.content.unwrap_or_default();
        let content_is_empty = spec.content_is_empty.unwrap_or(cache.is_empty());
        let name = spec.name.unwrap_or_default();
        let has_name_line = spec.has_name_line.unwrap_or(!name.is_empty());
        Self {
            id: id.to_string(),
            kind: spec.kind,
            name,
            has_name_line,
            role: spec.role.unwrap_or_else(|| "code".to_string()),
            open_line: spec.open_line.unwrap_or_else(|| "```".to_string()),
            closed: spec.closed.unwrap_or(true),
            close_line: spec.close_line.unwrap_or_else(|| "```".to_string()),
            cache: cache.clone(),
            content_is_empty,
            status: "idle".to_string(),
            revision: 0,
            buf: GapBuffer::new(&cache),
        }
    }

    pub fn text(&self) -> &str {
        &self.cache
    }

    pub fn set_text(&mut self, t: &str) {
        self.buf.set(t);
        self.cache = t.to_string();
        self.content_is_empty = t.is_empty();
        self.revision += 1;
    }

    pub fn splice(&mut self, mut off: usize, del: usize, ins: &str) {
        let len = self.cache.len();
        off = off.min(len);
        let mut del_actual = del.min(len - off);
        if self.buf.has_multibyte {
            if del_actual == 0 {
                off = snap_down_bytes(self.cache.as_bytes(), off);
                del_actual = 0;
            } else {
                off = snap_down_bytes(self.cache.as_bytes(), off);
                let end = snap_up_bytes(self.cache.as_bytes(), off + del_actual);
                del_actual = end.saturating_sub(off);
            }
        }
        self.buf.splice(off, del_actual, ins);
        self.cache = self.buf.to_string();
        self.content_is_empty = self.cache.is_empty();
        self.revision += 1;
    }

    pub fn append(&mut self, suffix: &str) {
        let len = self.cache.len();
        self.splice(len, 0, suffix);
    }
}

#[derive(Clone, Debug)]
pub struct SlotSpec {
    pub kind: SlotKind,
    pub name: Option<String>,
    pub has_name_line: Option<bool>,
    pub role: Option<String>,
    pub open_line: Option<String>,
    pub closed: Option<bool>,
    pub close_line: Option<String>,
    pub content: Option<String>,
    pub content_is_empty: Option<bool>,
}

// ─── SlotModel ──────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct ModelEvent {
    pub event_type: String,
    pub slot_id: String,
    pub slot_revision: u64,
    pub doc_revision: u64,
}

pub struct SlotModel {
    pub slots: HashMap<String, Slot>,
    pub order: Vec<String>,
    pub doc_revision: u64,
    pub seq: u64,
    pub listeners: Vec<Box<dyn Fn(&ModelEvent) + Send + Sync>>,
    pub tx_depth: usize,
    pub tx_events: Vec<ModelEvent>,
}

impl SlotModel {
    pub fn new() -> Self {
        Self {
            slots: HashMap::new(),
            order: Vec::new(),
            doc_revision: 0,
            seq: 0,
            listeners: Vec::new(),
            tx_depth: 0,
            tx_events: Vec::new(),
        }
    }

    pub fn on(&mut self, f: Box<dyn Fn(&ModelEvent) + Send + Sync>) {
        self.listeners.push(f);
    }

    pub fn transaction<F: FnOnce(&mut Self)>(&mut self, f: F) {
        self.tx_depth += 1;
        f(self);
        self.tx_depth -= 1;
        if self.tx_depth == 0 {
            self.flush_events();
        }
    }

    fn flush_events(&mut self) {
        if self.tx_events.is_empty() {
            return;
        }
        let evs = self.tx_events.drain(..).collect::<Vec<_>>();
        for e in &evs {
            for l in &self.listeners {
                l(e);
            }
        }
    }

    fn emit(&mut self, event_type: &str, slot_id: &str, slot_revision: u64) {
        self.doc_revision += 1;
        let ev = ModelEvent {
            event_type: event_type.to_string(),
            slot_id: slot_id.to_string(),
            slot_revision,
            doc_revision: self.doc_revision,
        };
        self.tx_events.push(ev);
        if self.tx_depth == 0 {
            self.flush_events();
        }
    }

    fn alloc_id(&mut self) -> String {
        self.seq += 1;
        format!("s{}", radix36(self.seq))
    }

    pub fn get(&self, id: &str) -> Option<&Slot> {
        self.slots.get(id)
    }

    pub fn ordered(&self) -> Vec<&Slot> {
        self.order.iter().filter_map(|id| self.slots.get(id)).collect()
    }

    pub fn create_slot(&mut self, spec: SlotSpec, index: Option<usize>) -> String {
        let id = self.alloc_id();
        let slot = Slot::new(&id, spec);
        let rev = slot.revision;
        self.slots.insert(id.clone(), slot);
        let i = index.unwrap_or(self.order.len()).min(self.order.len());
        self.order.insert(i, id.clone());
        self.emit("created", &id, rev);
        id
    }

    pub fn remove_slot(&mut self, id: &str) {
        if !self.slots.contains_key(id) {
            return;
        }
        self.slots.remove(id);
        self.order.retain(|x| x != id);
        self.emit("deleted", id, 0);
    }

    pub fn set_content(&mut self, id: &str, text: &str, content_is_empty: Option<bool>) {
        let s = self.slots.get_mut(id).unwrap();
        s.set_text(text);
        if let Some(empty) = content_is_empty {
            s.content_is_empty = empty;
        }
        let rev = s.revision;
        self.emit("content", id, rev);
    }

    pub fn splice_content(&mut self, id: &str, off: usize, del: usize, ins: &str) {
        let s = self.slots.get_mut(id).unwrap();
        s.splice(off, del, ins);
        let rev = s.revision;
        self.emit("content", id, rev);
    }

    pub fn append_content(&mut self, id: &str, suffix: &str) {
        let s = self.slots.get_mut(id).unwrap();
        s.append(suffix);
        let rev = s.revision;
        self.emit("content", id, rev);
    }

    pub fn set_name(&mut self, id: &str, name: &str, has_name_line: bool) {
        let s = self.slots.get_mut(id).unwrap();
        s.name = name.to_string();
        s.has_name_line = has_name_line;
        s.revision += 1;
        let rev = s.revision;
        self.emit("name", id, rev);
    }

    pub fn set_order(&mut self, ids: Vec<String>) {
        self.order = ids;
        self.emit("reordered", "", 0);
    }
}

fn radix36(mut n: u64) -> String {
    if n == 0 {
        return "0".to_string();
    }
    let mut out = String::new();
    while n > 0 {
        let d = (n % 36) as u8;
        let ch = if d < 10 { b'0' + d } else { b'a' + d - 10 };
        out.push(ch as char);
        n /= 36;
    }
    out.chars().rev().collect()
}

// ─── Document parsing / serialization / layout ──────────────────────────────

struct DocItem {
    kind: SlotKind,
    name: String,
    has_name_line: bool,
    content: String,
    content_is_empty: bool,
    open_line: String,
    closed: bool,
    close_line: String,
}

fn parse_document(text: &str) -> Vec<DocItem> {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut items = Vec::new();
    let mut prose: Vec<&str> = Vec::new();
    let fence_re = |line: &str| -> bool {
        let trimmed = line.trim_start();
        trimmed.starts_with("```")
    };

    let flush_prose = |prose: &mut Vec<&str>, items: &mut Vec<DocItem>| {
        if !prose.is_empty() {
            let content = prose.join("\n");
            let is_empty = prose.is_empty();
            items.push(DocItem {
                kind: SlotKind::Prose,
                name: String::new(),
                has_name_line: false,
                content,
                content_is_empty: is_empty,
                open_line: String::new(),
                closed: true,
                close_line: String::new(),
            });
            prose.clear();
        }
    };

    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if fence_re(line) {
            let mut name = String::new();
            let mut has_name_line = false;
            if !prose.is_empty() && !prose.last().unwrap().trim().is_empty() {
                name = prose.pop().unwrap().to_string();
                has_name_line = true;
            }
            let open_line = line.to_string();
            i += 1;
            let mut inner: Vec<&str> = Vec::new();
            let mut closed = false;
            let mut close_line = "```".to_string();
            while i < lines.len() {
                if fence_re(lines[i]) {
                    closed = true;
                    close_line = lines[i].to_string();
                    i += 1;
                    break;
                }
                inner.push(lines[i]);
                i += 1;
            }
            flush_prose(&mut prose, &mut items);
            items.push(DocItem {
                kind: SlotKind::Block,
                name,
                has_name_line,
                content: inner.join("\n"),
                content_is_empty: inner.is_empty(),
                open_line,
                closed,
                close_line,
            });
        } else {
            prose.push(line);
            i += 1;
        }
    }
    flush_prose(&mut prose, &mut items);
    items
}

fn fence_info_string(open_line: &str) -> String {
    let trimmed = open_line.trim_start();
    let mut chars = trimmed.chars();
    let Some(mark) = chars.clone().next() else {
        return String::new();
    };
    if mark != '`' && mark != '~' {
        return String::new();
    }
    let mut count = 0usize;
    while chars.clone().next() == Some(mark) {
        count += 1;
        chars.next();
    }
    if count < 3 {
        String::new()
    } else {
        chars.as_str().trim().to_string()
    }
}

fn serialize_one(s: &Slot) -> String {
    if s.kind == SlotKind::Prose {
        return s.cache.clone();
    }
    let mut out = String::new();
    if s.has_name_line {
        out.push_str(&s.name);
        out.push('\n');
    }
    out.push_str(&s.open_line);
    if !s.content_is_empty {
        out.push('\n');
        out.push_str(&s.cache);
    }
    if s.closed {
        out.push('\n');
        out.push_str(&s.close_line);
    }
    out
}

fn serialize_slots(ordered: &[&Slot]) -> String {
    ordered.iter().map(|s| serialize_one(s)).collect::<Vec<_>>().join("\n")
}

// ─── Layout segments ────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct LayoutSeg {
    pub slot_id: String,
    pub kind: &'static str,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug)]
pub struct Layout {
    pub text: String,
    pub segs: Vec<LayoutSeg>,
}

fn build_layout(ordered: &[&Slot]) -> Layout {
    let mut segs = Vec::new();
    let mut p: usize = 0;

    for (idx, s) in ordered.iter().enumerate() {
        if idx > 0 {
            p += 1;
        }
        if s.kind == SlotKind::Prose {
            segs.push(LayoutSeg {
                slot_id: s.id.clone(),
                kind: "prose",
                start: p,
                end: p + s.cache.len(),
            });
            p += s.cache.len();
        } else {
            if s.has_name_line {
                segs.push(LayoutSeg {
                    slot_id: s.id.clone(),
                    kind: "name",
                    start: p,
                    end: p + s.name.len(),
                });
                p += s.name.len() + 1;
            }
            segs.push(LayoutSeg {
                slot_id: s.id.clone(),
                kind: "fenceOpen",
                start: p,
                end: p + s.open_line.len(),
            });
            p += s.open_line.len();
            if !s.content_is_empty {
                p += 1;
                segs.push(LayoutSeg {
                    slot_id: s.id.clone(),
                    kind: "content",
                    start: p,
                    end: p + s.cache.len(),
                });
                p += s.cache.len();
            }
            if s.closed {
                p += 1;
                segs.push(LayoutSeg {
                    slot_id: s.id.clone(),
                    kind: "fenceClose",
                    start: p,
                    end: p + s.close_line.len(),
                });
                p += s.close_line.len();
            }
        }
    }

    let text = serialize_slots(ordered);
    Layout { text, segs }
}

// ─── Reconcile planning ─────────────────────────────────────────────────────

const NEW_PREFIX: &str = "__new__";

struct ReconcilePlan {
    creates: Vec<(String, SlotSpec)>,
    updates: Vec<SlotUpdate>,
    removes: Vec<String>,
    order: Vec<String>,
}

struct SlotUpdate {
    id: String,
    content: Option<String>,
    content_is_empty: Option<bool>,
    name: Option<String>,
    has_name_line: Option<bool>,
    open_line: Option<String>,
    closed: Option<bool>,
    close_line: Option<String>,
}

fn plan_reconcile(items: &[DocItem], model: &SlotModel) -> ReconcilePlan {
    let existing = model.ordered();
    let mut used = std::collections::HashSet::new();
    let mut order = Vec::new();
    let mut updates = Vec::new();
    let mut creates = Vec::new();

    for item in items {
        let mut match_slot: Option<&Slot> = None;
        for s in &existing {
            if used.contains(&s.id) { continue; }
            if s.kind != item.kind { continue; }
            if item.kind == SlotKind::Prose || (s.name == item.name && s.has_name_line == item.has_name_line) {
                match_slot = Some(s);
                break;
            }
        }
        if match_slot.is_none() {
            for s in &existing {
                if used.contains(&s.id) { continue; }
                if s.kind == item.kind {
                    match_slot = Some(s);
                    break;
                }
            }
        }

        if let Some(m) = match_slot {
            used.insert(m.id.clone());
            order.push(m.id.clone());
            let mut u = SlotUpdate {
                id: m.id.clone(),
                content: None,
                content_is_empty: None,
                name: None,
                has_name_line: None,
                open_line: None,
                closed: None,
                close_line: None,
            };
            let mut has_update = false;
            if m.text() != item.content {
                u.content = Some(item.content.clone());
                u.content_is_empty = Some(item.content_is_empty);
                has_update = true;
            } else if m.content_is_empty != item.content_is_empty {
                u.content_is_empty = Some(item.content_is_empty);
                has_update = true;
            }
            if item.kind == SlotKind::Block {
                if m.name != item.name || m.has_name_line != item.has_name_line {
                    u.name = Some(item.name.clone());
                    u.has_name_line = Some(item.has_name_line);
                    has_update = true;
                }
                if m.open_line != item.open_line {
                    u.open_line = Some(item.open_line.clone());
                    has_update = true;
                }
                if m.closed != item.closed {
                    u.closed = Some(item.closed);
                    has_update = true;
                }
                if m.close_line != item.close_line {
                    u.close_line = Some(item.close_line.clone());
                    has_update = true;
                }
            }
            if has_update {
                updates.push(u);
            }
        } else {
            let idx = creates.len();
            order.push(format!("{}{}", NEW_PREFIX, idx));
            creates.push((
                format!("{}{}", NEW_PREFIX, idx),
                SlotSpec {
                    kind: item.kind,
                    name: Some(item.name.clone()),
                    has_name_line: Some(item.has_name_line),
                    role: None,
                    open_line: Some(item.open_line.clone()),
                    closed: Some(item.closed),
                    close_line: Some(item.close_line.clone()),
                    content: Some(item.content.clone()),
                    content_is_empty: Some(item.content_is_empty),
                },
            ));
        }
    }

    let removes: Vec<String> = existing
        .iter()
        .filter(|s| !used.contains(&s.id))
        .map(|s| s.id.clone())
        .collect();
    ReconcilePlan {
        creates,
        updates,
        removes,
        order,
    }
}

fn same_order(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x == y)
}

// ─── SyncPump ───────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub enum PumpOp {
    Append {
        slot_id: String,
        text: String,
    },
    Splice {
        slot_id: String,
        start: usize,
        delete_count: usize,
        insert: String,
    },
}

fn delta_bytes(op: &PumpOp) -> usize {
    match op {
        PumpOp::Append { text, .. } => text.len() + 16,
        PumpOp::Splice { insert, .. } => insert.len() + 16,
    }
}

#[inline]
fn delta_bytes_splice(insert_len: usize) -> usize {
    insert_len + 16
}

pub struct SyncPump {
    pub max_queue: usize,
    pub max_queue_bytes: usize,
    pub max_batch_bytes: usize,
    pub queue: VecDeque<PumpOp>,
    pub queued_bytes: usize,
    pub scheduled: bool,
    pub disposed: bool,
    pub stats: BackendStats,
}

impl SyncPump {
    pub fn can_offer(&self, bytes: usize) -> bool {
        !self.disposed
            && self.queue.len() < self.max_queue
            && self.queued_bytes + bytes <= self.max_queue_bytes
    }
    pub fn new() -> Self {
        Self {
            max_queue: 512,
            max_queue_bytes: 128 * 1024,
            max_batch_bytes: 16 * 1024,
            queue: VecDeque::new(),
            queued_bytes: 0,
            scheduled: false,
            disposed: false,
            stats: BackendStats::default(),
        }
    }

    pub fn depth(&self) -> usize {
        self.queue.len()
    }

    pub fn offer(&mut self, op: PumpOp) -> bool {
        if self.disposed { return false; }
        self.stats.offered += 1;
        let bytes = delta_bytes(&op);
        if !self.can_offer(bytes) {
            self.stats.dropped += 1;
            return false;
        }
        self.queue.push_back(op);
        self.queued_bytes += bytes;
        if self.queue.len() > self.stats.peak_depth {
            self.stats.peak_depth = self.queue.len();
        }
        self.schedule();
        true
    }

    /// Drain all queued operations, applying them to the model inside a transaction.
    /// Returns the number of merged operations applied.
    pub fn drain(&mut self, model: &mut SlotModel) -> usize {
        self.scheduled = false;
        if self.queue.is_empty() { return 0; }

        let mut merged: Vec<PumpOp> = Vec::new();
        let mut raw = 0usize;
        let mut batch_bytes = 0;

        while !self.queue.is_empty() && batch_bytes < self.max_batch_bytes {
            let d = self.queue.pop_front().unwrap();
            raw += 1;
            let bytes = delta_bytes(&d);
            self.queued_bytes -= bytes;
            batch_bytes += bytes;

            if let PumpOp::Append {
                slot_id: ref append_slot_id,
                text: ref append_text,
            } = d
            {
                let should_coalesce = match merged.last_mut() {
                    Some(PumpOp::Append {
                        slot_id: ref last_id,
                        text: ref mut last_text,
                    }) if last_id == append_slot_id => {
                        last_text.push_str(append_text);
                        true
                    }
                    _ => false,
                };
                if should_coalesce { continue; }
            }
            merged.push(d);
        }

        self.stats.coalesced += raw.saturating_sub(merged.len());

        let mut applied = 0usize;
        model.transaction(|model| {
            for d in &merged {
                match d {
                    PumpOp::Append { slot_id, text } => {
                        if model.slots.contains_key(slot_id) {
                            model.append_content(slot_id, text);
                            applied += 1;
                        }
                    }
                    PumpOp::Splice { slot_id, start, delete_count, insert } => {
                        if model.slots.contains_key(slot_id) {
                            model.splice_content(slot_id, *start, *delete_count, insert);
                            applied += 1;
                        }
                    }
                }
            }
        });

        self.stats.applied += applied;
        self.stats.flushes += 1;
        self.stats.last_batch_raw = raw;
        self.stats.last_batch_ops = merged.len();
        applied
    }

    pub fn schedule(&mut self) {
        if self.scheduled || self.disposed { return; }
        self.scheduled = true;
    }

    pub fn dispose(&mut self) {
        self.disposed = true;
        self.queue.clear();
        self.queued_bytes = 0;
    }
}

// ─── SlotBackend ────────────────────────────────────────────────────────────

pub struct SlotBackend {
    pub model: SlotModel,
    pub pump: SyncPump,
    pub cached_layout: Option<Layout>,
    pub cached_rev: u64,
    pub stats: BackendStats,
}

impl SlotBackend {
    pub fn new() -> Self {
        Self {
            model: SlotModel::new(),
            pump: SyncPump::new(),
            cached_layout: None,
            cached_rev: u64::MAX,
            stats: BackendStats::default(),
        }
    }

    fn reconcile(&mut self, source_text: Option<&str>) {
        let text = match source_text {
            Some(t) => t.to_string(),
            None => self.text_const().to_string(),
        };
        let items = parse_document(&text);
        let plan = plan_reconcile(&items, &self.model);

        self.model.transaction(|model| {
            for u in &plan.updates {
                let s = match model.slots.get_mut(&u.id) {
                    Some(s) => s,
                    None => continue,
                };
                if let Some(ref content) = u.content {
                    s.set_text(content);
                }
                if let Some(empty) = u.content_is_empty {
                    s.content_is_empty = empty;
                }
                if let Some(ref name) = u.name {
                    s.name = name.clone();
                    s.has_name_line = u.has_name_line.unwrap_or(true);
                }
                if let Some(ref ol) = u.open_line {
                    s.open_line = ol.clone();
                }
                if let Some(closed) = u.closed {
                    s.closed = closed;
                }
                if let Some(ref cl) = u.close_line {
                    s.close_line = cl.clone();
                }
            }
            for (_, spec) in &plan.creates {
                model.create_slot(spec.clone(), None);
            }
            for id in &plan.removes {
                model.remove_slot(id);
            }
            if !same_order(&model.order, &plan.order) {
                model.set_order(plan.order.clone());
            }
        });

        self.cached_rev = u64::MAX;
    }

    fn map_flat_to_slot(&self, layout: &Layout, start: usize, end: usize) -> Option<SlotMapping> {
        let segs = &layout.segs;
        let find_seg = |pos: usize| -> Option<&LayoutSeg> {
            for s in segs.iter() {
                if pos >= s.start && pos <= s.end { return Some(s); }
            }
            segs.last()
        };
        let a = find_seg(start)?;
        let b = find_seg(if end == start { start } else { (end - 1).max(start) })?;
        if a.slot_id != b.slot_id { return None; }
        let slot = self.model.get(&a.slot_id)?;
        let local_start = start.saturating_sub(a.start);
        let del_len = (end - start).min(slot.cache.len().saturating_sub(local_start));
        Some(SlotMapping { slot_id: a.slot_id.clone(), start: local_start, del_len })
    }

    /// Non-mutable version that recomputes layout.
    pub fn text_const(&self) -> String {
        let ordered = self.model.ordered();
        let layout = build_layout(&ordered);
        layout.text
    }

    fn drain_and_apply(&mut self) -> usize {
        let merged_ops = self.pump.drain(&mut self.model);
        if merged_ops > 0 {
            self.cached_rev = u64::MAX;
        }
        merged_ops
    }
}

struct SlotMapping {
    slot_id: String,
    start: usize,
    del_len: usize,
}

impl SyncBackend for SlotBackend {
    fn name(&self) -> &str {
        "SyncPump (slot)"
    }

    fn kind(&self) -> BackendKind {
        BackendKind::SyncPump
    }

    fn length(&self) -> usize {
        self.text_const().len()
    }

    fn text(&self) -> String {
        // Return cached if valid, else recompute
        if let Some(ref l) = self.cached_layout {
            if self.cached_rev == self.model.doc_revision {
                return l.text.clone();
            }
        }
        self.text_const().to_string()
    }

    fn slice(&self, start: usize, end: usize) -> String {
        let t = self.text();
        let s = snap_down_bytes(t.as_bytes(), start.min(t.len()));
        let e = snap_up_bytes(t.as_bytes(), end.clamp(s, t.len()));
        t[s..e].to_string()
    }

    fn reset(&mut self, text: &str) {
        let order: Vec<String> = self.model.order.clone();
        self.model.transaction(|model| {
            for id in order {
                model.remove_slot(&id);
            }
            for item in parse_document(text) {
                model.create_slot(
                    SlotSpec {
                        kind: item.kind,
                        name: Some(item.name),
                        has_name_line: Some(item.has_name_line),
                        role: None,
                        open_line: Some(item.open_line),
                        closed: Some(item.closed),
                        close_line: Some(item.close_line),
                        content: Some(item.content),
                        content_is_empty: Some(item.content_is_empty),
                    },
                    None,
                );
            }
        });
        self.cached_rev = u64::MAX;
        self.pump = SyncPump::new();
        self.stats = BackendStats::default();
    }

    fn scan(&mut self) -> Vec<FencedBlock> {
        let ordered = self.model.ordered();
        let layout = if let Some(ref l) = self.cached_layout {
            if self.cached_rev == self.model.doc_revision { l } else {
                self.cached_layout = Some(build_layout(&ordered));
                self.cached_layout.as_ref().unwrap()
            }
        } else {
            self.cached_layout = Some(build_layout(&ordered));
            self.cached_layout.as_ref().unwrap()
        };
        let segs = &layout.segs;

        ordered
            .iter()
            .filter(|s| s.kind == SlotKind::Block)
            .enumerate()
            .map(|(i, s)| {
                let c = segs
                    .iter()
                    .find(|x| x.slot_id == s.id && x.kind == "content");
                let fo = segs
                    .iter()
                    .find(|x| x.slot_id == s.id && x.kind == "fenceOpen");
                let body_start = if let Some(c) = c {
                    c.start
                } else if let Some(fo) = fo {
                    fo.start + s.open_line.len() + 1
                } else {
                    0
                };
                let body_len = s.cache.len();
                let open_start = body_start
                    .checked_sub(if s.has_name_line { s.name.len() + 1 } else { 0 })
                    .unwrap_or(0);
                FencedBlock {
                    id: s.id.clone(),
                    open_start,
                    open_end: 0,
                    body_start,
                    body_end: body_start + body_len,
                    close_start: 0,
                    close_end: 0,
                    fence_length: 0,
                    name: if s.name.is_empty() {
                        "Unnamed block".to_string()
                    } else {
                        s.name.clone()
                    },
                    language: fence_info_string(&s.open_line),
                    name_start: None,
                    name_end: None,
                    unnamed: s.name.is_empty(),
                    mapping_valid: true,
                    _index: i,
                }
            })
            .collect()
    }

    fn apply_edit(&mut self, mut start: usize, mut end: usize, inserted: &str) -> EditResult {
        self.drain_and_apply();
        self.stats.ops += 1;

        let ok = {
            let ordered = self.model.ordered();
            let layout = build_layout(&ordered);
            let segs = &layout.segs;

            let doc_text = &layout.text;
            if start == end {
                start = snap_down_bytes(doc_text.as_bytes(), start);
                end = start;
            } else {
                start = snap_down_bytes(doc_text.as_bytes(), start);
                end = snap_up_bytes(doc_text.as_bytes(), end);
            }

            let touches_name = segs.iter().any(|s| {
                (s.kind == "name" && start <= s.end && end >= s.start)
                    || ((s.kind == "fenceOpen" || s.kind == "fenceClose")
                        && start <= s.end + 1
                        && end >= s.start.saturating_sub(1))
            });

            if touches_name {
                drop(ordered);
                let cur = layout.text.clone();
                let mut new_text = cur[..start].to_string();
                new_text.push_str(inserted);
                new_text.push_str(&cur[end..]);
                self.reconcile(Some(&new_text));
                return EditResult {
                    start, end, inserted: inserted.to_string(),
                    removed: cur[start..end].to_string(),
                    delta: inserted.len() as isize - (end - start) as isize,
                    ok: true,
                };
            }

            drop(ordered);
            let local = self.map_flat_to_slot(&layout, start, end);
            let (slot_id, map_start, map_del) = match &local {
                Some(m) => (m.slot_id.clone(), m.start, m.del_len),
                None => (
                    self.model.order.first().cloned().unwrap_or_default(),
                    start.max(0),
                    end - start,
                ),
            };

            if self.pump.can_offer(delta_bytes_splice(inserted.len())) {
                self.pump.offer(PumpOp::Splice {
                    slot_id,
                    start: map_start,
                    delete_count: map_del,
                    insert: inserted.to_string(),
                });
                true
            } else {
                self.stats.dropped += 1;
                false
            }
        };

        self.drain_and_apply();

        self.stats.applied = self.pump.stats.applied;
        self.stats.dropped = self.pump.stats.dropped;
        self.stats.coalesced = self.pump.stats.coalesced;

        EditResult {
            start,
            end,
            inserted: inserted.to_string(),
            removed: String::new(),
            delta: inserted.len() as isize - (end - start) as isize,
            ok,
        }
    }

    fn stats(&self) -> BackendStats {
        let mut s = self.stats.clone();
        s.offered = self.pump.stats.offered;
        s.applied = self.pump.stats.applied;
        s.dropped = self.pump.stats.dropped;
        s.coalesced = self.pump.stats.coalesced;
        s.flushes = self.pump.stats.flushes;
        s.peak_depth = self.pump.stats.peak_depth;
        s.last_batch_raw = self.pump.stats.last_batch_raw;
        s.last_batch_ops = self.pump.stats.last_batch_ops;
        s
    }

    fn drain_pump(&mut self) -> usize {
        self.drain_and_apply()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_backend_basic() {
        let mut b = SlotBackend::new();
        b.reset("Alpha\n```\ncode A\n```\n");
        assert_eq!(b.text(), "Alpha\n```\ncode A\n```\n");
        let blocks = b.scan();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].name, "Alpha");
        assert_eq!(
            &b.text()[blocks[0].body_start..blocks[0].body_end],
            "code A"
        );
    }

    #[test]
    fn gap_buffer_basic() {
        let mut gb = GapBuffer::new("Hello");
        assert_eq!(gb.length(), 5);
        assert_eq!(gb.to_string(), "Hello");
        gb.splice(5, 0, " world");
        assert_eq!(gb.to_string(), "Hello world");
        gb.splice(5, 1, "");
        assert_eq!(gb.to_string(), "Helloworld");
    }
}
