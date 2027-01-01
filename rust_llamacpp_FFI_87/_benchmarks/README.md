# Speed Benchmark

Append-only CSV of per-turn generation metrics, plus a Python plotter.

## CSV format

`_benchmarks/speed_history.csv` is written after completed generation turns from:

- local FFI / llama.cpp generation,
- console chat,
- HTTP API providers such as LM Studio, Ollama, llama.cpp server, Kilo Gateway,
- the Rust OpenAI-compatible bridge on `127.0.0.1:1232`.

API providers often do not return token counts. For that reason the CSV always
stores **symbols per second** (`symbols_s`, also mirrored as `chars_s`) even when
`tok_s` is unknown/zero. When providers return `usage` or `timings`, the app
stores available prompt/completion token counts and preserves provider timing JSON
in `extra_stats`.

Current columns:

| Column | Description |
|---|---|
| ts | Unix epoch seconds |
| provider | `llama_cpp_console`, `http_api`, `lmstudio`, `ollama`, `gpui_text_editor_server`, etc. |
| model | Model id/path stem when known |
| peak_ctx | Peak context/token count when known, otherwise `0` for token-less API rows |
| gen_tokens | Generated/completion tokens if known |
| prefill_tokens | Prompt/prefill tokens if known |
| t_decode_ms | Provider decode time when returned, else measured wall time |
| tok_s | Tokens per second if known |
| symbols_s | Unicode symbols per second (works for every provider) |
| chars_s | Backward-compatible alias for `symbols_s` |
| chars_per_tok | Symbols per generated token if token count is known |
| prompt_chars | Prompt symbols/chars sent by the app |
| prompt_tokens | Prompt tokens if known |
| ctx | Resolved context size for FFI rows |
| gpu_layers | GPU layers for FFI rows |
| quant | Quantization tag for local GGUF, `api` for HTTP providers |
| reasoning | Whether reasoning mode/family was detected |
| kv_cache_type | FFI cache type, when known |
| flash_attn | FFI flash-attention flag |
| extra_stats | Provider-returned usage/timing JSON or parsed final-message stats |

## Plotting

Requires `matplotlib`:

```bash
pip install matplotlib
python _benchmarks/plot_speed_benchmark.py                         # tok/s + symbols/s
python _benchmarks/plot_speed_benchmark.py --metric symbols_s      # API-friendly speed
python _benchmarks/plot_speed_benchmark.py --save speed.png
python _benchmarks/plot_speed_benchmark.py --group-by provider
python _benchmarks/plot_speed_benchmark.py --group-by quant
```

Group-by options: `provider`, `model`, `gpu_layers`, `quant`, `reasoning`,
`kv_cache_type`, `flash_attn`.

## Toolbar button

The "📊 Plot Speed" toolbar button launches the plotter directly.

## Notes

- Console rows are collected in memory and serialized on graceful app exit (`exit`, `quit`, or EOF). The Rust HTTP server flushes after each request because it is commonly stopped with Ctrl+C.
- Local decode loops use in-memory accumulators for live status and then append a row.
- HTTP/API rows use provider `usage`/`timings` when available and measured wall time otherwise. If a provider-specific path returns no stats, console chat records a fallback wall-time `symbols_s` row.
