use singletext_core::app::{EditOrigin, SingleTextApp};
use singletext_core::command_menu::MenuSession;
use singletext_core::llm::{LlmProviderKind, ModelSourceItem, ProviderDescriptor};

/// Build an app whose `@@` menu is open WITHOUT starting the background model
/// scan (tests stay offline/deterministic); `count` feeds the models label.
fn app_with_menu(count: usize) -> SingleTextApp {
	let mut app = SingleTextApp::new("");
	app.command_menu = MenuSession::tree_for(count, false, false);
	app.command_menu.open();
	app
}

fn kilo_source(model: &str) -> ModelSourceItem {
	ModelSourceItem {
		source: "kilo".to_string(),
		name: format!("Kilo Gateway / {model}"),
		endpoint: "https://api.kilo.ai/api/gateway".to_string(),
		detail: model.to_string(),
	}
}

fn provider_descriptor(id: &str, model: &str) -> ProviderDescriptor {
	ProviderDescriptor {
		id: id.to_string(),
		provider_type: "kilo".to_string(),
		name: "Kilo Gateway".to_string(),
		base_url: "https://api.kilo.ai/api/gateway".to_string(),
		model: model.to_string(),
		api_key: String::new(),
		api_key_env: Some("KILO_API_KEY".to_string()),
		online: true,
		stream: true,
		virtual_item: true,
	}
}

#[test]
fn interactive_menu_opens_renders_and_feeds_numbered_choice_without_spawning_each_step() {
	let mut app = SingleTextApp::new("");
	let screen = app.execute_command_line("@@");
	assert!(screen.contains("type a number to select command"));
	assert!(screen.contains("[1] open"));
	assert!(screen.contains("Reply with just the option number"));
	assert!(app.command_menu.is_open());

	let after_open = singletext_core::chatml_parser::parse(&app.serialize_document(), None).messages.len();

	let bad = app.execute_command_line("asd1");
	assert!(bad.contains("please type a number"));
	assert!(app.command_menu.is_open());

	let pong = app.execute_command_line("4");
	assert!(pong.contains("pong (still on the menu)"));
	assert!(pong.contains("type a number to select command"));
	assert!(app.command_menu.is_open());

	let after_steps = singletext_core::chatml_parser::parse(&app.serialize_document(), None).messages.len();
	assert_eq!(after_open, after_steps, "menu navigation must update one tool message, not spawn one per option");
}

#[test]
fn menu_final_result_collapses_the_screen() {
	let mut app = SingleTextApp::new("");
	app.execute_command_line("@@");
	app.execute_command_line("7"); // rand submenu
	app.execute_command_line("2"); // color submenu
	let final_result = app.execute_command_line("2"); // hex
	assert_eq!(final_result.trim(), "#aabbcc");
	assert!(!app.command_menu.is_open());
	let doc = app.serialize_document();
	assert!(doc.contains("#aabbcc"));
	assert!(!doc.contains("what random?"), "final tool message should be collapsed, not keep menu scaffolding");
	assert!(!doc.contains("format?"), "final tool message should be collapsed, not keep menu scaffolding");
}

#[test]
fn editor_committed_atat_opens_menu_once() {
	let mut app = SingleTextApp::new("");
	app.append_chat_message("user", "@@\n", EditOrigin::System("test".into()));
	let text = app.serialize_document();
	let tree = singletext_core::chatml_parser::parse(&text, None);
	let msg = tree.messages.last().unwrap().clone();
	let body = text[msg.body_start..msg.body_end].to_string();
	let first = app.handle_editor_command_input(&msg.id, &body).unwrap();
	assert!(first.contains("type a number"));
	assert!(app.handle_editor_command_input(&msg.id, &body).is_none());
}

#[test]
fn direct_mock_command_still_works() {
	let mut app = SingleTextApp::new("");
	let result = app.execute_command_line("@@ mock");
	assert_eq!(result, "selected mock provider");
	assert_eq!(app.llm_config.provider, LlmProviderKind::Mock);
}

