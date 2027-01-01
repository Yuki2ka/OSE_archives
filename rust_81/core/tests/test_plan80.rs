use singletext_core::app::{sample_text, EditOrigin, SingleTextApp};
use singletext_core::llm::{LlmProviderKind, ProviderDescriptor};
use std::path::Path;
use std::time::{Duration, Instant};

#[test]
fn filename_role_inference_is_suffix_based() {
	assert_eq!(SingleTextApp::infer_role_from_note_path(Path::new("translator.sys.md")), "system");
	assert_eq!(SingleTextApp::infer_role_from_note_path(Path::new("prompt.user.txt")), "user");
	assert_eq!(SingleTextApp::infer_role_from_note_path(Path::new("draft.assistant.markdown")), "assistant");
	assert_eq!(SingleTextApp::infer_role_from_note_path(Path::new("result.tool.md")), "tool");
	assert_eq!(SingleTextApp::infer_role_from_note_path(Path::new("systematic-notes.md")), "user");
}

#[test]
fn mock_provider_streams_into_assistant_message() {
	let mut app = SingleTextApp::new(&sample_text());
	app.llm_config.provider = LlmProviderKind::Mock;
	app.append_chat_message("user", "say hi", EditOrigin::System("test".into()));
	app.start_llm_chat();
	let deadline = Instant::now() + Duration::from_secs(2);
	while app.llm_busy && Instant::now() < deadline {
		app.tick(Instant::now());
	}
	app.tick(Instant::now());
	let doc = app.serialize_document();
	assert!(doc.contains("<|im_start|>assistant\n(mock LLM provider"));
	assert!(!doc.contains("(mock LLM provider: no model was invoked)(mock LLM provider"));
}

#[test]
fn saved_provider_descriptor_does_not_keep_raw_key() {
	let mut app = SingleTextApp::new(&sample_text());
	let provider = ProviderDescriptor {
		id: "test:model".into(),
		provider_type: "openai".into(),
		name: "Test".into(),
		base_url: "http://localhost:1234".into(),
		model: "model".into(),
		api_key: "SECRET".into(),
		api_key_env: Some("TEST_API_KEY".into()),
		online: true,
		stream: true,
		virtual_item: false,
	};
	app.save_provider_descriptor(&provider);
	let path = app.provider_settings_path(&provider).unwrap();
	let saved = std::fs::read_to_string(path).unwrap();
	assert!(!saved.contains("SECRET"));
	assert!(saved.contains("TEST_API_KEY"));
}
