# Nested block system - plan2 (merged architecture)

## Goal

One editable source document, parsed into a stable tree, exposed as multiple
editable projections:

  Text      — full authoritative source
  ChatML    — system/user/assistant/im nodes (editable md text per message)
  Blocks    — code fences + custom blocks nested under their parents
  Tree      — collapsible outline with source ranges and diagnostics

UI becomes:

  [ Text ] [ ChatML ] [ Blocks ] [ Tree ]

Each panel owns no copy of the document. All edits flow source->tree->views.

## 1. Design principles (merged)

1. Schema-driven syntax: block types, markers, allowed children all declared
   in a SyntaxProfile. Adding/removing a type never touches parser internals.
2. Single-pass stack parser: O(n) lines, deterministic, supports nesting.
3. Stable IDs reconciled by type+key+parent+local order+proximity.
4. Body range is the edit contract. Opening/closing markers are not editable
   through block projections.
5. Source is authoritative. PieceTable remains the backend. Slot model is
   retired from the canonical path (kept only as optional streaming transport).
6. Unclosed containers are valid state, not parse errors. They appear with
   diagnostics.
7. Parser roundtrip invariant: serialize(tree) == original source, byte-for-byte.

## 2. SyntaxProfile (declarative)

A profile is a set of line rules grouped into directives. It is compiled into
matchers, validated for safety, and can be edited from a settings UI.

Recommended first profile (used for all initial implementation and tests):

```js
const chatmlProfile = {
  name: "ChatML + Markdown fences",
  lineRules: [
    {
      kind: "im",
      open: /^<\|im_start\|>(?:system|user|assistant)\s*$/,
      close: /^<\|im_end\|>\s*$/,
      nestable: false,
      attributes: { role: "capture-in-open" }
    },
    {
      kind: "message",
      open: /^!!\s+message(?:\s+(.+))?\s*$/,
      close: /^!!\s*$/,
      nestable: true
    },
    {
      kind: "blockGroup",
      open: /^@@\s+block-group(?:\s+(.+))?\s*$/,
      close: /^@@\s*$/,
      nestable: true
    },
    {
      kind: "block",
      open: /^@@\s+block(?:\s+(.+))?\s*$/,
      close: /^@@\s*$/,
      nestable: true
    },
    {
      kind: "codeFence",
      fence: true,
      openRe: /^(\s*)(`{3,})[ \t]*([^\n]*)?$/,
      minCloseFences: 2
    }
  ],
  legacy: {
    previousNonBlankLineIsFenceTitle: true
  }
};
```

### Profile compilation rules

- Open regex MUST capture the marker kind and optional title in a fixed
  position so the parser gets kind+title without extra heuristics.
- Bare close markers (same chars, optional leading whitespace) close the most
  recent compatible opener on the stack.
- For `codeFence`, closing fence must match same char and be >= opening length.
- The UI settings compiler must reject mutually ambiguous profiles and must
  emit a static matcher table, never accept arbitrary runtime regex injection.

## 3. DocNode model (Plan.md, tightened)

```ts
type Range = { start: number; end: number };

type DocNode = {
  id: string;
  type: "document" | "prose" | "message" | "im" | "blockGroup" | "block" | "codeFence";
  title: string;
  attributes: Record<string, string>;
  openRange?: Range;
  headerRange?: Range;
  bodyRange: Range;
  closeRange?: Range;
  sourceRange: Range;
  children: DocNode[];
  parentId?: string;
  closed: boolean;
  diagnostics: Diagnostic[];
  revision: number;
};

type Diagnostic =
  | { kind: "unclosed"; message: string }
  | { kind: "strayClose"; message: string }
  | { kind: "incompatibleClose"; message: string };
```

Important:
- `bodyRange` is the only editable projection for that node.
- Structural markers live in `openRange/headerRange/closeRange` and are edited
  through the source view or specialized node editors.
- Roundtrip invariant must hold: join(node.sourceRange) reconstructs original.

## 4. Parser design

### 4.1 Input splitting

Split source into a line index (array of `{start, end, next, indent, raw}`).
Avoid creating large substring arrays where possible.

### 4.2 Main loop (single-pass stack)

```
stack = [ documentRoot ]
i = 0

while i < lines.length:
  line = lines[i++]

  // 1. If top-of-stack is a codeFence, only fence-close can exit
  if top is codeFence:
    if line matches close for that fence:
      close node, pop, continue
    else:
      append raw line to body, continue

  // 2. Try close for top-of-stack (ordered rules, prefer strict match)
  if top is not documentRoot and line matches top.close:
    finalize body, set closeRange, pop
    continue

  // 3. Try openers (profile order, first match wins)
  for rule in lineRules:
    m = rule.open.exec(line.raw)
    if not m: continue
    if rule.nestable is false and same-kind already on stack: continue
    kind = rule.kind; title = m[1] || ""; attrs = extractAttrs(m, rule)
    node = newNode(kind, title, attrs, lineRanges)
    top.children.push(node); stack.push(node)
    // if fence mode, enter fence body state
    break

  // 4. No match => prose
  accumulate line into current node body (or root prose)
