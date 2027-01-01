//! Minimal OpenAI-compatible HTTP bridge for an already-selected local GGUF.
//!
//! The bridge intentionally has no async runtime dependency. It exposes the two
//! endpoints most OpenAI clients (including Hermes) need:
//!   * GET  /v1/models
//!   * POST /v1/chat/completions
//!
//! Generation reuses one loaded `LlamaSession` plus one persistent
//! `LlamaGenerator`, so the model weights are loaded once and the KV cache can
//! reuse the common prompt prefix across sequential requests.

use crate::common::agent::{AnswerConstraint, Generator, LlamaGenerator};
use crate::common::llama_wrapper::{Chat, GenOutcome, LlamaParams, Message, Role};
use serde_json::json;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const DEFAULT_PORT: u16 = 1232;

#[derive(Debug, Clone)]
pub struct ServerArgs {
    pub model_path: Option<String>,
    pub port: u16,
}

/// Parse the runtime server switch. Accepted forms:
///
///   * `--server`
///   * `--http-server`
///   * `server`
///   * optional `--model <path>` / `--gguf <path>`
///   * optional `--port <port>`
pub fn parse_server_args(args: &[String]) -> Option<ServerArgs> {
    let wants_server = args
        .iter()
        .any(|a| a == "--server" || a == "--http-server" || a == "server");
    if !wants_server {
        return None;
    }

    let mut model_path = None;
    let mut port = DEFAULT_PORT;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--model" | "--gguf" => {
                if let Some(v) = args.get(i + 1) {
                    model_path = Some(v.clone());
                    i += 1;
                }
            }
            "--port" => {
                if let Some(v) = args.get(i + 1) {
                    if let Ok(p) = v.parse::<u16>() {
                        port = p;
                    }
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }

    Some(ServerArgs { model_path, port })
}

/// Run the blocking HTTP bridge for a local GGUF model.
pub fn run_for_model(model_path: &str, port: u16) -> Result<(), String> {
    crate::common::llama_wrapper::configure_logging();

    let mut params = LlamaParams::default();
    params.model_path = model_path.to_string();

    eprintln!("[server] loading local GGUF model: {}", model_path);
    let session = crate::common::llama_wrapper::LlamaSession::new(&params)
        .map_err(|e| format!("failed to load GGUF model from {}: {e}", model_path))?;
    let mut generator = LlamaGenerator::new(&session)
        .map_err(|e| format!("failed to start llama generator: {e}"))?;

    let listener = TcpListener::bind(("127.0.0.1", port))
        .map_err(|e| format!("failed to bind 127.0.0.1:{port}: {e}"))?;

    let model_id = std::path::Path::new(model_path)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "local".to_string());

    eprintln!("[server] OpenAI-compatible API ready:");
    eprintln!("         http://127.0.0.1:{port}/v1/chat/completions");
    eprintln!("         model id: {model_id}");
    eprintln!("[server] Press Ctrl+C to stop.");

    for incoming in listener.incoming() {
        match incoming {
            Ok(mut stream) => {
                if let Err(err) = handle_connection(&mut stream, &model_id, &mut generator) {
                    let _ = send_json_error(&mut stream, 500, &err);
                    eprintln!("[server] request error: {err}");
                }
            }
            Err(err) => eprintln!("[server] accept error: {err}"),
        }
    }

    Ok(())
}

#[derive(Debug)]
struct HttpRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn handle_connection(
    stream: &mut TcpStream,
    model_id: &str,
    generator: &mut LlamaGenerator<'_>,
) -> Result<(), String> {
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(30)))
        .map_err(|e| e.to_string())?;

    let req = read_http_request(stream)?;
    let path_only = req.path.split('?').next().unwrap_or(req.path.as_str());

    if req.method.eq_ignore_ascii_case("OPTIONS") {
        return send_empty_response(stream, 204, "No Content");
    }

    match (req.method.as_str(), path_only) {
        ("GET", "/") | ("GET", "/health") => send_json_value(
            stream,
            200,
            &json!({"ok": true, "service": "gpui_text_editor local OpenAI bridge"}),
        ),
        ("GET", "/v1/models") => send_models(stream, model_id),
        ("POST", "/v1/chat/completions") => handle_chat_completions(stream, &req, model_id, generator),
        _ => send_json_error(
            stream,
            404,
            &format!("unsupported endpoint: {} {}", req.method, req.path),
        ),
    }
}