/// The models submenu must render exactly the expected 3-option screen:
/// `[*]  list models (N found)`, `[2] add model by path`, `[3] enable server`.
#[test]
fn models_submenu_renders_expected_three_options() {
	let mut app = SingleTextApp::new("");
	app.execute_command_line("@@");
	let screen = app.execute_command_line("8"); // model item
	assert!(screen.contains("model command:"), "screen: {screen}");
	assert!(screen.contains("[*]  list models ("), "screen: {screen}");
	// The menu is opened with a running background scan, so the label carries
	// the wait hint until discovery lands.
	assert!(screen.contains("found {scanning... wait for scan end})"), "screen: {screen}");
	assert!(screen.contains("[2] add model by path"), "screen: {screen}");
	assert!(screen.contains("[3] enable server"), "screen: {screen}");
	assert!(!screen.contains("discover providers"), "old 5-item menu must be gone: {screen}");
	assert!(app.command_menu.is_open());
}

/// The models submenu shows "{scanning... wait for scan end}" while the
/// background discovery is still running.
#[test]
fn models_submenu_shows_scanning_hint() {
	let mut app = SingleTextApp::new("");
	app.command_menu = MenuSession::tree_for(0, false, true); // scanning
	app.command_menu.open();
	let screen = app.execute_command_line("8"); // model submenu
	assert!(screen.contains("list models (0 found {scanning... wait for scan end})"), "screen: {screen}");
}

/// Any non-numeric key on the models submenu is the "[*]" fallback: it runs
/// option 1 (list models) instead of erroring. Option 1 waits for the
/// (already-finished) scan, then swaps in the selectable, sectioned submenu —
/// the menu stays open for the user to pick a model.
#[test]
fn models_submenu_any_key_opens_selectable_list() {
	let mut app = app_with_menu(0);
	app.execute_command_line("8"); // model submenu
	// Discovery already landed (no scan thread in this test): pre-seed the
	// sources + provider rows so list_models has data without network.
	app.model_sources = vec![kilo_source("kilo-auto/free"), kilo_source("stepfun/step-3.7-flash:free")];
	app.model_count = app.model_sources.len();
	app.virtual_model_providers = vec![provider_descriptor("kilo:kilo-auto/free", "kilo-auto/free")];
	let result = app.execute_command_line("zzz-not-a-number");
	assert!(result.contains("Available models (2 found):"), "result: {result}");
	assert!(result.contains("------ online - Kilo Gateway ------"), "result: {result}");
	assert!(result.contains("[*] kilo-auto/free"), "result: {result}");
	assert!(result.contains("[2] stepfun/step-3.7-flash:free"), "result: {result}");
	assert!(app.command_menu.is_open(), "the list submenu stays open for selection");
}

/// A blank line on the any-key models submenu also selects option 1.
#[test]
fn models_submenu_empty_line_opens_selectable_list() {
	let mut app = app_with_menu(0);
	app.execute_command_line("8");
	app.model_sources = vec![kilo_source("hy3")];
	app.model_count = 1;
	app.virtual_model_providers = vec![provider_descriptor("kilo:hy3", "hy3")];
	let (result, closed) = app.feed_command_menu_line_with_state("");
	assert!(!closed);
	assert!(result.contains("Available models (1 found):"), "result: {result}");
	assert!(app.command_menu.is_open());
}

