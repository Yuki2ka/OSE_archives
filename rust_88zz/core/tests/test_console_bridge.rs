use singletext_core::app::SingleTextApp;
use singletext_core::console_bridge::{ConsoleHub, Envelope, Message};
use singletext_core::llm::LlmProviderKind;
use std::sync::Mutex;
use std::time::{Duration, Instant};

static CONSOLE_TEST_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn console_chat_submit_spawns_user_message_and_answer() {
	let _guard = CONSOLE_TEST_LOCK.lock().unwrap();
	let mut app = SingleTextApp::new("");
	app.llm_config.provider = LlmProviderKind::Mock;
	ConsoleHub::global().publish_command(Envelope::new(Message::ChatSubmit {
		request: "test-console-1".to_string(),
		text: "hello from console".to_string(),
	}));

	let deadline = Instant::now() + Duration::from_secs(2);
	while (app.llm_busy || !app.serialize_document().contains("hello from console")) && Instant::now() < deadline {
		app.tick(Instant::now());
		std::thread::sleep(Duration::from_millis(5));
	}
	app.tick(Instant::now());

	let doc = app.serialize_document();
	assert!(doc.contains("<|im_start|>user\nhello from console"));
	assert!(doc.contains("<|im_start|>assistant\n(mock LLM provider"));
}

#[test]
fn console_gui_command_uses_core_command_path() {
	let _guard = CONSOLE_TEST_LOCK.lock().unwrap();
	let mut app = SingleTextApp::new("");
	ConsoleHub::global().publish_command(Envelope::new(Message::GuiCommand {
		id: "cmd-1".to_string(),
		command: "@@ mock".to_string(),
		args: serde_json::Value::Null,
	}));
	app.tick(Instant::now());
	let doc = app.serialize_document();
	assert!(doc.contains("<|im_start|>tool\nselected mock provider"));
}
