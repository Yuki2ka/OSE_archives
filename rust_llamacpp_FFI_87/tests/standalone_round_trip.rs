//! Standalone round-trip test — can be run without gpui dependencies.
//!
//! This module contains a self-contained version of the preview parsing
//! logic so tests can be executed with `cargo test` using only `regex`.
//!
//! Run: `cargo test --test standalone_round_trip`

use regex::Regex;
use std::sync::OnceLock;

// =============================================================================
// Minimal types (no gpui dependency)
// =============================================================================

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        }
    }
}

#[derive(Clone, Debug)]
pub struct DocBlock {
    pub rel_path: String,
    pub fence_info: Option<String>,
    pub lang: String,
    pub content: String,
    pub role: Option<Role>,
}

pub struct PreviewDoc {
    pub ascii_tree: Option<String>,
    pub blocks: Vec<DocBlock>,
}

// =============================================================================
// lang_for_ext
// =============================================================================

fn lang_for_ext(ext: &str) -> String {
    match ext.to_lowercase().as_str() {
        "rs" => "rust",
        "py" => "python",
        "js" => "javascript",
        "ts" => "typescript",
        "tsx" => "tsx",
        "jsx" => "jsx",
        "html" => "html",
        "css" => "css",
        "json" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "md" => "markdown",
        "txt" => "text",
        "sh" | "bash" => "bash",
        "c" => "c",
        "cpp" | "cc" | "cxx" => "cpp",
        "h" | "hpp" => "cpp",
        "go" => "go",
        "java" => "java",
        "kt" | "kts" => "kotlin",
        "swift" => "swift",
        "sql" => "sql",
        "xml" => "xml",
        "svg" => "xml",
        "csv" => "text",
        "log" => "text",
        _ => ext,
    }
    .to_string()
}

// =============================================================================
// doc_to_combined_text — render the doc as Text preview
// =============================================================================

fn doc_to_combined_text(doc: &PreviewDoc) -> String {
    let mut out = String::new();

    if let Some(ref tree) = doc.ascii_tree {
        out.push_str(tree);
        out.push('\n');
    }

    for block in &doc.blocks {
        out.push('\n');
        out.push_str(&block.rel_path);
        out.push('\n');

        let lang_hint = if block.lang.is_empty() {
            String::new()
        } else {
            block.lang.clone()
        };

        out.push_str(&format!("```{}\n", lang_hint));
        out.push_str(&block.content);
        if !block.content.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("```\n");
    }

    out
}

// =============================================================================
// doc_to_chat — render the doc as ChatML preview
// =============================================================================

fn doc_to_chat(doc: &PreviewDoc) -> String {
    let mut out = String::new();

    if let Some(ref tree) = doc.ascii_tree {
        out.push_str("<|im_start|>system\n");
        out.push_str("File structure:\n");
        out.push_str(tree);
        out.push_str("<|im_end|>\n");
    }

    for block in &doc.blocks {
        let role = block.role.unwrap_or(Role::User);
        out.push_str(&format!("<|im_start|>{}\n", role.as_str()));

        out.push_str(&block.rel_path);
        out.push('\n');

        let lang_hint = if block.lang.is_empty() {
            String::new()
        } else {
            block.lang.clone()
        };

        out.push_str(&format!("```{}\n", lang_hint));
        out.push_str(&block.content);
        if !block.content.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("```\n");

        out.push_str("<|im_end|>\n");
    }

    out
}

// =============================================================================
// parse_preview_text — reverse parser (the key new function)
// =============================================================================