fn read_http_request(stream: &mut TcpStream) -> Result<HttpRequest, String> {
    let mut buf = Vec::<u8>::new();
    let mut tmp = [0u8; 4096];
    let header_end;

    loop {
        let n = stream.read(&mut tmp).map_err(|e| format!("read failed: {e}"))?;
        if n == 0 {
            return Err("client closed connection before headers completed".to_string());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_header_end(&buf) {
            header_end = pos;
            break;
        }
        if buf.len() > 64 * 1024 {
            return Err("HTTP headers too large".to_string());
        }
    }

    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().ok_or_else(|| "missing request line".to_string())?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();
    if method.is_empty() || path.is_empty() {
        return Err(format!("invalid request line: {request_line}"));
    }

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_len = headers
        .get("content-length")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);

    let body_start = header_end + 4;
    let mut body = if buf.len() > body_start {
        buf[body_start..].to_vec()
    } else {
        Vec::new()
    };
    while body.len() < content_len {
        let remaining = content_len - body.len();
        let read_len = tmp.len().min(remaining);
        let n = stream
            .read(&mut tmp[..read_len])
            .map_err(|e| format!("body read failed: {e}"))?;
        if n == 0 {
            return Err("client closed connection before body completed".to_string());
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_len);

    Ok(HttpRequest {
        method,
        path,
        headers,
        body,
    })
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn handle_chat_completions(
    stream: &mut TcpStream,
    req: &HttpRequest,
    model_id: &str,
    generator: &mut LlamaGenerator<'_>,
) -> Result<(), String> {
    let val: serde_json::Value = serde_json::from_slice(&req.body)
        .map_err(|e| format!("invalid JSON request body: {e}"))?;
    let stream_tokens = val.get("stream").and_then(|v| v.as_bool()).unwrap_or(false);
    let chat = chat_from_openai_request(&val)?;

    if stream_tokens {
        send_sse_headers(stream)?;
        let mut wrote_any = false;
        let mut write_err: Option<String> = None;
        let mut content = String::new();
        let outcome;
        {
            let mut on_text = |tok: &str| {
                if tok.is_empty() || write_err.is_some() {
                    return;
                }
                wrote_any = true;
                content.push_str(tok);
                if let Err(e) = write_sse_delta(stream, model_id, tok, None) {
                    write_err = Some(e);
                }
            };
            outcome = generator
                .generate(&chat, false, &mut on_text, &AnswerConstraint::None)
                .map_err(|e| format!("generation failed: {e}"))?;
        }
        if let Some(e) = write_err {
            return Err(e);
        }
        // If the model stopped before producing text, still send a valid final
        // event. Otherwise OpenAI clients may wait forever for a chunk.
        if !wrote_any {
            let text = outcome_text(&outcome);
            if !text.is_empty() {
                content.push_str(text);
                write_sse_delta(stream, model_id, text, None)?;
            }
        }
        record_server_speed_row(model_id, &content, generator.take_metrics());
        write_sse_delta(stream, model_id, "", Some("stop"))?;
        stream
            .write_all(b"data: [DONE]\n\n")
            .map_err(|e| format!("SSE write failed: {e}"))?;
        stream.flush().map_err(|e| format!("flush failed: {e}"))?;
        Ok(())
    } else {
        let mut content = String::new();
        let outcome = generator
            .generate(&chat, false, &mut |tok| content.push_str(tok), &AnswerConstraint::None)
            .map_err(|e| format!("generation failed: {e}"))?;
        if content.is_empty() {
            content.push_str(outcome_text(&outcome));
        }
        let metrics = generator.take_metrics();
        let usage = metrics.as_ref().map(|m| json!({
            "prompt_tokens": m.n_tokens,
            "completion_tokens": m.gen_tokens,
            "total_tokens": m.n_tokens + m.gen_tokens
        })).unwrap_or_else(|| json!(null));
        record_server_speed_row(model_id, &content, metrics);
        let payload = json!({
            "id": "chatcmpl-local",
            "object": "chat.completion",
            "created": now_unix(),
            "model": model_id,
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": content.trim()},
                "finish_reason": "stop"
            }],
            "usage": usage
        });
        send_json_value(stream, 200, &payload)
    }
}


fn record_server_speed_row(
    model_id: &str,
    assistant_text: &str,
    metrics: Option<crate::common::llama_wrapper::GenTurnMetrics>,
) {
    let Some(metrics) = metrics else { return; };
    if metrics.gen_tokens == 0 || metrics.t_decode_ms <= 0.0 {
        return;
    }
    let symbols = assistant_text.chars().count();
    let secs = metrics.t_decode_ms / 1000.0;
    let symbols_s = if secs > 0.0 { symbols as f64 / secs } else { 0.0 };
    let tok_s = if secs > 0.0 { metrics.gen_tokens as f64 / secs } else { 0.0 };
    let row = crate::common::llama_wrapper::SpeedHistoryRow {
        ts: crate::common::llama_wrapper::now_secs(),
        model: model_id.to_string(),
        quant: "local".to_string(),
        provider: "gpui_text_editor_server".to_string(),
        gpu_layers: metrics.gpu_layers,
        ctx: metrics.ctx,
        peak_ctx: (metrics.n_tokens + metrics.gen_tokens) as u32,
        kv_cache_type: None,
        flash_attn: false,
        reasoning: false,
        prefill_tokens: metrics.new_len,
        gen_tokens: metrics.gen_tokens,
        t_decode_ms: metrics.t_decode_ms,
        tok_s,
        symbols_s,
        chars_s: symbols_s,
        chars_per_tok: symbols as f64 / metrics.gen_tokens as f64,
        prompt_chars: metrics.prompt_chars,
        prompt_tokens: metrics.n_tokens,
        extra_stats: Some(json!({"endpoint":"/v1/chat/completions"}).to_string()),
    };
    if let Err(e) = crate::common::llama_wrapper::append_speed_row(row) {
        eprintln!("[speed] failed to collect history: {e}");
    }
    // Server processes are often stopped with Ctrl+C, so persist after every
    // request instead of waiting for a graceful app-exit path.
    if let Err(e) = crate::common::llama_wrapper::flush_speed_rows() {
        eprintln!("[speed] failed to write history: {e}");
    }
}

