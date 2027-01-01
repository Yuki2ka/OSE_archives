//! API-only implementation of the editor's chat actions.
//! It deliberately shares cards, roles, settings and console events with the
//! local GUI while using only the OpenAI-compatible HTTP backend.
use super::EditorApp;
use crate::common::agent::{Agent, AGENT_SYSTEM_HINT};
use crate::common::http_gen::HttpGenerator;
use crate::common::llama_wrapper::{Chat, LlamaParams, Role};
use crate::common::menu::{build_default_tree, MenuSession};
use crate::common::tools::ToolHost;
use crate::inference::{ChatBackend, ChatEvent, ChatMessage, ChatRequest};
use crate::types::{FileKind, SectionKind};
use gpui::*;
use std::path::PathBuf;
use std::sync::Arc;
use serde::Deserialize;

/// Bridge that implements [`ToolHost`] from the agent's background thread.
/// Forwards each menu action over a channel to the GPUI main thread, blocks
/// until the editor performs it, and returns its textual result. Identical
/// shape to the FFI GUI's bridge — the agent loop is backend-agnostic.
struct ApiAgentToolBridge {
    tool_req_tx: async_channel::Sender<(String, String)>,
    tool_res_rx: async_channel::Receiver<String>,
}

impl ToolHost for ApiAgentToolBridge {
    fn run_action(&self, command: &str, args: &str) -> String {
        if self
            .tool_req_tx
            .send_blocking((command.to_string(), args.to_string()))
            .is_err()
        {
            return "(tool host disconnected)".to_string();
        }
        self.tool_res_rx
            .recv_blocking()
            .unwrap_or_else(|_| "(tool host disconnected)".to_string())
    }
}