fn fence_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^```(.*)$").unwrap())
}

/// Parse a combined-text or ChatML preview back into (rel_path, content) pairs.
///
/// Recognizes two formats:
///
/// **Format A — path-line + fenced code**:
/// ```
/// path/to/file.ext
/// ```lang
/// content
/// ```
/// ```
/// The path is the non-empty line immediately preceding the fence open.
///
/// **Format B — fenced path**:
/// ```
/// ```path/to/file.ext
/// content
/// ```
/// ```
/// The path is the info-string of the opening fence.
///
/// Key rule: ` ``` ` with no info is an **opening** fence when we're not
/// currently inside a block, and a **closing** fence when we are.
fn parse_preview_text(text: &str) -> Vec<(String, String)> {
    let mut results: Vec<(String, String)> = Vec::new();
    let mut current_path: Option<String> = None;
    let mut prev_non_empty: Option<String> = None;

    let re = fence_re();

    for line in text.lines() {
        let line = line.trim_end();

        // Skip ChatML markers
        if line.starts_with("<|im_start|>") || line == "<|im_end|>" {
            continue;
        }

        // Skip ascii tree lines (box-drawing chars)
        if line.contains('├') || line.contains('└') || line.contains('│') {
            continue;
        }

        if let Some(caps) = re.captures(line) {
            let info = caps.get(1).map(|m| m.as_str().trim()).unwrap_or("");

            if info.is_empty() {
                // Empty fence: ``` with no info-string.
                // Opening fence if we're not inside a block; closing if we are.
                if current_path.is_some() {
                    // Closing fence — end current block
                    current_path = None;
                } else {
                    // Opening fence (Format A) — previous non-empty line is the
                    // block name (could be a path like "a/b.txt" or free-form
                    // like "Untitled 1").
                    if let Some(ref path_candidate) = prev_non_empty {
                        current_path = Some(path_candidate.clone());
                    }
                }
                continue;
            }

            // Non-empty info: could be a path (Format B) or a lang hint.
            if looks_like_path(info) {
                // Format B: info-string IS the path
                current_path = Some(info.to_string());
                continue;
            }

            // Format A with lang hint (e.g. ```rust): this fence ends the
            // previous block (if any) and opens a new one whose name is the
            // previous non-empty line.
            if current_path.is_some() {
                current_path = None;
            }
            if let Some(ref path_candidate) = prev_non_empty {
                current_path = Some(path_candidate.clone());
            }
            continue;
        }

        // Regular content line: if inside a block, collect it
        if let Some(ref path) = current_path {
            if let Some(existing) = results.iter_mut().find(|(p, _)| p == path) {
                existing.1.push_str(line);
                existing.1.push('\n');
            } else {
                results.push((path.clone(), format!("{}\n", line)));
            }
        }

        // Track previous non-empty line for Format A detection
        if !line.trim().is_empty() {
            prev_non_empty = Some(line.to_string());
        }
    }

    // Trim trailing newlines from each content block
    for (_, content) in &mut results {
        while content.ends_with('\n') {
            content.pop();
        }
    }

    results
}

