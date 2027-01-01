use crate::backend::{BackendKind, BackendStats, SyncBackend};
use crate::chatml_parser::{END, START};
use crate::history::{EditAction, History};
use crate::chat_document::MessageBackend;
use crate::piece_backend::PieceBackend;
use crate::scanner::{scan_structure, FencedBlock};
use crate::slot_backend::SlotBackend;
use crate::stress_content::{build_expected_block_bodies, build_stress_content, StressContent};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub fn sample_text() -> String {
    format!("{START}system\nYou are a concise assistant.\n\nPolicy\n```text\nAnswer directly and safely.\n```\n{END}\n{START}user\nExplain how this editor works.\n\nExample\n```js\nconsole.log(\"One source; two editable projections.\");\n```\n{END}\n")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutMode {
    Source,
    Split,
    Blocks,
}

// New: visible panels for toggle UI (replaces SPLIT logic, keeps similar)
#[derive(Clone, Debug)]
pub struct VisiblePanels {
    pub source: bool,
    pub messages: bool,
    pub blocks: bool,
    pub explorer: bool,
}
impl VisiblePanels {
    pub fn new() -> Self {
        Self {
            source: true,
            messages: true,
            blocks: true,
            explorer: true,
        }
    }
    pub fn count(&self) -> usize {
        [self.source, self.messages, self.blocks, self.explorer]
            .iter()
            .filter(|&&b| b)
            .count()
    }
    pub fn toggle(&mut self, panel: &str) {
        match panel {
            "source" => {
                if self.count() == 1 && self.source {
                    return;
                }
                self.source = !self.source;
            }
            "messages" => {
                if self.count() == 1 && self.messages {
                    return;
                }
                self.messages = !self.messages;
            }
            "blocks" => {
                if self.count() == 1 && self.blocks {
                    return;
                }
                self.blocks = !self.blocks;
            }
            "explorer" => {
                if self.count() == 1 && self.explorer {
                    return;
                }
                self.explorer = !self.explorer;
            }
            _ => {}
        }
    }
}

pub struct ScanRequest {
    pub revision: u64,
    pub text: String,
}

pub struct ScanResult {
    pub revision: u64,
    pub blocks: Vec<FencedBlock>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditOrigin {
    Source,
    Block(String),
    Undo,
    Redo,
    System(String),
}

impl EditOrigin {
    pub fn as_str(&self) -> &str {
        match self {
            EditOrigin::Source => "source",
            EditOrigin::Block(id) => id.as_str(),
            EditOrigin::Undo => "undo",
            EditOrigin::Redo => "redo",
            EditOrigin::System(s) => s.as_str(),
        }
    }
}

pub struct SingleTextApp {
    pub backend: Box<dyn SyncBackend>,
    pub backend_kind: BackendKind,
    pub blocks: Vec<FencedBlock>,
    pub revision: u64,
    pub direct_patches: u64,
    pub layout_mode: LayoutMode,
    pub visible_panels: VisiblePanels,
    pub collapsed_messages: std::collections::HashSet<String>,
    pub active_message_id: Option<String>,
    pub source_width_pct: f32,

    pub source_text: String,
    pub block_texts: HashMap<String, String>,

    pub cursor_status: String,
    pub save_status: String,
    pub buffer_status: String,
    pub scan_note: String,

    pub history: History,

    pub scan_tx: mpsc::Sender<ScanRequest>,
    pub scan_rx: mpsc::Receiver<ScanResult>,
    pub structure_pending: bool,
    pub scan_deadline: Option<Instant>,

    pub save_deadline: Option<Instant>,
    pub compact_deadline: Option<Instant>,
    pub pending_focus_last_block: bool,
    pub focus_target_id: Option<String>,

    pub toast: Option<(String, Instant)>,
    pub current_file_path: Option<PathBuf>,
    pub force_sync_editors: bool,

    // Benchmark panel UI state
    pub bench_panel_open: bool,
    pub bench_scenario: String,
    pub bench_tokens: usize,
    pub bench_output: String,
    pub bench_status: String,

    // Visual stress test state
    pub stress_running: bool,
    pub stress_phase: u32,      // 0=idle, 1=Phase1, 2=Phase2, 3=Phase3
    pub stress_step: usize,     // current block index
    pub stress_kind_idx: usize, // which backend (0=piece, 1=slot)
    pub stress_content: Option<StressContent>,
    pub stress_results: Vec<String>,
    pub stress_timing: Vec<f64>,
    pub stress_p2t0: Option<std::time::Instant>,
    pub stress_p3t0: Option<std::time::Instant>,
}

impl SingleTextApp {
    pub fn new(initial_text: &str) -> Self {
        let backend: Box<dyn SyncBackend> = Box::new(MessageBackend::new(initial_text));
        let block_texts = HashMap::new();

        let (req_tx, req_rx) = mpsc::channel::<ScanRequest>();
        let (res_tx, res_rx) = mpsc::channel::<ScanResult>();

        std::thread::spawn(move || {
            while let Ok(req) = req_rx.recv() {
                let blocks = scan_structure(&req.text);
                let _ = res_tx.send(ScanResult {
                    revision: req.revision,
                    blocks,
                });
            }
        });

        let mut app = Self {
            backend,
            backend_kind: BackendKind::MessageStore,
            blocks: Vec::new(),
            revision: 0,
            direct_patches: 0,
            layout_mode: LayoutMode::Split,
            visible_panels: VisiblePanels::new(),
            collapsed_messages: std::collections::HashSet::new(),
            active_message_id: None,
            source_width_pct: 57.0,
            source_text: initial_text.to_string(),
            block_texts,
            cursor_status: "cursor 0".to_string(),
            save_status: "local".to_string(),
            buffer_status: "message store".to_string(),
            scan_note: "scan idle".to_string(),
            history: History::new(),
            scan_tx: req_tx,
            scan_rx: res_rx,
            structure_pending: false,
            scan_deadline: None,
            save_deadline: None,
            compact_deadline: None,
            pending_focus_last_block: false,
            focus_target_id: None,
            toast: None,
            current_file_path: None,
            force_sync_editors: false,
            bench_panel_open: false,
            bench_scenario: "llm5".to_string(),
            bench_tokens: 4000,
            bench_output: "Pick a scenario and run.".to_string(),
            bench_status: "bench idle".to_string(),

            stress_running: false,
            stress_phase: 0,
            stress_step: 0,
            stress_kind_idx: 0,
            stress_content: None,
            stress_results: Vec::new(),
            stress_timing: Vec::new(),
            stress_p2t0: None,
            stress_p3t0: None,
        };
        app.blocks = app.backend.scan();
        app.sync_block_texts();
        app
    }

    pub fn switch_backend(&mut self, kind: BackendKind) {
        if self.backend_kind == kind {
            return;
        }
        self.backend.drain_pump();
        let cur_text = self.backend.text();
        self.backend = match kind {
            BackendKind::MessageStore => Box::new(MessageBackend::new(&cur_text)),
            BackendKind::PieceTable => Box::new(PieceBackend::new(&cur_text)),
            BackendKind::SyncPump => {
                let mut backend = SlotBackend::new();
                backend.reset(&cur_text);
                Box::new(backend)
            }
        };
        self.backend_kind = kind;
        self.blocks = self.backend.scan();
        self.sync_block_texts();
        self.source_text = cur_text;
        self.buffer_status = match kind {
            BackendKind::MessageStore => "message store".to_string(),
            BackendKind::PieceTable => "piece buffer".to_string(),
            BackendKind::SyncPump => "slot pump".to_string(),
        };
        self.force_sync_editors = true;
        self.show_toast(&format!("Backend → {}", kind.name()));
    }

    pub fn sync_block_texts(&mut self) {
        let text = self.backend.text();
        self.source_text = text.clone();
        let mut new_texts = HashMap::new();
        for block in &self.blocks {
            let end = block.body_end.min(text.len());
            let start = block.body_start.min(end);
            if start <= text.len() && end <= text.len() {
                new_texts.insert(block.id.clone(), text[start..end].to_string());
            }
        }
        self.block_texts = new_texts;
    }

    pub fn doc_length(&self) -> usize {
        self.backend.length()
    }

    pub fn stats(&self) -> BackendStats {
        self.backend.stats()
    }

    pub fn load_initial_text(saved: Option<&str>) -> String {
        if let Some(saved) = saved {
            if !saved.is_empty() {
                return saved.to_string();
            }
        }
        if let Ok(file_content) = std::fs::read_to_string("singletext_backup.md") {
            return file_content;
        }
        sample_text()
    }

    pub fn serialize_document(&self) -> String {
        self.backend.text()
    }

    pub fn show_toast(&mut self, msg: &str) {
        self.toast = Some((
            msg.to_string(),
            Instant::now() + Duration::from_millis(1800),
        ));
    }

    pub fn tick(&mut self, now: Instant) -> bool {
        let mut repaint = false;

        // Drain any deferred pump operations (critical for slot backend)
        if self.backend.drain_pump() > 0 {
            self.blocks = self.backend.scan();
            self.sync_block_texts();
            repaint = true;
        }

        if let Some(deadline) = self.scan_deadline {
            if now >= deadline {
                self.run_structure_scan();
            } else {
                repaint = true;
            }
        }

        while let Ok(res) = self.scan_rx.try_recv() {
            self.accept_structure_scan(res.revision, res.blocks);
            repaint = true;
        }

        if let Some(deadline) = self.save_deadline {
            if now >= deadline {
                self.save_now();
            } else {
                repaint = true;
            }
        }

        if let Some(deadline) = self.compact_deadline {
            if now >= deadline {
                self.compact_now();
            } else {
                repaint = true;
            }
        }

        repaint
    }

    pub fn fallback_diff(old_val: &str, new_val: &str) -> (usize, usize, String) {
        let old_bytes = old_val.as_bytes();
        let new_bytes = new_val.as_bytes();
        let min_len = old_bytes.len().min(new_bytes.len());
        let mut start = 0;
        while start < min_len && old_bytes[start] == new_bytes[start] {
            start += 1;
        }
        while start > 0 && (!old_val.is_char_boundary(start) || !new_val.is_char_boundary(start)) {
            start -= 1;
        }
        let mut old_end = old_bytes.len();
        let mut new_end = new_bytes.len();
        while old_end > start && new_end > start && old_bytes[old_end - 1] == new_bytes[new_end - 1]
        {
            old_end -= 1;
            new_end -= 1;
        }
        while old_end > start && !old_val.is_char_boundary(old_end) {
            old_end += 1;
        }
        while new_end > start && !new_val.is_char_boundary(new_end) {
            new_end += 1;
        }
        (start, old_end, new_val[start..new_end].to_string())
    }

    pub fn apply_message_body_edit(
        &mut self,
        message_id: &str,
        start: usize,
        end: usize,
        inserted: &str,
        record_history: bool,
    ) {
        if let Some(result) = self.backend.edit_message_content(message_id, start, end, inserted) {
            if record_history && result.removed != inserted {
                self.history.record(EditAction {
                    start: result.start,
                    removed: result.removed.clone(),
                    inserted: result.inserted.clone(),
                    origin: format!("message:{message_id}"),
                    time: Instant::now(),
                });
            }
            self.after_backend_mutation();
        }
    }

    pub fn apply_block_body_edit(
        &mut self,
        block_id: &str,
        start: usize,
        end: usize,
        inserted: &str,
        record_history: bool,
    ) -> bool {
        if let Some(result) = self.backend.edit_block_body(block_id, start, end, inserted) {
            if record_history && result.removed != inserted {
                self.history.record(EditAction {
                    start: result.start,
                    removed: result.removed.clone(),
                    inserted: result.inserted.clone(),
                    origin: format!("block:{block_id}"),
                    time: Instant::now(),
                });
            }
            self.after_backend_mutation();
            true
        } else {
            false
        }
    }

    fn after_backend_mutation(&mut self) {
        self.revision += 1;
        self.direct_patches += 1;
        self.backend.drain_pump();
        self.blocks = self.backend.scan();
        self.sync_block_texts();
        self.schedule_save();
    }

    /// Backend-agnostic transaction. Delegates to whatever backend is active.
    pub fn apply_transaction(
        &mut self,
        start: usize,
        end: usize,
        inserted: &str,
        origin: EditOrigin,
        record_history: bool,
    ) {
        let len = self.backend.length();
        let start = start.clamp(0, len);
        let end = end.clamp(start, len);
        let removed = self.backend.slice(start, end);

        if record_history && removed != inserted {
            self.history.record(EditAction {
                start,
                removed: removed.clone(),
                inserted: inserted.to_string(),
                origin: origin.as_str().to_string(),
                time: Instant::now(),
            });
        }

        let _result = self.backend.apply_edit(start, end, inserted);
        self.after_backend_mutation();
    }

    pub fn move_message(&mut self, message_id: &str, direction: isize) {
        if self.backend.move_message(message_id, direction) {
            self.after_backend_mutation();
            return;
        }
        let text = self.backend.text();
        let tree = crate::chatml_parser::parse(&text, None);
        let index = match tree.messages.iter().position(|m| m.id == message_id) {
            Some(idx) => idx,
            None => return,
        };
        let other = (index as isize + direction) as usize;
        if other >= tree.messages.len() {
            return;
        }
        let first = if direction < 0 { &tree.messages[other] } else { &tree.messages[index] };
        let second = if direction < 0 { &tree.messages[index] } else { &tree.messages[other] };

        let a_start = first.open_start;
        let a_end = if first.closed { first.close_end.unwrap_or(first.body_end) } else { first.body_end };
        let b_start = second.open_start;
        let b_end = if second.closed { second.close_end.unwrap_or(second.body_end) } else { second.body_end };

        if a_end > b_start {
            return;
        }
        let between = &text[a_end..b_start];
        let swapped = format!("{}{}{}", &text[b_start..b_end], between, &text[a_start..a_end]);
        self.apply_transaction(a_start, b_end, &swapped, EditOrigin::Source, true);
    }

    pub fn delete_message(&mut self, message_id: &str) {
        if self.backend.delete_message(message_id) {
            self.after_backend_mutation();
            return;
        }
        let text = self.backend.text();
        let tree = crate::chatml_parser::parse(&text, None);
        let msg = match tree.messages.iter().find(|m| m.id == message_id) {
            Some(m) => m,
            None => return,
        };
        let start = msg.open_start;
        let mut end = if msg.closed { msg.close_end.unwrap_or(msg.body_end) } else { msg.body_end };
        while end < text.len() && text.as_bytes()[end] == b'\n' {
            end += 1;
        }
        self.apply_transaction(start, end, "", EditOrigin::Source, true);
    }

    pub fn cycle_message_role(&mut self, message_id: &str) {
        let text = self.backend.text();
        let tree = crate::chatml_parser::parse(&text, None);
        let msg = match tree.messages.iter().find(|m| m.id == message_id) {
            Some(m) => m,
            None => return,
        };
        let current = &msg.role;
        let roles = ["system", "user", "assistant"];
        let idx = roles.iter().position(|r| r == current).unwrap_or(0);
        let new_role = roles[(idx + 1) % roles.len()];
        if self.backend.set_message_role(message_id, new_role) {
            self.after_backend_mutation();
            return;
        }

        let open_start = msg.open_start;
        let open_end = msg.open_end;
        let line = &text[open_start..open_end];
        let after = START.len();
        
        let (role_start, role_end) = if !current.is_empty() && current != "unnamed" {
            match line.find(current) {
                Some(found) => (open_start + found, open_start + found + current.len()),
                None => return,
            }
        } else {
            (open_start + after, open_start + after)
        };
        self.apply_transaction(role_start, role_end, new_role, EditOrigin::Source, true);
    }

    pub fn schedule_structure_scan(&mut self, delay: Duration) {
        self.structure_pending = true;
        self.scan_note = if delay.as_millis() > 0 {
            format!("scan in {}ms", delay.as_millis())
        } else {
            "scan queued".to_string()
        };
        self.scan_deadline = Some(Instant::now() + delay);
    }

    pub fn run_structure_scan(&mut self) {
        self.scan_deadline = None;
        self.scan_note = "worker scanning".to_string();
        let req = ScanRequest {
            revision: self.revision,
            text: self.backend.text(),
        };
        let _ = self.scan_tx.send(req);
    }

    pub fn accept_structure_scan(&mut self, scan_revision: u64, next_blocks: Vec<FencedBlock>) {
        if scan_revision != self.revision {
            if self.structure_pending {
                self.schedule_structure_scan(Duration::from_millis(500));
            }
            return;
        }
        self.blocks = next_blocks;
        self.sync_block_texts();
        self.structure_pending = false;
        self.scan_note = "scan idle".to_string();
        self.buffer_status = match self.backend_kind {
            BackendKind::MessageStore => "message store".to_string(),
            BackendKind::PieceTable => "piece buffer".to_string(),
            BackendKind::SyncPump => "slot pump".to_string(),
        };
        if self.pending_focus_last_block && !self.blocks.is_empty() {
            self.pending_focus_last_block = false;
            let last_id = self.blocks.last().unwrap().id.clone();
            self.visible_panels.blocks = true;
            self.focus_target_id = Some(last_id);
        }
    }

    pub fn schedule_save(&mut self) {
        self.save_status = "modified".to_string();
        self.save_deadline = Some(Instant::now() + Duration::from_millis(1200));
    }

    pub fn save_now(&mut self) -> String {
        self.save_deadline = None;
        let text = self.backend.text();
        if let Some(ref path) = self.current_file_path {
            if std::fs::write(path, &text).is_ok() {
                self.save_status = format!(
                    "saved {}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                );
                return self.save_status.clone();
            }
        }
        let _ = std::fs::write("singletext_backup.md", &text);
        self.save_status = "saved local".to_string();
        self.save_status.clone()
    }

    pub fn schedule_compaction(&mut self) {
        self.compact_deadline = Some(Instant::now() + Duration::from_millis(1600));
    }

    pub fn compact_now(&mut self) {
        self.compact_deadline = None;
        let text = self.backend.text();
        self.backend.reset(&text);
        self.blocks = self.backend.scan();
        self.sync_block_texts();
        self.buffer_status = "buffer compacted".to_string();
    }

    pub fn append_block(&mut self) {
        let source = self.backend.text();
        let separator = if source.is_empty() {
            ""
        } else if source.ends_with("\n\n") {
            ""
        } else if source.ends_with('\n') {
            "\n"
        } else {
            "\n\n"
        };
        let addition = format!("{}```\n\n```\n", separator);
        let len = self.backend.length();
        self.pending_focus_last_block = true;
        self.apply_transaction(
            len,
            len,
            &addition,
            EditOrigin::System("new-block".to_string()),
            true,
        );
        self.schedule_structure_scan(Duration::from_millis(0));
    }

    pub fn reset_document(&mut self) {
        let len = self.backend.length();
        self.apply_transaction(
            0,
            len,
            &sample_text(),
            EditOrigin::System("reset".to_string()),
            true,
        );
        self.history.clear();
        self.schedule_structure_scan(Duration::from_millis(0));
        self.force_sync_editors = true;
        self.show_toast("Demo document restored");
    }

    pub fn undo(&mut self) {
        if let Some(action) = self.history.pop_undo() {
            self.apply_transaction(
                action.start,
                action.start + action.inserted.len(),
                &action.removed,
                EditOrigin::Undo,
                false,
            );
            self.force_sync_editors = true;
            self.show_toast("Undo applied");
        }
    }

    pub fn redo(&mut self) {
        if let Some(action) = self.history.pop_redo() {
            self.apply_transaction(
                action.start,
                action.start + action.removed.len(),
                &action.inserted,
                EditOrigin::Redo,
                false,
            );
            self.force_sync_editors = true;
            self.show_toast("Redo applied");
        }
    }

    pub fn open_file(&mut self, path: &Path) {
        if let Ok(content) = std::fs::read_to_string(path) {
            self.current_file_path = Some(path.to_path_buf());
            let len = self.backend.length();
            self.apply_transaction(
                0,
                len,
                &content,
                EditOrigin::System("open-file".to_string()),
                true,
            );
            self.history.clear();
            self.schedule_structure_scan(Duration::from_millis(0));
            self.force_sync_editors = true;
            self.show_toast(&format!(
                "Opened {}",
                path.file_name().unwrap_or_default().to_string_lossy()
            ));
        }
    }

    pub fn save_to_file(&mut self, path: &Path) {
        self.current_file_path = Some(path.to_path_buf());
        self.save_now();
        self.show_toast(&format!(
            "Saved as {}",
            path.file_name().unwrap_or_default().to_string_lossy()
        ));
    }

    /// Start the visual 3-phase stress test on both backends.
    /// Phase 1: load full document via reset() — blocks appear.
    /// Phase 2: type text into each block's body — user sees appends.
    /// Phase 3: delete ranges from block bodies — user sees deletions.
    /// After both backends, show correctness results in bench_output.
    pub fn start_stress_test(&mut self, scale: usize) {
        let content = build_stress_content(scale.max(1).min(5));
        self.stress_content = Some(content.clone());
        self.stress_results.clear();
        self.stress_timing.clear();
        self.stress_kind_idx = 0;
        self.stress_phase = 1;
        self.stress_step = 0;
        self.stress_running = true;
        self.bench_panel_open = true;
        self.bench_output = format!("Stress Test: scale={}\n\n", scale);
        self.bench_status = "stress: Phase 1 piece".to_string();

        // Switch to piece backend and load Phase 1 document
        self._switch_for_stress(BackendKind::PieceTable, &content.phase1);
    }

    fn _switch_for_stress(&mut self, kind: BackendKind, doc: &str) {
        self.backend.drain_pump();
        self.backend = match kind {
            BackendKind::MessageStore => Box::new(MessageBackend::new(doc)),
            BackendKind::PieceTable => Box::new(PieceBackend::new(doc)),
            BackendKind::SyncPump => {
                let mut b = SlotBackend::new();
                b.reset(doc);
                Box::new(b)
            }
        };
        self.backend_kind = kind;
        self.blocks = self.backend.scan();
        self.sync_block_texts();
        self.source_text = self.backend.text();
        self.force_sync_editors = true;
        self.buffer_status = match kind {
            BackendKind::MessageStore => "message store",
            BackendKind::PieceTable => "piece buffer",
            BackendKind::SyncPump => "slot pump",
        }
        .to_string();
    }

    /// Called each frame while stress test is running.
    /// Returns true if a repaint is needed.
    pub fn stress_tick(&mut self, _now: std::time::Instant) -> bool {
        if !self.stress_running {
            return false;
        }

        let content = match &self.stress_content {
            Some(c) => c.clone(),
            None => return false,
        };

        match self.stress_phase {
            1 => {
                // Phase 1 complete — move to Phase 2
                self.stress_phase = 2;
                self.stress_step = 0;
                let kind_name = if self.stress_kind_idx == 0 {
                    "piece"
                } else {
                    "slot"
                };
                self.bench_status = format!("stress: Phase 2 {}", kind_name);
                true
            }
            2 => {
                // Phase 2: edit each block at body_end
                if self.stress_step >= content.block_edits.len().min(self.blocks.len()) {
                    // Phase 2 done -> Phase 3
                    self.stress_p2t0 = None;
                    self.stress_phase = 3;
                    self.stress_step = 0;
                    let kind_name = if self.stress_kind_idx == 0 {
                        "piece"
                    } else {
                        "slot"
                    };
                    self.bench_status = format!("stress: Phase 3 {}", kind_name);
                    return true;
                }

                if self.stress_step >= self.blocks.len() {
                    self.stress_step += 1;
                    return true;
                }

                let idx = self.stress_step;
                let edit_text = &content.block_edits[idx];
                let block = &self.blocks[idx];
                self.apply_transaction(
                    block.body_end,
                    block.body_end,
                    edit_text,
                    EditOrigin::System(format!("stress-p2-{}", idx)),
                    false,
                );
                self.bench_status = format!(
                    "stress: Phase 2 block {}/{}",
                    idx + 1,
                    content.block_edits.len().min(self.blocks.len())
                );
                self.stress_step += 1;
                true
            }
            3 => {
                // Phase 3: delete ranges from blocks
                if self.stress_step >= content.deletes.len().min(self.blocks.len()) {
                    // Phase 3 done — verify correctness
                    self.stress_p3t0 = None;
                    self._verify_stress_result(&content);
                    // Move to next backend or finish
                    self.stress_kind_idx += 1;
                    if self.stress_kind_idx >= 2 {
                        self._finish_stress();
                    } else {
                        // Switch to slot backend
                        self.stress_phase = 1;
                        self.stress_step = 0;
                        self.bench_status = "stress: Phase 1 slot".to_string();
                        self._switch_for_stress(BackendKind::SyncPump, &content.phase1);
                    }
                    return true;
                }

                if let Some((del_s, del_e)) = content.deletes[self.stress_step] {
                    let idx = self.stress_step;
                    if idx < self.blocks.len() {
                        let block = &self.blocks[idx];
                        let abs_start = block.body_start + del_s;
                        let abs_end = block.body_start + del_e;
                        self.apply_transaction(
                            abs_start,
                            abs_end,
                            "",
                            EditOrigin::System(format!("stress-p3-{}", idx)),
                            false,
                        );
                        self.bench_status = format!(
                            "stress: Phase 3 delete {}/{}",
                            idx + 1,
                            content.deletes.len().min(self.blocks.len())
                        );
                    }
                }
                self.stress_step += 1;
                true
            }
            _ => false,
        }
    }

    fn _verify_stress_result(&mut self, content: &StressContent) {
        let actual_full = self.backend.text();
        let expected_full = &content.expected;

        let mut details: Vec<String> = Vec::new();
        let mut all_pass = true;

        // Full text comparison
        let max_compare = actual_full.len().min(expected_full.len());
        let mut diff_pos: isize = -1;
        for i in 0..max_compare {
            if actual_full.as_bytes()[i] != expected_full.as_bytes()[i] {
                diff_pos = i as isize;
                break;
            }
        }

        if diff_pos == -1 && actual_full.len() == expected_full.len() {
            details.push("Full document text: ✓ PASS (exact match)".to_string());
        } else {
            if diff_pos == -1 {
                diff_pos = max_compare as isize;
            }
            let actual_snip: String = actual_full
                .chars()
                .skip(diff_pos as usize)
                .take(60)
                .collect();
            let expected_snip: String = expected_full
                .chars()
                .skip(diff_pos as usize)
                .take(60)
                .collect();
            details.push(format!("Full document text: ✗ FAIL at pos {}", diff_pos));
            details.push(format!("  expected: {:?}", expected_snip));
            details.push(format!("  actual:   {:?}", actual_snip));
            all_pass = false;
        }

        // Block-by-block verification
        let actual_blocks = self.backend.scan();
        let expected_bodies = build_expected_block_bodies(content);
        for i in 0..expected_bodies.len().max(actual_blocks.len()) {
            if i >= expected_bodies.len() {
                details.push(format!("Block {}: EXTRA (unexpected block)", i + 1));
                all_pass = false;
                continue;
            }
            if i >= actual_blocks.len() {
                details.push(format!("Block {}: MISSING (expected body)", i + 1));
                all_pass = false;
                continue;
            }
            let exp_body = &expected_bodies[i];
            let act_body = &actual_full[actual_blocks[i].body_start..actual_blocks[i].body_end];
            if act_body == exp_body {
                details.push(format!("Block {} body: ✓ PASS", i + 1));
            } else {
                let mut bd: isize = -1;
                for j in 0..act_body.len().min(exp_body.len()) {
                    if act_body.as_bytes()[j] != exp_body.as_bytes()[j] {
                        bd = j as isize;
                        break;
                    }
                }
                if bd == -1 && act_body.len() != exp_body.len() {
                    bd = act_body.len().min(exp_body.len()) as isize;
                }
                let e_s: String = exp_body
                    .chars()
                    .skip((bd.max(0)) as usize)
                    .take(50)
                    .collect();
                let a_s: String = act_body
                    .chars()
                    .skip((bd.max(0)) as usize)
                    .take(50)
                    .collect();
                details.push(format!(
                    "Block {} body: ✗ FAIL at {} expected={:?} got={:?}",
                    i + 1,
                    if bd < 0 {
                        "len".to_string()
                    } else {
                        bd.to_string()
                    },
                    e_s,
                    a_s
                ));
                all_pass = false;
            }
        }

        if expected_bodies.len() == actual_blocks.len() {
            details.push(format!("Block count: ✓ PASS ({})", expected_bodies.len()));
        } else {
            details.push(format!(
                "Block count: ✗ FAIL expected {} got {}",
                expected_bodies.len(),
                actual_blocks.len()
            ));
            all_pass = false;
        }

        let status_txt = if all_pass {
            "✓ ALL PASS"
        } else {
            "✗ FAILURES"
        };
        let total_chars = content.expected.len();

        let kind_name = if self.stress_kind_idx == 0 {
            "PieceTable (direct)"
        } else {
            "SyncPump (slot)"
        };
        let mut result = format!("\n[{}]\n  total chars : {}\n", kind_name, total_chars);
        result.push_str(&format!("  correctness : {}\n", status_txt));
        result.push_str("  details     :\n");
        for d in &details {
            result.push_str(&format!("    {}\n", d));
        }

        self.stress_results.push(result.clone());
        self.bench_output.push_str(&result);
    }

    fn _finish_stress(&mut self) {
        // Compare both backends
        if self.stress_results.len() >= 2 {
            let r0 = &self.stress_results[0];
            let r1 = &self.stress_results[1];
            // Extract speed info from results text (simple heuristic)
            let p0_pass = r0.contains("✓ ALL PASS");
            let p1_pass = r1.contains("✓ ALL PASS");
            self.bench_output.push_str(&format!(
                "\n==> PieceTable correctness: {}  |  SyncPump correctness: {}\n",
                if p0_pass { "all-pass" } else { "FAIL" },
                if p1_pass { "all-pass" } else { "FAIL" },
            ));
        }
        self.bench_output
            .push_str("\nDocument left in final state for inspection.\n");
        self.bench_status = "stress done".to_string();
        self.stress_running = false;
    }

    /// Run a benchmark scenario and return (name, wall_ms, stats).
    fn run_bench_scenario(
        kind: BackendKind,
        _scenario: &str,
        token_count: usize,
    ) -> (String, f64, BackendStats) {
        let mut backend: Box<dyn SyncBackend> = match kind {
            BackendKind::MessageStore => Box::new(MessageBackend::new(&sample_text())),
            BackendKind::PieceTable => Box::new(PieceBackend::new(&sample_text())),
            BackendKind::SyncPump => {
                let mut b = SlotBackend::new();
                b.reset(&sample_text());
                Box::new(b)
            }
        };

        let snippets = [
            "  console.log(\"Processing batch chunk...\");\n",
            "  const status = await db.save();\n",
            "  if (!status.ok) throw new Error(\"Sync failed\");\n",
            "  // stream token update inside buffer\n",
            "  let revised = model.serialize();\n",
            "  return revised;\n",
        ];
        let mut tokens = Vec::with_capacity(token_count);
        let mut si = 0;
        while tokens.len() < token_count {
            for ch in snippets[si % snippets.len()].chars() {
                if tokens.len() >= token_count {
                    break;
                }
                tokens.push(ch);
            }
            si += 1;
        }

        let blocks = backend.scan();
        let body_end = blocks
            .first()
            .map(|b| b.body_end)
            .unwrap_or(backend.length());

        let t0 = std::time::Instant::now();
        for i in 0..tokens.len() {
            let mut buf = [0u8; 4];
            let ch_str = tokens[i].encode_utf8(&mut buf);
            backend.apply_edit(body_end, body_end, ch_str);
        }
        let mut g = 0;
        while backend.drain_pump() > 0 && g < 10000 {
            g += 1;
        }
        let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;

        (kind.name().to_string(), wall_ms, backend.stats())
    }

    pub fn run_visual_benchmark(&mut self, scenario: &str, token_count: usize) {
        self.bench_status = "bench running".to_string();
        self.bench_output = format!(
            "Running \"{}\" with {} tokens on all backends...\n",
            scenario, token_count
        );

        let message_res = Self::run_bench_scenario(BackendKind::MessageStore, scenario, token_count);
        self.bench_output.push_str(&format_bench_result(&message_res));

        let piece_res = Self::run_bench_scenario(BackendKind::PieceTable, scenario, token_count);
        self.bench_output.push_str(&format_bench_result(&piece_res));

        let slot_res = Self::run_bench_scenario(BackendKind::SyncPump, scenario, token_count);
        self.bench_output.push_str(&format_bench_result(&slot_res));

        let results = [message_res, piece_res, slot_res];
        let fastest = results.iter().min_by(|a, b| a.1.partial_cmp(&b.1).unwrap()).unwrap();
        let slowest = results.iter().max_by(|a, b| a.1.partial_cmp(&b.1).unwrap()).unwrap();
        let ratio = slowest.1 / fastest.1.max(1e-6);
        self.bench_output.push_str(&format!(
            "\n==> faster wall : {} ({:.2}x vs slowest)\n",
            fastest.0, ratio
        ));
        self.bench_status = "bench done".to_string();
        self.bench_panel_open = true;
    }
}

fn format_bench_result(r: &(String, f64, BackendStats)) -> String {
    format!(
        "\n[{}]\n  wall: {:.2} ms\n  ops: {}\n  applied: {}\n  dropped: {}\n  coalesced: {}\n",
        r.0, r.1, r.2.ops, r.2.applied, r.2.dropped, r.2.coalesced
    )
}
