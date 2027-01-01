# Multi-Mode Representation Layer — Implementation Plan

Target: `Z:\eds\js`

## Context
Inspected `Z:\eds\js\src/` (app.js, chatml-parser.js, piece-backend.js, slot-backend.js).
Inspected `Z:\eds\js\index.html`.
Goal is to add multi-mode representations (text / statistics / base64 / preview / fold-to-signatures / linked-file) for code blocks and inline image segments, while keeping ChatML model-generic and parser/backends untouched.

## Decisions (locked)

1. **ChatML is the current projection** — model-generic, no editor markers.
2. **Originals are immutable** — saved once per block/segment id, never overwritten.
3. **Mode state lives outside the backend** — DocumentPresenter owns ModeStore, OriginalsStore, DerivedCache.
4. **Mode switch mutates ChatML via backend.applyEdit** — restoring original text writes original back into ChatML.
5. **Persistence** — mode selections are persisted in `localStorage` (key: `editor-representation-modes`).
6. **Browser FS** — FileSystemRegistry is a stub in browser (Blob download for writes, no real `readFile`). Contract preserved for future Node/Electron swap.
7. **Parser/backends untouched** — zero changes to `chatml-parser.js`, `piece-backend.js`, `slot-backend.js`.
8. **Non-text blocks** — show static HTML projection div; `text` and `base64` modes show editable textarea.
9. **Inline image segments** — inside messages, each image is a segment with its own mode dropdown.

## Data Contracts

```ts
// DocumentPresenter (new file: src/presenter.js)
class DocumentPresenter {
  constructor(backend, opts = {})
  buildPlans(tree) -> { messages: EnrichedMessage[], blocks: EnrichedBlock[] }
  setMode(id, mode) -> void
  applyEditToBlock(id, localStart, localEnd, inserted) -> void
  applyEditToSegment(segmentId, localStart, localEnd, inserted) -> void
  getProjection(id) -> string
  getModeOptions(kind) -> Array<{ value, label }>
  
  // FS linking (browser stub)
  linkToFile(blockId, path) -> Promise<void>
  unlinkFile(blockId) -> void
  syncDirtyLinks() -> Promise<void>
  checkExternalChanges() -> Promise<Array<{ id, changed }>>
}

// EnrichedBlock
interface EnrichedBlock {
  id: string
  kind: string            // 'code' | 'image' | 'linked-file'
  mode: string            // 'text' | 'statistics' | 'base64' | 'preview' | 'fold' | 'linked-file'
  original: string        // from OriginalsStore
  projection: string      // rendered for UI (HTML or plain text)
  chatML: string          // text currently in backend at this range
  range: { start: number; end: number }
  editAllowed: boolean
  fsLink?: { path: string; dirty: boolean }
}

// EnrichedMessage (next section)

// Segment
interface MessageSegment {
  segmentId: string
  kind: 'text' | 'image'
  mode: string
  original: string
  projection: string
  chatML: string
  sub: Record<string, string>
  range: { start: number; end: number }   // relative to message body
  editAllowed: boolean
}
```

## New Files

1. **`src/segment-scanner.js`**
   - `SegmentScanner.scan(text)` → `ScanResult[]`
   - Regex: image markdown `!\[([^\]]*)\]\(([^)]+)\)`
   - Returns sorted segments with text gaps filled.

2. **`src/projectors.js`**
   - `ProjectorRegistry` — Map<string, Projector> keyed by `kind:mode`.
   - Built-in projectors:
     - `code:text` — pass-through
     - `code:statistics` — `len chars · lines lines`
     - `code:base64` — btoa(original), editable
     - `code:fold` — regex signature fold (def/class/interface/fn), readonly
     - `image:text` — original markdown
     - `image:preview` — original markdown + `<img>` in projection HTML
     - `image:base64` — markdown with data URL
     - `image:statistics` — file size / dims (browser stub returns "?")
     - `linked-file:text` — original text + linked badge in meta

3. **`src/presenter.js`**
   - `OriginalsStore` — Map<id,string> append-only
   - `ModeStore` — Map<id,string> + localStorage persistence
   - `FileSystemRegistry` — stub for browser, contract for future fs
   - `DocumentPresenter` — orchestrator listed above

## Modified Files

### `index.html`
Add before `app.js`:
```html
<script src="src/segment-scanner.js"></script>
<script src="src/projectors.js"></script>
<script src="src/presenter.js"></script>
```
Add CSS in `<style>`:
```css
.mode-select{font:800 9px ui-monospace,monospace;border:1px solid var(--line);padding:2px 4px;background:var(--panel);color:var(--ink);border-radius:2px;margin-left:8px}
.projection{padding:13px 15px;white-space:pre-wrap;overflow:auto;font:13px/1.65 SFMono-Regular,Consolas,monospace;background:transparent;min-height:40px}
.tag-linked{background:var(--accent);color:#fff}
```

### `src/app.js`
- `switchBackend` → instantiates/re-instantiates `DocumentPresenter(backend)`.
- `scheduleRender` → uses `presenter.buildPlans(tree)`; calls `presenter.getProjection(id)`.
- Replace `makeCard` with `makeBlockCard(plan)` and `makeMessageCard(plan)`.
- Add mode `<select>` in card head.
- `renderList` → branch on `kind === 'message'` vs `'block'`.
- `node()` lookup kept for `activeElement` guard.
- Input events call `presenter.applyEditToBlock(...)` or `presenter.applyEditToSegment(...)`.
- `known.set(area, area.value)` uses `presenter.getProjection(id)`.

## Step-by-Step Tasks

1. **`segment-scanner.js`** — pure function, easy to test manually.
2. **`projectors.js`** — ProjectorRegistry + 8 projectors. Keep all sync except where async (base64 derive) is clearly marked.
3. **`presenter.js`** — DocumentPresenter with all stores. `buildPlans` is the hot path; call it once per frame.
4. **`index.html`** — add scripts + `.mode-select` + `.projection` CSS.
5. **`app.js` integration** — swap `makeCard` for block/message builders, wire dropdown, wire input handlers through presenter.
6. **Validation** — mode switch round-trips; original survives; localStorage persists; benchmark still passes parser/backend contract.

## Open Questions / Non-Goals

- Non-goal: parsing protocol markers inside ChatML. ChatML remains pristine.
- Non-goal: async base64 loading in renderer for this pass — `ImageBase64Projector.derive` is async; `DocumentPresenter` returns the already-cached derived value synchronously on subsequent frames.
- Editorial: `fold-to-signatures` is included; if undesired it maps to `text`.

## Validation

- `node --check src/presenter.js src/projectors.js src/segment-scanner.js`
- Open `index.html`:
  - Switch code block to Statistics → ChatML becomes condensed string.
  - Switch back → original restored from OriginalsStore.
  - Add `
![img](path)
` to a message → segment detected, mode dropdown appears.
  - Reload → modes persist from localStorage.
  - Benchmark (piece/slot) still produces same message/block/card counts (parser/backend untouched).
- `grep -R -n -I --exclude-dir=.git -- "$(printf '\\074')$(printf '\\174')" .` → zero matches outside parser assembly rules.
