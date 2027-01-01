use crate::piece_table::PositionShiftIndex;
use std::collections::{HashMap, HashSet};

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

pub fn block_position(block: &FencedBlock, key: BlockPositionKey, shifts: &PositionShiftIndex) -> usize {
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

fn parse_open_fence(s: &str) -> Option<usize> {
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
    for c in chars {
        if c == '\u{60}' {
            return None;
        }
    }
    Some(backtick_count)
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
            let fence_len = match parse_open_fence(&line.text) {
                Some(l) => l,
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

/// Optimized stable-ID assignment:
/// - Builds a hash map name -> list of (adjusted_open_start, old_idx) so we only search
///   within same-name groups instead of scanning all old blocks for each next block.
/// - Uses a Vec<bool> for used tracking instead of HashSet contains on id strings.
/// - Falls back to index-hint and then any unused block, matching original semantics.
/// Complexity: O(n log n) for building map + O(n * avg_same_name) for matching.
pub fn assign_stable_ids(
    old_blocks: &[FencedBlock],
    next_blocks: Vec<FencedBlock>,
    next_block_id: &mut usize,
    position_shifts: &PositionShiftIndex,
) -> Vec<FencedBlock> {
    if next_blocks.is_empty() {
        return Vec::new();
    }
    if old_blocks.is_empty() {
        return next_blocks
            .into_iter()
            .enumerate()
            .map(|(index, mut next)| {
                let id = format!("block-{}", *next_block_id);
                *next_block_id += 1;
                next.id = id;
                next.mapping_valid = true;
                next._index = index;
                next
            })
            .collect();
    }

    // Build name -> Vec<(adjusted_open_start, old_idx)>
    let mut name_map: HashMap<String, Vec<(usize, usize)>> = HashMap::with_capacity(old_blocks.len() * 2);
    let mut adjusted_opens: Vec<usize> = Vec::with_capacity(old_blocks.len());

    for (old_idx, old) in old_blocks.iter().enumerate() {
        let adj_open = block_position(old, BlockPositionKey::OpenStart, position_shifts);
        adjusted_opens.push(adj_open);
        name_map
            .entry(old.name.clone())
            .or_default()
            .push((adj_open, old_idx));
    }

    // Optionally sort each group by open_start for more cache-friendly nearest search
    for vec in name_map.values_mut() {
        vec.sort_unstable_by_key(|(open, _)| *open);
    }

    let mut used = vec![false; old_blocks.len()];
    let mut used_ids = HashSet::with_capacity(old_blocks.len() * 2);
    // pre-populate with nothing; we track via used bool, but keep for safety if ids duplicate (shouldn't)
    let mut result = Vec::with_capacity(next_blocks.len());

    for (index, mut next) in next_blocks.into_iter().enumerate() {
        let mut candidate_idx: Option<usize> = None;
        let mut min_distance = usize::MAX;

        // 1️⃣ Same-name closest search using hash map
        if let Some(same_name_list) = name_map.get(&next.name) {
            for (adj_open, old_idx) in same_name_list.iter() {
                if used[*old_idx] {
                    continue;
                }
                let dist = if *adj_open > next.open_start {
                    *adj_open - next.open_start
                } else {
                    next.open_start - *adj_open
                };
                if dist < min_distance {
                    min_distance = dist;
                    candidate_idx = Some(*old_idx);
                    if dist == 0 {
                        break; // can't beat 0
                    }
                }
            }
        }

        // 2️⃣ Index hint – same position as previous layout
        if candidate_idx.is_none() {
            if index < old_blocks.len() && !used[index] {
                candidate_idx = Some(index);
            }
        }

        // 3️⃣ Any unused block as final fallback
        if candidate_idx.is_none() {
            for (old_idx, is_used) in used.iter().enumerate() {
                if !*is_used {
                    candidate_idx = Some(old_idx);
                    break;
                }
            }
        }

        let id = match candidate_idx {
            Some(idx) => {
                used[idx] = true;
                let id = old_blocks[idx].id.clone();
                used_ids.insert(id.clone());
                id
            }
            None => {
                let new_id = format!("block-{}", *next_block_id);
                *next_block_id += 1;
                new_id
            }
        };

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
            ""
        ].join("\n");

        let blocks = scan_structure(&sample);
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0].name, "Overview");
        assert_eq!(blocks[0].unnamed, false);
        assert_eq!(&sample[blocks[0].body_start..blocks[0].body_end], "Type here. Each edit is patched into the shared document without reparsing.");

        assert_eq!(blocks[1].name, "Performance notes");
        assert_eq!(blocks[1].unnamed, false);

        assert_eq!(blocks[2].name, "Unnamed block");
        assert_eq!(blocks[2].unnamed, true);
    }

    #[test]
    fn test_opens_fence_with_info_string() {
        let text = "Title\n\u{60}\u{60}\u{60}rust\nfn main() {}\n\u{60}\u{60}\u{60}\n";
        let blocks = scan_structure(text);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].name, "Title");
        assert_eq!(blocks[0].fence_length, 3);
        assert_eq!(&text[blocks[0].body_start..blocks[0].body_end], "fn main() {}");
    }

    #[test]
    fn test_rejects_info_string_with_backtick() {
        let text = "Title\n\u{60}\u{60}\u{60} \u{60}bad\nbody\n\u{60}\u{60}\u{60}\n";
        assert_eq!(scan_structure(text).len(), 0);
    }

    #[test]
    fn test_assign_stable_ids_opt() {
        use crate::piece_table::PositionShiftIndex;
        let old = vec![
            FencedBlock {
                id: "block-1".to_string(),
                open_start: 10,
                open_end: 13,
                body_start: 14,
                body_end: 20,
                close_start: 20,
                close_end: 23,
                fence_length: 3,
                name: "A".to_string(),
                name_start: None,
                name_end: None,
                unnamed: false,
                mapping_valid: true,
                _index: 0,
            },
            FencedBlock {
                id: "block-2".to_string(),
                open_start: 30,
                open_end: 33,
                body_start: 34,
                body_end: 40,
                close_start: 40,
                close_end: 43,
                fence_length: 3,
                name: "B".to_string(),
                name_start: None,
                name_end: None,
                unnamed: false,
                mapping_valid: true,
                _index: 1,
            },
        ];
        let next = vec![
            FencedBlock {
                id: String::new(),
                open_start: 11,
                open_end: 14,
                body_start: 15,
                body_end: 21,
                close_start: 21,
                close_end: 24,
                fence_length: 3,
                name: "A".to_string(),
                name_start: None,
                name_end: None,
                unnamed: false,
                mapping_valid: true,
                _index: 0,
            },
            FencedBlock {
                id: String::new(),
                open_start: 31,
                open_end: 34,
                body_start: 35,
                body_end: 41,
                close_start: 41,
                close_end: 44,
                fence_length: 3,
                name: "B".to_string(),
                name_start: None,
                name_end: None,
                unnamed: false,
                mapping_valid: true,
                _index: 1,
            },
        ];
        let mut next_id = 3;
        let shifts = PositionShiftIndex::new();
        let res = assign_stable_ids(&old, next, &mut next_id, &shifts);
        assert_eq!(res[0].id, "block-1");
        assert_eq!(res[1].id, "block-2");
    }
}
