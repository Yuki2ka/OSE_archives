//! Ports file_blocks.py to Rust.
//! Handles fence calculations, chunk building, span tracing, and boundary snapping.

use crate::chatml_parser::{Block, Message};

pub const EXT_LANG: &[(&str, &str)] = &[
    ("py", "py"), ("pyw", "py"),
    ("js", "js"), ("mjs", "js"), ("cjs", "js"), ("jsx", "jsx"),
    ("ts", "ts"), ("tsx", "tsx"),
    ("json", "json"), ("yaml", "yaml"), ("yml", "yaml"), ("toml", "toml"),
    ("html", "html"), ("htm", "html"), ("css", "css"), ("scss", "scss"),
    ("md", "md"), ("markdown", "md"), ("rst", "rst"),
    ("sh", "sh"), ("bash", "sh"), ("zsh", "sh"), ("ps1", "powershell"), ("bat", "bat"),
    ("c", "c"), ("h", "c"), ("cpp", "cpp"), ("hpp", "cpp"), ("cc", "cpp"),
    ("cs", "csharp"), ("java", "java"), ("kt", "kotlin"), ("go", "go"), ("rs", "rust"),
    ("rb", "ruby"), ("php", "php"), ("swift", "swift"), ("lua", "lua"), ("r", "r"),
    ("sql", "sql"), ("xml", "xml"), ("ini", "ini"), ("cfg", "ini"), ("conf", "ini"),
    ("dockerfile", "dockerfile"), ("makefile", "makefile"),
    ("wgsl", "wgsl"), ("glsl", "glsl"), ("vert", "glsl"), ("frag", "glsl"),
    ("txt", ""), ("text", ""), ("log", ""), ("csv", "csv"), ("tsv", ""),
];

pub fn ext_for(path: &str) -> String {
    let filename = path.split(&['/', '\\']).last().unwrap_or(path).to_lowercase();
    if !filename.contains('.') {
        return filename;
    }
    filename.split('.').last().unwrap_or("").to_string()
}

pub fn lang_for_ext(ext: &str) -> String {
    let lower = ext.to_lowercase();
    for &(e, lang) in EXT_LANG {
        if e == lower {
            return lang.to_string();
        }
    }
    "".to_string()
}

pub fn is_binary_content(bytes: &[u8]) -> bool {
    let probe_limit = std::cmp::min(bytes.len(), 8192);
    bytes[..probe_limit].iter().any(|&b| b == 0)
}

pub fn fence_for(body: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for ch in body.chars() {
        if ch == '`' {
            run += 1;
            if run > longest {
                longest = run;
            }
        } else {
            run = 0;
        }
    }
    "`".repeat(std::cmp::max(3, longest + 1))
}

pub fn build_chunk(display_path: &str, body: &str, lang: &str) -> String {
    let fence = fence_for(body);
    format!("{}\n{}{}\n{}\n{}", display_path, fence, lang, body, fence)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkSpan {
    pub start: usize,
    pub end: usize,
}

pub fn chunk_span(text: &str, block: &Block) -> ChunkSpan {
    let open_start = block.open_start;
    let mut start = open_start;
    if open_start > 0 {
        // Find the line directly above the opening fence
        let text_bytes = text.as_bytes();
        let mut idx = open_start - 1;
        while idx > 0 && text_bytes[idx] == b'\n' {
            idx -= 1;
        }
        let mut line_start = idx;
        while line_start > 0 && text_bytes[line_start - 1] != b'\n' {
            line_start -= 1;
        }
        let prev_line = &text[line_start..=idx];
        let trimmed = prev_line.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('`') && !trimmed.starts_with('~') {
            start = line_start;
        }
    }
    let end = if block.closed {
        block.close_end.unwrap_or(block.body_end)
    } else {
        block.body_end
    };
    ChunkSpan { start, end }
}

pub fn insertion_for(text: &str, mut position: usize, chunk: &str) -> (usize, String, bool) {
    let len = text.len();
    position = std::cmp::min(position, len);
    
    // Snap to the start of the current line
    if position > 0 {
        let bytes = text.as_bytes();
        let mut idx = position;
        while idx > 0 && bytes[idx - 1] != b'\n' {
            idx -= 1;
        }
        position = idx;
    }
    
    let padded = position >= 2 
        && text.as_bytes().get(position - 1) == Some(&b'\n') 
        && text.as_bytes().get(position - 2) != Some(&b'\n');
        
    let prefix = if padded { "\n" } else { "" };
    let inserted = format!("{}{}\n", prefix, chunk);
    (position, inserted, padded)
}

pub fn snap_outside_blocks(
    mut position: usize,
    message: &Message,
    blocks: &[Block],
    text: &str,
) -> usize {
    let body_start = message.body_start;
    let body_end = message.body_end;
    position = std::cmp::max(body_start, std::cmp::min(position, body_end));
    
    for block in blocks {
        if block.message_id != message.id {
            continue;
        }
        let span = chunk_span(text, block);
        if span.start < position && position < span.end {
            return span.end;
        }
    }
    position
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaRef {
    pub kind: String,
    pub source: String,
}

pub fn find_media_references(text: &str) -> Vec<MediaRef> {
    let image_exts = ["png", "jpg", "jpeg", "gif", "webp", "svg", "apng", "avif"];
    let audio_exts = ["mp3", "wav", "ogg", "aac", "m4a", "opus", "flac"];
    let video_exts = ["mp4", "webm", "ogv", "mov", "mkv"];
    
    let mut results = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < text.len() {
        if bytes[i] == b'[' || (i + 1 < text.len() && bytes[i] == b'!' && bytes[i + 1] == b'[') {
            let start = if bytes[i] == b'!' { i + 1 } else { i };
            if let Some(close_bracket) = text[start..].find(']') {
                let close_bracket_idx = start + close_bracket;
                if text.as_bytes().get(close_bracket_idx + 1) == Some(&b'(') {
                    if let Some(close_paren) = text[close_bracket_idx + 2..].find(')') {
                        let url = text[close_bracket_idx + 2 .. close_bracket_idx + 2 + close_paren].trim();
                        let path = url.split(&['?', '#']).next().unwrap_or(url);
                        let ext = path.split('.').last().unwrap_or("").to_lowercase();
                        if image_exts.contains(&ext.as_str()) {
                            results.push(MediaRef { kind: "image".to_string(), source: url.to_string() });
                        } else if audio_exts.contains(&ext.as_str()) {
                            results.push(MediaRef { kind: "audio".to_string(), source: url.to_string() });
                        } else if video_exts.contains(&ext.as_str()) {
                            results.push(MediaRef { kind: "video".to_string(), source: url.to_string() });
                        }
                    }
                }
            }
        }
        i += 1;
    }
    
    for line in text.lines() {
        let trimmed = line.trim();
        let path = trimmed.split(&['?', '#']).next().unwrap_or(trimmed);
        let ext = path.split('.').last().unwrap_or("").to_lowercase();
        let mut found = false;
        let mut kind = "";
        if image_exts.contains(&ext.as_str()) {
            found = true;
            kind = "image";
        } else if audio_exts.contains(&ext.as_str()) {
            found = true;
            kind = "audio";
        } else if video_exts.contains(&ext.as_str()) {
            found = true;
            kind = "video";
        }
        if found {
            if !results.iter().any(|r| r.source == trimmed) {
                results.push(MediaRef { kind: kind.to_string(), source: trimmed.to_string() });
            }
        }
    }
    
    results
}
