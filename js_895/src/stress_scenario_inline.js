// Inlined version of buildFullScenario + RefModel (no import, works in classic script)

// Keep this classic-script copy exactly in sync with stress_scenario.js.
const CODE_LINES_PER_BLOCK = 10;
const STREAM_TURNS_PER_SCALE = 1;
const STREAM_CHUNKS_PER_TURN = 6;
const FINAL_STREAM_CHUNKS = 4;

function buildFullScenario(scale = 1) {
  scale = Math.max(1, Math.min(5, scale));
  const ops = [];

  ops.push({ type: 'Load', text: initialDoc(scale) });
  ops.push({ type: 'AppendMessage', role: 'user', content: buildBigMarkdown(scale) });

  // One compact streamed assistant turn per scale.  Its six chunks still carry
  // two complete fenced blocks, preserving the scale-1 final card count.
  for (let turn = 0; turn < STREAM_TURNS_PER_SCALE * scale; turn++) {
    ops.push({ type: 'AppendMessage', role: 'user', content: `Prompt ${turn}: summarize the code above and list the three biggest bottlenecks.` });
    ops.push({ type: 'AppendMessage', role: 'assistant', content: '' });
    const chunks = [];
    for (let c = 0; c < STREAM_CHUNKS_PER_TURN * scale; c++) chunks.push(streamSnippet(c));
    ops.push({ type: 'StreamIntoLast', chunks });
  }

  ops.push({ type: 'EditMessage', index: 1, at: 3, text: '// NOTE: pasted into middle\n' });
  ops.push({ type: 'EditBlockBody', index: 0, at: 0, text: '// edited block body\n' });
  ops.push({ type: 'MoveMessage', index: 1, by: 1 });

  ops.push({ type: 'AppendMessage', role: 'user', content: 'Wrap up: give the final verdict.' });
  ops.push({ type: 'AppendMessage', role: 'assistant', content: '' });
  const finalChunks = [];
  for (let c = 0; c < FINAL_STREAM_CHUNKS * scale; c++) finalChunks.push(finalStreamSnippet(c));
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
      for (let i = 0; i < CODE_LINES_PER_BLOCK * scale; i++) s += codeLine(lang, i);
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
      let at = last.contentLength;
      for (const chunk of op.chunks || []) {
        this.doc.editMessageContent(last.id, at, at, chunk);
        at += chunk.length;
      }
    } else if (op.type === 'EditMessage') {
      if (op.index < this.doc.messages.length) {
        const message = this.doc.messages[op.index];
        const at = Math.min(op.at || 0, message.contentLength);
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
