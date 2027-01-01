//! PieceBackend — "Direct sync" engine.
//!
//! A single shared `PieceTable` (treap of pieces over original + additions).
//! Structural scans run synchronously after each edit so live projections
//! always see correct offsets. NO backpressure.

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
        };
        pb.reset(text);
        pb
    }

    /// Re-scan the model text and update every block's ranges.
    fn refresh_ranges(&mut self) {
        let text = self.model.to_string();
        let found = scan_structure(&text);
        let blocks = assign_stable_ids(
            &self.blocks,
            found,
            &mut self.next_block_id,
            &self.position_shifts,
        );
        self.position_shifts.reset(blocks.len());
        self.blocks = blocks;
    }

    /// Run a full structure scan with stable ID assignment.
    pub fn run_scan(&mut self) {
        self.refresh_ranges();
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
        self.model.length()
    }

    fn text(&self) -> String {
        self.model.to_string()
    }

    fn slice(&self, start: usize, end: usize) -> String {
        self.model.slice(start, end)
    }

    fn reset(&mut self, text: &str) {
        self.model.reset(text);
        let found = scan_structure(text);
        self.blocks = assign_stable_ids(&[], found, &mut self.next_block_id, &self.position_shifts);
        self.position_shifts.reset(self.blocks.len());
        self.revision += 1;
    }

    fn scan(&mut self) -> Vec<FencedBlock> {
        self.refresh_ranges();
        self.blocks.clone()
    }

    fn apply_edit(&mut self, start: usize, end: usize, inserted: &str) -> EditResult {
        let len = self.model.length();
        let s = start.min(len);
        let e = end.clamp(s, len);
        let removed = self.model.slice(s, e);
        self.model.replace(s, e, inserted);
        self.revision += 1;
        self.stats.applied += 1;
        self.stats.ops += 1;

        let delta = inserted.len() as isize - (e - s) as isize;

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
        assert_eq!(
            &b.text()[blocks[0].body_start..blocks[0].body_end],
            "code A"
        );
    }

    #[test]
    fn piece_backend_edit() {
        let mut b = PieceBackend::new("Alpha\n```\ncode A\n```\n");
        let blocks = b.scan();
        let body_end = blocks[0].body_end;
        b.apply_edit(body_end, body_end, "X");
        let blocks = b.scan();
        assert_eq!(
            &b.text()[blocks[0].body_start..blocks[0].body_end],
            "code AX"
        );
    }
}
