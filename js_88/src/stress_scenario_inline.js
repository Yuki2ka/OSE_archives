// Inlined version of buildFullScenario + RefModel (no import, works in classic script)

function buildFullScenario(scale = 1) {
  scale = Math.max(1, Math.min(5, scale));
  const ops = [];

  ops.push({ type: 'Load', text: initialDoc(scale) });
  ops.push({ type: 'AppendMessage', role: 'user', content: buildBigMarkdown(scale) });

  for (let turn = 0; turn < 2 * scale; turn++) {
    ops.push({ type: 'AppendMessage', role: 'user', content: `Prompt ${turn}: summarize the code above and list the three biggest bottlenecks.` });
    ops.push({ type: 'AppendMessage', role: 'assistant', content: '' });
    const chunks = [];
    for (let c = 0; c < 12 * scale; c++) chunks.push(streamSnippet(c));
    ops.push({ type: 'StreamIntoLast', chunks });
  }

  ops.push({ type: 'EditMessage', index: 1, at: 3, text: '// NOTE: pasted into middle\n' });
  ops.push({ type: 'EditBlockBody', index: 0, at: 0, text: '// edited block body\n' });
  ops.push({ type: 'MoveMessage', index: 1, by: 1 });

  ops.push({ type: 'AppendMessage', role: 'user', content: 'Wrap up: give the final verdict.' });
  ops.push({ type: 'AppendMessage', role: 'assistant', content: '' });
  const finalChunks = [];
  for (let c = 0; c < 8 * scale; c++) finalChunks.push(streamSnippet(c + 31));
  ops.push({ type: 'StreamIntoLast', chunks: finalChunks });
  ops.push({ type: 'DeleteMessage', index: 3 });

  const label = `full-scale-${ops.length} (scale ${scale})`;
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
      for (let i = 0; i < 20 * scale; i++) s += codeLine(lang, i);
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
    "  1. The inner loop recomputes the hash every iteration.\n",
    "  2. Memory is re-allocated per batch instead of pooled.\n",
    "  3. The fallback path is quadratic in the worst case.\n\n",
    "Here is a revised hot path:\n```rust\n",
    "pub fn fast(items: &[Item]) -> Vec<&Item> {\n",
    "    let mut out = Vec::with_capacity(items.len());\n",
    "    for it in items { if it.active { out.push(it); } }\n",
    "    out\n",
    "}\n``` \n\nLet me know if you'd like it tuned to your data size.\n",
  ];
  return LINES[i % LINES.length];
}

class RefModel {
  constructor() { this.messages = []; }
  apply(op) {
    if (op.type === 'Load') {
      this.messages = [];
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