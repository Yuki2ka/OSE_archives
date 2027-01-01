/*
 * piece-backend.js
 * ----------------------------------------------------------------------------
 * "Direct sync" backend, faithful port of GPT56sol.html.
 *
 *   - Single shared PieceTable (treap of pieces over original + additions).
 *   - PositionShiftIndex (Fenwick suffix tree) keeps block offsets current.
 *   - Structural scans offloaded to a Web Worker (deferred debounce).
 *   - NO backpressure: every edit applies synchronously and immediately.
 *
 * Implements the unified SyncBackend interface used by app.js:
 *   backend.name            : string
 *   backend.applyEdit(edit) : void   (edit = {start, end, inserted})
 *   backend.text()          : string (full document)
 *   backend.scan()          : Block[] (current block layout)
 *   backend.stats           : { applied, dropped, ops }
 *   backend.reset(text)     : void
 *   backend.onStructure(cb) : register structural-change callback
 */

/* ------------------------- Unicode safety helpers ---------------------- *
 * JS strings are indexed in UTF-16 code units, not Unicode codepoints.
 * Astral-plane characters (emoji, many CJK extension chars, etc.) are
 * encoded as a surrogate *pair* -- two code units that must never be sliced
 * apart, or the result is a corrupt / unpaired surrogate. All of the
 * "byte offset vs codepoint index" bugs in this file are really "UTF-16
 * code-unit index vs codepoint index" bugs. The fix below mirrors the
 * classic byte-oriented `is_char_boundary` guard, adapted to UTF-16:
 * an index is unsafe only if it sits strictly between a high surrogate and
 * the low surrogate that follows it.
 *
 * Hybrid optimization: pure-ASCII text can never contain a surrogate pair,
 * so every index into it is trivially a safe boundary. Each piece/chunk
 * therefore carries a cheap `ascii` flag computed once (at insertion time),
 * and the boundary-safety walk is skipped entirely until the *document*
 * has ever seen a multibyte (non-ASCII) insertion -- `hasMultibyte` starts
 * false and flips (sticky) to true the first time non-ASCII text enters the
 * table, matching "default to fast ASCII, switch to Unicode-aware handling
 * only once multibyte characters are introduced".
 * ------------------------------------------------------------------------- */
function isHighSurrogate(code) { return code >= 0xd800 && code <= 0xdbff; }
function isLowSurrogate(code) { return code >= 0xdc00 && code <= 0xdfff; }
function isAsciiText(text) {
  return !/[^\x00-\x7F]/.test(text);
}

/* ----------------------------- PieceTable ----------------------------- */
class PieceNode {
  constructor(source, chunk, start, length, ascii) {
    this.source = source;
    this.chunk = chunk;
    this.start = start;
    this.length = length;
    this.size = length;
    this.priority = Math.random();
    this.left = null;
    this.right = null;
    // Whether this piece's source range is guaranteed pure ASCII. ASCII
    // ranges can be split anywhere without risking a surrogate pair, so
    // this flag lets boundary checks short-circuit to "always safe".
    this.ascii = ascii !== false;
  }
}

class PieceTable {
  constructor(text = "") {
    this.reset(text);
  }

  reset(text) {
    this.original = text;
    this.additions = [];
    this.originalAscii = isAsciiText(text);
    // Sticky: once any multibyte (non-ASCII) content has ever been part of
    // the document, keep doing the (cheap, O(log n)) boundary-safety walk
    // even if that content is later deleted. Pure-ASCII documents/edits pay
    // zero extra cost.
    this.hasMultibyte = !this.originalAscii;
    this.root = text.length ? new PieceNode(0, 0, 0, text.length, this.originalAscii) : null;
    this._dirty = true;
  }

  get length() {
    return this.nodeSize(this.root);
  }

  nodeSize(node) {
    return node ? node.size : 0;
  }

  update(node) {
    if (node) {
      node.size = node.length + this.nodeSize(node.left) + this.nodeSize(node.right);
    }
    return node;
  }

  merge(left, right) {
    if (!left) return right;
    if (!right) return left;
    if (left.priority < right.priority) {
      left.right = this.merge(left.right, right);
      return this.update(left);
    }
    right.left = this.merge(left, right.left);
    return this.update(right);
  }