```

### 4.3 Unclosed nodes

If stack is non-empty at EOF, mark remaining nodes `closed: false` and emit
`diagnostic: { kind: "unclosed" }`. Never discard content.

### 4.4 Diagnostics

- strayClose: a close marker matches no stack node.
- incompatibleClose: a close matches but wrong kind.
- Unclosed: at EOF (emitted as post-parse pass).

### 4.5 Stable ID reconciliation

After parse, walk old tree and new tree in parallel:

```
reconcile(oldChildren, newChildren):
  used = new Set()
  result = []
  for each newNode:
    best = oldChildren.find(old =>
      old.type === newNode.type &&
      old.title === newNode.title &&
      old.parentId === newNode.parentId &&
      !used.has(old.id))
    // Fallback: same type, different title
    // Fallback: same parent, closest order
    // Fallback: closest sourceRange.start
    id = best ? best.id : genId()
    used.add(id)
    newNode.id = id
    newNode.parentId = parentId
    newNode.children = reconcile(best ? best.children : [], newNode.children || [])
    result.push(newNode)
  return result
```

Primary key: type + title + parentId + local order. Keep IDs through rename,
insert, and reorder.

### 4.6 Incremental parse (phase 2, must preserve same API)

Input: `edit { start, end, inserted }`, previous tree.

1. Find the deepest node whose `bodyRange` contains `edit.start`.
2. Reparse source from that node's `openRange.start` to the nearest enclosing
   ancestor whose close marker might be affected, or EOF.
3. Reconcile only the affected subtree. All nodes outside the slice keep IDs.

## 5. Backend contract

Retain PieceTable. Remove PositionShiftIndex (absolute offsets from AST).

```ts
interface NestedBackend {
  name: string;
  text(): string;
  applyEdit(edit: { start: number; end: number; inserted: string }): ApplyResult;
  tree(): DocNode[];
  onChange(listener: (changes: NodeChange[]) => void): Unsubscribe;
  reset(text: string): void;
}
```

Add later:
- `applyNodeEdit(nodeId, localStart, localEnd, inserted): ApplyResult`
  Resolves to bodyRange, rejects if stale, delegates to applyEdit.
- `treeSlice(range): DocNode[]` for source selection -> containing nodes.

## 6. Projection update policy (Plan.md, enforced)

- DOM updates keyed by `node.id`.
- Patch only textareas whose body string changed.
- Never write `.value` into the focused textarea unless external change.
- Batched to one rAF. Source authority is immediate, visuals deferred.
- Scroll and selection preserved via `replaceProjection` pattern already in app.js.
- LLM stream: append batches to target `nodeId`, then parse target/ancestor.

## 7. UI layout and behavior

### 7.1 Top-level tabs

`[ Text ] [ ChatML ] [ Blocks ] [ Tree ]`

Split mode with divider is optional; tabs are the primary nav.

### 7.2 Text tab

Plain `<textarea>` showing authoritative source. Edits flow through
`applyEdit`. Cursor and scroll preserved.

### 7.3 ChatML tab

Shows message nodes and `<\|im_start\|>` nodes:

  - Each node is a foldable card.
  - Title line shows type, title, role attribute.
  - Body is a markdown-editable `<textarea>`.
    Edits go through `applyNodeEdit`.
  - Fold/unfold preserves collapse state across reparses.
  - Clicking a card scrolls the source textarea to the node's sourceRange.
  - Typing in source inside a message body updates the ChatML card body.

### 7.4 Blocks tab

Shows `codeFence`, `blockGroup`, and `block` nodes grouped by parent.

  - Leaf code fence: syntax-highlighted view over editable textarea body.
  - Non-leaf: foldable container; children rendered indented.
  - Filter by type: codeFence only, or all block-like nodes.
  - Same cross-panel click/scroll sync.

### 7.5 Tree tab

Full collapsible outline:

  - document
    - book
      - message
        - block
          - codeFence

Each row shows type icon, title, source range, child count, diagnostics.
Click selects node and focuses its body editor in ChatML/Blocks tabs.
No separate editor here; the tab is navigation.

### 7.6 Cross-panel sync

- Stable node ID selection across panels.
- Source selection -> deepest containing node -> highlight in ChatML/Blocks/Tree.
- Node selection -> highlight source range + scroll into view.

## 8. Implementation plan (file structure)

Phase order: correctness first, then performance, then polish.

### Phase 0: scaffold

```
js/
  syntax-profile.js      # presets, compiler, safe validation
  nested-parser.js       # stack parser, reconcile, diagnostics
  document-store.js      # PieceTable + edits (unchanged core)
  tree-index.js          # id/range lookup, ancestor queries
  document-backend.js    # source/tree transaction facade
  projections/
    source-view.js
    chatml-view.js
    blocks-view.js
    tree-view.js
  app.js                 # wiring + layout