/// Whether a string looks like a file path (contains / \ or .ext).
fn looks_like_path(s: &str) -> bool {
    s.contains('/') || s.contains('\\') || s.contains('.')
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn make_doc(blocks: Vec<DocBlock>, ascii_tree: Option<String>) -> PreviewDoc {
        PreviewDoc {
            ascii_tree,
            blocks,
        }
    }

    fn make_block(rel_path: &str, content: &str, role: Option<Role>) -> DocBlock {
        let ext = rel_path.rsplit('.').next().unwrap_or("");
        DocBlock {
            rel_path: rel_path.to_string(),
            fence_info: None,
            lang: lang_for_ext(ext),
            content: content.to_string(),
            role,
        }
    }

    // =========================================================================
    // Test 1: The user's exact bug report scenario
    // =========================================================================

    #[test]
    fn test_user_paste_exact_scenario() {
        // This is EXACTLY what the user pastes into the preview
        let pasted = "\
Untitled 1\n\
\n\
```\n\
123\n\
```\n\
\n\
1\\a.tool.txt\n\
\n\
```\n\
aa\n\
```\n\
\n\
1\\b.sys.txt\n\
\n\
```\n\
bb\n\
```\n\
\n\
2\\c.user.txt\n\
\n\
```\n\
cc\n\
```";

        let parsed = parse_preview_text(pasted);

        // Should create 4 blocks
        assert_eq!(parsed.len(), 4, "Expected 4 blocks from paste, got {}", parsed.len());

        // Build a doc from parsed
        let blocks: Vec<DocBlock> = parsed
            .iter()
            .map(|(path, content)| DocBlock {
                rel_path: path.clone(),
                fence_info: None,
                lang: lang_for_ext(path.rsplit('.').next().unwrap_or("")),
                content: content.clone(),
                role: None,
            })
            .collect();

        let doc = make_doc(blocks, None);

        // Round-trip: doc → combined text → parse
        let rendered = doc_to_combined_text(&doc);
        println!("=== RENDERED ===\n{}\n=== END ===", rendered);

        let reparsed = parse_preview_text(&rendered);
        assert_eq!(reparsed.len(), 4, "Round-trip should preserve 4 blocks, got {}", reparsed.len());

        // Verify content matches exactly
        for (path, content) in &reparsed {
            match path.as_str() {
                "Untitled 1" => assert_eq!(content.trim(), "123"),
                "1\\a.tool.txt" => assert_eq!(content.trim(), "aa"),
                "1\\b.sys.txt" => assert_eq!(content.trim(), "bb"),
                "2\\c.user.txt" => assert_eq!(content.trim(), "cc"),
                other => panic!("Unexpected path after round-trip: {}", other),
            }
        }
    }

    #[test]
    fn test_round_trip_combined_text() {
        let doc = make_doc(
            vec![
                make_block("a.txt", "hello", None),
                make_block("b.txt", "world", None),
            ],
            None,
        );

        let rendered = doc_to_combined_text(&doc);
        let parsed = parse_preview_text(&rendered);

        assert_eq!(parsed.len(), 2);

        let mut sorted: Vec<_> = parsed.iter().collect();
        sorted.sort_by(|a, b| a.0.cmp(&b.0));

        assert_eq!(sorted[0].0, "a.txt");
        assert_eq!(sorted[0].1.trim(), "hello");
        assert_eq!(sorted[1].0, "b.txt");
        assert_eq!(sorted[1].1.trim(), "world");
    }

    #[test]
    fn test_round_trip_with_tree() {
        let doc = make_doc(
            vec![
                make_block("dir/a.txt", "content A", None),
                make_block("dir/b.txt", "content B", None),
            ],
            Some("├── a.txt\n└── b.txt\n".to_string()),
        );

        let rendered = doc_to_combined_text(&doc);
        let parsed = parse_preview_text(&rendered);

        assert_eq!(parsed.len(), 2, "Ascii tree should not be parsed as blocks");

        let paths: Vec<&str> = parsed.iter().map(|(p, _)| p.as_str()).collect();
        assert!(paths.contains(&"dir/a.txt"));
        assert!(paths.contains(&"dir/b.txt"));
    }

    #[test]
    fn test_round_trip_chatml() {
        let doc = make_doc(
            vec![
                make_block("user.txt", "user content", Some(Role::User)),
                make_block("system.txt", "system content", Some(Role::System)),
            ],
            None,
        );

        let rendered = doc_to_chat(&doc);
        println!("ChatML:\n{}", rendered);

        let parsed = parse_preview_text(&rendered);
        assert_eq!(parsed.len(), 2, "ChatML should parse back to 2 blocks");

        let mut sorted: Vec<_> = parsed.iter().collect();
        sorted.sort_by(|a, b| a.0.cmp(&b.0));

        assert_eq!(sorted[0].0, "system.txt");
        assert_eq!(sorted[0].1.trim(), "system content");
        assert_eq!(sorted[1].0, "user.txt");
        assert_eq!(sorted[1].1.trim(), "user content");
    }

    #[test]
    fn test_cross_mode_consistency() {
        let doc = make_doc(
            vec![
                make_block("a.txt", "content-a", None),
                make_block("b.txt", "content-b", None),
                make_block("c.py", "print('hello')", None),
            ],
            None,
        );

        let text_render = doc_to_combined_text(&doc);
        let chatml_render = doc_to_chat(&doc);

        let text_parsed = parse_preview_text(&text_render);
        let chatml_parsed = parse_preview_text(&chatml_render);

        assert_eq!(text_parsed.len(), 3, "Text mode: 3 blocks");
        assert_eq!(chatml_parsed.len(), 3, "ChatML mode: 3 blocks");

        // Content must match across modes
        let find_content = |parsed: &[(String, String)], path: &str| -> String {
            parsed.iter().find(|(p, _)| p == path).unwrap().1.clone()
        };

        assert_eq!(find_content(&text_parsed, "a.txt").trim(), "content-a");
        assert_eq!(find_content(&chatml_parsed, "a.txt").trim(), "content-a");
        assert_eq!(find_content(&text_parsed, "c.py").trim(), "print('hello')");
        assert_eq!(find_content(&chatml_parsed, "c.py").trim(), "print('hello')");

        // Stat mode: verify bytes/chars
        assert!(chatml_render.len() > 0);
        assert!(chatml_render.contains("content-a"));
        assert!(chatml_render.contains("content-b"));
        assert!(chatml_render.contains("print('hello')"));
    }

    #[test]
    fn test_multiline_content_round_trip() {
        let doc = make_doc(
            vec![make_block(
                "code.rs",
                "fn main() {\n    println!(\"hi\");\n}\n",
                None,
            )],
            None,
        );

        let rendered = doc_to_combined_text(&doc);
        let parsed = parse_preview_text(&rendered);

        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].0, "code.rs");
        assert_eq!(parsed[0].1.trim(), "fn main() {\n    println!(\"hi\");\n}");
    }

    #[test]
    fn test_empty_doc() {
        let doc = make_doc(vec![], None);
        let rendered = doc_to_combined_text(&doc);
        let parsed = parse_preview_text(&rendered);
        assert!(parsed.is_empty());
    }

    #[test]
    fn test_no_blocks_text() {
        let parsed = parse_preview_text("just some text\nno fences here\nno paths either");
        assert!(parsed.is_empty());
    }

    #[test]
    fn test_nested_paths() {
        let doc = make_doc(
            vec![
                make_block("a/b/c/d.txt", "deep", None),
                make_block("a/b/e.txt", "shallow", None),
                make_block("f.txt", "top", None),
            ],
            None,
        );

        let rendered = doc_to_combined_text(&doc);
        let parsed = parse_preview_text(&rendered);

        assert_eq!(parsed.len(), 3);
        let paths: Vec<&str> = parsed.iter().map(|(p, _)| p.as_str()).collect();
        assert!(paths.contains(&"a/b/c/d.txt"));
        assert!(paths.contains(&"a/b/e.txt"));
        assert!(paths.contains(&"f.txt"));
    }

    #[test]
    fn test_lang_for_ext() {
        assert_eq!(lang_for_ext("rs"), "rust");
        assert_eq!(lang_for_ext("py"), "python");
        assert_eq!(lang_for_ext("txt"), "text");
        assert_eq!(lang_for_ext("js"), "javascript");
        assert_eq!(lang_for_ext(""), "");
        assert_eq!(lang_for_ext("unknown"), "unknown");
    }
}