  split(node, index) {
    if (!node) return [null, null];
    const leftSize = this.nodeSize(node.left);
    const pieceEnd = leftSize + node.length;

    if (index < leftSize) {
      const [left, remainder] = this.split(node.left, index);
      node.left = remainder;
      return [left, this.update(node)];
    }

    if (index > pieceEnd) {
      const [remainder, right] = this.split(node.right, index - pieceEnd);
      node.right = remainder;
      return [this.update(node), right];
    }

    if (index === leftSize) {
      const left = node.left;
      node.left = null;
      return [left, this.update(node)];
    }

    if (index === pieceEnd) {
      const right = node.right;
      node.right = null;
      return [this.update(node), right];
    }

    const cut = index - leftSize;
    // A pure-ASCII piece splits into two pure-ASCII pieces. A piece that may
    // contain multibyte content keeps the conservative (non-ASCII) flag on
    // both halves rather than re-scanning either substring -- correctness
    // never depends on this being tight, only on it never being wrong.
    const leftPiece = new PieceNode(node.source, node.chunk, node.start, cut, node.ascii);
    const rightPiece = new PieceNode(node.source, node.chunk, node.start + cut, node.length - cut, node.ascii);
    return [
      this.merge(node.left, leftPiece),
      this.merge(rightPiece, node.right)
    ];
  }

  /* Is `index` a safe place to cut the document, i.e. not strictly between
   * the two UTF-16 code units of a surrogate pair? Skipped entirely (O(1))
   * once the document is known to be pure ASCII. */
  isBoundary(index) {
    if (!this.hasMultibyte) return true;
    if (index <= 0 || index >= this.length) return true;
    let node = this.root;
    let offset = 0;
    while (node) {
      const leftSize = this.nodeSize(node.left);
      const pieceStart = offset + leftSize;
      const pieceEnd = pieceStart + node.length;
      if (index < pieceStart) { node = node.left; continue; }
      if (index > pieceEnd) { offset = pieceEnd; node = node.right; continue; }
      if (index === pieceStart || index === pieceEnd || node.ascii) return true;
      const source = node.source === 0 ? this.original : this.additions[node.chunk];
      const local = node.start + (index - pieceStart);
      const code = source.charCodeAt(local);
      const prevCode = source.charCodeAt(local - 1);
      return !(isHighSurrogate(prevCode) && isLowSurrogate(code));
    }
    return true;
  }

  /* Move `index` left until it lands on a codepoint boundary. */
  snapDown(index) {
    while (index > 0 && !this.isBoundary(index)) index--;
    return index;
  }

  /* Move `index` right until it lands on a codepoint boundary. */
  snapUp(index) {
    const len = this.length;
    while (index < len && !this.isBoundary(index)) index++;
    return index;
  }

  /* Clamp then snap a [start, end) range so it never bisects a surrogate
   * pair. Shared by slice()/replace() (and callable by backends) so both
   * ends of an edit always agree on the same safe range. */
  clampRange(start, end) {
    start = Math.max(0, Math.min(start, this.length));
    end = Math.max(start, Math.min(end, this.length));
    if (this.hasMultibyte) {
      if (start === end) {
        start = this.snapDown(start);
        end = start;
      } else {
        start = this.snapDown(start);
        end = this.snapUp(end);
      }
    }
    return [start, end];
  }

  replace(start, end, text) {
    [start, end] = this.clampRange(start, end);
    const [beforeAndCut, after] = this.split(this.root, end);
    const [before] = this.split(beforeAndCut, start);
    let insertion = null;

    if (text.length) {
      const ascii = isAsciiText(text);
      if (!ascii) this.hasMultibyte = true;
      const chunk = this.additions.push(text) - 1;
      insertion = new PieceNode(1, chunk, 0, text.length, ascii);
    }

    this.root = this.merge(this.merge(before, insertion), after);
    this._dirty = true;
  }

  pieceText(node) {
    const source = node.source === 0 ? this.original : this.additions[node.chunk];
    return source.slice(node.start, node.start + node.length);
  }

  slice(start, end) {
    [start, end] = this.clampRange(start, end);
    const output = [];

    const visit = (node, offset) => {
      if (!node) return;
      const leftSize = this.nodeSize(node.left);
      const pieceStart = offset + leftSize;
      const pieceEnd = pieceStart + node.length;

      if (start < pieceStart) visit(node.left, offset);
      if (end > pieceStart && start < pieceEnd) {
        const localStart = Math.max(0, start - pieceStart);
        const localEnd = Math.min(node.length, end - pieceStart);
        const source = node.source === 0 ? this.original : this.additions[node.chunk];
        output.push(source.slice(node.start + localStart, node.start + localEnd));
      }
      if (end > pieceEnd) visit(node.right, pieceEnd);
    };

    visit(this.root, 0);
    return output.join("");
  }

  toString() {
    if (this._dirty || this._textCache === undefined) {
      const output = [];
      const stack = [];
      let node = this.root;

      while (stack.length || node) {
        while (node) {
          stack.push(node);
          node = node.left;
        }
        node = stack.pop();
        output.push(this.pieceText(node));
        node = node.right;
      }
      this._textCache = output.join("");
      this._dirty = false;
    }
    return this._textCache;
  }
}