fn chat_from_openai_request(val: &serde_json::Value) -> Result<Chat, String> {
    let arr = val
        .get("messages")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "request must include messages: [...]".to_string())?;

    let mut chat = Chat::new();
    for m in arr {
        let role = match m.get("role").and_then(|v| v.as_str()).unwrap_or("user") {
            "system" => Role::System,
            "assistant" => Role::Assistant,
            "tool" => Role::Tool,
            // Treat unknown OpenAI roles (including `developer`) as user text.
            _ => Role::User,
        };
        let content = content_to_string(m.get("content").unwrap_or(&serde_json::Value::Null));
        chat = chat.push(Message::new(role, content));
    }
    Ok(chat)
}

fn content_to_string(v: &serde_json::Value) -> String {
    if let Some(s) = v.as_str() {
        return s.to_string();
    }
    if let Some(arr) = v.as_array() {
        let mut out = Vec::new();
        for item in arr {
            if let Some(s) = item.get("text").and_then(|x| x.as_str()) {
                out.push(s.to_string());
            } else if let Some(s) = item.as_str() {
                out.push(s.to_string());
            }
        }
        return out.join("\n");
    }
    if v.is_null() {
        String::new()
    } else {
        v.to_string()
    }
}

fn outcome_text(outcome: &GenOutcome) -> &str {
    match outcome {
        GenOutcome::Done { text } => text,
        GenOutcome::MenuOpen { text } => text,
        GenOutcome::MenuLine { line } => line,
    }
}

fn send_models(stream: &mut TcpStream, model_id: &str) -> Result<(), String> {
    send_json_value(
        stream,
        200,
        &json!({
            "object": "list",
            "data": [{
                "id": model_id,
                "object": "model",
                "created": now_unix(),
                "owned_by": "local"
            }]
        }),
    )
}

fn send_sse_headers(stream: &mut TcpStream) -> Result<(), String> {
    let headers = "HTTP/1.1 200 OK\r\n\
Content-Type: text/event-stream; charset=utf-8\r\n\
Cache-Control: no-cache\r\n\
Connection: close\r\n\
Access-Control-Allow-Origin: *\r\n\
Access-Control-Allow-Headers: authorization, content-type\r\n\
\r\n";
    stream
        .write_all(headers.as_bytes())
        .map_err(|e| format!("failed to write SSE headers: {e}"))
}

fn write_sse_delta(
    stream: &mut TcpStream,
    model_id: &str,
    content: &str,
    finish_reason: Option<&str>,
) -> Result<(), String> {
    let delta = if finish_reason.is_some() {
        json!({})
    } else {
        json!({"content": content})
    };
    let payload = json!({
        "id": "chatcmpl-local",
        "object": "chat.completion.chunk",
        "created": now_unix(),
        "model": model_id,
        "choices": [{
            "index": 0,
            "delta": delta,
            "finish_reason": finish_reason
        }]
    });
    let line = format!("data: {}\n\n", payload);
    stream
        .write_all(line.as_bytes())
        .and_then(|_| stream.flush())
        .map_err(|e| format!("SSE write failed: {e}"))
}

fn send_json_value(
    stream: &mut TcpStream,
    status: u16,
    value: &serde_json::Value,
) -> Result<(), String> {
    let body = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    send_response(stream, status, reason_phrase(status), "application/json", &body)
}

fn send_json_error(stream: &mut TcpStream, status: u16, message: &str) -> Result<(), String> {
    send_json_value(
        stream,
        status,
        &json!({"error": {"message": message, "type": "server_error"}}),
    )
}

fn send_empty_response(stream: &mut TcpStream, status: u16, reason: &str) -> Result<(), String> {
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\n\
Content-Length: 0\r\n\
Access-Control-Allow-Origin: *\r\n\
Access-Control-Allow-Headers: authorization, content-type\r\n\
Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n\
Connection: close\r\n\
\r\n"
    );
    stream
        .write_all(head.as_bytes())
        .map_err(|e| format!("failed to write response: {e}"))
}

fn send_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
) -> Result<(), String> {
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\n\
Content-Type: {content_type}; charset=utf-8\r\n\
Content-Length: {}\r\n\
Access-Control-Allow-Origin: *\r\n\
Access-Control-Allow-Headers: authorization, content-type\r\n\
Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n\
Connection: close\r\n\
\r\n",
        body.len()
    );
    stream
        .write_all(head.as_bytes())
        .and_then(|_| stream.write_all(body))
        .and_then(|_| stream.flush())
        .map_err(|e| format!("failed to write response: {e}"))
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "OK",
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
