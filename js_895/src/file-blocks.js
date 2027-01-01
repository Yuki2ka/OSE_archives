/* Ports file_blocks.py for markdown chunk manipulations */
(() => {
'use strict';

const EXT_LANG = {
  "py": "py", "pyw": "py",
  "js": "js", "mjs": "js", "cjs": "js", "jsx": "jsx",
  "ts": "ts", "tsx": "tsx",
  "json": "json", "yaml": "yaml", "yml": "yaml", "toml": "toml",
  "html": "html", "htm": "html", "css": "css", "scss": "scss",
  "md": "md", "markdown": "md", "rst": "rst",
  "sh": "sh", "bash": "sh", "zsh": "sh", "ps1": "powershell", "bat": "bat",
  "c": "c", "h": "c", "cpp": "cpp", "hpp": "cpp", "cc": "cpp",
  "cs": "csharp", "java": "java", "kt": "kotlin", "go": "go", "rs": "rust",
  "rb": "ruby", "php": "php", "swift": "swift", "lua": "lua", "r": "r",
  "sql": "sql", "xml": "xml", "ini": "ini", "cfg": "ini", "conf": "ini",
  "dockerfile": "dockerfile", "makefile": "makefile",
  "wgsl": "wgsl", "glsl": "glsl", "vert": "glsl", "frag": "glsl",
  "txt": "", "text": "", "log": "", "csv": "csv", "tsv": ""
};

function extFor(path) {
  if (!path) return "";
  const parts = String(path).split(/[\\/]/);
  const name = parts[parts.length - 1].toLowerCase();
  if (!name.includes(".")) {
    return name; // Makefile style
  }
  const dotParts = name.split(".");
  return dotParts[dotParts.length - 1];
}

function langForExt(ext) {
  return EXT_LANG[(ext || "").toLowerCase()] || "";
}

async function digest(text) {
  if (typeof text !== "string") return "";
  const msgUint8 = new TextEncoder().encode(text);
  const hashBuffer = await crypto.subtle.digest('SHA-256', msgUint8);
  const hashArray = Array.from(new Uint8Array(hashBuffer));
  return hashArray.map(b => b.toString(16).padStart(2, '0')).join('');
}

function isBinaryContent(arrayBuffer) {
  if (!arrayBuffer) return false;
  const view = new Uint8Array(arrayBuffer, 0, Math.min(arrayBuffer.byteLength, 8192));
  for (let i = 0; i < view.length; i++) {
    if (view[i] === 0) return true;
  }
  return false;
}

function fenceFor(body) {
  let longest = 0;
  let run = 0;
  for (let i = 0; i < body.length; i++) {
    if (body[i] === '`') {
      run++;
      if (run > longest) longest = run;
    } else {
      run = 0;
    }
  }
  return "`".repeat(Math.max(3, longest + 1));
}

function buildChunk(displayPath, body, lang = "") {
  const fence = fenceFor(body);
  return `${displayPath}\n${fence}${lang}\n${body}\n${fence}`;
}

function chunkSpan(text, block) {
  const openStart = parseInt(block.openStart, 10);
  let start = openStart;
  if (!block.unnamed && openStart > 0) {
    start = text.lastIndexOf("\n", openStart - 2) + 1;
  }
  const end = typeof block.closeEnd !== "undefined" && block.closed ? parseInt(block.closeEnd, 10) : parseInt(block.bodyEnd, 10);
  return { start, end };
}

function insertionFor(text, position, chunk) {
  position = Math.max(0, Math.min(position, text.length));
  const lineStart = text.lastIndexOf("\n", position - 1) + 1;
  position = lineStart;
  const padded = position >= 2 && text[position - 1] === "\n" && text[position - 2] !== "\n";
  const prefix = padded ? "\n" : "";
  const inserted = `${prefix}${chunk}\n`;
  return { position, inserted, padded };
}

function snapOutsideBlocks(position, message, blocks, text) {
  const bodyStart = parseInt(message.bodyStart, 10);
  const bodyEnd = parseInt(message.bodyEnd, 10);
  position = Math.max(bodyStart, Math.min(position, bodyEnd));
  for (const block of blocks) {
    if (block.messageId !== message.id) {
      continue;
    }
    const span = chunkSpan(text, block);
    if (span.start < position && position < span.end) {
      return span.end;
    }
  }
  return position;
}

window.FileBlocks = {
  extFor,
  langForExt,
  digest,
  isBinaryContent,
  fenceFor,
  buildChunk,
  chunkSpan,
  insertionFor,
  snapOutsideBlocks
};
})();
