use singletext_core::app::{EditOrigin, SingleTextApp};
use singletext_core::llm::LlmProviderKind;

#[test]
fn interactive_menu_opens_renders_and_feeds_numbered_choice_without_spawning_each_step() {
	let mut app = SingleTextApp::new("");
	let screen = app.execute_command_line("@@");
	assert!(screen.contains("type a number to select command"));
	assert!(screen.contains("1 open"));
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
