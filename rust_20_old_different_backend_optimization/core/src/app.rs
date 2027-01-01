use crate::backend::{BackendKind, BackendStats, SyncBackend};
use crate::history::{EditAction, History};
use crate::piece_backend::PieceBackend;
use crate::scanner::{scan_structure, FencedBlock};
use crate::slot_backend::SlotBackend;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub const SAMPLE_TEXT: &str = "# SingleText demo\n\n\
Overview\n\
```\n\
Type here. Each edit is patched into the shared document without reparsing.\n\
```\n\n\
Performance notes\n\
```\n\
The source and block editors are projections over one swappable sync backend.\n\
Toggle the backend in the top bar to compare direct vs pumped sync.\n\
```\n\n\
```\n\
This block is unnamed because a blank line sits before its opening fence.\n\
```\n";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutMode {
    Source,
    Split,
    Blocks,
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
}

impl SingleTextApp {
    pub fn new(initial_text: &str) -> Self {
        let backend: Box<dyn SyncBackend> = Box::new(PieceBackend::new(initial_text));
        let block_texts = HashMap::new();

        let (req_tx, req_rx) = mpsc::channel::<ScanRequest>();
        let (res_tx, res_rx) = mpsc::channel::<ScanResult>();

        std::thread::spawn(move || {
            while let Ok(req) = req_rx.recv() {
                let blocks = scan_structure(&req.text);
                let _ = res_tx.send(ScanResult { revision: req.revision, blocks });
            }
        });

        let mut app = Self {
            backend,
            backend_kind: BackendKind::PieceTable,
            blocks: Vec::new(),
            revision: 0,
            direct_patches: 0,
            layout_mode: LayoutMode::Split,
            source_width_pct: 57.0,
            source_text: initial_text.to_string(),
            block_texts,
            cursor_status: "cursor 0".to_string(),
            save_status: "local".to_string(),
            buffer_status: "piece buffer".to_string(),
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
        };
        app.blocks = app.backend.scan();
        app.sync_block_texts();
        app
    }

    pub fn switch_backend(&mut self, kind: BackendKind) {
        if self.backend_kind == kind { return; }
        self.backend.drain_pump();
        let cur_text = self.backend.text();
        self.backend = match kind {
            BackendKind::PieceTable => Box::new(PieceBackend::new(&cur_text)),
            BackendKind::SyncPump => Box::new(SlotBackend::new()),
        };
        if kind == BackendKind::SyncPump {
            self.backend.reset(&cur_text);
        }
        self.backend_kind = kind;
        self.blocks = self.backend.scan();
        self.sync_block_texts();
        self.source_text = cur_text;
        self.buffer_status = match kind {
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
            if !saved.is_empty() { return saved.to_string(); }
        }
        if let Ok(file_content) = std::fs::read_to_string("singletext_backup.md") {
            return file_content;
        }
        SAMPLE_TEXT.to_string()
    }

    pub fn serialize_document(&self) -> String {
        self.backend.text()
    }

    pub fn show_toast(&mut self, msg: &str) {
        self.toast = Some((msg.to_string(), Instant::now() + Duration::from_millis(1800)));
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
            if now >= deadline { self.save_now(); } else { repaint = true; }
        }

        if let Some(deadline) = self.compact_deadline {
            if now >= deadline { self.compact_now(); } else { repaint = true; }
        }

