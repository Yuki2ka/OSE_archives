/* OpenAI-compatible LLM provider discovery and chat completion.
 *
 * Port of py_70/src/llm_provider.py.  Provider-neutral: it speaks the
 * `/v1/chat/completions` shape that LM Studio, Ollama, llama.cpp server, and
 * the Kilo gateway all expose.  No FFI, no llama.cpp binding.
 *
 * Browser notes: discovery probes 127.0.0.1 endpoints with a short timeout and
 * silently tolerates the CORS/connection failures that a not-running server
 * produces.  Selected providers persist in localStorage, which is the
 * browser's equivalent of the `_models/*.provider.json` files the Python GUI
 * writes.
 */
(() => {
'use strict';

const KILO_GATEWAY_URL = 'https://api.kilo.ai/api/gateway';
const KILO_HEADERS = { 'HTTP-Referer': 'https://kilo.ai/', 'X-Title': 'Kilo Code' };
const STORAGE_KEY = 'singletext.providers.v70';

const LOCAL_PROBES = [
  { providerType: 'lmstudio', name: 'LM Studio', base: 'http://127.0.0.1:1234', endpoint: '/v1/models' },
  { providerType: 'ollama', name: 'Ollama', base: 'http://127.0.0.1:11434', endpoint: '/api/tags' },
  { providerType: 'llamacpp', name: 'llama.cpp server', base: 'http://127.0.0.1:8080', endpoint: '/v1/models' },
];

class LlmMessage {
  constructor(role, content) { this.role = role; this.content = content; }
}

class ProviderInfo {
  constructor({ id, providerType, name, baseUrl, model, apiKey = '', online = false, stream = true, virtual = true }) {
    this.id = id;
    this.providerType = providerType;
    this.name = name;
    this.baseUrl = baseUrl;
    this.model = model;
    this.apiKey = apiKey;
    this.online = online;
    this.stream = stream;
    this.virtual = virtual;
  }
  get displayLabel() { return `${this.name} / ${this.model} (${this.online ? 'online' : 'local'})`; }
}

/* One row of the models list (mirrors py_76's ModelSource / rust ModelSourceItem). */
class ModelSource {
  constructor({ source, name, endpoint, detail }) {
    this.source = source;   // 'saved' | 'local:http...' | 'kilo'
    this.name = name;
    this.endpoint = endpoint;
    this.detail = detail;
  }
}

/* Feature surface: this browser build has NO llama.cpp FFI, so GGUF models are
 * never usable/advertised — only HTTP servers + the Kilo gateway. */
function llmFeatures() {
  return { ffi: false, gguf: false, http: true, online: true };
}

async function httpJson(method, url, { payload = null, headers = {}, timeoutMs = 5000 } = {}) {
  showFileCorsAlertIfNeeded();
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const response = await fetch(url, {
      method,
      headers: payload ? { 'Content-Type': 'application/json', ...headers } : headers,
      body: payload ? JSON.stringify(payload) : undefined,
      signal: controller.signal,
    });
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    return await response.json();
  } finally {
    clearTimeout(timer);
  }
}

function showFileCorsAlertIfNeeded() {
  if ((location.protocol === 'file:' || location.origin === 'null') && !window._lmStudioCorsAlertShown) {
    window._lmStudioCorsAlertShown = true;
    alert('Browser block call from file://  because of CORS.\n\n' +
'To make local API work:\n\n' +
'1. In case of LM Studio open Developer / local server / Server setings button.\n' +
'2. Enable CORS\n' +
'3. Restart the server');
  }
}

class LlmProviderManager {
  constructor({ includeOnline = 'ask' } = {}) {
    this.includeOnline = includeOnline;
    this.providers = [];
    this.active = this.loadFirstSaved();
    // "server" toggle mirroring the models menu item 3.
    this.serverEnabled = false;
    this.modelCount = 0;
    this.modelSources = [];
    // True while the background model-source scan (started by the models
    // menu) is still running: the label shows "{scanning... wait for scan
    // end}" and option 1 blocks on `scanPromise` until it finishes.
    this.modelScanning = false;
    this.scanPromise = null;
  }

  async discover({ includeOnline = null } = {}) {
    const include = this._shouldIncludeOnline(includeOnline);
    // Saved providers first: they are persisted, not virtual.
    const providers = [...this.savedProviders()];
    const settled = await Promise.all(LOCAL_PROBES.map(probe => this._probeLocal(probe)));
    providers.push(...settled.flat());
    if (include) providers.push(...await this._onlineModels());

    const seen = new Set();
    const unique = [];
    for (const provider of providers) {
      if (seen.has(provider.id)) continue;
      seen.add(provider.id);
      unique.push(provider);
    }
    this.providers = unique;
    if (!this.active && unique.length) this.active = unique[0];
    await this.refreshModelSources(include);
    return unique;
  }

  /* ── Background scan + blocking wait (models menu item [*]) ────── */

  /* Kick off discovery of model sources in the background; the models menu
   * shows "{scanning... wait for scan end}" until `scanPromise` settles. */
  startBackgroundScan({ includeOnline = true } = {}) {
    if (this.scanPromise) return this.scanPromise;
    this.modelScanning = true;
    this.scanPromise = this.discoverModelSources({ includeOnline })
      .then(sources => { this.modelCount = sources.length; return sources; })
      .catch(() => { this.modelCount = 0; return []; })
      .finally(() => { this.modelScanning = false; });
    return this.scanPromise;
  }

  /* Block until the background scan settles (or a timeout). Returns true if
   * the scan completed (or was never running). */
  async waitModelScan(timeoutMs = 15000) {
    if (!this.scanPromise) {
      if (!this.providers.length) await this.discover({ includeOnline: true });
      return true;
    }
    let timer;
    try {
      await Promise.race([
        this.scanPromise,
        new Promise((resolve) => { timer = setTimeout(resolve, timeoutMs); }),
      ]);
    } finally {
      clearTimeout(timer);
    }
    if (this.modelScanning) return false;
    return true;
  }

  /* ── Models list (menu source data) ─────────────────────────────── */

  /* All model sources usable in THIS build (no FFI -> no gguf): saved
   * provider configs, reachable local HTTP servers, Kilo gateway models. */
  async discoverModelSources({ includeOnline = null } = {}) {
    const sources = [];
    for (const provider of this.savedProviders()) {
      sources.push(new ModelSource({
        source: 'saved',
        name: provider.name,
        endpoint: provider.baseUrl,
        detail: provider.model,
      }));
    }
    const settled = await Promise.all(LOCAL_PROBES.map(probe => this._probeSource(probe)));
    for (const source of settled) {
      if (source) sources.push(source);
    }
    if (this._shouldIncludeOnline(includeOnline)) {
      const online = await this._onlineModels();
      for (const provider of online) {
        sources.push(new ModelSource({
          source: 'kilo',
          name: `Kilo Gateway / ${provider.model}`,
          endpoint: KILO_GATEWAY_URL,
          detail: provider.model,
        }));
      }
    }
    this.modelSources = sources;
    this.modelCount = sources.length;
    return sources;
  }

  async _probeSource({ providerType, name, base, endpoint }) {
let data;
    try {
      data = await httpJson('GET', base.replace(/\/+$/, '') + endpoint, { timeoutMs: 1200 });
    } catch (error) { return null; }
    let model = '';
    if (providerType === 'ollama') {
      const first = (data.models || []).find(item => item.name || item.model);
      model = String((first && (first.name || first.model)) || '');
    } else {
      const first = (data.data || []).find(item => item.id);
      model = String((first && first.id) || '');
    }
    return new ModelSource({ source: `local:${base}`, name, endpoint: base, detail: model || 'default' });
  }

  /* Noise-free, sectioned, selectable list (mirrors rust_llamacpp_FFI's
   * provider selector). Indexes match `this.providers` order:
   *
   *     Available models (12 found):
   *
   *       ------ online - Kilo Gateway ------
   *
   *       [*] kilo-auto/free
   *       [2] stepfun/step-3.7-flash:free
   */
  formatSelectableList() {
    const providers = this.providers.length ? this.providers : [];
    const lines = [`Available models (${providers.length} found):`, ''];
    let lastSection = null;
    for (let i = 0; i < providers.length; i++) {
      const provider = providers[i];
      const section = provider.online
        ? 'online - Kilo Gateway'
        : `local - ${provider.name} (${provider.baseUrl})`;
      if (section !== lastSection) {
        lines.push(`  ------ ${section} ------`, '');
        lastSection = section;
      }
      lines.push(`  ${i === 0 ? '[*]' : `[${i + 1}]`} ${provider.model}`);
    }
    if (!providers.length) lines.push('  (no providers found)');
    return lines.join('\n');
  }

  /* Activate `this.providers[index]` and persist it (localStorage always;
   * a real _models/*.provider.json when the caller passes an adapter). */
  async activateByIndex(index, { adapter = null } = {}) {
    const providers = this.providers.length ? this.providers : await this.discover({ includeOnline: true });
    const provider = providers[index];
    if (!provider) return null;
    this.saveProvider(provider);
    if (adapter && adapter.capabilities && adapter.capabilities().canWrite) {
      try {
        await adapter.writeText(`_models/${safeFileId(provider.id)}.provider.json`, JSON.stringify({ ...provider, virtual: false }, null, 2));
      } catch (error) { /* localStorage fallback is enough */ }
    }
    return provider;
  }

  async refreshModelSources(includeOnline = null) {
    await this.discoverModelSources({ includeOnline });
  }

  /* ── Server toggle (models menu item 3) ─────────────────────────── */

  async enableServer({ includeOnline = true } = {}) {
    const providers = await this.discover({ includeOnline });
    this.serverEnabled = true;
    if (providers.length) this.active = providers[0];
    return `server enabled: ${providers.length} provider(s) found`;
  }

  disableServer() {
    this.serverEnabled = false;
    this.active = null;
    return 'server disabled (mock provider selected)';
  }

  /* ── Add model by path (models menu item 2) ─────────────────────── */

  /* Register a provider config from a path string (browser: the user types a
   * path relative to the picked folder, or pastes raw JSON).
   * No FFI in this build: .gguf / companion .toml are rejected. */
  async addModelByPath(pathText, { adapter = null, rootDir = '_models' } = {}) {
    const path = String(pathText || '').trim().replace(/^["']|["']$/g, '');
    if (!path) throw new Error('add model by path: empty path');
    const lower = path.toLowerCase();
    if (lower.endsWith('.gguf')) {
      throw new Error('GGUF models need the llama.cpp FFI, which this build does not include. Add a .provider.json instead.');
    }
    if (lower.endsWith('.toml')) {
      throw new Error('Companion .toml model configs need the llama.cpp FFI. Add a .provider.json (HTTP provider) instead.');
    }
    let payload = null;
    if (lower.endsWith('.json') && adapter) {
      const text = await adapter.readText(path);
      payload = JSON.parse(text);
    } else {
      // Allow pasting the JSON config directly.
      try { payload = JSON.parse(path); } catch (error) { /* not JSON */ }
    }
    if (!payload) {
      throw new Error(`cannot read provider config from '${path}'; pick a folder first or paste JSON`);
    }
    let provider;
    if (payload.id && payload.baseUrl) {
      provider = new ProviderInfo(payload);
    } else {
      provider = new ProviderInfo({
        id: payload.id || payload.name || 'custom',
        providerType: payload.providerType || 'openai',
        name: payload.name || 'Custom',
        baseUrl: payload.baseUrl || payload.endpoint || '',
        model: payload.model || payload.modelName || '',
        apiKey: payload.apiKey || '',
        online: Boolean(payload.online),
        stream: payload.stream !== false,
      });
    }
    if (!provider.baseUrl || !provider.model) {
      throw new Error(`${path} is not a provider config (missing base_url/model)`);
    }
    const saved = this.saveProvider(provider);
    // Persist to a real file when a folder root is picked.
    if (adapter) {
      try {
        await adapter.writeText(`${rootDir}/${safeFileId(provider.id)}.provider.json`, JSON.stringify({ ...provider, virtual: false }, null, 2));
      } catch (error) {
        // localStorage fallback is enough; don't fail the add.
      }
    }
    await this.refreshModelSources();
    return `added model by path: ${saved.name} (${saved.baseUrl})`;
  }

  select(provider) {
    this.active = provider instanceof ProviderInfo ? provider : new ProviderInfo(provider);
    return this.active;
  }

  saveProvider(provider) {
    const payload = { ...provider, virtual: false };
    const saved = this._savedProviders();
    saved[payload.id] = payload;
    try {
      globalThis.localStorage?.setItem(STORAGE_KEY, JSON.stringify({ version: 1, providers: saved }));
    } catch (error) { /* private mode: session-only selection is still valid */ }
    this.active = new ProviderInfo(payload);
    return this.active;
  }

  savedProviders() {
    return Object.values(this._savedProviders()).map(payload => new ProviderInfo(payload));
  }

  loadFirstSaved() {
    const saved = Object.values(this._savedProviders());
    return saved.length ? new ProviderInfo(saved[0]) : null;
  }

  forgetProvider(id) {
    const saved = this._savedProviders();
    delete saved[id];
    try {
      globalThis.localStorage?.setItem(STORAGE_KEY, JSON.stringify({ version: 1, providers: saved }));
    } catch (error) { /* ignore */ }
    if (this.active && this.active.id === id) this.active = this.loadFirstSaved();
  }

  /* Run a chat completion.  `onToken` receives incremental deltas when the
   * provider streams; the resolved value is always the full text. */
  async completeChat(messages, { provider = null, onToken = null, signal = null } = {}) {
    const target = provider || this.active;
    if (!target) throw new Error('no LLM provider selected; use MODELS to discover one');

    showFileCorsAlertIfNeeded();

    const payloadMessages = [...messages].map(m => ({ role: m.role, content: m.content }));
    const payload = { model: target.model, messages: payloadMessages, stream: Boolean(target.stream) };
    const url = target.baseUrl.replace(/\/+$/, '') + '/v1/chat/completions';
    const headers = { 'Content-Type': 'application/json' };
    if (target.apiKey) headers.Authorization = `Bearer ${target.apiKey}`;
    if (target.online) Object.assign(headers, KILO_HEADERS);

    const response = await fetch(url, { method: 'POST', headers, body: JSON.stringify(payload), signal });
    if (!response.ok) throw new Error(`${target.name}: HTTP ${response.status} ${await response.text()}`);
    if (!target.stream || !response.body) {
      const data = await response.json();
      const content = data?.choices?.[0]?.message?.content || '';
      if (onToken && content) onToken(content);
      return content;
    }
    return this._readSseStream(response, onToken);
  }
  async _readSseStream(response, onToken) {
    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    const output = [];
    let buffer = '';
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      buffer += decoder.decode(value, { stream: true });
      // Server-sent events arrive as `data: {...}` lines; the last fragment in
      // the buffer may be incomplete, so keep it for the next chunk.
      const lines = buffer.split('\n');
      buffer = lines.pop() || '';
      for (const raw of lines) {
        const line = raw.trim();
        if (!line.startsWith('data:')) continue;
        const chunk = line.slice(5).trim();
        if (chunk === '[DONE]') return output.join('');
        let delta = '';
        try {
          delta = JSON.parse(chunk)?.choices?.[0]?.delta?.content || '';
        } catch (error) { delta = ''; }
        if (delta) {
          output.push(delta);
          if (onToken) onToken(delta);
        }
      }
    }
    return output.join('');
  }

  async _probeLocal({ providerType, name, base, endpoint }) {
    let data;
    try {
      data = await httpJson('GET', base.replace(/\/+$/, '') + endpoint, { timeoutMs: 1200 });
    } catch (error) {
      return [];
    }
    let models = [];
    if (providerType === 'ollama') {
      models = (data.models || []).map(item => String(item.name || item.model || ''));
    } else {
      models = (data.data || []).map(item => String(item.id || ''));
    }
    return models.filter(Boolean).map(model => new ProviderInfo({
      id: `${providerType}:${model}`,
      providerType,
      name,
      baseUrl: base.replace(/\/+$/, ''),
      model,
      apiKey: 'lm-studio',
      online: false,
    }));
  }

  async _onlineModels() {
    const apiKey = this.kiloApiKey || 'anonymous';
    let models;
    try {
      const data = await httpJson('GET', KILO_GATEWAY_URL.replace(/\/+$/, '') + '/models', {
        headers: { ...KILO_HEADERS, Authorization: `Bearer ${apiKey}` },
        timeoutMs: 5000,
      });
      // Hermes-style strict filter: free models only.
      models = (data.data || []).filter(item => item.isFree === true).map(item => String(item.id || ''));
    } catch (error) {
      models = [this.kiloModel || 'tencent/hy3:free'];
    }
    return models.filter(Boolean).map(model => new ProviderInfo({
      id: `kilo:${model}`,
      providerType: 'online',
      name: 'Kilo Gateway',
      baseUrl: KILO_GATEWAY_URL,
      model,
      apiKey,
      online: true,
    }));
  }

  _savedProviders() {
    try {
      const raw = JSON.parse(globalThis.localStorage?.getItem(STORAGE_KEY) || 'null');
      return (raw && raw.version === 1 && raw.providers) ? raw.providers : {};
    } catch (error) {
      return {};
    }
  }

  _shouldIncludeOnline(includeOnline) {
    if (includeOnline !== null && includeOnline !== undefined) return Boolean(includeOnline);
    if (typeof this.includeOnline === 'boolean') return this.includeOnline;
    return Boolean(this.kiloApiKey || this.kiloModel);
  }
}

function safeFileId(value) {
  return String(value || 'provider').replace(/[^A-Za-z0-9_.-]+/g, '_').replace(/^_+|_+$/g, '') || 'provider';
}

window.LlmProvider = {
  LlmMessage,
  ProviderInfo,
  ModelSource,
  LlmProviderManager,
  KILO_GATEWAY_URL,
  features: llmFeatures,
};
})();