/// Picking an entry from the list submenu activates it. The folder-file entry
/// routes through the "model" action; the provider entry through
/// "select_source" (base\nmodel args).
#[test]
fn models_list_pick_activates_entry() {
	let mut app = app_with_menu(0);
	app.execute_command_line("8");
	let models_dir = std::env::temp_dir().join(format!("pick_models_{}", std::process::id()));
	let _ = std::fs::create_dir_all(&models_dir);
	app.models_root = Some(models_dir.clone());
	let fake_json = models_dir.join("pick_test.provider.json");
	let _ = std::fs::write(&fake_json, "{}");
	app.model_sources = vec![
		ModelSourceItem { source: "folder".into(), name: "pick_test.provider.json".into(), endpoint: fake_json.to_string_lossy().into_owned(), detail: "json".into() },
		kilo_source("hy3"),
	];
	app.model_count = app.model_sources.len();
	app.virtual_model_providers = vec![provider_descriptor("kilo:hy3", "hy3")];
	app.execute_command_line("zzz"); // -> list submenu
	assert!(app.command_menu.is_open());
	let picked = app.execute_command_line("2"); // the kilo entry
	assert!(picked.contains("activated provider https://api.kilo.ai/api/gateway / hy3"), "picked: {picked}");
	assert!(!app.command_menu.is_open());
	// The picked provider was persisted to a real provider file.
	assert!(models_dir.join("kilo_hy3.provider.json").exists());
	let _ = std::fs::remove_dir_all(&models_dir);
}

/// The sectioned models list submenu renders exactly the noise-free format and
/// maps numbers to actions (MenuSession level, no app side effects).
#[test]
fn models_list_submenu_sections_and_action_mapping() {
	let sources = vec![
		ModelSourceItem { source: "folder".into(), name: "m.gguf".into(), endpoint: "_models/m.gguf".into(), detail: "gguf".into() },
		ModelSourceItem { source: "local:1234".into(), name: "LM Studio".into(), endpoint: "http://127.0.0.1:1234".into(), detail: "qwen".into() },
		kilo_source("hy3"),
		kilo_source("llama-3"),
	];
	let mut s = MenuSession::new(singletext_core::command_menu::build_models_list_submenu(&sources));
	s.open();
	let screen = s.render_current();
	assert!(screen.contains("Available models (4 found):"), "screen: {screen}");
	assert!(screen.contains("  ------ local ------\n\n  [*] m.gguf"), "screen: {screen}");
	assert!(screen.contains("  ------ local - LM Studio (http://127.0.0.1:1234) ------\n\n  [2] qwen"), "screen: {screen}");
	assert!(screen.contains("  ------ online - Kilo Gateway ------\n\n  [3] hy3"), "screen: {screen}");
	assert!(screen.contains("  [4] llama-3"), "screen: {screen}");
	// Selecting the kilo entry dispatches select_source with base + model.
	let step = s.feed("3");
	assert!(step.closed, "action closes the menu");
	assert!(step.text.contains("[action] select_source https://api.kilo.ai/api/gateway\nhy3"), "step: {}", step.text);
}

/// Selecting option 3 toggles the server; the label flips to "disable server"
/// on the next open.
#[test]
fn models_submenu_toggles_server_label() {
	let mut app = SingleTextApp::new("");
	app.execute_command_line("@@");
	app.execute_command_line("8");
	let enabled = app.execute_command_line("3");
	assert!(enabled.contains("server enabled"), "result: {enabled}");
	assert!(app.server_enabled);

	app.execute_command_line("@@");
	let screen = app.execute_command_line("8");
	assert!(screen.contains("[3] disable server"), "screen: {screen}");

	let disabled = app.execute_command_line("3");
	assert!(disabled.contains("server disabled"), "result: {disabled}");
	assert!(!app.server_enabled);
	assert_eq!(app.llm_config.provider, LlmProviderKind::Mock);
}

/// The strict "please type a number" behavior must be preserved on the root
/// menu (no fallback there).
#[test]
fn root_menu_has_no_any_key_fallback() {
	let mut app = SingleTextApp::new("");
	app.execute_command_line("@@");
	let result = app.execute_command_line("bogus");
	assert!(result.contains("please type a number"), "result: {result}");
	assert!(app.command_menu.is_open());
}

