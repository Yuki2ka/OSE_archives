use crate::backend::{BackendKind, BackendStats, SyncBackend};
use crate::chatml_parser::{END, START};
use crate::history::{EditAction, History};
use crate::llm::{complete_blocking, discover_providers, LlmConfig, LlmMessage, LlmRequest, LlmRole, ProviderDescriptor};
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

#[derive(Clone, Debug)]
pub enum LlmAppEvent {
    Token(String),
    Done(String),
    Error(String),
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
    pub explorer_roots: Vec<PathBuf>,
    pub notes_root: Option<PathBuf>,
    pub models_root: Option<PathBuf>,
    pub force_sync_editors: bool,

    // LLM provider state
    /// KV-cache reuse tracker for the source panel highlight.  Owned by the
    /// app rather than the frontend so both frontends share one snapshot.
    pub kv_cache: crate::kv_cache::KvCacheTracker,
    pub llm_config: LlmConfig,
    pub llm_status: String,
    pub llm_busy: bool,
    pub llm_stream_preview: String,
    pub llm_rx: Option<mpsc::Receiver<LlmAppEvent>>,
    pub virtual_model_providers: Vec<ProviderDescriptor>,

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
            explorer_roots: Vec::new(),
            notes_root: None,
            models_root: None,
            force_sync_editors: false,
            kv_cache: crate::kv_cache::KvCacheTracker::new(),
            llm_config: LlmConfig::default(),
            llm_status: "LLM idle".to_string(),
            llm_busy: false,
            llm_stream_preview: String::new(),
            llm_rx: None,
            virtual_model_providers: Vec::new(),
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
        app.init_persistent_roots();
        app
    }

    pub fn workspace_subdir(name: &str) -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let exe_dir = exe.parent()?.to_path_buf();
        let mut current = exe_dir.clone();
        let mut found = false;
        loop {
            if current.join("Cargo.toml").exists() {
                found = true;
                break;
            }
            match current.parent() {
                Some(parent) => current = parent.to_path_buf(),
                None => break,
            }
        }
        if !found {
            current = exe_dir;
        }
        let dir = current.join(name);
        let _ = std::fs::create_dir_all(&dir);
        Some(dir)
    }

    pub fn init_persistent_roots(&mut self) {
        self.explorer_roots.clear();
        self.notes_root = Self::workspace_subdir("_notes");
        self.models_root = Self::workspace_subdir("_models");
        if let Some(root) = self.notes_root.clone() {
            self.add_explorer_root(root);
        }
        if let Some(root) = self.models_root.clone() {
            self.add_explorer_root(root);
        }
        if let Ok(default_model) = std::env::var("LLAMA_MODEL_PATH") {
            let path = PathBuf::from(default_model.trim());
            if path.is_file() && Self::is_gguf_path(&path) {
                let linked = self.link_model_into_models(&path).unwrap_or(path);
                self.llm_config.model_path = linked.to_string_lossy().to_string();
            }
        }
    }

    pub fn add_explorer_root(&mut self, root: PathBuf) {
        let root = root.canonicalize().unwrap_or(root);
        if !self.explorer_roots.iter().any(|existing| existing == &root) {
            self.explorer_roots.push(root);
        }
    }

    pub fn add_user_explorer_root(&mut self, root: PathBuf) {
        self.add_explorer_root(root.clone());
        self.current_file_path = Some(root.clone());
        self.show_toast(&format!("Explorer root: {}", root.display()));
    }

    pub fn root_label(&self, root: &Path) -> String {
        if self.notes_root.as_ref().map_or(false, |p| same_path(p, root)) {
            "_notes".to_string()
        } else if self.models_root.as_ref().map_or(false, |p| same_path(p, root)) {
            "_models".to_string()
        } else {
            root.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| root.display().to_string())
        }
    }

    pub fn path_is_notes(&self, path: &Path) -> bool {
        self.notes_root.as_ref().map_or(false, |root| path_under_or_same(path, root))
    }

    pub fn path_is_models(&self, path: &Path) -> bool {
        self.models_root.as_ref().map_or(false, |root| path_under_or_same(path, root))
    }

    pub fn is_gguf_path(path: &Path) -> bool {
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("gguf"))
            .unwrap_or(false)
    }

    pub fn is_note_template_path(path: &Path) -> bool {
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| matches!(e.to_ascii_lowercase().as_str(), "txt" | "md" | "markdown"))
            .unwrap_or(false)
    }

    pub fn infer_role_from_note_path(path: &Path) -> &'static str {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
        if name.contains(".sys.") || name.ends_with(".sys") || name.contains("system") {
            "system"
        } else if name.contains(".assistant.") || name.ends_with(".assistant") {
            "assistant"
        } else if name.contains(".tool.") || name.ends_with(".tool") {
            "tool"
        } else {
            "user"
        }
    }

    pub fn add_note_template_to_chat(&mut self, path: &Path) {
        match std::fs::read_to_string(path) {
            Ok(content) => {
                let role = Self::infer_role_from_note_path(path);
                self.append_chat_message(role, &content, EditOrigin::System("note-template".to_string()));
                self.show_toast(&format!("Added {} as {} message", path.display(), role));
            }
            Err(err) => self.show_toast(&format!("Cannot read note template: {err}")),
        }
    }

    pub fn discover_http_providers(&mut self, include_online: bool) {
        self.virtual_model_providers = discover_providers(include_online);
        self.llm_status = format!("{} HTTP provider(s) discovered", self.virtual_model_providers.len());
        self.show_toast(&self.llm_status.clone());
    }

    pub fn provider_settings_path(&self, provider: &ProviderDescriptor) -> Option<PathBuf> {
        let root = self.models_root.clone().or_else(|| Self::workspace_subdir("_models"))?;
        Some(root.join(format!("{}.provider.json", safe_filename(&provider.id))))
    }

    pub fn save_provider_descriptor(&mut self, provider: &ProviderDescriptor) {
        let Some(path) = self.provider_settings_path(provider) else { return; };
        let mut saved = provider.clone();
        saved.virtual_item = false;
        if let Ok(text) = serde_json::to_string_pretty(&saved) {
            if let Some(parent) = path.parent() { let _ = std::fs::create_dir_all(parent); }
            if std::fs::write(&path, text).is_ok() {
                self.select_provider_descriptor(&saved);
                self.show_toast(&format!("Saved provider {}", path.display()));
            }
        }
    }

    pub fn select_provider_descriptor(&mut self, provider: &ProviderDescriptor) {
        self.llm_config = provider.to_config();
        self.llm_status = format!("HTTP provider: {}", provider.label());
    }

    pub fn select_provider_file(&mut self, path: &Path) {
        match std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<ProviderDescriptor>(&text).ok())
        {
            Some(provider) => {
                self.select_provider_descriptor(&provider);
                self.show_toast(&format!("Selected provider {}", provider.label()));
            }
            None => self.show_toast("Could not load provider settings"),
        }
    }

    pub fn select_model_path(&mut self, path: PathBuf) {
        if !Self::is_gguf_path(&path) && !path.extension().map_or(false, |e| e.eq_ignore_ascii_case("toml")) {
            self.show_toast("Choose a .gguf model or model .toml");
            return;
        }

        if path.extension().map_or(false, |e| e.eq_ignore_ascii_case("toml")) {
            let path_str = path.to_string_lossy().to_string();
            let mut resolved_gguf = if path_str.ends_with(".toml") {
                PathBuf::from(&path_str[..path_str.len() - 5])
            } else {
                path.clone()
            };
            if let Ok(text) = std::fs::read_to_string(&path) {
                for raw_line in text.lines() {
                    let line = raw_line.split('#').next().unwrap_or("").trim();
                    if let Some((k, v)) = line.split_once('=') {
                        if k.trim() == "model_path" {
                            let val = v.trim().trim_matches('"').trim_matches('\'');
                            if !val.is_empty() {
                                resolved_gguf = PathBuf::from(val);
                                break;
                            }
                        }
                    }
                }
            }
            self.set_llm_model_path(resolved_gguf.to_string_lossy().to_string());
            self.apply_model_companion(&path);
            if let Some(root) = self.models_root.clone() {
                self.add_explorer_root(root);
            }
            self.show_toast("LLM model selected from TOML");
            return;
        }

        let selected = self.link_model_into_models(&path).unwrap_or(path.clone());
        self.set_llm_model_path(selected.to_string_lossy().to_string());
        self.apply_model_companion(&selected);
        if let Some(root) = self.models_root.clone() {
            self.add_explorer_root(root);
        }
        self.show_toast("LLM model selected");
    }

    pub fn link_model_into_models(&mut self, target: &Path) -> Option<PathBuf> {
        let root = self.models_root.clone().or_else(|| Self::workspace_subdir("_models"))?;
        self.models_root = Some(root.clone());
        let _ = std::fs::create_dir_all(&root);
        let path_str = target.to_string_lossy().to_string();
        self.set_llm_model_path(&path_str);

        // Create TOML config in _models folder
        let file_name = target.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if !file_name.is_empty() {
            let toml_file_name = if file_name.to_lowercase().ends_with(".gguf") {
                format!("{}.toml", file_name)
            } else {
                format!("{}.gguf.toml", file_name)
            };
            let toml_path = root.join(toml_file_name);
            if !toml_path.exists() {
                self.write_model_companion_at(&toml_path, target);
            }
        }

        Some(target.to_path_buf())
    }

    pub fn write_model_companion_at(&self, companion_path: &Path, target: &Path) {
        let body = format!(
            "# Per-model settings for {}\nmodel_path = {:?}\nctx_size = {}\nn_predict = {}\nn_gpu_layers = {}\ntop_k = {}\ntop_p = {}\ntemperature = {}\nrepeat_penalty = {}\n",
            target.file_name().and_then(|n| n.to_str()).unwrap_or("model"),
            target.to_string_lossy().to_string(),
            self.llm_config.ctx_size,
            self.llm_config.n_predict,
            self.llm_config.n_gpu_layers,
            self.llm_config.top_k,
            self.llm_config.top_p,
            self.llm_config.temperature,
            self.llm_config.repeat_penalty,
        );
        let _ = std::fs::write(companion_path, body);
    }

    pub fn apply_model_companion(&mut self, model_path: &Path) {
        let companion = model_path.with_extension("gguf.toml");
        let Ok(text) = std::fs::read_to_string(companion) else {
            return;
        };
        for raw_line in text.lines() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() || line.starts_with('[') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let value = value.trim().trim_matches('"').trim_matches('\'');
            match key {
                "n_predict" => {
                    if let Ok(v) = value.parse() { self.llm_config.n_predict = v; }
                }
                "ctx_size" => {
                    if let Ok(v) = value.parse() { self.llm_config.ctx_size = v; }
                }
                "n_gpu_layers" | "ngl" => {
                    if let Ok(v) = value.parse() { self.llm_config.n_gpu_layers = v; }
                }
                "top_k" => {
                    if let Ok(v) = value.parse() { self.llm_config.top_k = v; }
                }
                "top_p" => {
                    if let Ok(v) = value.parse() { self.llm_config.top_p = v; }
                }
                "temp" | "temperature" => {
                    if let Ok(v) = value.parse() { self.llm_config.temperature = v; }
                }
                "repeat_penalty" => {
                    if let Ok(v) = value.parse() { self.llm_config.repeat_penalty = v; }
                }
                _ => {}
            }
        }
    }

    pub fn write_model_companion(&self, model_path: &Path) {
        let companion = model_path.with_extension("gguf.toml");
        if companion.exists() {
            return;
        }
        let body = format!(
            "# Per-model settings for {}\nmodel_path = {:?}\nctx_size = {}\nn_predict = {}\nn_gpu_layers = {}\ntop_k = {}\ntop_p = {}\ntemperature = {}\nrepeat_penalty = {}\n",
            model_path.file_name().and_then(|n| n.to_str()).unwrap_or("model"),
            model_path.to_string_lossy().to_string(),
            self.llm_config.ctx_size,
            self.llm_config.n_predict,
            self.llm_config.n_gpu_layers,
            self.llm_config.top_k,
            self.llm_config.top_p,
            self.llm_config.temperature,
            self.llm_config.repeat_penalty,
        );
        let _ = std::fs::write(companion, body);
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

    pub fn set_llm_model_path(&mut self, path: impl Into<String>) {
        self.llm_config.model_path = path.into();
        self.llm_config.provider = crate::llm::LlmProviderKind::LlamaCpp;
        self.llm_status = if self.llm_config.model_path.trim().is_empty() {
            "LLM model path is empty".to_string()
        } else {
            format!("LLM model: {}", self.llm_config.model_path)
        };
    }

    pub fn current_chat_for_llm(&self) -> LlmRequest {
        let text = self.backend.text();
        let tree = crate::chatml_parser::parse(&text, None);
        let mut messages = Vec::new();
        for msg in tree.messages {
            let body = text
                .get(msg.body_start..msg.body_end)
                .unwrap_or_default()
                .to_string();
            if body.trim().is_empty() && msg.role == "assistant" {
                continue;
            }
            messages.push(LlmMessage::new(LlmRole::from_chatml_role(&msg.role), body));
        }
        LlmRequest { messages }
    }

    pub fn start_llm_chat(&mut self) {
        if self.llm_busy {
            self.show_toast("LLM generation is already running");
            return;
        }
        let request = self.current_chat_for_llm();
        if request.messages.is_empty() {
            self.show_toast("No ChatML messages to send");
            return;
        }
        let config = self.llm_config.clone();
        let (tx, rx) = mpsc::channel::<LlmAppEvent>();
        self.llm_rx = Some(rx);
        self.llm_busy = true;
        self.llm_stream_preview.clear();
        self.llm_status = "LLM running…".to_string();
        std::thread::spawn(move || {
            let tx_tokens = tx.clone();
            let result = complete_blocking(&config, &request, |token| {
                let _ = tx_tokens.send(LlmAppEvent::Token(token.to_string()));
            });
            match result {
                Ok(response) => {
                    let _ = tx.send(LlmAppEvent::Done(response.content));
                }
                Err(err) => {
                    let _ = tx.send(LlmAppEvent::Error(err.to_string()));
                }
            }
        });
    }

    fn poll_llm_events(&mut self) -> bool {
        let mut repaint = false;
        let mut finished = false;
        if let Some(rx) = self.llm_rx.take() {
            loop {
                match rx.try_recv() {
                    Ok(event) => {
                        repaint = true;
                        match event {
                            LlmAppEvent::Token(token) => {
                                self.llm_stream_preview.push_str(&token);
                                self.llm_status = format!("LLM streaming… {} chars", self.llm_stream_preview.len());
                            }
                            LlmAppEvent::Done(content) => {
                                self.llm_busy = false;
                                self.llm_status = format!("LLM done: {} chars", content.len());
                                let answer = if content.trim().is_empty() {
                                    "(empty response)".to_string()
                                } else {
                                    content
                                };
                                self.append_chat_message("assistant", &answer, EditOrigin::System("llm".to_string()));
                                // The server now holds KV state for the whole
                                // prompt plus this reply.
                                self.kv_mark_inferred();
                                finished = true;
                            }
                            LlmAppEvent::Error(message) => {
                                self.llm_busy = false;
                                self.llm_status = format!("LLM error: {message}");
                                self.show_toast(&format!("LLM error: {message}"));
                                finished = true;
                            }
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        if self.llm_busy {
                            self.llm_busy = false;
                            self.llm_status = "LLM worker disconnected".to_string();
                            repaint = true;
                        }
                        finished = true;
                        break;
                    }
                }
                if finished {
                    break;
                }
            }
            if !finished {
                self.llm_rx = Some(rx);
            }
        }
        repaint || finished
    }

    pub fn append_chat_message(&mut self, role: &str, content: &str, origin: EditOrigin) {
        let source = self.backend.text();
        let mut addition = String::new();
        if !source.is_empty() && !source.ends_with('\n') {
            addition.push('\n');
        }
        addition.push_str(START);
        addition.push_str(role);
        addition.push('\n');
        addition.push_str(content);
        if !content.ends_with('\n') {
            addition.push('\n');
        }
        addition.push_str(END);
        addition.push('\n');
        let len = self.backend.length();
        self.apply_transaction(len, len, &addition, origin, true);
        self.force_sync_editors = true;
    }

    pub fn tick(&mut self, now: Instant) -> bool {
        let mut repaint = self.poll_llm_events();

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

    /// Snapshot the current text as fully KV-cached.
    ///
    /// Called both when a real LLM reply finishes and by the IMAGINE KV CACHED
    /// button, so the button exercises the production path rather than a mock.
    pub fn kv_mark_inferred(&mut self) {
        let text = self.backend.text();
        let chars = self.kv_cache.mark_inferred(&text);
        self.show_toast(&format!("KV cache: {chars} chars marked cached"));
    }

    /// Where KV reuse stops for the current document, or `None` when no
    /// inference has happened yet and nothing should be highlighted.
    pub fn kv_boundary(&mut self) -> Option<crate::kv_cache::KvBoundary> {
        let text = self.backend.text();
        let revision = self.revision;
        self.kv_cache.boundary(&text, Some(revision))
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
        // A fresh document has nothing cached on the server.
        self.kv_cache.clear();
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
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");

            let is_doc = content.contains("```") || content.contains("<|im_start|>");
            let full_text = if is_doc {
                content
            } else {
                format!("{}\n```{}\n{}\n```\n", file_name, ext, content)
            };

            let len = self.backend.length();
            self.apply_transaction(
                0,
                len,
                &full_text,
                EditOrigin::System("open-file".to_string()),
                true,
            );
            self.history.clear();
            self.run_structure_scan();
            self.blocks = self.backend.scan();
            self.sync_block_texts();
            self.force_sync_editors = true;
            self.visible_panels.blocks = true;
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

fn safe_filename(value: &str) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_').to_string();
    if trimmed.is_empty() { "provider".to_string() } else { trimmed }
}

fn path_under_or_same(path: &Path, root: &Path) -> bool {
    match (path.canonicalize(), root.canonicalize()) {
        (Ok(path), Ok(root)) => path == root || path.starts_with(&root),
        _ => path == root || path.starts_with(root),
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

fn create_file_symlink(target: &Path, link: &Path) -> bool {
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(target, link).is_ok()
    }
    #[cfg(not(windows))]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
}

fn format_bench_result(r: &(String, f64, BackendStats)) -> String {
    format!(
        "\n[{}]\n  wall: {:.2} ms\n  ops: {}\n  applied: {}\n  dropped: {}\n  coalesced: {}\n",
        r.0, r.1, r.2.ops, r.2.applied, r.2.dropped, r.2.coalesced
    )
}
