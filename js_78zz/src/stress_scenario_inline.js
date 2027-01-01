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
    "}\n```\n\nLet me know if you'd like it tuned to your data size.\n",
  ];
  return LINES[i % LINES.length];
}

class RefModel {
  constructor() {
    this.doc = new window.ChatDocument();
  }
  apply(op) {
    if (op.type === 'Load') {
      this.doc.loadChatML(op.text);
    } else if (op.type === 'AppendMessage') {
      const id = `m:ref:${this.doc.messages.length}`;
      this.doc.messages.push(new window.MessageRecord(id, op.role, op.content || ''));
      this.doc.revision++;
      this.doc.invalidateStructure();
    } else if (op.type === 'StreamIntoLast') {
      const last = this.doc.messages[this.doc.messages.length - 1];
      if (!last) return;
      let at = last.contentLength == null ? last.content.length : last.contentLength;
      for (const chunk of op.chunks || []) {
        this.doc.editMessageContent(last.id, at, at, chunk);
        at += chunk.length;
      }
    } else if (op.type === 'EditMessage') {
      if (op.index < this.doc.messages.length) {
        const message = this.doc.messages[op.index];
        const at = Math.min(op.at || 0, message.contentLength == null ? message.content.length : message.contentLength);
        this.doc.editMessageContent(message.id, at, at, op.text || '');
      }
    } else if (op.type === 'EditBlockBody') {
      const blocks = this.doc.scan();
      if (op.index < blocks.length) {
        const block = blocks[op.index];
        this.doc.editBlockBody(block.id, op.at || 0, op.at || 0, op.text || '');
      }
    } else if (op.type === 'MoveMessage') {
      if (op.index < this.doc.messages.length) {
        this.doc.moveMessage(this.doc.messages[op.index].id, op.by || 0);
      }
    } else if (op.type === 'DeleteMessage') {
      if (op.index < this.doc.messages.length) {
        this.doc.deleteMessage(this.doc.messages[op.index].id);
      }
    }
  }
  serialize() { return this.doc.toChatML(); }
}
