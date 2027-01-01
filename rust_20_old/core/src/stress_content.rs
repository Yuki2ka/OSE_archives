/// Pure stress-content builder — no backend dependency.
///
/// Mirrors `js/js/app.js` -> `buildStressContent()` and
/// `py/bench/stress_content.py` -> `build_stress_content()`.

#[derive(Clone, Debug)]
pub struct StressContent {
    pub phase1: String,
    pub block_edits: Vec<String>,
    pub deletes: Vec<Option<(usize, usize)>>,
    pub expected: String,
}

const PY_LINES: &'static [&'static str; 3] = &[
    "def process(items):",
    "    result = [x for x in items if x.active]",
    "    return result",
];
const JS_LINES: &'static [&'static str; 3] = &[
    "const filtered = items",
    "    .filter(x => x.active)",
    "    .map(x => x.value);",
];
const RS_LINES: &'static [&'static str; 5] = &[
    "fn filter_active(items: Vec<Item>) -> Vec<Item> {",
    "    items.into_iter()",
    "        .filter(|x| x.active)",
    "        .collect()",
    "}",
];

/// Build a deterministic 3-phase stress scenario.
///
/// `scale` (1–5) controls how many repeats of each language snippet.
/// Returns a `StressContent` with:
///   `.phase1`      – text to load into the backend (includes ``` fences)
///   `.block_edits` – strings to append per-block in Phase 2
///   `.deletes`     – `Some((start,end))` relative to each block body, or `None`
///   `.expected`    – final full text after ALL phases (for correctness check)
pub fn build_stress_content(scale: usize) -> StressContent {
    let scale = scale.max(1).min(5);

    // Named per-language templates
    struct LangTpl {
        name: &'static str,
        lines: &'static [&'static str],
        edit: &'static str,
        del: Option<(usize, usize)>,
    }
    let tpls = [
        LangTpl {
            name: "Python review",
            lines: PY_LINES,
            edit: "\n# Phase 2: code approved — looks good to merge",
            del: Some((0, 4)),
        },
        LangTpl {
            name: "JavaScript review",
            lines: JS_LINES,
            edit: "\n// Phase 2: reviewed — no issues found",
            del: None,
        },
        LangTpl {
            name: "Rust review",
            lines: RS_LINES,
            edit: "\n// Phase 2: idiomatic — ready for production",
            del: Some((3, 14)),
        },
    ];

    // Phase 1 & expected builder
    let mut p1 = String::from(
        "# Stress Test — LLM Simulation\n\n\
         ## Code Review\n\n\
         I will review your code across multiple languages.\n\n",
    );
    let mut expected = String::from(
        "# Stress Test — LLM Simulation\n\n\
         ## Code Review\n\n\
         I will review your code across multiple languages.\n\n",
    );

    let mut block_edits: Vec<String> = Vec::new();
    let mut deletes: Vec<Option<(usize, usize)>> = Vec::new();

    // body_segments: track each block body's {start, end} in `expected`
    #[derive(Clone, Copy)]
    struct Seg {
        start: usize,
        end: usize,
    }
    let mut body_segments: Vec<Seg> = Vec::new();

    for tpl in &tpls {
        for s in 0..scale {
            let _tag = if s > 0 {
                format!(" {}", s + 1)
            } else {
                String::new()
            };

            // Phase 1
            p1.push_str(&format!("{}:\n```\n", tpl.name));
            for _r in 0..=s {
                for line in tpl.lines {
                    p1.push_str(line);
                    p1.push('\n');
                }
            }
            p1.push_str("```\n\n");

            // Expected (same text, before Phase 2/3)
            expected.push_str(&format!("{}:\n```\n", tpl.name));
            let body_start = expected.len();
            for _r in 0..=s {
                for line in tpl.lines {
                    expected.push_str(line);
                    expected.push('\n');
                }
            }
            // Strip trailing \n to match scanStructure behavior
            let body_end = if expected.len() > body_start {
                expected.len() - 1
            } else {
                body_start
            };
            expected.push_str("```\n\n");

            body_segments.push(Seg {
                start: body_start,
                end: body_end,
            });

            block_edits.push(tpl.edit.to_string());
            deletes.push(tpl.del);
        }
    }

    p1.push_str("## Review Complete\n\nAll code has been reviewed successfully.\n");
    expected.push_str("## Review Complete\n\nAll code has been reviewed successfully.\n");

    // Apply Phase 2 appends to expected
    for i in 0..body_segments.len() {
        let seg = body_segments[i];
        let append_text = &block_edits[i];
        let insert_pos = seg.end;
        let shift = append_text.len();

        // Insert at position
        let mut new_expected = String::with_capacity(expected.len() + shift);
        new_expected.push_str(&expected[..insert_pos]);
        new_expected.push_str(append_text);
        new_expected.push_str(&expected[insert_pos..]);
        expected = new_expected;

        // Shift subsequent segments
        for j in (i + 1)..body_segments.len() {
            body_segments[j].start += shift;
            body_segments[j].end += shift;
        }
        body_segments[i].end += shift;
    }

    // Apply Phase 3 deletions to expected
    for i in 0..body_segments.len() {
        if let Some((del_start, del_end)) = deletes[i] {
            let seg = body_segments[i];
            let abs_start = seg.start + del_start;
            let abs_end = seg.start + del_end;
            let del_len = abs_end - abs_start;

            let mut new_expected = String::with_capacity(expected.len() - del_len);
            new_expected.push_str(&expected[..abs_start]);
            new_expected.push_str(&expected[abs_end..]);
            expected = new_expected;

            for j in (i + 1)..body_segments.len() {
                body_segments[j].start = body_segments[j].start.saturating_sub(del_len);
                body_segments[j].end = body_segments[j].end.saturating_sub(del_len);
            }
        }
    }

    StressContent {
        phase1: p1,
        block_edits,
        deletes,
        expected,
    }
}