impl EditorApp {
    pub(crate) fn create_llama_params_block(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.files.iter().any(|f| f.file_kind == FileKind::LlamaParams) { return; }
        let body = toml::to_string(&self.llama_params).unwrap_or_default();
        self.push_block(window, cx, "☁ API settings".into(), None, FileKind::LlamaParams, Some(body), None, SectionKind::Code);
    }
    pub(crate) fn refresh_params_block(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let body = toml::to_string(&self.llama_params).unwrap_or_default();
        if let Some(file) = self.files.iter_mut().find(|f| f.file_kind == FileKind::LlamaParams) {
            file.editor.update(cx, |e,cx| e.set_value(body.clone(), window, cx));
        }
    }
    pub(crate) fn unload_llama_model(&mut self, _: &mut Window, cx: &mut Context<Self>) { self.status = "API mode has no local model to unload.".into(); cx.notify(); }
    pub(crate) fn select_model(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        #[derive(Deserialize)]
        struct ApiToml { #[serde(default)] base_url: Option<String>, #[serde(default)] model: Option<String>, #[serde(default)] api_key_env: Option<String> }
        // API provider TOML is a first-class model-browser item. A plain path
        // remains usable as a remote model name for compatibility with old settings.
        if path.extension().and_then(|x| x.to_str()).map(|x| x.eq_ignore_ascii_case("toml")).unwrap_or(false) {
            match std::fs::read_to_string(&path).ok().and_then(|s| toml::from_str::<ApiToml>(&s).ok()) {
                Some(provider) if provider.base_url.is_some() || provider.model.is_some() => {
                    if let Some(v)=provider.base_url { self.llama_params.api_base_url=Some(v); }
                    if let Some(v)=provider.model { self.llama_params.model_path=v; }
                    if let Some(v)=provider.api_key_env { self.llama_params.api_key_env=Some(v); }
                    self.status=format!("Selected API provider: {}",path.display()).into();
                }
                _ => { self.status=format!("Invalid API provider TOML: {}",path.display()).into(); cx.notify(); return; }
            }
        } else { self.llama_params.model_path = path.to_string_lossy().into_owned(); self.status="Selected API model.".into(); }
        self.save_settings(); self.refresh_params_block(window, cx); cx.notify();
    }
    /// Run the interactive `@@` menu agent against the configured
    /// OpenAI-compatible endpoint. This is the API twin of the FFI agent run:
    /// the remote model may print `@@` mid-answer (streamed segments stop at
    /// the marker immediately), the menu's numbered selector is injected, and
    /// menu answers are requested with structured output (`response_format`
    /// enum), with the menu's own re-ask loop as fallback. Generation runs on
    /// a background thread; tool commands are forwarded to the main thread
    /// via channels so they can mutate editor entities.
    pub(crate) fn run_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A new agent run always starts at the root of the menu.
        self.menu_session = MenuSession::new(build_default_tree());
        self.menu_start = None;
        self.menu_owner = None;
        if self.agent_running {
            self.status = "Agent already running".into();
            cx.notify();
            return;
        }
        self.agent_running = true;

        // Teach the model the menu protocol. Prepended to an existing system
        // message when present so single-system conventions aren't broken.
        let base_chat = self.build_chat(cx);
        let mut chat = Chat::new();
        let mut hinted = false;
        for m in base_chat.messages {
            if !hinted && m.role == Role::System {
                let mut m2 = m;
                m2.content = format!("{}\n\n{}", AGENT_SYSTEM_HINT, m2.content);
                hinted = true;
                chat = chat.push(m2);
            } else {
                chat = chat.push(m);
            }
        }
        if !hinted {
            chat = chat.system(AGENT_SYSTEM_HINT);
        }

        self.push_block(window, cx, "🤖 Agent (API streaming...)".into(), None, FileKind::LlamaAnswer, Some(String::new()), None, SectionKind::Code);
        let answer_id = self.active_file_id.expect("answer card");
        self.llm_streaming = true;
        self.status = "Agent running...".into();
        cx.notify();

        let view = cx.entity().clone();

        // Streamed model/tool text -> UI.
        let (stream_tx, stream_rx) = async_channel::unbounded::<String>();
        // Tool command request/response channels (background thread <-> main thread).
        let (tool_req_tx, tool_req_rx) = async_channel::unbounded::<(String, String)>();
        let (tool_res_tx, tool_res_rx) = async_channel::bounded::<String>(1);
        let request_id = format!("api-agent-{}", self.files.len());

        // Main-thread executor for tool commands.
        let tview = view.clone();
        let tres_tx = tool_res_tx.clone();
        cx.spawn_in(window, async move |_this, cx| {
            while let Ok((cmd, args)) = tool_req_rx.recv().await {
                let result = cx.update(|window, cx| {
                    tview.update(cx, |this, cx| this.run_agent_command(&cmd, &args, window, cx))
                });
                let result = match result {
                    Ok(r) => r,
                    Err(_) => "(tool error)".to_string(),
                };
                let _ = tres_tx.send(result).await;
            }
        })
        .detach();

        // Background thread: streams the remote model and drives the agent loop.
        let base_url = self.llama_params.api_base_url.clone().unwrap_or_else(|| std::env::var("LLM_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:1234".into()));
        let model = if self.llama_params.model_path.trim().is_empty() { std::env::var("LLM_MODEL").unwrap_or_else(|_| "default".into()) } else { self.llama_params.model_path.clone() };
        let key = self.llama_params.api_key_env.as_deref().and_then(|name| std::env::var(name).ok()).or_else(|| std::env::var("LLM_API_KEY").ok());
        std::thread::spawn(move || {
            let bridge = ApiAgentToolBridge {
                tool_req_tx,
                tool_res_rx,
            };
            let mut gen = HttpGenerator::new(base_url, model).with_api_key_opt(key);
            let mut agent = Agent::new(&mut gen, chat, 32);
            if let Err(e) = agent.run(&bridge, &mut |t: &str| {
                let _ = stream_tx.send_blocking(t.to_string());
            }) {
                let _ = stream_tx.send_blocking(format!("\n[Error: {e}]"));
            }
        });

        // Main-thread consumer: append streamed text into the agent block and
        // mirror it to the console bridge, like a normal API send does.
        cx.spawn_in(window, async move |_this, cx| {
            while let Ok(token) = stream_rx.recv().await {
                crate::common::console_bridge::ConsoleHub::global().publish_output(crate::common::console_bridge::Message::ChatDelta { request: request_id.clone(), text: token.clone() });
                let _ = cx.update(|window, cx| {
                    view.update(cx, |app, cx| {
                        if let Some(f) = app.files.iter_mut().find(|f| f.id == answer_id) {
                            f.editor.update(cx, |e, cx| {
                                let n = e.text().len();
                                e.set_selected_range(n..n, cx);
                                e.replace(&token, window, cx);
                            });
                            f.is_dirty = true;
                        }
                        cx.notify();
                    })
                });
            }
            let _ = cx.update(|_, cx| {
                view.update(cx, |app, cx| {
                    app.llm_streaming = false;
                    app.agent_running = false;
                    app.status = "Agent finished.".into();
                    if let Some(f) = app.files.iter_mut().find(|f| f.id == answer_id) {
                        f.label = "🤖 Agent".into();
                    }
                    cx.notify();
                })
            });
            crate::common::console_bridge::ConsoleHub::global().publish_output(crate::common::console_bridge::Message::ChatFinished { request: request_id });
        })
        .detach();
    }
    pub(crate) fn run_agent_command(&mut self, command: &str, args: &str, window: &mut Window, cx: &mut Context<Self>) -> String {
        match command {
            "open" | "open_sig" => { let p=PathBuf::from(args.trim()); if p.exists() { self.load_file(p.clone(),window,cx); format!("opened {}",p.display()) } else { format!("file not found: {}",p.display()) } }
            "new" => { self.create_new_file(window,cx); "new file created".into() }
            "new_file" => { self.create_new_file_named(args.trim(),window,cx); format!("created new file: {}",args.trim()) }
            "save" => { if let Some(id)=self.active_file_id { self.save_file(id,window,cx); "file saved".into() } else { "no active file".into() } }
            "close" => { if let Some(id)=self.active_file_id { self.close_file(id,window,cx); "file closed".into() } else { "no active file".into() } }
            "generate" => { self.send_to_llama(window,cx); "API chat started".into() }
            _ => format!("unsupported API-mode command: {command}"),
        }
    }
    pub(crate) fn submit_console_chat(&mut self, request: &str, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.push_block(window,cx,format!("💬 Terminal user · {request}").into(),None,FileKind::Text,Some(text.into()),None,SectionKind::Loose);
        if let Some(id)=self.active_file_id { self.message_roles.insert(id,Role::User); }
        // Parity with the FFI path: the new terminal turn must be folded into
        // the canonical doc (chatML) and shown in the live preview *before*
        // the request is built, otherwise the first send can go out without it.
        self.invalidate_doc();
        self.refresh_active_preview(window, cx);
        self.send_to_llama(window,cx);
    }
    pub(crate) fn send_preview_to_llm(&mut self, window: &mut Window, cx: &mut Context<Self>) { self.send_to_llama(window,cx); }
    pub(crate) fn send_to_llama(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chat=self.build_chat(cx); if chat.messages.is_empty() { self.status="Nothing to send".into(); cx.notify(); return; }
        let request_id=format!("api-{}",self.files.len());
        self.push_block(window,cx,"💡 Answer (API streaming...)".into(),None,FileKind::LlamaAnswer,Some(String::new()),None,SectionKind::Code);
        let answer_id=self.active_file_id.expect("answer card"); self.llm_streaming=true; self.status="API streaming...".into();
        let model=if self.llama_params.model_path.trim().is_empty(){std::env::var("LLM_MODEL").unwrap_or_else(|_|"default".into())}else{self.llama_params.model_path.clone()};
        let req=ChatRequest{id:request_id.clone(),model,messages:chat.messages.into_iter().map(|m|ChatMessage{role:m.role.as_str().into(),content:m.content}).collect()};
        let (tx,rx)=async_channel::unbounded::<ChatEvent>(); let sink=Arc::new(move |e|{let _=tx.send_blocking(e);});
        let base_url=self.llama_params.api_base_url.clone().unwrap_or_else(||std::env::var("LLM_BASE_URL").unwrap_or_else(|_|"http://127.0.0.1:1234".into()));
        let key=self.llama_params.api_key_env.as_deref().and_then(|name|std::env::var(name).ok()).or_else(||std::env::var("LLM_API_KEY").ok());
        crate::inference::openai::OpenAiBackend::new(base_url,key).stream(req,sink);
        let view=cx.entity().clone();
        cx.spawn_in(window,async move |_this,cx| { while let Ok(event)=rx.recv().await { let done=matches!(event,ChatEvent::Finished{..}|ChatEvent::Failed{..}); let text=match event {ChatEvent::Delta{text,..}=>Some(text),ChatEvent::Failed{message,..}=>Some(format!("\n[API error: {message}]")), _=>None}; if let Some(text)=text { crate::common::console_bridge::ConsoleHub::global().publish_output(crate::common::console_bridge::Message::ChatDelta{request:request_id.clone(),text:text.clone()}); let _=cx.update(|window,cx| view.update(cx,|app,cx| {if let Some(f)=app.files.iter_mut().find(|f|f.id==answer_id){f.editor.update(cx,|e,cx|{let n=e.text().len();e.set_selected_range(n..n,cx);e.replace(&text,window,cx);});}cx.notify();})); } if done {let _=cx.update(|_,cx|view.update(cx,|app,cx|{app.llm_streaming=false;app.status="API finished.".into();cx.notify();})); crate::common::console_bridge::ConsoleHub::global().publish_output(crate::common::console_bridge::Message::ChatFinished{request:request_id.clone()});break;} }}).detach();
    }
}

