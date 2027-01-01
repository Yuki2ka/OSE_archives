use crate::piece_table::PositionShiftIndex;
use std::collections::HashMap;
use std::collections::HashSet;

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockPositionKey {
    OpenStart,
    OpenEnd,
    BodyStart,
    BodyEnd,
    CloseStart,
    CloseEnd,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FencedBlock {
    pub id: String,
    pub open_start: usize,
    pub open_end: usize,
    pub body_start: usize,
    pub body_end: usize,
    pub close_start: usize,
    pub close_end: usize,
    pub fence_length: usize,
    pub name: String,
    /// The Markdown fence info string (for example `js` from an opening fence).
    pub language: String,
    pub name_start: Option<usize>,
    pub name_end: Option<usize>,
    pub unnamed: bool,
    pub mapping_valid: bool,
    pub _index: usize,
}

impl FencedBlock {
    #[allow(dead_code)]
    pub fn get_raw_pos(&self, key: BlockPositionKey) -> usize {
        match key {
            BlockPositionKey::OpenStart => self.open_start,
            BlockPositionKey::OpenEnd => self.open_end,
            BlockPositionKey::BodyStart => self.body_start,
            BlockPositionKey::BodyEnd => self.body_end,
            BlockPositionKey::CloseStart => self.close_start,
            BlockPositionKey::CloseEnd => self.close_end,
        }
    }
}

pub fn block_position(
    block: &FencedBlock,
    key: BlockPositionKey,
    shifts: &PositionShiftIndex,
) -> usize {
    let raw = block.get_raw_pos(key);
    let shift = shifts.at(block._index);
    if shift < 0 {
        raw.saturating_sub(shift.unsigned_abs())
    } else {
        raw + shift as usize
    }
}

#[derive(Debug)]
struct LineInfo {
    start: usize,
    end: usize,
    next: usize,
    text: String,
}

fn parse_open_fence(s: &str) -> Option<(usize, String)> {
    let mut chars = s.chars();
    let mut space_count = 0;
    while let Some(c) = chars.clone().next() {
        if c == ' ' && space_count < 3 {
            space_count += 1;
            chars.next();
        } else {
            break;
        }
    }
    let mut backtick_count = 0;
    while let Some(c) = chars.clone().next() {
        if c == '\u{60}' {
            backtick_count += 1;
            chars.next();
        } else {
            break;
        }
    }
    if backtick_count < 3 {
        return None;
    }
    // After the backtick run, an optional info string is allowed (CommonMark).
    // It must not itself contain a backtick, but may contain spaces, letters, or any other char.
    let info_string = chars.as_str().trim().to_string();
    for c in chars {
        if c == '\u{60}' {
            return None;
        }
    }
    Some((backtick_count, info_string))
}

fn is_close_fence(s: &str, min_backticks: usize) -> bool {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return false;
    }
    let mut count = 0;
    for c in trimmed.chars() {
        if c == '`' {
            count += 1;
        } else {
            return false;
        }
    }
    count >= min_backticks
}

pub fn scan_structure(text: &str) -> Vec<FencedBlock> {
    let mut lines = Vec::new();
    let mut start = 0;
    let bytes = text.as_bytes();
    let text_len = text.len();

    while start <= text_len {
        let newline = match bytes[start..].iter().position(|&b| b == b'\n') {
            Some(pos) => Some(start + pos),
            None => None,
        };
        let physical_end = newline.unwrap_or(text_len);
        let mut content_end = physical_end;
        if content_end > start && bytes.get(content_end - 1) == Some(&b'\r') {
            content_end -= 1;
        }
        lines.push(LineInfo {
            start,
            end: content_end,
            next: match newline {
                Some(pos) => pos + 1,
                None => text_len,
            },
            text: text[start..content_end].to_string(),
        });
        match newline {
            Some(pos) => start = pos + 1,
            None => break,
        }
    }

    let mut found = Vec::new();
    let mut opening: Option<FencedBlock> = None;

    for index in 0..lines.len() {
        let line = &lines[index];

        if opening.is_none() {
            let (fence_len, language) = match parse_open_fence(&line.text) {
                Some(parsed) => parsed,
                None => continue,
            };

            let previous = if index > 0 {
                Some(&lines[index - 1])
            } else {
                None
            };
            let previous_text = previous.map(|p| p.text.trim()).unwrap_or("");
            let has_name = !previous_text.is_empty() && !is_close_fence(previous_text, 3);
            let leading = if has_name {
                previous.unwrap().text.len() - previous.unwrap().text.trim_start().len()
            } else {
                0
            };

            opening = Some(FencedBlock {
                id: String::new(),
                open_start: line.start,
                open_end: line.end,
                body_start: line.next,
                body_end: 0,
                close_start: 0,
                close_end: 0,
                fence_length: fence_len,
                name: if has_name {
                    previous_text.to_string()
                } else {
                    "Unnamed block".to_string()
                },
                language,
                name_start: if has_name {
                    Some(previous.unwrap().start + leading)
                } else {
                    None
                },
                name_end: if has_name {
                    Some(previous.unwrap().start + leading + previous_text.len())
                } else {
                    None
                },
                unnamed: !has_name,
                mapping_valid: true,
                _index: 0,
            });
            continue;
        }

        let open_block = opening.as_ref().unwrap();
        if !is_close_fence(&line.text, open_block.fence_length) {
            continue;
        }

        let mut body_end = line.start;
        if body_end > open_block.body_start && bytes.get(body_end - 1) == Some(&b'\n') {
            body_end -= 1;
        }
        if body_end > open_block.body_start && bytes.get(body_end - 1) == Some(&b'\r') {
            body_end -= 1;
        }

        let mut completed = opening.take().unwrap();
        completed.body_end = body_end;
        completed.close_start = line.start;
        completed.close_end = line.next;
        found.push(completed);
    }

    found
}