/// Build per-block expected body strings after Phase 2 + Phase 3.
/// Extracts block bodies from phase1 by finding ``` fences,
/// then applies Phase 2 appends and Phase 3 deletions.
pub fn build_expected_block_bodies(content: &StressContent) -> Vec<String> {
    let mut bodies: Vec<String> = Vec::new();
    let mut in_block = false;
    let mut body = String::new();

    for line in content.phase1.lines() {
        if !in_block && line.trim_start().starts_with("```") {
            in_block = true;
            body = String::new();
            continue;
        }
        if in_block && line.trim_start().starts_with("```") {
            in_block = false;
            bodies.push(body.clone());
            continue;
        }
        if in_block {
            if !body.is_empty() {
                body.push('\n');
            }
            body.push_str(line);
        }
    }

    // Apply Phase 2 appends
    for i in 0..content.block_edits.len().min(bodies.len()) {
        bodies[i].push_str(&content.block_edits[i]);
    }

    // Apply Phase 3 deletions
    for i in 0..content.deletes.len().min(bodies.len()) {
        if let Some((s, e)) = content.deletes[i] {
            let s = s.min(bodies[i].len());
            let e = e.max(s).min(bodies[i].len());
            let mut new_body = String::with_capacity(bodies[i].len() - (e - s));
            new_body.push_str(&bodies[i][..s]);
            new_body.push_str(&bodies[i][e..]);
            bodies[i] = new_body;
        }
    }

    bodies
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_stress_content_scale_1() {
        let c = build_stress_content(1);
        assert_eq!(c.phase1.len(), 516);
        assert_eq!(c.expected.len(), 638);
        assert_eq!(c.block_edits.len(), 3);
        assert_eq!(c.deletes.len(), 3);

        let bodies = build_expected_block_bodies(&c);
        assert_eq!(bodies.len(), 3);
        // Block 0: "def " deleted (starts with "process(items):")
        assert!(
            !bodies[0].starts_with("def "),
            "Block 0 should have 'def ' deleted"
        );
        assert!(
            bodies[0].starts_with("process(items):"),
            "Block 0 should start after deletion"
        );

        // Check all edits appear in expected
        for edit in &c.block_edits {
            assert!(
                c.expected.contains(edit),
                "Expected should contain edit: {}",
                edit
            );
        }
    }

    #[test]
    fn test_stress_content_scale_2() {
        let c = build_stress_content(2);
        assert_eq!(c.phase1.len(), 1148);
        assert_eq!(c.expected.len(), 1392);
        assert_eq!(c.block_edits.len(), 6);

        let delta = c.expected.len() as isize - c.phase1.len() as isize;
        let total_edit: usize = c.block_edits.iter().map(|e| e.len()).sum();
        let total_del: usize = c.deletes.iter().filter_map(|d| d.map(|(s, e)| e - s)).sum();
        assert_eq!(delta, total_edit as isize - total_del as isize);
    }

    #[test]
    fn test_stress_content_scale_5() {
        let c = build_stress_content(5);
        assert_eq!(c.block_edits.len(), 15);
        let bodies = build_expected_block_bodies(&c);
        assert_eq!(bodies.len(), 15);
    }
}
