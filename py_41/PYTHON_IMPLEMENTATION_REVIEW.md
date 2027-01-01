# Python implementation review

## Review outcome

The draft has the right central invariant: the serialized ChatML document stays
as the only mutable document authority, while reversible editor state lives
out-of-band. It needed several implementation-level decisions before it was
safe to build:

1. **Block identity is only live-session identity.** The existing PieceTable,
   Slot backend, and ChatML parser allocate IDs differently. Persistent cache
   entries must therefore be reattached only after the host independently
   verifies that a live block is the intended block. The implementation never
   writes identity markers into ChatML.
2. **Not every projection can merge arbitrary edits.** Statistics are derived
   and reject edits. Python signatures permit only a conservative source-order
   header merge. This is safer than silently treating a changed summary as
   source code.
3. **Image conversion is explicit about document mutation.** The implementation
   accepts data URLs, working-folder paths, existing absolute local files, and
   bounded HTTP(S) image fetches with a session cache. Converting to Base64 is
   read-only with respect to disk; `save_image_to_path` is the explicit write
   operation.
4. **File synchronization needs a conflict boundary.** Disk changes are found
   using SHA-256 digests and returned as pending changes. They are applied only
   through `accept_external_change`; polling never overwrites the document.
5. **Path scope is a security contract.** Relative paths are confined to the
   configured working root. Existing absolute local files are allowed outside
   it; creating a new external target still requires `allow_external=True`.
   Writes are atomic replacement writes.

## Delivered modules

- `py_ma/src/projections.py`
  - full, statistics, Python-signature, preview, and Base64 projections
  - data URL validation, local image metadata (PNG/GIF/JPEG/WebP), size limits
  - no automatic network access
- `py_ma/src/originals_store.py`
  - in-memory or atomic JSON-backed original-content cache
- `py_ma/src/file_system_registry.py`
  - persistent bindings, root containment, existing-absolute-file support,
    digest conflict detection, and atomic text/binary writes
- `py_ma/src/telemetry.py`
  - dependency-free JSON-lines console events for projection, binding, and
    external-conflict operations
- `py_ma/src/projection_manager.py`
  - backend-neutral coordinator for the current PieceTable and Slot backends
  - all text mutation is routed through `backend.apply_edit`

## Supported workflow

1. Construct a `ProjectionManager` with an existing backend and working root.
2. Call `apply(block_id, ProjectionType.SIGNATURES)` or another projection.
3. Call `restore(block_id)` to restore the full form; valid folded Python
   header edits are merged into that full form.
4. Call `link_to_file`, `sync_to_disk`, `poll_file_changes`, and then
   `accept_external_change` for explicit disk synchronization.
5. For image blocks, use `apply(..., ProjectionType.BASE64)` and
   `save_image_to_path` when a file must be created.

The Tk GUI is now wired to this layer: every code-block card has a projection
picker plus `LINK` and `SYNC` actions, while the top bar's `FILES` action
reviews pending external changes before importing them. See
`GUI_AND_BACKEND_REVIEW.md` for the checked stale-ID and Slot offset findings.