        repaint
    }

    pub fn fallback_diff(old_val: &str, new_val: &str) -> (usize, usize, String) {
        let old_bytes = old_val.as_bytes();
        let new_bytes = new_val.as_bytes();
        let min_len = old_bytes.len().min(new_bytes.len());
        let mut start = 0;
        while start < min_len && old_bytes[start] == new_bytes[start] { start += 1; }
        while start > 0 && (!old_val.is_char_boundary(start) || !new_val.is_char_boundary(start)) { start -= 1; }
        let mut old_end = old_bytes.len();
        let mut new_end = new_bytes.len();
        while old_end > start && new_end > start && old_bytes[old_end - 1] == new_bytes[new_end - 1] {
            old_end -= 1; new_end -= 1;
        }
        while old_end > start && !old_val.is_char_boundary(old_end) { old_end += 1; }
        while new_end > start && !new_val.is_char_boundary(new_end) { new_end += 1; }
        (start, old_end, new_val[start..new_end].to_string())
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
                start, removed: removed.clone(), inserted: inserted.to_string(),
                origin: origin.as_str().to_string(), time: Instant::now(),
            });
        }

        let _result = self.backend.apply_edit(start, end, inserted);
        self.revision += 1;
        self.direct_patches += 1;

        // Drain any deferred pump work immediately
        self.backend.drain_pump();

        // Sync projections from backend
        self.blocks = self.backend.scan();
        self.sync_block_texts();

        self.schedule_save();
    }

    pub fn schedule_structure_scan(&mut self, delay: Duration) {
        self.structure_pending = true;
        self.scan_note = if delay.as_millis() > 0 {
            format!("scan in {}ms", delay.as_millis())
        } else { "scan queued".to_string() };
        self.scan_deadline = Some(Instant::now() + delay);
    }

    pub fn run_structure_scan(&mut self) {
        self.scan_deadline = None;
        self.scan_note = "worker scanning".to_string();
        let req = ScanRequest { revision: self.revision, text: self.backend.text() };
        let _ = self.scan_tx.send(req);
    }

    pub fn accept_structure_scan(&mut self, scan_revision: u64, next_blocks: Vec<FencedBlock>) {
        if scan_revision != self.revision {
            if self.structure_pending { self.schedule_structure_scan(Duration::from_millis(500)); }
            return;
        }
        self.blocks = next_blocks;
        self.sync_block_texts();
        self.structure_pending = false;
        self.scan_note = "scan idle".to_string();
        self.buffer_status = match self.backend_kind {
            BackendKind::PieceTable => "piece buffer".to_string(),
            BackendKind::SyncPump => "slot pump".to_string(),
        };
        if self.pending_focus_last_block && !self.blocks.is_empty() {
            self.pending_focus_last_block = false;
            let last_id = self.blocks.last().unwrap().id.clone();
            self.layout_mode = LayoutMode::Split;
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
                self.save_status = format!("saved {}", path.file_name().unwrap_or_default().to_string_lossy());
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
        let separator = if source.is_empty() { "" }
            else if source.ends_with("\n\n") { "" }
            else if source.ends_with('\n') { "\n" }
            else { "\n\n" };
        let addition = format!("{}```\n\n```\n", separator);
        let len = self.backend.length();
        self.pending_focus_last_block = true;
        self.apply_transaction(len, len, &addition, EditOrigin::System("new-block".to_string()), true);
        self.schedule_structure_scan(Duration::from_millis(0));
    }

    pub fn reset_document(&mut self) {
        let len = self.backend.length();
        self.apply_transaction(0, len, SAMPLE_TEXT, EditOrigin::System("reset".to_string()), true);
        self.history.clear();
        self.schedule_structure_scan(Duration::from_millis(0));
        self.force_sync_editors = true;
        self.show_toast("Demo document restored");
    }

    pub fn undo(&mut self) {
        if let Some(action) = self.history.pop_undo() {
            self.apply_transaction(action.start, action.start + action.inserted.len(), &action.removed, EditOrigin::Undo, false);
            self.force_sync_editors = true;
            self.show_toast("Undo applied");
        }
    }

    pub fn redo(&mut self) {
        if let Some(action) = self.history.pop_redo() {
            self.apply_transaction(action.start, action.start + action.removed.len(), &action.inserted, EditOrigin::Redo, false);
            self.force_sync_editors = true;
            self.show_toast("Redo applied");
        }
    }

    pub fn open_file(&mut self, path: &Path) {
        if let Ok(content) = std::fs::read_to_string(path) {
            self.current_file_path = Some(path.to_path_buf());
            let len = self.backend.length();
            self.apply_transaction(0, len, &content, EditOrigin::System("open-file".to_string()), true);
            self.history.clear();
            self.schedule_structure_scan(Duration::from_millis(0));
            self.force_sync_editors = true;
            self.show_toast(&format!("Opened {}", path.file_name().unwrap_or_default().to_string_lossy()));
        }
    }

    pub fn save_to_file(&mut self, path: &Path) {
        self.current_file_path = Some(path.to_path_buf());
        self.save_now();
        self.show_toast(&format!("Saved as {}", path.file_name().unwrap_or_default().to_string_lossy()));
    }

    /// Run the visual benchmark from within the app (used by the benchmark panel).
    pub fn run_visual_benchmark(&mut self, scenario: &str, token_count: usize) {
        self.bench_status = "bench running".to_string();
        self.bench_output = format!("Running \"{}\" with {} tokens on both backends...\n", scenario, token_count);

        let piece_res = run_bench_scenario(BackendKind::PieceTable, scenario, token_count);
        self.bench_output.push_str(&format_bench_result(&piece_res));

        let slot_res = run_bench_scenario(BackendKind::SyncPump, scenario, token_count);
        self.bench_output.push_str(&format_bench_result(&slot_res));

        let faster = if piece_res.1 < slot_res.1 { "PieceTable" } else { "SyncPump" };
        let ratio = piece_res.1.max(slot_res.1) / piece_res.1.min(slot_res.1).max(1e-6);
        self.bench_output.push_str(&format!("\n==> faster wall : {} ({:.2}x)\n", faster, ratio));
        self.bench_status = "bench done".to_string();
        self.bench_panel_open = true;
    }
}

/// Run a benchmark scenario and return (name, wall_ms, stats).
fn run_bench_scenario(kind: BackendKind, _scenario: &str, token_count: usize) -> (String, f64, BackendStats) {
    use crate::app::SAMPLE_TEXT;

    let mut backend: Box<dyn SyncBackend> = match kind {
        BackendKind::PieceTable => Box::new(PieceBackend::new(SAMPLE_TEXT)),
        BackendKind::SyncPump => {
            let mut b = SlotBackend::new();
            b.reset(SAMPLE_TEXT);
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
            if tokens.len() >= token_count { break; }
            tokens.push(ch);
        }
        si += 1;
    }

    let blocks = backend.scan();
    let body_end = blocks.first().map(|b| b.body_end).unwrap_or(backend.length());

    let t0 = Instant::now();
    for i in 0..tokens.len() {
        let mut buf = [0u8; 4];
        let ch_str = tokens[i].encode_utf8(&mut buf);
        backend.apply_edit(body_end, body_end, ch_str);
    }
    // Final drain
    let mut g = 0;
    while backend.drain_pump() > 0 && g < 10000 { g += 1; }
    let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;

    (kind.name().to_string(), wall_ms, backend.stats())
}

fn format_bench_result(r: &(String, f64, BackendStats)) -> String {
    format!(
        "\n[{}]\n  wall: {:.2} ms\n  ops: {}\n  applied: {}\n  dropped: {}\n  coalesced: {}\n",
        r.0, r.1, r.2.ops, r.2.applied, r.2.dropped, r.2.coalesced
    )
}
