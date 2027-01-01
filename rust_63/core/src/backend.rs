//! SyncBackend trait — the swappable synchronisation engine interface.
//!
//! Both `PieceBackend` (direct, synchronous) and `SlotBackend` (SyncPump,
//! bounded-queue with real backpressure) implement this trait so the app
//! layer and benchmarks can drive either one through the same API.

use crate::scanner::FencedBlock;

/// Which backend is active. Used for display, switching, and benchmarking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendKind {
    MessageStore,
    PieceTable,
    SyncPump,
}

impl BackendKind {
    pub fn name(&self) -> &'static str {
        match self {
            BackendKind::MessageStore => "MessageStore (Message[] authority)",
            BackendKind::PieceTable => "PieceTable (direct)",
            BackendKind::SyncPump => "SyncPump (slot)",
        }
    }
}

/// Result of applying an edit through a backend.
#[derive(Clone, Debug)]
pub struct EditResult {
    pub start: usize,
    pub end: usize,
    pub inserted: String,
    pub removed: String,
    pub delta: isize,
    /// For the slot backend, `ok == false` means the edit was rejected by
    /// backpressure. The piece backend always returns `ok == true`.
    pub ok: bool,
}

/// Counters exposed by every backend for diagnostics and benchmarks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BackendStats {
    pub offered: usize,
    pub applied: usize,
    pub dropped: usize,
    pub ops: usize,
    pub coalesced: usize,
    pub flushes: usize,
    pub peak_depth: usize,
    pub last_batch_raw: usize,
    pub last_batch_ops: usize,
}

/// The trait every sync backend must implement.
pub trait SyncBackend: Send {
    /// Human-readable name for status bars and benchmark reports.
    fn name(&self) -> &str;

    /// Which backend kind this is.
    fn kind(&self) -> BackendKind;

    /// Current document length in bytes.
    fn length(&self) -> usize;

    /// Return the full document text.
    fn text(&self) -> String;

    /// Slice the document text (bytes).
    fn slice(&self, start: usize, end: usize) -> String;

    /// Replace the entire document.
    fn reset(&mut self, text: &str);

    /// Return the current block layout.
    fn scan(&mut self) -> Vec<FencedBlock>;

    /// Apply a single edit.
    fn apply_edit(&mut self, start: usize, end: usize, inserted: &str) -> EditResult;

    /// Return cumulative statistics.
    fn stats(&self) -> BackendStats;

    /// Optional message-native edit path. Backends that store ChatML as one
    /// flat text can return `None`; callers should fall back to absolute
    /// `apply_edit`.
    fn edit_message_content(
        &mut self,
        _message_id: &str,
        _start: usize,
        _end: usize,
        _inserted: &str,
    ) -> Option<EditResult> {
        None
    }

    /// Optional block-native edit path where start/end are relative to the
    /// block body.
    fn edit_block_body(
        &mut self,
        _block_id: &str,
        _start: usize,
        _end: usize,
        _inserted: &str,
    ) -> Option<EditResult> {
        None
    }

    fn set_message_role(&mut self, _message_id: &str, _role: &str) -> bool {
        false
    }

    fn move_message(&mut self, _message_id: &str, _direction: isize) -> bool {
        false
    }

    fn delete_message(&mut self, _message_id: &str) -> bool {
        false
    }

    /// Drain any deferred operations (e.g. the SyncPump queue).
    /// Returns the number of operations drained. The piece backend returns 0.
    fn drain_pump(&mut self) -> usize {
        0
    }
}