/// `model_row_matches` must equate a `.gguf` with its companion `.toml`.
#[test]
fn model_row_matches_gguf_and_toml() {
	let dir = std::env::temp_dir().join(format!("model_match_{}", std::process::id()));
	let _ = std::fs::create_dir_all(&dir);
	let gguf = dir.join("m.gguf");
	let toml = dir.join("m.gguf.toml");
	std::fs::write(&gguf, "fake").unwrap();
	std::fs::write(&toml, "model_path = \"m.gguf\"\n").unwrap();

	assert!(SingleTextApp::model_row_matches(&gguf.to_string_lossy(), &toml));
	assert!(SingleTextApp::model_row_matches(&gguf.to_string_lossy(), &gguf));
	assert!(SingleTextApp::model_row_matches(&toml.to_string_lossy(), &gguf));
	assert!(!SingleTextApp::model_row_matches("", &gguf));
	let _ = std::fs::remove_dir_all(&dir);
}

/// Clicking a model row in a non-FFI build selects it (blue) but never starts
/// a load (no llama-cpp feature in the default test build).
#[test]
fn click_model_row_selects_without_ffi() {
	let dir = std::env::temp_dir().join(format!("click_model_{}", std::process::id()));
	let _ = std::fs::create_dir_all(&dir);
	let gguf = dir.join("m.gguf");
	std::fs::write(&gguf, "fake").unwrap();

	let mut app = SingleTextApp::new("");
	app.models_root = Some(dir.clone());
	let status = app.click_model_row(gguf.clone());
	assert!(status.contains("model selected"), "status: {status}");
	assert_eq!(app.llm_config.model_path, gguf.to_string_lossy().as_ref());
	assert!(!app.llm_loading, "no FFI -> no load in progress");
	// Companion TOML was created by the select flow.
	assert!(dir.join("m.gguf.toml").exists());
	let _ = std::fs::remove_dir_all(&dir);
}

/// `open_settings_for_model` opens the settings TOML in the editor-only strip
/// (include=false by default): the ChatML document is untouched, so the
/// config is NOT included in chat until the user enables include.
#[test]
fn open_settings_for_model_creates_and_opens_companion() {
	let dir = std::env::temp_dir().join(format!("open_settings_{}", std::process::id()));
	let _ = std::fs::create_dir_all(&dir);
	let gguf = dir.join("m.gguf");
	std::fs::write(&gguf, "fake").unwrap();

	let mut app = SingleTextApp::new("");
	app.models_root = Some(dir.clone());
	let status = app.open_settings_for_model(&gguf);
	let toml = dir.join("m.gguf.toml");
	assert!(toml.exists(), "companion must be created: {status}");
	assert!(status.contains("opened settings"), "status: {status}");
	// Editor-only strip is open with the content, include=false by default.
	let editor = app.settings_editor.clone().expect("settings strip open");
	assert_eq!(editor.path, toml);
	assert!(editor.content.contains("model_path"), "settings content loaded: {}", editor.content);
	assert!(!editor.include, "include must default to false");
	// The ChatML document is untouched (config NOT in chat history).
	let doc = app.serialize_document();
	assert!(!doc.contains("model_path"), "settings must not leak into the chat doc: {doc}");
	// Toggling include=true attaches it as a full-mode chunk of a message.
	app.append_chat_message("user", "hello", EditOrigin::System("test".into()));
	app.set_settings_include(true);
	assert!(app.serialize_document().contains("model_path"), "included config must appear in the doc");
	app.set_settings_include(false);
	assert!(!app.serialize_document().contains("model_path"), "excluded config must leave the doc");
	let _ = std::fs::remove_dir_all(&dir);
}