#[allow(dead_code)]
pub fn assign_stable_ids(
    old_blocks: &[FencedBlock],
    next_blocks: Vec<FencedBlock>,
    next_block_id: &mut usize,
    position_shifts: &PositionShiftIndex,
) -> Vec<FencedBlock> {
    let mut used = HashSet::new();
    let mut result = Vec::with_capacity(next_blocks.len());

    let mut name_lookup: HashMap<&str, Vec<usize>> = HashMap::new();
    for (old_idx, old) in old_blocks.iter().enumerate() {
        name_lookup.entry(old.name.as_str()).or_default().push(old_idx);
    }

    for (index, mut next) in next_blocks.into_iter().enumerate() {
        let mut candidate_idx: Option<usize> = None;
        let mut min_distance = usize::MAX;

        if let Some(candidates) = name_lookup.get(next.name.as_str()) {
            for &old_idx in candidates {
                if used.contains(&old_blocks[old_idx].id) {
                    continue;
                }
                let old = &old_blocks[old_idx];
                let old_pos = block_position(old, BlockPositionKey::OpenStart, position_shifts);
                let distance = if old_pos > next.open_start {
                    old_pos - next.open_start
                } else {
                    next.open_start - old_pos
                };
                if distance < min_distance {
                    min_distance = distance;
                    candidate_idx = Some(old_idx);
                }
            }
        }

        if candidate_idx.is_none() {
            if let Some(old) = old_blocks.get(index) {
                if !used.contains(&old.id) {
                    candidate_idx = Some(index);
                }
            }
        }

        if candidate_idx.is_none() {
            for (old_idx, old) in old_blocks.iter().enumerate() {
                if !used.contains(&old.id) {
                    candidate_idx = Some(old_idx);
                    break;
                }
            }
        }

        let id = match candidate_idx {
            Some(idx) => old_blocks[idx].id.clone(),
            None => {
                let new_id = format!("block-{}", *next_block_id);
                *next_block_id += 1;
                new_id
            }
        };

        used.insert(id.clone());
        next.id = id;
        next.mapping_valid = true;
        next._index = index;
        result.push(next);
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_scanner_sample() {
        let sample = [
            "# SingleText demo",
            "",
            "Overview",
            "```",
            "Type here. Each edit is patched into the shared document without reparsing.",
            "```",
            "",
            "Performance notes",
            "```",
            "The source and block editors are projections over one piece-table buffer.",
            "Paste a large payload to test the transaction path.",
            "```",
            "",
            "```",
            "This block is unnamed because a blank line sits before its opening fence.",
            "```",
            "",
        ]
        .join("\n");

        let blocks = scan_structure(&sample);
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0].name, "Overview");
        assert_eq!(blocks[0].unnamed, false);
        assert_eq!(
            &sample[blocks[0].body_start..blocks[0].body_end],
            "Type here. Each edit is patched into the shared document without reparsing."
        );

        assert_eq!(blocks[1].name, "Performance notes");
        assert_eq!(blocks[1].unnamed, false);

        assert_eq!(blocks[2].name, "Unnamed block");
        assert_eq!(blocks[2].unnamed, true);
    }

    #[test]
    fn test_opens_fence_with_info_string() {
        // Info strings after the opening backticks must not break parsing.
        let text = "Title\n\u{60}\u{60}\u{60}rust\nfn main() {}\n\u{60}\u{60}\u{60}\n";
        let blocks = scan_structure(text);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].name, "Title");
        assert_eq!(blocks[0].fence_length, 3);
        assert_eq!(blocks[0].language, "rust");
        assert_eq!(
            &text[blocks[0].body_start..blocks[0].body_end],
            "fn main() {}"
        );
    }

    #[test]
    fn test_rejects_info_string_with_backtick() {
        // An info string containing a backtick is not a valid opener.
        let text = "Title\n\u{60}\u{60}\u{60} \u{60}bad\nbody\n\u{60}\u{60}\u{60}\n";
        assert_eq!(scan_structure(text).len(), 0);
    }
}
