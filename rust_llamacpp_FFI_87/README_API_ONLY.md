# External-API-only builds

These targets have their own manifests and lockfiles. Neither manifest contains
`llama-cpp-4` or `llama-cpp-sys-4`, so they do not resolve, download, compile,
or link llama.cpp, CUDA, or GGUF support.

## Targets

```powershell
python build-api-console.py
python build-and-run-api-console.py
python build-api-gui.py
python build-and-run-api-gui.py
```

All artifacts are written to the repository's shared `target/` directory.
Each independent manifest keeps its own lockfile:

- `api-console/Cargo.lock`
- `api-gui/Cargo.lock`

## API console configuration

The console sends OpenAI-compatible `POST /v1/chat/completions` requests.
Set these before starting it, or use its `/set-*` commands:

```powershell
$env:LLM_BASE_URL = 'http://127.0.0.1:1234'
$env:LLM_MODEL = 'your-loaded-model'
$env:LLM_API_KEY = 'optional-api-key'
python build-and-run-api-console.py
```

For Kilo, `KILO_API_KEY` is also accepted. The console supports `/status`,
`/set-url URL`, `/set-model NAME`, `/set-key KEY`, and `/quit`.

## API provider TOML in `_models`

The shared GUI's Models browser accepts API provider TOML files in `_models`.
They replace GGUF selection in API-only mode:

```toml
# _models/local-lmstudio.provider.toml
base_url = "http://127.0.0.1:1234"
model = "my-loaded-model"
# Optional: name of an environment variable, never the secret itself.
api_key_env = "LLM_API_KEY"
```

Selecting the file updates the same persisted settings/card used by the GUI.

The ChatML/Stat preview remains available in API mode. Since an external
provider owns its prompt template/tokenizer, the displayed role transcript and
token count are explicitly provider-neutral estimates (currently roughly one
token per four Unicode characters), not an assertion of server-side token use.