impl EditorApp {
    /// In API mode the Models action deliberately accepts provider TOML files;
    /// GGUF discovery/loading is never attempted.
    pub(crate) fn browse_models_folder(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.status = "API mode: put/select *.provider.toml files in _models.".into(); cx.notify();
    }
    pub(crate) fn refresh_models(&mut self, cx: &mut Context<Self>) { self.refresh_models_root(cx); self.status="Refreshed API provider configs.".into(); cx.notify(); }
    pub(crate) fn load_params_from_gguf(&mut self, _: &mut Window, cx: &mut Context<Self>) { self.status="GGUF metadata is unavailable in API-only mode.".into(); cx.notify(); }
    pub(crate) fn run_menu_trim_benchmark(&mut self, _: &mut Window, cx: &mut Context<Self>) { self.status="Local llama benchmark is unavailable in API-only mode.".into(); cx.notify(); }
}

impl EditorApp {
    pub(crate) fn is_gguf(path: &PathBuf) -> bool {
        path.extension().and_then(|x| x.to_str()).map(|x| x.eq_ignore_ascii_case("gguf")).unwrap_or(false)
    }
    /// API-mode editor cards do not run the local `@@` agent protocol. Keep
    /// Enter non-destructive and direct users to Send/API instead.
    pub(crate) fn process_assistant_commands(&mut self, _: Entity<gpui_component::input::InputState>, _: Option<EntityId>, _: &mut Window, cx: &mut Context<Self>) {
        self.status = "Interactive local agent commands are unavailable in API mode.".into();
        cx.notify();
    }
}

