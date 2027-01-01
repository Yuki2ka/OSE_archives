// JS port of rust_88/core/src/stress_scenario.rs
// Backend- and GUI-independent scripted workload for the stress-test button.

// Keep the visual stress run short enough for interactive use.  At scale 1 this
// halves the streamed turns/chunks and code-line loops while retaining every
// edit category and the same eight completed block cards at the end.
const CODE_LINES_PER_BLOCK = 10;
const STREAM_TURNS_PER_SCALE = 1;
const STREAM_CHUNKS_PER_TURN = 6;
const FINAL_STREAM_CHUNKS = 4;

export function buildFullScenario(scale = 1) {
  scale = Math.max(1, Math.min(5, scale));
  const ops = [];

  // 1. Load initial document
  ops.push({ type: 'Load', text: initialDoc(scale) });

  // 2. Append second big-markdown message
  ops.push({ type: 'AppendMessage', role: 'user', content: buildBigMarkdown(scale) });

  // 3. One compact streamed assistant turn per scale.
  for (let turn = 0; turn < STREAM_TURNS_PER_SCALE * scale; turn++) {
    ops.push({ type: 'AppendMessage', role: 'user', content: `Prompt ${turn}: summarize the code above and list the three biggest bottlenecks.` });
    ops.push({ type: 'AppendMessage', role: 'assistant', content: '' });
    const chunks = [];
    for (let c = 0; c < STREAM_CHUNKS_PER_TURN * scale; c++) {
      chunks.push(streamSnippet(c));
    }
    ops.push({ type: 'StreamIntoLast', chunks });
  }

  // 4. Paste a line into middle of existing message body
  ops.push({ type: 'EditMessage', index: 1, at: 3, text: '// NOTE: pasted into middle\n' });

  // 5. Edit inside first fenced code block
  ops.push({ type: 'EditBlockBody', index: 0, at: 0, text: '// edited block body\n' });

  // 6. Reorder: move early message down one
  ops.push({ type: 'MoveMessage', index: 1, by: 1 });

  // 7. Compact final answer, then delete a middle message
  ops.push({ type: 'AppendMessage', role: 'user', content: 'Wrap up: give the final verdict.' });
  ops.push({ type: 'AppendMessage', role: 'assistant', content: '' });
  const finalChunks = [];
  for (let c = 0; c < FINAL_STREAM_CHUNKS * scale; c++) {
    finalChunks.push(finalStreamSnippet(c));
  }
  ops.push({ type: 'StreamIntoLast', chunks: finalChunks });
  ops.push({ type: 'DeleteMessage', index: 3 });

  const label = `full-${ops.length} (scale ${scale})`;
  return { label, ops, scale, totalEdits: ops.reduce((n, op) => n + (op.type === 'StreamIntoLast' ? op.chunks.length : 1), 0) };
}

function initialDoc(scale) {
  return `<|im_start|>system
You are a concise, careful assistant.
<|im_end|>
<|im_start|>user
${buildBigMarkdown(scale)}
<|im_end|>\n`;
}

function buildBigMarkdown(scale) {
  let s = "# System Setup Guide\n\n";
  for (const [lang, title] of [["rust", "Rust backend"], ["python", "Python pipeline"], ["js", "JS frontend"]]) {
    for (let b = 0; b < scale; b++) {
      s += `## ${title} — component ${b}\n\n`;
      s += "Below is the reference implementation plus review notes.\n\n";
      s += `\`\`\`${lang}\n`;
      for (let i = 0; i < CODE_LINES_PER_BLOCK * scale; i++) {
        s += codeLine(lang, i);
      }
      s += "```\n\n";
    }
  }
  s += "## Conclusion\n\nAll systems reviewed; see per-component notes.\n";
  return s;
}

function codeLine(lang, i) {
  if (lang === "rust") return `    let value_${i} = compute(&ctx); // record ${i}\n`;
  if (lang === "python") return `    result_${i} = process(items[${i}], config=cfg, verbose=True)  # item ${i}\n`;
  return `  const item${i} = await store.get(${i}, { recursive: true }); // ${i}\n`;
}

function streamSnippet(i) {
  const LINES = [
    "The implementation looks correct overall.\n",
    "I found a few bottlenecks worth addressing:\n\n",
    "  1. The inner loop recomputes the hash every iteration.\n  2. Memory is re-allocated per batch instead of pooled.\n",
    "  3. The fallback path is quadratic in the worst case.\n\nHere is a compact revised hot path:\n```rust\npub fn fast(items: &[Item]) -> Vec<&Item> {\n    items.iter().filter(|it| it.active).collect()\n}\n```\n\n",
    "A matching small Python path:\n```python\ndef fast(items):\n    return [item for item in items if item.active]\n```\n\n",
    "Let me know if you'd like it tuned to your data size.\n",
  ];
  return LINES[i % LINES.length];
}

function finalStreamSnippet(i) {
  const LINES = [
    "Final summary: the structure is sound.\n",
    "Prioritize the hot loop and allocation path first.\n",
    "Measure the fallback path before changing its API.\n",
    "Verdict: optimize incrementally and keep the current tests.\n",
  ];
  return LINES[i % LINES.length];
}

// Reference model for verification (simplified)
export class RefModel {
  constructor() {
    this.messages = [];
  }
  apply(op) {
    if (op.type === 'Load') {
      this.messages = [];
      // simplified parse not needed for final check
    } else if (op.type === 'AppendMessage') {
      this.messages.push({ role: op.role, content: op.content || '' });
    } else if (op.type === 'StreamIntoLast') {
      if (this.messages.length) {
        const last = this.messages[this.messages.length - 1];
        last.content = (last.content || '') + (op.chunks || []).join('');
      }
    } else if (op.type === 'EditMessage') {
      if (op.index < this.messages.length) {
        const m = this.messages[op.index];
        const at = Math.min(op.at || 0, (m.content || '').length);
        m.content = (m.content || '').slice(0, at) + (op.text || '') + (m.content || '').slice(at);
      }
    } else if (op.type === 'MoveMessage') {
      if (op.index < this.messages.length) {
        const idx = op.index;
        const by = op.by || 0;
        const target = Math.max(0, Math.min(this.messages.length - 1, idx + by));
        const [item] = this.messages.splice(idx, 1);
        this.messages.splice(target, 0, item);
      }
    } else if (op.type === 'DeleteMessage') {
      if (op.index < this.messages.length) this.messages.splice(op.index, 1);
    }
  }
  serialize() {
    return this.messages.map(m => `<|im_start|>${m.role}\n${m.content || ''}<|im_end|>\n`).join('');
  }
}
