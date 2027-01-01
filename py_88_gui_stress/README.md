# SingleText / ChatML — Python 88

Python 88 is the message-first port of the synchronization architecture in
`rust_88`. It is copied from `py_78`, but its `MessageBackend` now stores each
message body in `src/message_buffer.py` instead of rebuilding a complete Python
string for every message edit.

## Authority and views

- `ChatDocument.messages` is the only authored state.
- `MessageBuffer` is the per-message mutable body store.
- ChatML, the parse tree, fenced-block ranges, and projection data are derived
  views and are invalidated lazily.
- Absolute edits inside a warm message range route directly to that message;
  edits touching a role, opener/closer, prologue, or inter-message text take
  the structural rebuild path.
- Message IDs, inter-message trailing text, and the document prologue survive
  serialization, reorder, and deletion.

The compatibility surface remains the same as Python 78:

```python
from src.chat_document import MessageBackend

backend = MessageBackend()
backend.reset("<|im_start|>user\\nhello\\n<|im_end|>\\n")
message = backend.messages[0]
backend.edit_message_content(message.id, message.content_len, message.content_len, " world")
print(backend.text())
```

`Message.content` is still available as a string property for GUI/provider code;
hot paths should use `content_len`, `content_slice`, and
`edit_message_content`.

## Tests and benchmarks

```bash
python3 -m pytest -q py_88/tests
python3 py_88/compare/benchmark_versions.py --quick
python3 py_88/compare/benchmark_versions.py --tokens 4000 --reps 5
```

The benchmark compares `py_78` and `py_88` MessageStore implementations and
runs PieceTable and SyncPump as controls. It validates the complete serialized
text after every measured scenario. Results are written to
`py_88/compare/benchmark_results/`.

The GUI stress button follows Rust's compact `full-12 (scale 1)` scenario.
It leaves 6 messages and 8 visible completed blocks on MessageStore,
PieceTable, and SyncPump while using roughly half the previous streamed work.

The result is workload-dependent: Python's C-optimized string concatenation can
beat a pure-Python gap buffer for short bodies, while the message architecture
wins by avoiding whole-document parse/reconcile work on source edits. Treat the
included measurements as the baseline for this machine rather than a universal
claim.
