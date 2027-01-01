# ChatML / messages / blocks editor

Open `index.html` in a browser. There is no build step and no package dependency.

## Modules

```text
index.html          UI shell, backend/layout controls, three projections
piece-backend.js    direct PieceTable text store
slot-backend.js     queued SyncPump text store
chatml-parser.js    one shared ChatML + Markdown-fence parser
app.js              one shared projection/editing GUI
test-backends.mjs   backend parity smoke test
```

The parser is intentionally independent of the text storage backend. Switching the backend preserves the source document, then the same parser supplies the source, message, and block projections. There is no backend-specific ChatML parsing or card rendering.

## Supported structural syntax

The document format uses ChatML start/end directives. They are HTML-escaped here to avoid unsafe protocol markers in repository source:

```text
&lt;|im_start|&gt;system
Markdown message body.

```js
const inside = "this message";
```
&lt;|im_end|&gt;
```

- Directives are recognized only at line start.
- Markdown fences are recognized only within a message body.
- Backtick and tilde fences with three or more markers work; a close needs the same marker and at least the opening length.
- Incomplete structures remain editable and are reported by the status bar.

## GUI controls

- **PieceTable / SyncPump** selects the swappable text backend.
- **Text / Split / Messages / Blocks** selects the available projection layout.
- **Reset** restores the sample document.
- **Bench** opens a visual system benchmark and runs each workload against both backends.

### System benchmark workloads

The benchmark intentionally uses the existing shared parser and mounted UI cards; it is not parser-agnostic and is not a storage-only microbenchmark.

- **ChatML stream into code block** appends generated text to a currently parsed fenced block, renders after every configured batch, and validates the final message/block/card counts.
- **ChatML parse and card mount** loads a generated document containing messages and fenced blocks, then measures parsing plus actual editable-card mounting.
- **Structural message typing** appends complete generated message structures in batches, exercising repeated structural parsing and keyed card reconciliation.

Each result reports total wall time, source size, edit batches, frame percentiles, parsed counts, mounted card counts, and validation status. The original document/backend/layout is restored afterward.

## Protocol-marker safety

Some LLM transports treat a literal ChatML directive in a source file as a protocol token. The parser and GUI assemble directive delimiters at runtime from character codes. Do not introduce literal protocol directives in source, comments, documentation, fixtures, or tool output; follow the repository-wide `AGENTS.md` rules.

## Performance approach

- One source buffer is authoritative; cards hold only source ranges.
- The parser runs once per animation frame after edits and is shared by both backends.
- Existing cards are keyed and retained, so normal typing does not detach the focused textarea or lose its caret.
- The direct backend uses a PieceTable. The pumped backend batches queued source edits then runs the same parser/projection pass.

This is at least comparable to the previous editor's flat full-document Markdown scan: it is one linear scan per visual frame, rather than one separate scan per panel or backend. For very large documents, the next optimization is an incremental enclosing-message parse plus virtualized cards; avoid duplicating parser logic in a backend.

## Validate

```sh
node js2/test-backends.mjs
node --check js2/app.js
```
