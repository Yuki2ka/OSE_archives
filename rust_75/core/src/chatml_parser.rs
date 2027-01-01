//! Rust port of js/src/chatml-parser.js - reference ChatML parser
//! Produces same semantic shape as JS for benchmark validation.

use std::collections::HashMap;

const START_BYTES: &[u8] = &[60, 124, b'i', b'm', b'_', b's', b't', b'a', b'r', b't', 124, 62];
const END_BYTES: &[u8] = &[60, 124, b'i', b'm', b'_', b'e', b'n', b'd', 124, 62];

pub const START: &str = unsafe { std::str::from_utf8_unchecked(START_BYTES) };
pub const END: &str = unsafe { std::str::from_utf8_unchecked(END_BYTES) };

#[derive(Clone, Debug)]
pub struct LineInfo {
    pub start: usize,
    pub end: usize,
    pub next: usize,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct Message {
    pub id: String,
    pub role: String,
    pub ordinal: usize,
    pub open_start: usize,
    pub open_end: usize,
    pub body_start: usize,
    pub body_end: usize,
    pub close_start: Option<usize>,
    pub close_end: Option<usize>,
    pub closed: bool,
}

#[derive(Clone, Debug)]
pub struct Block {
    pub id: String,
    pub message_id: String,
    pub message_role: String,
    pub title: String,
    /// The non-empty line directly above the opening fence, which the explorer
    /// uses as the block's file path.  Mirrors `name`/`unnamed` in the JS and
    /// Python parsers; `title` is only the fence info string (`py`, `rust`).
    pub name: String,
    pub unnamed: bool,
    pub open_start: usize,
    pub open_end: usize,
    pub body_start: usize,
    pub body_end: usize,
    pub close_start: Option<usize>,
    pub close_end: Option<usize>,
    pub closed: bool,
    pub mark: char,
    pub length: usize,
    pub index: usize,
}

#[derive(Clone, Debug)]
pub struct Tree {
    pub messages: Vec<Message>,
    pub blocks: Vec<Block>,
    pub diagnostics: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct SemanticMessage {
    pub role: String,
    pub closed: bool,
    pub body_start: usize,
    pub body_end: usize,
}

#[derive(Clone, Debug)]
pub struct SemanticBlock {
    pub message_role: String,
    pub title: String,
    pub closed: bool,
    pub body_start: usize,
    pub body_end: usize,
}

#[derive(Clone, Debug)]
pub struct SemanticShape {
    pub messages: Vec<SemanticMessage>,
    pub blocks: Vec<SemanticBlock>,
    pub diagnostics: Vec<String>,
}

pub fn lines_of(text: &str) -> Vec<LineInfo> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let bytes = text.as_bytes();
    let n = text.len();
    while start <= n {
        let nl = bytes[start..].iter().position(|&b| b == b'\n').map(|p| start + p);
        let end = nl.unwrap_or(n);
        let next = nl.map(|p| p + 1).unwrap_or(n);
        out.push(LineInfo {
            start,
            end,
            next,
            text: text[start..end].to_string(),
        });
        if nl.is_none() {
            break;
        }
        start = nl.unwrap() + 1;
    }
    out
}

/// The block's display name: the non-empty, non-fence line directly above the
/// opening fence, if it lies inside the same message body.  Matches
/// `previousBlockName` in js_70 and `previous_block_name` in py_70.
fn previous_block_name(lines: &[LineInfo], line_index: usize, body_start: usize) -> (String, bool) {
    const UNNAMED: &str = "Unnamed block";
    if line_index == 0 {
        return (UNNAMED.to_string(), true);
    }
    let prev = &lines[line_index - 1];
    if prev.start < body_start {
        return (UNNAMED.to_string(), true);
    }
    let candidate = prev.text.trim();
    if candidate.is_empty() || is_bare_fence(candidate) {
        return (UNNAMED.to_string(), true);
    }
    (candidate.to_string(), false)
}

/// A fence line carrying no info string, e.g. ``` or ~~~~ but not ```py.
fn is_bare_fence(line: &str) -> bool {
    let trimmed = line.trim_start();
    let mark = match trimmed.chars().next() {
        Some(ch @ ('`' | '~')) => ch,
        _ => return false,
    };
    let run = trimmed.chars().take_while(|ch| *ch == mark).count();
    run >= 3 && trimmed[run..].trim().is_empty()
}

pub fn parse(text: &str, previous: Option<&Tree>) -> Tree {
    let mut result = Tree {
        messages: Vec::new(),
        blocks: Vec::new(),
        diagnostics: Vec::new(),
    };
    let mut old: HashMap<String, String> = HashMap::new();
    if let Some(prev) = previous {
        for m in &prev.messages {
            old.insert(format!("{}|{}", m.role, m.ordinal), m.id.clone());
        }
    }
    let lines = lines_of(text);
    let mut roles: HashMap<String, usize> = HashMap::new();
    let mut active: Option<Message> = None;

    for line in &lines {
        // start RE: ^<\|im_start\|>(.*)$
        if line.text.starts_with(START) {
            if let Some(mut act) = active.take() {
                act.body_end = line.start;
                let role = act.role.clone();
                result.messages.push(act);
                result.diagnostics.push(format!("unclosed {}", role));
            }
            let role_raw = &line.text[START.len()..];
            let role = {
                let t = role_raw.trim();
                if t.is_empty() { "unnamed".to_string() } else { t.to_string() }
            };
            let ordinal = *roles.get(&role).unwrap_or(&0);
            roles.insert(role.clone(), ordinal + 1);
            let key = format!("{}|{}", role, ordinal);
            let id = old.get(&key).cloned().unwrap_or_else(|| format!("m:{}:{}", role, ordinal));
            active = Some(Message {
                id,
                role,
                ordinal,
                open_start: line.start,
                open_end: line.next,
                body_start: line.next,
                body_end: text.len(),
                close_start: None,
                close_end: None,
                closed: false,
            });
            continue;
        }
        // end RE: ^<\|im_end\|>\s*$
        if line.text.trim_start().starts_with(END) {
            // check if rest only whitespace after marker
            let after = &line.text[line.text.find(END).unwrap() + END.len()..];
            if after.trim().is_empty() {
                if active.is_none() {
                    result.diagnostics.push(format!("stray message end at {}", line.start));
                    continue;
                }
                let mut act = active.take().unwrap();
                act.body_end = line.start;
                act.close_start = Some(line.start);
                act.close_end = Some(line.next);
                act.closed = true;
                result.messages.push(act);
                continue;
            }
        }
    }
    if let Some(act) = active {
        let role = act.role.clone();
        result.messages.push(act);
        result.diagnostics.push(format!("unclosed {}", role));
    }

    // fenced blocks inside messages
    for msg in &result.messages {
        let mut fence: Option<Block> = None;
        let mut index = 0usize;
        for (line_index, line) in lines.iter().enumerate() {
            if line.start < msg.body_start || line.start >= msg.body_end {
                continue;
            }
            let trimmed = line.text.trim_start();
            // fence regex: ^\s*(`{3,}|~{3,})(.*)$
            if !(trimmed.starts_with("```") || trimmed.starts_with("~~~")) {
                continue;
            }
            // Determine mark char and length
            let mark_char = trimmed.chars().next().unwrap();
            let mut len = 0usize;
            for ch in trimmed.chars() {
                if ch == mark_char { len += 1; } else { break; }
            }
            if len < 3 { continue; }
            let title_raw = trimmed[len..].trim();
            let title = if title_raw.is_empty() {
                "plain text".to_string()
            } else {
                title_raw.to_string()
            };

            if fence.is_none() {
                let (name, unnamed) = previous_block_name(&lines, line_index, msg.body_start);
                fence = Some(Block {
                    id: String::new(),
                    message_id: msg.id.clone(),
                    message_role: msg.role.clone(),
                    title,
                    name,
                    unnamed,
                    open_start: line.start,
                    open_end: line.next,
                    body_start: line.next,
                    body_end: 0,
                    close_start: None,
                    close_end: None,
                    closed: false,
                    mark: mark_char,
                    length: len,
                    index,
                });
                index += 1;
                continue;
            }
            // closing
            let f = fence.as_ref().unwrap();
            if mark_char == f.mark && len >= f.length {
                let mut body_end = line.start;
                if body_end > f.body_start && text.as_bytes().get(body_end - 1) == Some(&b'\n') {
                    body_end -= 1;
                }
                let mut b = fence.take().unwrap();
                b.body_end = body_end;
                b.close_start = Some(line.start);
                b.close_end = Some(line.next);
                b.closed = true;
                b.id = format!("{}:b:{}", msg.id, b.index);
                result.blocks.push(b);
            }
        }
        if let Some(mut f) = fence {
            f.body_end = msg.body_end;
            f.id = format!("{}:b:{}", msg.id, f.index);
            result.blocks.push(f);
            result.diagnostics.push(format!("unclosed code fence in {}", msg.role));
        }
    }

    result
}

pub fn semantic_shape(tree: &Tree) -> SemanticShape {
    SemanticShape {
        messages: tree.messages.iter().map(|m| SemanticMessage {
                role: m.role.clone(),
                closed: m.closed,
                body_start: m.body_start,
                body_end: m.body_end,
        }).collect(),
        blocks: tree.blocks.iter().map(|b| SemanticBlock {
                message_role: b.message_role.clone(),
                title: b.title.clone(),
                closed: b.closed,
                body_start: b.body_start,
                body_end: b.body_end,
        }).collect(),
        diagnostics: tree.diagnostics.clone(),
    }
}

pub fn same_shape(a: &SemanticShape, b: &SemanticShape) -> bool {
    if a.messages.len() != b.messages.len()
        || a.blocks.len() != b.blocks.len()
        || a.diagnostics != b.diagnostics
    {
        return false;
    }
    for (ma, mb) in a.messages.iter().zip(&b.messages) {
        if ma.role != mb.role
            || ma.closed != mb.closed
            || ma.body_start != mb.body_start
            || ma.body_end != mb.body_end
        {
            return false;
        }
    }
    for (ba, bb) in a.blocks.iter().zip(&b.blocks) {
        if ba.message_role != bb.message_role
            || ba.title != bb.title
            || ba.closed != bb.closed
            || ba.body_start != bb.body_start
            || ba.body_end != bb.body_end
        {
            return false;
        }
    }
    true
}

pub fn first_difference(actual: &str, expected: &str) -> Option<(usize, String, String)> {
    let a_bytes = actual.as_bytes();
    let e_bytes = expected.as_bytes();
    let n = std::cmp::min(actual.len(), expected.len());
    let mut pos = 0usize;
    while pos < n && a_bytes[pos] == e_bytes[pos] {
        pos += 1;
    }
    if pos == actual.len() && pos == expected.len() {
        return None;
    }
    let exp_snip = expected[pos..std::cmp::min(expected.len(), pos + 80)].to_string();
    let act_snip = actual[pos..std::cmp::min(actual.len(), pos + 80)].to_string();
    Some((pos, exp_snip, act_snip))
}
