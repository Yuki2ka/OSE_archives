//! Ports signature_extractor.py to Rust.
//! Handles comment stripping and clean signature extraction for multi-language headers.

pub const SUPPORTED_EXTS: &[&str] = &[
    "py", "js", "ts", "jsx", "tsx",
    "html", "htm", "wgsl", "glsl", "vert", "frag",
    "java", "cpp", "c", "h", "go", "rs", "cs", "php",
];

pub fn supports_signatures(extension: &str) -> bool {
    let lower = extension.to_lowercase();
    SUPPORTED_EXTS.iter().any(|&e| e == lower)
}

fn strip_comments(content: &str, is_python: bool) -> String {
    let mut out = String::new();
    let mut in_block = false;
    let mut in_line = false;
    let chars: Vec<char> = content.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if in_block {
            if i + 1 < chars.len() && chars[i] == '*' && chars[i + 1] == '/' {
                in_block = false;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if in_line {
            if chars[i] == '\n' {
                in_line = false;
                out.push('\n');
            }
            i += 1;
            continue;
        }

        if is_python {
            if chars[i] == '#' {
                in_line = true;
                i += 1;
                continue;
            }
        } else {
            if i + 1 < chars.len() && chars[i] == '/' && chars[i + 1] == '*' {
                in_block = true;
                i += 2;
                continue;
            }
            if i + 1 < chars.len() && chars[i] == '/' && chars[i + 1] == '/' {
                in_line = true;
                i += 2;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn python_extract(content: &str) -> (String, usize) {
    let cleaned = strip_comments(content, true);
    let mut sigs = Vec::new();
    for line in cleaned.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("def ") || trimmed.starts_with("class ") {
            let mut cleaned_sig = trimmed.to_string();
            if cleaned_sig.ends_with(':') {
                cleaned_sig.pop();
            }
            let final_sig = cleaned_sig.trim().to_string();
            if !final_sig.is_empty() {
                sigs.push(final_sig);
            }
        }
    }
    let count = sigs.len();
    (sigs.join("\n"), count)
}

fn js_extract_mode_a(content: &str) -> (String, usize) {
    let cleaned = strip_comments(content, false);
    let mut sigs = Vec::new();
    let mut current_sig = String::new();
    let mut brace_count = 0isize;
    let mut paren_count = 0isize;

    for line in cleaned.lines() {
        let stripped = line.trim();
        if stripped.is_empty() {
            continue;
        }
        if current_sig.is_empty() {
            let is_start = stripped.starts_with("export ") 
                || stripped.starts_with("class ") 
                || stripped.starts_with("public ") 
                || stripped.starts_with("function ")
                || (stripped.starts_with("const ") && stripped.contains(':'));
            if is_start {
                current_sig = stripped.to_string();
            } else {
                continue;
            }
        } else {
            current_sig = format!("{} {}", current_sig, stripped);
        }

        brace_count += (stripped.matches('{').count() as isize) - (stripped.matches('}').count() as isize);
        paren_count += (stripped.matches('(').count() as isize) - (stripped.matches(')').count() as isize);

        let mut is_complete = false;
        if stripped.contains(';') && brace_count <= 0 && paren_count <= 0 {
            is_complete = true;
        } else if brace_count == 0 && paren_count == 0 {
            is_complete = true;
        }

        if is_complete || brace_count < 0 || paren_count < 0 {
            let cleaned_sig = current_sig
                .replace("export ", "")
                .replace("declare ", "")
                .trim()
                .trim_end_matches(|c| c == '&' || c == '|' || c == '=' || c == ':' || c == ';' || c == '{' || c == ' ')
                .to_string();
            if !cleaned_sig.is_empty() && !cleaned_sig.starts_with("export *") {
                sigs.push(cleaned_sig);
            }
            current_sig = String::new();
            brace_count = 0;
            paren_count = 0;
        }
    }
    let count = sigs.len();
    (sigs.join("\n"), count)
}

fn shader_extract(content: &str) -> (String, usize) {
    let cleaned = strip_comments(content, false);
    let mut sigs = Vec::new();
    for line in cleaned.lines() {
        let trimmed = line.trim();
        let is_match = trimmed.starts_with("struct ")
            || trimmed.starts_with("fn ")
            || trimmed.starts_with("void ")
            || trimmed.starts_with("uniform ")
            || trimmed.starts_with("var ");
        if is_match {
            let cleaned_sig = trimmed
                .replace("attribute", "")
                .replace("uniform", "")
                .replace("varying", "")
                .trim()
                .trim_end_matches('{')
                .trim_end_matches(';')
                .trim()
                .to_string();
            if !cleaned_sig.is_empty() {
                sigs.push(cleaned_sig);
            }
        }
    }
    let count = sigs.len();
    (sigs.join("\n"), count)
}

fn clike_extract(content: &str) -> (String, usize) {
    let cleaned = strip_comments(content, false);
    let mut sigs = Vec::new();
    for line in cleaned.lines() {
        let trimmed = line.trim();
        let is_match = trimmed.starts_with("class ")
            || trimmed.starts_with("public ")
            || trimmed.starts_with("private ")
            || trimmed.starts_with("protected ")
            || trimmed.starts_with("static ")
            || trimmed.starts_with("void ")
            || trimmed.starts_with("int ")
            || trimmed.starts_with("func ");
        if is_match {
            let cleaned_sig = trimmed
                .replace("public", "")
                .replace("private", "")
                .replace("protected", "")
                .replace("static", "")
                .replace("final", "")
                .trim()
                .trim_end_matches('{')
                .trim_end_matches(';')
                .trim()
                .to_string();
            if !cleaned_sig.is_empty() {
                sigs.push(cleaned_sig);
            }
        }
    }
    let count = sigs.len();
    (sigs.join("\n"), count)
}

fn rust_extract(content: &str) -> (String, usize) {
    let cleaned = strip_comments(content, false);
    let mut sigs = Vec::new();
    for line in cleaned.lines() {
        let trimmed = line.trim();
        let is_match = trimmed.starts_with("fn ")
            || trimmed.starts_with("pub fn ")
            || trimmed.starts_with("struct ")
            || trimmed.starts_with("pub struct ")
            || trimmed.starts_with("enum ")
            || trimmed.starts_with("pub enum ")
            || trimmed.starts_with("trait ")
            || trimmed.starts_with("pub trait ")
            || trimmed.starts_with("impl ")
            || trimmed.starts_with("pub impl ");
        if is_match {
            let cleaned_sig = trimmed.trim_end_matches('{').trim_end_matches(';').trim().to_string();
            if !cleaned_sig.is_empty() {
                sigs.push(cleaned_sig);
            }
        }
    }
    let count = sigs.len();
    (sigs.join("\n"), count)
}

pub fn extract_signatures(content: &str, extension: &str) -> (String, usize) {
    let ext = extension.to_lowercase();
    if !supports_signatures(&ext) {
        return ("".to_string(), 0);
    }
    match ext.as_str() {
        "py" => python_extract(content),
        "js" | "ts" | "jsx" | "tsx" => js_extract_mode_a(content),
        "wgsl" | "glsl" | "vert" | "frag" => shader_extract(content),
        "java" | "cpp" | "c" | "h" | "cs" | "php" | "go" => clike_extract(content),
        "rs" => rust_extract(content),
        _ => ("".to_string(), 0),
    }
}