/// The include link is live: editing the settings editor while included keeps
/// the attached message chunk in sync; closing and reopening the editor
/// restores the checkbox state from the document.
#[test]
fn settings_include_link_syncs_edits_and_reopens() {
	let dir = std::env::temp_dir().join(format!("settings_link_{}", std::process::id()));
	let _ = std::fs::create_dir_all(&dir);
	let gguf = dir.join("m.gguf");
	std::fs::write(&gguf, "fake").unwrap();

	let mut app = SingleTextApp::new("");
	app.models_root = Some(dir.clone());
	app.append_chat_message("user", "hello", EditOrigin::System("test".into()));
	app.open_settings_for_model(&gguf);
	assert!(!app.settings_editor.as_ref().unwrap().include);

	// include=true establishes the link (chunk in the message).
	assert!(app.set_settings_include(true));
	assert!(app.serialize_document().contains("model_path"));
	assert!(app.settings_editor.as_ref().unwrap().include);

	// Editing while included syncs the chunk body.
	app.settings_editor_edited("ctx_size = 4096\n".to_string());
	let doc = app.serialize_document();
	assert!(doc.contains("ctx_size = 4096"), "linked chunk must follow the editor: {doc}");

	// Closing + reopening the editor restores include=true from the doc.
	app.close_settings_editor();
	app.open_settings_for_model(&gguf);
	assert!(app.settings_editor.as_ref().unwrap().include, "reopen must detect the existing link");

	// include=false severs the link.
	assert!(app.set_settings_include(false));
	assert!(!app.serialize_document().contains("ctx_size"), "severed link must leave the doc: {}", app.serialize_document());
	let _ = std::fs::remove_dir_all(&dir);
}

/// The settings card is STABLE: visible while the editor is open regardless of
/// attach state (no card swap). The parsed duplicate is skipped instead, so
/// there is never a second editor.
#[test]
fn settings_card_visible_is_stable_while_open() {
	let dir = std::env::temp_dir().join(format!("settings_card_{}", std::process::id()));
	let _ = std::fs::create_dir_all(&dir);
	let gguf = dir.join("m.gguf");
	std::fs::write(&gguf, "fake").unwrap();

	let mut app = SingleTextApp::new("");
	app.models_root = Some(dir.clone());
	app.append_chat_message("user", "hello", EditOrigin::System("test".into()));
	app.open_settings_for_model(&gguf);
	assert!(app.settings_card_visible(), "card shown while editor open");
	assert!(!app.settings_chunk_attached());
	assert_eq!(app.settings_display_path().as_deref(), Some("m.gguf.toml"));

	// include -> chunk in doc; the CARD STAYS (no swap/rebuild).
	assert!(app.set_settings_include(true));
	assert!(app.settings_chunk_attached());
	assert!(app.settings_card_visible(), "card must stay visible while attached");

	// detach via the generic file-chunk toggle -> card still visible.
	let settings_path = app.settings_editor.as_ref().unwrap().path.clone();
	app.toggle_file_chunk(std::path::Path::new(&settings_path));
	assert!(!app.settings_chunk_attached());
	assert!(app.settings_card_visible());
	let _ = std::fs::remove_dir_all(&dir);
}

/// `block_is_linked` / `toggle_file_chunk` drive the blocks-pane include
/// checkbox for file-chunk blocks.
#[test]
fn block_include_toggle_links_and_unlinks() {
	let dir = std::env::temp_dir().join(format!("block_inc_{}", std::process::id()));
	let _ = std::fs::create_dir_all(&dir);
	let txt = dir.join("notes.txt");
	std::fs::write(&txt, "hello\n").unwrap();

	let mut app = SingleTextApp::new("");
	app.models_root = Some(dir.clone());
	app.append_chat_message("user", "greet", EditOrigin::System("test".into()));
	assert!(!app.block_is_linked("notes.txt"), "not linked before attach");

	let mode = app.toggle_file_chunk(std::path::Path::new("notes.txt"));
	assert_eq!(mode, "full");
	assert!(app.block_is_linked("notes.txt"), "linked after attach");
	assert!(app.serialize_document().contains("hello"), "chunk in the message: {}", app.serialize_document());

	let mode = app.toggle_file_chunk(std::path::Path::new("notes.txt"));
	assert_eq!(mode, "none");
	assert!(!app.block_is_linked("notes.txt"), "unlinked after detach");
	assert!(!app.serialize_document().contains("hello"), "chunk removed from message: {}", app.serialize_document());
	let _ = std::fs::remove_dir_all(&dir);
}