impl EditorApp {
    pub(crate) fn load_models_root_children(&self, root: &PathBuf) -> Vec<crate::types::ExplorerNode> {
        let mut items = std::fs::read_dir(root).ok().into_iter().flatten().flatten()
            .map(|entry| entry.path())
            .filter(|p| p.extension().and_then(|x|x.to_str()).map(|x|x.eq_ignore_ascii_case("toml")).unwrap_or(false))
            .map(|p| crate::types::ExplorerNode::new(p, false)).collect::<Vec<_>>();
        Self::sort_nodes(&mut items); items
    }
    pub(crate) fn refresh_models_root(&mut self, _: &mut Context<Self>) {
        if let Some(root)=self.models_root.clone() { let children=self.load_models_root_children(&root); if let Some(node)=self.find_node_mut(&root) { node.children=children; node.loaded=true; node.expanded=true; } }
    }
    pub(crate) fn save_virtual_provider(&mut self, provider: &crate::types::VirtualProvider, cx: &mut Context<Self>) {
        let Some(root)=self.models_root.clone() else { return }; let _=std::fs::create_dir_all(&root);
        let name=provider.id.replace(':',"_"); let path=root.join(format!("{name}.provider.toml"));
        let body=format!("base_url = {:?}\nmodel = {:?}\n",provider.base_url,provider.model);
        match std::fs::write(&path,body) { Ok(())=>{self.refresh_models_root(cx);self.status=format!("Saved API provider: {}",path.display()).into();}, Err(e)=>self.status=format!("Could not save API provider: {e}").into() }; cx.notify();
    }
    pub(crate) fn reload_model(&mut self, _: &mut Window, cx: &mut Context<Self>) { self.status="API settings updated; next request uses the selected endpoint/model.".into();cx.notify(); }
    pub(crate) fn set_max_gpu_ctx(&mut self, _: &mut Window, cx: &mut Context<Self>) { self.status="maxGPU applies only to local llama.cpp models.".into();cx.notify(); }
    pub(crate) fn set_max_ctx(&mut self, _: &mut Window, cx: &mut Context<Self>) { self.status="max context is controlled by the API provider.".into();cx.notify(); }
}
