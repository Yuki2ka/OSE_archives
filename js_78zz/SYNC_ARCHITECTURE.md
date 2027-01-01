# JavaScript 78 synchronization baseline

`js_78` is kept as the comparison baseline for the Rust 88 port. Its
`MessageBackend` already treats `Message[]` as the semantic authority, but
message bodies use ordinary JavaScript strings. The 88 copy adds the
UTF-16-aware `MessageBuffer`, warm absolute-range routing, and the streaming
append tail.

The benchmark launcher is available from either version directory:

```bash
node js_78/compare/benchmark_versions.mjs --quick
```

A small SyncPump queue-compaction bug was also fixed in this baseline: after a
consumed prefix is drained, the prefix is now removed instead of replayed.
