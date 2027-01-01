//! OpenAI-compatible HTTP [`Generator`]: the API-side twin of the FFI token
//! loop, so a remote model drives the very same `@@` menu protocol.
//!
//! * Streaming (`stream: true`, SSE) deltas are pushed through a
//!   [`StreamWatcher`]: a line-start `@@` stops the segment **immediately** —
//!   the connection is dropped, and anything the server streamed after `@@`
//!   (racing ahead of our stop) is discarded, never reaching the transcript.
//! * Structured output: a numbered-selector segment is sent with a
//!   `json_schema` `response_format` enumerating exactly `1..=N`, so compliant
//!   servers (llama.cpp server, LM Studio, vLLM, OpenAI) can only answer with
//!   an offered option. Servers that reject the field (HTTP 400 mentioning
//!   `response_format`) get one silent retry without it — the menu's own
//!   "please type a number" re-ask loop keeps the protocol correct there.
//! * Tool messages are flattened to user messages: strict OpenAI-compatible
//!   servers reject `role: "tool"` without a `tool_call_id`, and the menu
//!   screens are self-explanatory user-role context.

use crate::common::agent::{AnswerConstraint, GenOutcome, Generator};
use crate::common::llama_wrapper::{Chat, Role};
use crate::common::stream_watch::{StreamWatcher, WatchEvent};
use anyhow::{anyhow, Result};
use std::io::BufRead;

pub struct HttpGenerator {
	base_url: String,
	model: String,
	api_key: Option<String>,
	timeout: std::time::Duration,
}

impl HttpGenerator {
	/// `base_url` is an OpenAI-compatible root (with or without `/v1`).
	pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Self {
		Self {
			base_url: base_url.into(),
			model: model.into(),
			api_key: None,
			timeout: std::time::Duration::from_secs(600),
		}
	}

	/// Convenience builder from the params the UI keeps (mirrors the
	/// `LLM_BASE_URL` / `LLM_API_KEY` fallbacks used elsewhere).
	pub fn from_params(base_url: Option<String>, model: String, api_key: Option<String>) -> Self {
		let base = base_url
			.or_else(|| std::env::var("LLM_BASE_URL").ok())
			.unwrap_or_else(|| "http://127.0.0.1:1234".to_string());
		let model = if model.trim().is_empty() {
			std::env::var("LLM_MODEL").unwrap_or_else(|_| "default".to_string())
		} else {
			model
		};
		let key = api_key.or_else(|| std::env::var("LLM_API_KEY").ok());
		Self::new(base, model).with_api_key_opt(key)
	}

	pub fn with_api_key(mut self, key: impl Into<String>) -> Self {
		self.api_key = Some(key.into());
		self
	}

	pub fn with_api_key_opt(mut self, key: Option<String>) -> Self {
		self.api_key = key;
		self
	}

	pub fn with_timeout(mut self, timeout: std::time::Duration) -> Self {
		self.timeout = timeout;
		self
	}

	fn completions_url(&self) -> String {
		let base = self.base_url.trim_end_matches('/');
		if base.ends_with("/v1") {
			format!("{base}/chat/completions")
		} else {
			format!("{base}/v1/chat/completions")
		}
	}

	/// Flatten the conversation into chat-completions messages. `Tool` results
	/// (menu screens/results) become plain user turns — universally accepted.
	fn messages_json(chat: &Chat) -> Vec<serde_json::Value> {
		chat.messages
			.iter()
			.map(|m| {
				let role = match m.role {
					Role::System => "system",
					Role::User => "user",
					Role::Assistant => "assistant",
					Role::Tool => "user",
				};
				serde_json::json!({ "role": role, "content": m.content })
			})
			.collect()
	}