/* ------------------------- PositionShiftIndex ------------------------- */
class PositionShiftIndex {
  constructor() {
    this.reset(0);
  }

  reset(size) {
    this.size = size;
    this.tree = new Float64Array(size + 2);
  }

  addSuffix(index, delta) {
    if (!delta || index >= this.size) return;
    for (let cursor = index + 1; cursor < this.tree.length; cursor += cursor & -cursor) {
      this.tree[cursor] += delta;
    }
  }

  at(index) {
    let total = 0;
    for (let cursor = index + 1; cursor > 0; cursor -= cursor & -cursor) {
      total += this.tree[cursor];
    }
    return total;
  }
}

/* ----------------------------- scanStructure -------------------------- */
function scanStructure(text) {
  const lines = [];
  let start = 0;

  while (start <= text.length) {
    const newline = text.indexOf("\n", start);
    const physicalEnd = newline === -1 ? text.length : newline;
    let contentEnd = physicalEnd;
    if (contentEnd > start && text.charCodeAt(contentEnd - 1) === 13) contentEnd--;
    lines.push({
      start,
      end: contentEnd,
      next: newline === -1 ? text.length : newline + 1,
      text: text.slice(start, contentEnd)
    });
    if (newline === -1) break;
    start = newline + 1;
  }

  const found = [];
  let opening = null;

  for (let index = 0; index < lines.length; index++) {
    const line = lines[index];
    const trimmed = line.text.trim();

    if (!opening) {
      // Match opening fences with an optional info string (```rust), while
      // keeping closing fences bare. This mirrors Rust scanner.rs and the
      // Python scanner; the old regex only matched bare openings and paired
      // adjacent closing fences, losing appended markdown blocks.
      const match = line.text.match(/^( {0,3})(`{3,})([^`]*)$/);
      if (!match) continue;

      const previous = index > 0 ? lines[index - 1] : null;
      const previousText = previous ? previous.text.trim() : "";
      const hasName = Boolean(previousText) && !/^`{3,}$/.test(previousText);
      const leading = hasName ? previous.text.indexOf(previousText) : 0;
      opening = {
        openStart: line.start,
        openEnd: line.end,
        bodyStart: line.next,
        fenceLength: match[2].length,
        name: hasName ? previousText : "Unnamed block",
        nameStart: hasName ? previous.start + leading : null,
        nameEnd: hasName ? previous.start + leading + previousText.length : null,
        unnamed: !hasName
      };
      continue;
    }

    if (!/^`{3,}$/.test(trimmed) || trimmed.length < opening.fenceLength) continue;

    let bodyEnd = line.start;
    if (bodyEnd > opening.bodyStart && text.charCodeAt(bodyEnd - 1) === 10) bodyEnd--;
    if (bodyEnd > opening.bodyStart && text.charCodeAt(bodyEnd - 1) === 13) bodyEnd--;
    found.push({
      ...opening,
      bodyEnd,
      closeStart: line.start,
      closeEnd: line.next
    });
    opening = null;
  }

  return found;
}

/* --------------------------- PieceBackend ----------------------------- */
class PieceBackend {
  constructor() {
    this.name = "PieceTable (direct)";
    this.model = new PieceTable("");
    this.positionShifts = new PositionShiftIndex();
    this.blocks = [];
    this.nextBlockId = 1;
    this.revision = 0;
    this.worker = null;
    this.structureCb = null;
    this.structureTimer = 0;
    this.structurePending = false;
    this.stats = { applied: 0, dropped: 0, ops: 0, coalesced: 0 };
    this._initWorker();
  }

  _initWorker() {
    try {
      const workerSource = `
        const scanStructure = ${scanStructure.toString()};
        onmessage = (event) => {
          const { revision, text } = event.data;
          postMessage({ revision, blocks: scanStructure(text) });
        };
      `;
      const workerUrl = URL.createObjectURL(new Blob([workerSource], { type: "text/javascript" }));
      this.worker = new Worker(workerUrl);
      URL.revokeObjectURL(workerUrl);
      this.worker.onmessage = (event) => this._acceptScan(event.data.revision, event.data.blocks);
      this.worker.onerror = () => { this.worker = null; };
    } catch (error) {
      this.worker = null;
    }
  }

  reset(text) {
    this.model.reset(text);
    this.blocks = this.assignStableIds(scanStructure(text));
    this.positionShifts.reset(this.blocks.length);
    this.revision++;
  }

  text() {
    return this.model.toString();
  }

  scan() {
    this._refreshRanges();
    return this.blocks;
  }

