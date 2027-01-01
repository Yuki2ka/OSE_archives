//! PieceBackend — "Direct sync" engine.
//! Optimized version:
//! - Lazy structural re-scan: per-edit we only shift block positions O(blocks)
//!   instead of O(lines) full scan. Full scan_structure only on scan() when dirty.
//! - Avoids full PieceTable::to_string() on every edit by caching full text.
//! - Uses optimized assign_stable_ids (hash map by name) from scanner.rs.

use crate::backend::{BackendKind, BackendStats, EditResult, SyncBackend};
use crate::piece_table::{PieceTable, PositionShiftIndex};
use crate::scanner::{assign_stable_ids, scan_structure, FencedBlock};

pub struct PieceBackend {
    pub model: PieceTable,
    pub position_shifts: PositionShiftIndex,
    pub blocks: Vec<FencedBlock>,
    pub next_block_id: usize,
    pub revision: u64,
    pub stats: BackendStats,
    pub dirty: bool,
    pub cached_text: String,
}

impl PieceBackend {
    pub fn new(text: &str) -> Self {
        let mut pb = Self {
            model: PieceTable::new(text),
            position_shifts: PositionShiftIndex::new(),
            blocks: Vec::new(),
            next_block_id: 1,
            revision: 0,
            stats: BackendStats::default(),
            dirty: false,
            cached_text: String::new(),
        };
        pb.reset(text);
        pb
    }

    /// Re-scan the cached text and update every block's ranges.
    fn refresh_ranges(&mut self) {
        let found = scan_structure(&self.cached_text);
        let blocks = assign_stable_ids(
            &self.blocks,
            found,
            &mut self.next_block_id,
            &self.position_shifts,
        );
        self.position_shifts.reset(blocks.len());
        self.blocks = blocks;
        self.dirty = false;
    }

    /// Run a full structure scan with stable ID assignment.
    pub fn run_scan(&mut self) {
        self.refresh_ranges();
    }

    #[inline]
    fn transform_pos(pos: usize, s: usize, e: usize, ins_len: usize) -> usize {
        if pos < s {
            pos
        } else if pos < e {
            s + ins_len
        } else {
            let delta = ins_len as isize - (e - s) as isize;
            if delta < 0 {
                pos.saturating_sub((-delta) as usize)
            } else {
                pos + delta as usize
            }
        }
    }
}

impl SyncBackend for PieceBackend {
    fn name(&self) -> &str {
        "PieceTable (direct)"
    }

    fn kind(&self) -> BackendKind {
        BackendKind::PieceTable
    }

    fn length(&self) -> usize {
        self.cached_text.len()
    }

    fn text(&self) -> String {
        self.cached_text.clone()
    }

    fn slice(&self, start: usize, end: usize) -> String {
        let len = self.cached_text.len();
        let s = start.min(len);
        let e = end.clamp(s, len);
        self.cached_text[s..e].to_string()
    }

    fn reset(&mut self, text: &str) {
        self.model.reset(text);
        self.cached_text = text.to_string();
        let found = scan_structure(text);
        self.blocks = assign_stable_ids(&[], found, &mut self.next_block_id, &self.position_shifts);
        self.position_shifts.reset(self.blocks.len());
        self.dirty = false;
        self.revision += 1;
    }

    fn scan(&mut self) -> Vec<FencedBlock> {
        if self.dirty {
            self.refresh_ranges();
        }
        self.blocks.clone()
    }

    fn apply_edit(&mut self, start: usize, end: usize, inserted: &str) -> EditResult {
        let len = self.cached_text.len();
        let s = start.min(len);
        let e = end.clamp(s, len);
        let removed = self.cached_text[s..e].to_string();

        // Update model – O(log n) treap split/merge
        self.model.replace(s, e, inserted);

        // Update cached text incrementally – O(n) but memmove in Rust String is fast
        // and avoids walking the whole PieceTable treap.
        self.cached_text.replace_range(s..e, inserted);

        let delta = inserted.len() as isize - (e - s) as isize;

        self.revision += 1;
        self.stats.applied += 1;
        self.stats.ops += 1;

        // ── Lightweight block position adjustment O(blocks) ──
        // Transform every stored position:  <s unchanged, in [s,e) -> s+ins_len, >=e shifted by delta
        if !self.blocks.is_empty() && (e != s || !inserted.is_empty()) {
            let ins_len = inserted.len();
            for block in &mut self.blocks {
                block.open_start = Self::transform_pos(block.open_start, s, e, ins_len);
                block.open_end = Self::transform_pos(block.open_end, s, e, ins_len);
                block.body_start = Self::transform_pos(block.body_start, s, e, ins_len);
                block.body_end = Self::transform_pos(block.body_end, s, e, ins_len);
                block.close_start = Self::transform_pos(block.close_start, s, e, ins_len);
                block.close_end = Self::transform_pos(block.close_end, s, e, ins_len);
                if let Some(ns) = block.name_start {
                    block.name_start = Some(Self::transform_pos(ns, s, e, ins_len));
                }
                if let Some(ne) = block.name_end {
                    block.name_end = Some(Self::transform_pos(ne, s, e, ins_len));
                }
            }
        }

        // Mark structure as potentially stale – full scan only when scan() called
        self.dirty = true;

        EditResult {
            start: s,
            end: e,
            inserted: inserted.to_string(),
            removed,
            delta,
            ok: true,
        }
    }

    fn stats(&self) -> BackendStats {
        self.stats.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn piece_backend_basic() {
        let mut b = PieceBackend::new("Alpha\n```\ncode A\n```\n");
        assert_eq!(b.text(), "Alpha\n```\ncode A\n```\n");
        let blocks = b.scan();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].name, "Alpha");
        assert_eq!(&b.text()[blocks[0].body_start..blocks[0].body_end], "code A");
    }

    #[test]
    fn piece_backend_edit() {
        let mut b = PieceBackend::new("Alpha\n```\ncode A\n```\n");
        let blocks = b.scan();
        let body_end = blocks[0].body_end;
        b.apply_edit(body_end, body_end, "X");
        // scan triggers full rescan
        let blocks = b.scan();
        assert_eq!(&b.text()[blocks[0].body_start..blocks[0].body_end], "code AX");
    }

    #[test]
    fn piece_backend_lazy_no_scan_per_edit() {
        let mut b = PieceBackend::new("Alpha\n```\ncode A\n```\n");
        let blocks = b.scan();
        let body_end = blocks[0].body_end;
        // Many edits without scan – should only shift, not rescan
        for _ in 0..100 {
            let cur_blocks = b.blocks.clone();
            let be = cur_blocks[0].body_end;
            b.apply_edit(be, be, "x");
        }
        assert!(b.dirty);
        let blocks = b.scan();
        assert!(!b.dirty);
        assert_eq!(blocks[0].body_end - blocks[0].body_start, "code A".len() + 100);
    }
}