	fn post(&self, url: &str, payload: &serde_json::Value) -> Result<reqwest::blocking::Response> {
		let client = reqwest::blocking::Client::builder()
			.timeout(self.timeout)
			.build()
			.map_err(|e| anyhow!("HTTP client builder error: {e}"))?;
		let mut req = client
			.post(url)
			.header("Content-Type", "application/json")
			.body(payload.to_string());
		if self.base_url.contains("kilo.ai") {
			let key = self
				.api_key
				.clone()
				.or_else(|| std::env::var("KILO_API_KEY").ok())
				.unwrap_or_else(|| "anonymous".to_string());
			req = req
				.header("Authorization", format!("Bearer {key}"))
				.header("HTTP-Referer", "https://kilo.ai/")
				.header("X-Title", "Kilo Code");
		} else if let Some(key) = &self.api_key {
			req = req.header("Authorization", format!("Bearer {key}"));
		}
		req.send().map_err(|e| anyhow!("HTTP request failed to {url}: {e}"))
	}
}

impl Generator for HttpGenerator {
	fn generate(
		&mut self,
		chat: &Chat,
		menu_active: bool,
		on_text: &mut dyn FnMut(&str),
		constraint: &AnswerConstraint,
	) -> Result<GenOutcome> {
		let url = self.completions_url();
		let mut payload = serde_json::json!({
			"model": self.model,
			"messages": Self::messages_json(chat),
			"stream": true,
			// Deterministic for menu answers; keep the usual chat temperature
			// for free-form segments.
			"temperature": if matches!(constraint, AnswerConstraint::None) { 0.7 } else { 0.0 },
		});
		let structured = constraint.json_response_format();
		if let Some(fmt) = &structured {
			payload["response_format"] = fmt.clone();
		}

		// POST; if the server chokes specifically on the structured-output
		// field, retry once without it (the menu re-ask loop absorbs invalid
		// answers, so nothing breaks — a rare, slow path only).
		let mut response = self.post(&url, &payload)?;
		if !response.status().is_success() {
			let status = response.status();
			let body = response.text().unwrap_or_default(); // consumes `response`
			if structured.is_some() && body.contains("response_format") {
				eprintln!(
					"[agent-http] server rejected response_format ({status}); retrying without structured output"
				);
				payload
					.as_object_mut()
					.map(|o| o.remove("response_format"));
				response = self.post(&url, &payload)?;
				if !response.status().is_success() {
					let status = response.status();
					let body = response.text().unwrap_or_default();
					return Err(anyhow!("Server returned HTTP {status}: {body}"));
				}
			} else {
				return Err(anyhow!("Server returned HTTP {status}: {body}"));
			}
		}

		// Consume the SSE stream through the watcher. The first MenuOpen /
		// MenuLine event ends this segment; the response is dropped (closing
		// the connection), so anything the server was still streaming after
		// `@@` is discarded instead of piling into the transcript.
		let mut watcher = StreamWatcher::new(menu_active);
		let mut collected = String::new();
		let mut outcome: Option<GenOutcome> = None;
		let reader = std::io::BufReader::new(response);

		fn handle_events(
			events: &[WatchEvent],
			outcome: &mut Option<GenOutcome>,
			collected: &mut String,
			on_text: &mut dyn FnMut(&str),
		) {
			for ev in events {
				match ev {
					WatchEvent::Text(t) => {
						collected.push_str(t);
						on_text(t);
					}
					WatchEvent::MenuOpen => {
						*outcome = Some(GenOutcome::MenuOpen {
							text: collected.clone(),
						});
					}
					WatchEvent::MenuLine(line) => {
						*outcome = Some(GenOutcome::MenuLine { line: line.clone() });
					}
				}
			}
		}

		for line in reader.lines() {
			if outcome.is_some() {
				break;
			}
			let line = match line {
				Ok(l) => l,
				Err(_) => break, // connection dropped mid-stream: treat as end
			};
			let Some(data) = line.strip_prefix("data:") else {
				continue;
			};
			let data = data.trim();
			if data == "[DONE]" {
				break;
			}
			let Ok(val) = serde_json::from_str::<serde_json::Value>(data) else {
				continue;
			};
			if let Some(err) = val.get("error") {
				return Err(anyhow!("server stream error: {err}"));
			}
			let Some(piece) = val["choices"][0]["delta"]["content"].as_str() else {
				continue;
			};
			if piece.is_empty() {
				continue;
			}
			let events = watcher.push(piece);
			handle_events(&events, &mut outcome, &mut collected, on_text);
			if watcher.is_stopped() {
				break;
			}
		}

		// End of stream without a committed outcome: flush watcher state
		// (finalizes a never-completed menu answer as a MenuLine, or emits the
		// residual text as a natural Done).
		if outcome.is_none() {
			let events = watcher.finish();
			handle_events(&events, &mut outcome, &mut collected, on_text);
		}

		Ok(outcome.unwrap_or(GenOutcome::Done { text: collected }))
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::common::agent::{Agent, AGENT_SYSTEM_HINT};
	use crate::common::tools::ToolHost;
	use std::io::{Read, Write};
	use std::net::TcpListener;
	use std::sync::Mutex;

	struct NullToolHost;
	impl ToolHost for NullToolHost {
		fn run_action(&self, _command: &str, _args: &str) -> String {
			String::new()
		}
	}

	/// One scripted response for one HTTP request.
	struct Reply {
		/// SSE content pieces, sent one chunk per `data:` line.
		pieces: Vec<String>,
		/// When set, answer this status + body instead of SSE.
		error: Option<(u16, String)>,
	}

	/// A minimal scripted OpenAI-compatible server. Serves `replies` in order,
	/// one per request, and records raw request bodies for assertions.
	struct ScriptedServer {
		base_url: String,
		requests: std::sync::Arc<Mutex<Vec<String>>>,
		join: Option<std::thread::JoinHandle<()>>,
	}

	impl ScriptedServer {
		fn start(replies: Vec<Reply>) -> Self {
			let listener = TcpListener::bind("127.0.0.1:0").unwrap();
			let port = listener.local_addr().unwrap().port();
			let requests = std::sync::Arc::new(Mutex::new(Vec::new()));
			let reqs = requests.clone();
			let join = std::thread::spawn(move || {
				for reply in replies {
					let Ok((mut stream, _)) = listener.accept() else { return };
					let body = read_request(&stream);
					reqs.lock().unwrap().push(body);
					if let Some((status, err_body)) = reply.error {
						let resp = format!(
							"HTTP/1.1 {status} Bad Request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err_body}",
							err_body.len()
						);
						let _ = stream.write_all(resp.as_bytes());
						continue;
					}
					let mut resp = String::from(
						"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
					);
					for piece in &reply.pieces {
						let json = serde_json::json!({
							"choices": [{"delta": {"content": piece}}]
						});
						resp.push_str(&format!("data: {json}\n\n"));
						// Flush eagerly so the client can abort mid-stream,
						// exactly like a real server racing ahead of our stop.
						if stream.write_all(resp.as_bytes()).is_err() {
							break;
						}
						let _ = stream.flush();
						resp.clear();
					}
					let _ = stream.write_all(b"data: [DONE]\n\n");
				}
			});
			Self {
				base_url: format!("http://127.0.0.1:{port}"),
				requests,
				join: Some(join),
			}
		}
	}

	/// Read one full HTTP request (headers + Content-Length body); return the
	/// body as a string.
	fn read_request(mut stream: &std::net::TcpStream) -> String {
		let mut head = Vec::new();
		let mut byte = [0u8; 1];
		loop {
			if stream.read(&mut byte).is_err() {
				return String::new();
			}
			head.push(byte[0]);
			if head.len() >= 4 && &head[head.len() - 4..] == b"\r\n\r\n" {
				break;
			}
			if head.len() > 64 * 1024 {
				return String::new();
			}
		}
		let head_str = String::from_utf8_lossy(&head);
		let len = head_str
			.lines()
			.find_map(|l| {
				let (k, v) = l.split_once(':')?;
				if k.trim().eq_ignore_ascii_case("content-length") {
					v.trim().parse::<usize>().ok()
				} else {
					None
				}
			})
			.unwrap_or(0);
		let mut body = vec![0u8; len];
		let mut read = 0;
		while read < len {
			match stream.read(&mut body[read..]) {
				Ok(0) | Err(_) => break,
				Ok(n) => read += n,
			}
		}
		String::from_utf8_lossy(&body[..read]).into_owned()
	}

	impl Drop for ScriptedServer {
		fn drop(&mut self) {
			if let Some(j) = self.join.take() {
				let _ = j.join();
			}
		}
	}

	fn reply(pieces: &[&str]) -> Reply {
		Reply {
			pieces: pieces.iter().map(|s| s.to_string()).collect(),
			error: None,
		}
	}

	#[test]
	fn http_agent_runs_full_menu_over_sse() {
		// A remote model opening the menu mid-chat: stream contains junk after
		// `@@` that must be discarded; menu answers must be constrained.
		let mut server = ScriptedServer::start(vec![
			reply(&["Let me open the menu.", "\n@@", "junk junk junk\n", "still junk\n"]),
			reply(&["7\n"]),
			reply(&["2\n"]),
			reply(&["bogus\n"]),
			reply(&["2\n"]),
			reply(&["The hex color is #aabbcc."]),
		]);

		let mut gen = HttpGenerator::new(&server.base_url, "test-model");
		let chat = crate::common::llama_wrapper::Chat::new()
			.system(AGENT_SYSTEM_HINT)
			.user("Use the menu to generate a random color in hex, then report only that hex value.");
		let mut out = String::new();
		let mut agent = Agent::new(&mut gen, chat, 32);
		let answer = agent.run(&NullToolHost, &mut |t: &str| out.push_str(t)).unwrap();

		server.join.take().map(|j| {
			let _ = j.join();
		});

		// The menu opened and immediately cut the junk after `@@`.
		assert!(out.contains("menu opened:"), "log:\n{out}");
		assert!(!out.contains("junk junk junk"), "junk after @@ must be discarded:\n{out}");
		// The invalid answer was re-asked by the menu itself.
		assert!(out.contains("please type a number"), "menu must re-ask on invalid input:\n{out}");
		// ...and the full path completed.
		assert!(out.contains("#aabbcc"), "log:\n{out}");
		assert_eq!(answer, "The hex color is #aabbcc.");

		// Structured output: the segments answering numbered selectors carried
		// a strict enum of exactly the offered numbers.
		let reqs = server.requests.lock().unwrap();
		assert_eq!(reqs.len(), 6, "requests: {}", reqs.len());
		let payload: serde_json::Value = serde_json::from_str(&reqs[1]).unwrap();
		let fmt = &payload["response_format"];
		assert_eq!(fmt["type"].as_str().unwrap(), "json_schema");
		let options = fmt["json_schema"]["schema"]["enum"].as_array().unwrap();
		assert_eq!(options.len(), 12, "root selector has 12 options: {fmt}");
		assert_eq!(options[0].as_str().unwrap(), "1");
		assert_eq!(options[11].as_str().unwrap(), "12");
		// The two-option color submenu enumerates only "1"/"2".
		let payload4: serde_json::Value = serde_json::from_str(&reqs[3]).unwrap();
		let options = payload4["response_format"]["json_schema"]["schema"]["enum"]
			.as_array()
			.unwrap();
		assert_eq!(options.len(), 2);
		// Free-form requests carry no structured constraint.
		assert!(serde_json::from_str::<serde_json::Value>(&reqs[0]).unwrap()["response_format"].is_null());
		assert!(serde_json::from_str::<serde_json::Value>(&reqs[5]).unwrap()["response_format"].is_null());
	}

	#[test]
	fn http_generator_retries_without_response_format_on_400() {
		let mut server = ScriptedServer::start(vec![
			Reply {
				pieces: vec![],
				error: Some((400, "unknown field `response_format`".to_string())),
			},
			reply(&["1\n"]),
		]);
		let mut gen = HttpGenerator::new(&server.base_url, "test-model");
		let chat = crate::common::llama_wrapper::Chat::new().user("pick");
		let mut out = String::new();
		let outcome = gen
			.generate(&chat, true, &mut |t: &str| out.push_str(t), &AnswerConstraint::Choice(2))
			.unwrap();
		server.join.take().map(|j| {
			let _ = j.join();
		});
		match outcome {
			GenOutcome::MenuLine { line } => assert_eq!(line, "1"),
			other => panic!("expected MenuLine, got {other:?}"),
		}
		// Two requests: first with, then without response_format.
		let reqs = server.requests.lock().unwrap();
		assert_eq!(reqs.len(), 2);
		assert!(serde_json::from_str::<serde_json::Value>(&reqs[1]).unwrap()["response_format"].is_null());
	}
}