  onStructure(cb) {
    this.structureCb = cb;
  }

  blockPosition(block, key) {
    return block[key] + this.positionShifts.at(block._index);
  }

  flush() {}

  /* Synchronous edit application — no queue, no backpressure. */
  applyEdit(edit) {
    const { start, end, inserted } = edit;
    // Snap both ends to codepoint boundaries so an edit request that lands
    // between the two UTF-16 units of a surrogate pair (astral emoji, etc.)
    // never splits it: the surrounding pair character is kept intact rather
    // than being torn into an unpaired/corrupt surrogate.
    const [s, e] = this.model.clampRange(start, end);
    const removed = this.model.slice(s, e);
    this.model.replace(s, e, inserted);
    this.revision++;
    this.stats.applied++;
    this.stats.ops++;

    const delta = inserted.length - (e - s);
    this._scheduleScan(500);
    return { start: s, end: e, inserted, removed, delta };
  }

  /* Recompute every block's body/close ranges from the CURRENT model text.
   * Runs synchronously after each edit so live projections use correct
   * offsets (the debounced worker scan only re-assigns stable IDs later).
   * Stable IDs are preserved by matching on nearest original openStart. */
  _refreshRanges() {
    const found = scanStructure(this.model.toString());
    const used = new Set();
    const byName = new Map();
    for (const old of this.blocks) {
      const list = byName.get(old.name);
      if (list) list.push(old);
      else byName.set(old.name, [old]);
    }
    found.forEach((next, i) => {
      let best = null, bestDist = Infinity;
      const candidates = byName.get(next.name);
      if (candidates) {
        for (const old of candidates) {
          if (used.has(old.id)) continue;
          const d = Math.abs(this.blockPosition(old, "openStart") - next.openStart);
          if (d < bestDist) { best = old; bestDist = d; }
        }
      }
      if (!best) {
        for (const old of this.blocks) {
          if (!used.has(old.id)) { best = old; break; }
        }
      }
      const id = best ? best.id : `block-${this.nextBlockId++}`;
      used.add(id);
      const b = best || { id, _index: i };
      b.id = id;
      b.name = next.name;
      b.unnamed = next.unnamed;
      b.openStart = next.openStart;
      b.openEnd = next.openEnd;
      b.bodyStart = next.bodyStart;
      b.bodyEnd = next.bodyEnd;
      b.closeStart = next.closeStart;
      b.closeEnd = next.closeEnd;
      b._index = i;
      b.mappingValid = true;
      this.blocks[i] = b;
    });
    this.blocks.length = found.length;
    this.positionShifts.reset(this.blocks.length);
  }

  _scheduleScan(delay = 500) {
    clearTimeout(this.structureTimer);
    this.structurePending = true;
    this.structureTimer = setTimeout(() => this._runScan(), delay);
  }

  _runScan() {
    this.structureTimer = 0;
    const rev = this.revision;
    const text = this.model.toString();
    if (this.worker) {
      this.worker.postMessage({ revision: rev, text });
      return;
    }
    setTimeout(() => this._acceptScan(rev, scanStructure(text)), 0);
  }

  _acceptScan(scanRev, nextBlocks) {
    if (scanRev !== this.revision) {
      if (this.structurePending) this._scheduleScan(500);
      return;
    }
    this.blocks = this.assignStableIds(nextBlocks);
    this.positionShifts.reset(this.blocks.length);
    this.structurePending = false;
    if (this.structureCb) this.structureCb(this.blocks);
  }

  assignStableIds(nextBlocks) {
    const used = new Set();
    const byName = new Map();
    for (const old of this.blocks) {
      const list = byName.get(old.name);
      if (list) list.push(old);
      else byName.set(old.name, [old]);
    }
    return nextBlocks.map((next, index) => {
      let candidate = null;
      let distance = Infinity;
      const candidates = byName.get(next.name);
      if (candidates) {
        for (const old of candidates) {
          if (used.has(old.id)) continue;
          const currentDistance = Math.abs(this.blockPosition(old, "openStart") - next.openStart);
          if (currentDistance < distance) { candidate = old; distance = currentDistance; }
        }
      }
      if (!candidate && this.blocks[index] && !used.has(this.blocks[index].id)) candidate = this.blocks[index];
      if (!candidate) {
        for (const old of this.blocks) {
          if (!used.has(old.id)) { candidate = old; break; }
        }
      }
      const id = candidate ? candidate.id : `block-${this.nextBlockId++}`;
      used.add(id);
      return { ...next, id, mappingValid: true, _index: index };
    });
  }
}

window.PieceBackend = PieceBackend;
window.PieceTextBackend = PieceBackend;
window.scanStructure = scanStructure;
