/* OpenAI-compatible LLM provider discovery and chat completion.
 *
 * Port of py_70/src/llm_provider.py.  Provider-neutral: it speaks the
 * `/v1/chat/completions` shape that LM Studio, Ollama, llama.cpp server, and
 * the Kilo gateway all expose.  No FFI, no llama.cpp binding.
 *
 * Browser notes: discovery probes localhost endpoints with a short timeout and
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

async function httpJson(method, url, { payload = null, headers = {}, timeoutMs = 5000 } = {}) {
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

class LlmProviderManager {
  constructor({ includeOnline = 'ask' } = {}) {
    this.includeOnline = includeOnline;
    this.providers = [];
    this.active = this.loadFirstSaved();
  }

  async discover({ includeOnline = null } = {}) {
    const include = this._shouldIncludeOnline(includeOnline);
    const settled = await Promise.all(LOCAL_PROBES.map(probe => this._probeLocal(probe)));
    const providers = settled.flat();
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
    return unique;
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
      return []; // not running, or blocked by CORS: not an error worth surfacing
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
      models = (data.data || []).filter(item => item.isFree !== false).map(item => String(item.id || ''));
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

window.LlmProvider = {
  LlmMessage,
  ProviderInfo,
  LlmProviderManager,
  KILO_GATEWAY_URL,
};
})();