```

### Phase 1: markdown-only tree parse

1. Implement `codeFence` rule in parser. Replace `scanStructure` with tree
   parser. Verify exact behavior with current sample docs.
2. Remove `PositionShiftIndex`. All offsets come from AST.
3. Add `DocNode` shape and reconcile with previous flat block ids (preserve
   `mappingValid, mappingStale` era naming if desired).
4. Replace `renderBlocks` with `renderNodeList(nodes, viewModule)`.
5. Add Text / Blocks / Tree tabs. Blocks tab shows only codeFence nodes.
6. Verify no regressions in source editing, debounced scan, save/load.

### Phase 2: ChatML profile

1. Add `im` (system/user/assistant) and `message` rules to profile.
2. Ensure ChatML tab appears with one card per message.
3. Body of `im` messages is markdown text body.
4. Add cross-panel selection sync.
5. Add diagnostics for unclosed `<\|im_start\|>`.

### Phase 3: block grouping

1. Add `blockGroup` and `block` rules.
2. Blocks tab groups by parent; foldable containers.
3. Add block type filtering.

### Phase 4: syntax configuration UX

1. Settings dialog: presets, live preview, export/import JSON profile.
2. Warn on conflicting matchers before saving.

### Phase 5: incremental + virtualized

1. Worker-based full parse (retain debounce).
2. Smallest-boundary incremental reparse.
3. Virtualized blocks/tree for >150 nodes.

### Phase 6: streaming + node ops

1. `applyNodeEdit` contract.
2. LLM append targeted by nodeId.
3. Audit full-document streaming path.

## 9. Test plan

### Parser unit tests

- Markdown fences, titles, language tags, four-or-more backticks.
- ChatML `<\|im_start\|>role` ... `<\|im_end\|>`.
- 3+ level `!!` / `@@` nesting.
- Markers inside code fences remain literal.
- Unclosed/stray/incompatible closes produce diagnostics, never drop content.
- CRLF and missing final newline preserved.
- Roundtrip: serialize(tree) === original source (byte equality).
- Profile validation rejects ambiguous rules.

### Editing tests

- Edit inside a nested leaf -> source and all projections reflect.
- Type an opener character-by-character; tree stays valid at every state.
- Delete a parent close; child becomes unclosed without lost text.
- Rename/move a node; stable IDs preserved.
- LLM stream append while another panel focused; no jank/loss.
- applyNodeEdit with stale nodeId is rejected.

### Performance targets

- Typing p95 main-thread edit work < 8 ms (100k chars, 1000 nodes).
- Full parse in worker < 100 ms at 1 MB.
- Keep mounted editable cards <= 150 via virtualization.
- Byte-for-byte source preservation.

### Regression gates

- Existing markdown-only sample opens with same block count/content.
- PieceTable edits unchanged per character.
- Any structural change runs full roundtrip suite before merge.

## 10. Rationale for key decisions

1. Stack parser over regex find: unambiguous same-marker nesting; O(n) vs
   O(types x lines); single-pass after line split.
2. Payload in opener, bare close: allows same-marker stacks like `!!` and `@@`
   without lookahead or ambiguity.
3. Absolute offsets from AST replaces PositionShiftIndex: correctness wins
   over theoretical incremental-update elegance. Keep it simple first.
4. PieceTable as sole authority: slot model serialization is safe only for flat
   prose/name/fence triples. Arbitrary nesting forces boundary bugs.
5. Node-level diagnostics, not parser exceptions: typing is incremental.
   Unclosed blocks must remain readable/editable.
6. Tabs over single tree panel: keeps bounded DOM and exposes each view with
   an editor that matches the node type (markdown, code, etc.).

## 11. Risks and mitigations

- Large docs freeze UI on full parse: worker + debounce + incremental subtree.
- DOM jank on 1000+ blocks: virtualization by phase 5.
- Profile ambiguity breaks parsing: compile-time validation in syntax-profile.js.
- Edit offsets stale after structural change: `applyNodeEdit` rejects stale;
   parser always authoritative.
- Regression on existing PieceBackend behavior: phase 1 validated byte-for-byte
   against current sample docs and existing scanStructure tests.
