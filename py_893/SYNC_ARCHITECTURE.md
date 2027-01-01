# Python 88 synchronization notes

This directory is the Python implementation of the Rust 88 message-first
backend.

## Hot path

```text
source/message edit
  -> message range lookup
  -> MessageBuffer.splice()
  -> shift cached absolute/block ranges
  -> invalidate ChatML/tree views
```

No ChatML parse is performed by a message-relative edit. A source edit that is
inside a previously parsed message uses the same path. The serializer is only
materialized when `text()`, `tree()`, `scan()`, or JSON output is requested.

## Structural path

Edits to message markers, roles, fences, the prologue, or inter-message gaps
cannot be represented by a body splice. Those edits serialize the current view,
apply the edit, and rebuild `Message[]` while retaining the parser's stable IDs
where possible.

## Compatibility

`py_78` remains the string-backed baseline used by the comparison harness. Both
versions expose `MessageBackend`, `PieceBackend`, and `SlotBackend`, so the same
script can validate exact final text and compare medians/p95 values.

The GUI stress runner uses Rust's compact `full-12 (scale 1)` scenario. It
exercises all three backends and finishes with the same 8 visible completed
blocks and 6 messages while using roughly half the previous streamed work.
