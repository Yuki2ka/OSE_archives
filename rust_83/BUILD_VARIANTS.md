# Build/run variants

All Python wrappers call `build.py`, which forwards to Cargo and forces a single target directory:

```text
rust_80/target
```

The root workspace contains only `core`, `console`, and `eframe-frontend`. `gpui-frontend` is excluded and has its own manifest so eframe/API builds never resolve or fetch Zed/GPUI git dependencies.

| Script | Features | Expected heavy deps |
|---|---|---|
| `build-and-run-console.py` | none | no GUI, no HTTP, no llama.cpp |
| `build-and-run-api-console.py` | `http-api` | HTTP only; no GUI, no llama.cpp |
| `build-and-run-ffi-console.py` | `llama-cpp` | llama.cpp only; no GUI |
| `build-and-run-server.py` | `local-server,http-api` | local-server implies llama.cpp |
| `build-and-run-gpui-api.py` | GPUI manifest + `http-api` | GPUI/Zed + HTTP; no llama.cpp |
| `build-and-run-gpui-ffi.py` | GPUI manifest + `llama-cpp,http-api` | GPUI/Zed + llama.cpp |
| `build-and-run-eframe-api.py` | `singletext-eframe` + `http-api` | eframe + HTTP; no Zed, no llama.cpp |
| `build-and-run-eframe-ffi.py` | `singletext-eframe` + `llama-cpp,http-api` | eframe + llama.cpp; no Zed |

Examples:

```bash
python build-and-run-console.py -- --mock --send "hello"
python build-and-run-api-console.py -- --api http://127.0.0.1:1234 local-model --send "hello"
python build-and-run-eframe-api.py
```

GUI variants have a `▲ Console` / `▼ Console` toolbar button. On Windows it shows/hides a native console and starts a REPL thread. Plain text typed in that console creates a fresh `user` message in the canonical document and enters the same core LLM path as the GUI SEND button. Assistant deltas stream back to the console through the shared `ConsoleHub`. `@@` opens the numbered core menu; while it is open, subsequent console lines are menu answers, not user messages. Request statistics are collected in both HTTP/API and local llama modes (`provider_reported` usage for APIs when returned, `exact` local llama counts, otherwise explicit `estimated` fallback) and can be flushed with `@@ stats PATH`.

Note: this sandbox has no Cargo toolchain installed, so the scripts were not executed here. They are intentionally thin wrappers around Cargo package/feature selection.
