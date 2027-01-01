/* Browser UI controller for the ChatML file explorer pane */
(() => {
'use strict';

let engine = null;
let adapter = null;
let store = null;
let activeMessageId = null;
let lastFocusedTextarea = null;
let lastFocusedCursor = null;

// Track expanded folders (by their relative path)
const expandedFolders = new Set();

function safeId(value) {
  return String(value || 'provider').replace(/[^A-Za-z0-9_.-]+/g, '_').replace(/^_+|_+$/g, '') || 'provider';
}
// Track image preview blob URLs to avoid memory leaks
const objectUrls = new Map(); // path -> blobUrl
// Cache binary detection results to avoid redundant filesystem reads
const binaryCache = new Map(); // path -> boolean

const styleEl = document.createElement('style');
styleEl.textContent = `
.explorer-toolbar {
  display: flex;
  align-items: center;
  gap: 6px;
  border-bottom: 1px solid var(--line);
  background: var(--panel);
  padding: 6px 12px;
  flex-wrap: wrap;
}
.explorer-toolbar button {
  border: 1px solid var(--line);
  background: var(--bg);
  padding: 5px 10px;
  font: 800 8px ui-monospace, monospace;
  letter-spacing: .04em;
  cursor: pointer;
  color: var(--ink);
  border-radius: 2px;
  transition: all 0.1s;
}
.explorer-toolbar button:hover {
  background: #ece9de;
}
.explorer-toolbar button.reconnect-btn {
  background: var(--accent);
  color: #fff;
  border-color: var(--accent);
}
.explorer-toolbar button.reconnect-btn:hover {
  filter: brightness(1.1);
}
.explorer-mode-hint {
  font: 800 8px ui-monospace, monospace;
  color: var(--muted);
  margin-left: auto;
}
.tree-container {
  padding: 10px;
  flex: 1;
  overflow-y: auto;
}
.tree-list {
  list-style: none;
  padding: 0;
  margin: 0;
}
.tree-node {
  margin: 1px 0;
  font: 12px SFMono-Regular, Consolas, monospace;
}
.tree-row {
  display: flex;
  align-items: center;
  padding: 3px 6px;
  cursor: pointer;
  border-radius: 2px;
  user-select: none;
}
.tree-row:hover {
  background: rgba(232, 230, 218, 0.5);
}
.tree-toggle {
  width: 14px;
  display: inline-block;
  font-size: 8px;
  color: var(--muted);
  text-align: center;
}
.tree-icon {
  margin-right: 5px;
  font-size: 13px;
}
.tree-name {
  flex: 1;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.tree-mode {
  font: 800 8px ui-monospace, monospace;
  letter-spacing: .04em;
  padding: 1px 5px;
  border: 1px solid var(--line);
  border-radius: 2px;
  min-width: 46px;
  text-align: center;
  background: var(--bg);
  text-transform: uppercase;
}
.tree-mode:hover {
  background: var(--ink);
  color: #fff;
}
/* Mode colors */
.tree-node.mode-full > .tree-row {
  background: #e2f3e8 !important;
}
.tree-node.mode-signature > .tree-row {
  background: #fdf1dc !important;
}
/* Selected provider (blue) / loaded model (green, FFI builds) */
.tree-node.provider-active > .tree-row,
.tree-node.model-selected > .tree-row {
  background: #dbebf8 !important;
}
.tree-node.model-loaded > .tree-row {
  background: #dcefe2 !important;
}
/* Editor-only settings panel for model/config files (include=false default) */
.settings-editor {
  border: 1px solid var(--line);
  border-radius: 3px;
  background: #fffbf0;
  margin: 6px 10px;
  display: flex;
  flex-direction: column;
  min-height: 140px;
  box-shadow: 0 2px 8px rgba(23, 23, 19, 0.15);
}
.settings-editor-caption {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 5px 8px;
  border-bottom: 1px solid var(--line);
  font: 800 9px ui-monospace, monospace;
}
.settings-editor-title {
  flex: 1;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.settings-editor-caption button {
  border: 1px solid var(--line);
  background: var(--bg);
  font: 800 9px ui-monospace, monospace;
  cursor: pointer;
  padding: 2px 8px;
  border-radius: 2px;
}
.settings-editor-include {
  display: flex;
  align-items: center;
  gap: 4px;
  cursor: pointer;
}
.settings-editor-text {
  flex: 1;
  border: 0;
  resize: none;
  font: 11px ui-monospace, SFMono-Regular, Consolas, monospace;
  padding: 6px 8px;
  background: #fffdf5;
  color: #171713;
  outline: none;
}
.tree-node.mode-preview > .tree-row {
  background: #eaf1f7 !important;
}
.tree-node.mode-mixed > .tree-row {
  background: #f0eaf7 !important;
}
.tree-node.is-binary > .tree-row .tree-name {
  color: var(--muted);
}
.tree-node.is-missing > .tree-row .tree-name {
  color: #a13b28;
  text-decoration: line-through;
}
.tree-children {
  list-style: none;
  padding-left: 14px;
  margin: 0;
}
.tree-children.hidden {
  display: none;
}
.image-thumbnail {
  display: block;
  max-width: 150px;
  max-height: 100px;
  margin: 4px 14px;
  border: 1px solid var(--line);
  border-radius: 2px;
  background: #fff;
  padding: 2px;
}

.linked-files-section {
  border-top: 1px solid var(--ink);
  padding: 10px;
  background: var(--bg);
}
.linked-files-head {
  font: 800 9px ui-monospace, monospace;
  letter-spacing: .08em;
  color: var(--muted);
  margin-bottom: 6px;
  text-transform: uppercase;
}
/* Highlight active message card */
.card.active-message {
  outline: 2px solid #2f6f4f !important;
  outline-offset: -2px;
}
`;
document.head.appendChild(styleEl);

// Safe Object URL manager
function getBlobUrl(path, file) {
  if (objectUrls.has(path)) {
    return objectUrls.get(path);
  }
  const url = URL.createObjectURL(file);
  objectUrls.set(path, url);
  return url;
}

function revokeAllUrls() {
  for (const url of objectUrls.values()) {
    URL.revokeObjectURL(url);
  }
  objectUrls.clear();
}

async function cycleRowMode(path, isDirectory) {
  if (!activeMessageId) {
    alert("Please click or focus on a message first.");
    return;
  }
  
  window.appSyncTree();
  
  if (isDirectory) {
    const currentMode = await engine.folderMode(path, activeMessageId);
    const order = ["", "full", "signature"];
    const idx = order.indexOf(currentMode || "");
    const target = order[(idx + 1) % order.length] || "none";
    
    // recurse and cycle all files
    const list = await adapter.listDir(path);
    const filesToCycle = [];
    async function collect(dirPath) {
      const items = await adapter.listDir(dirPath);
      for (const item of items) {
        if (item.isDirectory) {
          await collect(item.path);
        } else {
          filesToCycle.push(item);
        }
      }
    }
    
    // collecting files recursively
    for (const item of list) {
      if (item.isDirectory) {
        await collect(item.path);
      } else {
        filesToCycle.push(item);
      }
    }

    for (const file of filesToCycle) {
      const ext = window.FileBlocks.extFor(file.path);
      const isImg = ["png", "jpg", "jpeg", "gif", "webp", "svg"].includes(ext);
      if (target !== "none" && isImg) {
        continue; // skip images in folder sync unless we turn them off
      }
      if (target !== "none" && !isImg) {
        // skip binaries
        try {
          const buf = await adapter.readBuffer(file.path);
          if (window.FileBlocks.isBinaryContent(buf)) continue;
        } catch (e) {}
      }
      await engine.setMode(file.path, window.appGetTree(), activeMessageId, target);
      window.appSyncTree();
    }
  } else {
    // Caret-aware insert
    let insertAt = null;
    if (lastFocusedTextarea && lastFocusedTextarea.dataset.id === activeMessageId) {
      const bodyStart = parseInt(window.appGetTree().messages.find(m => m.id === activeMessageId).bodyStart, 10);
      insertAt = bodyStart + lastFocusedCursor;
    }
    
    await engine.cycle(path, window.appGetTree(), activeMessageId, insertAt);
  }
  
  window.appScheduleRender();
  setTimeout(() => ExplorerUI.refreshModes(), 100);
}

async function isBinaryPath(path) {
  if (binaryCache.has(path)) return binaryCache.get(path);
  try {
    const buf = await adapter.readBuffer(path);
    const result = window.FileBlocks.isBinaryContent(buf);
    binaryCache.set(path, result);
    return result;
  } catch (e) {
    binaryCache.set(path, false);
    return false;
  }
}

class ExplorerUI {
  static async init() {
    this.container = document.querySelector('[data-panel="explorer"]');
    if (!this.container) return;
    
    this.treeRoot = document.getElementById('explorerTreeRoot');
    this.linkedList = document.getElementById('linkedFilesList');
    this.linkedSection = document.getElementById('linkedFilesSection');
    
    this.chooseBtn = document.getElementById('chooseFolderBtn');
    this.reconnectBtn = document.getElementById('reconnectFolderBtn');
    this.clearBtn = document.getElementById('clearMsgBtn');
    this.syncBtn = document.getElementById('syncAllBtn');
    
    this.chooseBtn.addEventListener('click', () => this.pickFolder());
    this.reconnectBtn.addEventListener('click', () => this.reconnectFolder());
    this.clearBtn.addEventListener('click', () => this.clearMessageAttachments());
    this.syncBtn.addEventListener('click', () => this.syncAllToDisk());

    // Listen to drag and drop
    const explorerPane = document.querySelector('.pane.explorer');
    explorerPane.addEventListener('dragover', (e) => e.preventDefault());
    explorerPane.addEventListener('drop', async (e) => {
      e.preventDefault();
      const items = e.dataTransfer.items;
      if (items && items.length) {
        const files = [];
        for (let i = 0; i < items.length; i++) {
          const entry = items[i].webkitGetAsEntry();
          if (entry) {
            const entryFiles = await window.FsAdapters.traverseDirectoryEntry(entry);
            files.push(...entryFiles);
          }
        }
        if (files.length) {
          this.loadSnapshot(files);
        }
      }
    });

    // Listen to focusout globally to capture cursor positions
    document.addEventListener('focusout', (e) => {
      if (e.target && e.target.dataset && e.target.dataset.kind === 'message') {
        lastFocusedTextarea = e.target;
        lastFocusedCursor = e.target.selectionStart;
      }
    });

    // Setup fallback hidden input for webkitdirectory
    const fallbackInput = document.createElement('input');
    fallbackInput.type = 'file';
    fallbackInput.webkitdirectory = true;
    fallbackInput.className = 'hidden';
    fallbackInput.style.display = 'none';
    fallbackInput.addEventListener('change', (e) => {
      if (e.target.files && e.target.files.length) {
        this.loadSnapshot(e.target.files);
      }
    });
    document.body.appendChild(fallbackInput);
    this.fallbackInput = fallbackInput;

    // Load store and check reconnection
    store = new window.ExplorerEngine.AttachmentStore("browser_root");
    await store.init();
    
    const storedHandle = await store.getRootHandle();
    if (storedHandle) {
      this.reconnectBtn.classList.remove('hidden');
      this.storedHandle = storedHandle;
    }
  }

  static async pickFolder() {
    if (!window.showDirectoryPicker) {
      // Use fallback upload directory input
      this.fallbackInput.click();
      return;
    }
    try {
      const handle = await window.showDirectoryPicker({ mode: 'readwrite' });
      await store.saveRootHandle(handle);
      this.reconnectBtn.classList.add('hidden');
      this.storedHandle = null;
      
      adapter = new window.FsAdapters.FileSystemAccessAdapter(handle);
      engine = new window.ExplorerEngine.ExplorerEngine(window.appGetBackend(), adapter, store, handle.name);
      
      await this.refreshTree();
    } catch (e) {
      console.error("Directory picker cancelled or failed", e);
    }
  }

  static async reconnectFolder() {
    if (!this.storedHandle) return;
    try {
      const permission = await this.storedHandle.requestPermission({ mode: 'readwrite' });
      if (permission === 'granted') {
        this.reconnectBtn.classList.add('hidden');
        adapter = new window.FsAdapters.FileSystemAccessAdapter(this.storedHandle);
        engine = new window.ExplorerEngine.ExplorerEngine(window.appGetBackend(), adapter, store, this.storedHandle.name);
        await this.refreshTree();
      }
    } catch (e) {
      console.error("Reconnecting directory failed", e);
    }
  }

  static loadSnapshot(fileList) {
    adapter = new window.FsAdapters.SnapshotAdapter(fileList);
    engine = new window.ExplorerEngine.ExplorerEngine(window.appGetBackend(), adapter, store, "snapshot_root");
    this.refreshTree();
  }

static async refreshTree() {
     if (!adapter) return;
     this.treeRoot.innerHTML = '';
     expandedFolders.clear();
     revokeAllUrls();
     binaryCache.clear();
     
     const items = await adapter.listDir("");
     await this.renderBatch(this.treeRoot, items, null);
     this.renderVirtualProviders();
     this.refreshModes();
   }

  /* Current file-system adapter (used by the models menu to persist provider
   * configs to real _models/*.provider.json files). */
  static getAdapter() {
    return adapter;
  }

  /* Config files (.provider.json / model .toml): the mode cell toggles the
   * editor-only settings panel instead of cycling the include mode. */
  static isConfigFile(path) {
    const lower = String(path || '').toLowerCase();
    return lower.endsWith('.provider.json')
      || lower.endsWith('.gguf.toml')
      || (lower.endsWith('.toml') && (lower.startsWith('_models/') || lower.includes('/_models/')));
  }

  static settingsEditorOpenFor(path) {
    return this.settingsEditor && this.settingsEditor.path === path;
  }

  static closeSettingsEditor() {
    if (this.settingsEditor && this.settingsEditor.el && this.settingsEditor.el.parentNode) {
      this.settingsEditor.el.remove();
    }
    this.settingsEditor = null;
    this.refreshModes();
  }

  /* The blocks-pane list element (the settings editor is rendered there, as a
   * block in the blocks list, like rust_llamacpp_FFI). */
  static blocksRoot() {
    return document.querySelector('#blocks') || this.container || document.body;
  }

  /* True when the settings file's chunk is currently attached (full) to any
   * message — the source of truth for the include checkbox. */
  static async settingsChunkAttached() {
    const editor = this.settingsEditor;
    if (!editor) return false;
    const tree = window.appGetTree ? window.appGetTree() : { messages: [] };
    for (const msg of tree.messages || []) {
      try {
        if ((await engine.modeFor(editor.path, msg.id)) === 'full') return true;
      } catch (error) { /* ignore */ }
    }
    return false;
  }

  /* Display path of the open settings editor (block name it maps to), used to
   * skip the parsed duplicate card in the blocks list so the settings card is
   * the single stable editor. */
  static settingsDisplayPath() {
    const editor = this.settingsEditor;
    return editor ? String(editor.path) : null;
  }

  /* Does a parsed block name refer to the open settings file? */
  static isSettingsBlock(name) {
    const path = this.settingsDisplayPath();
    if (!path || !name) return false;
    const a = String(name).replace(/\\/g, '/').replace(/^\/+/, '');
    const b = String(path).replace(/\\/g, '/').replace(/^\/+/, '');
    return a === b || a.split('/').pop() === b.split('/').pop();
  }

  /* Blocks-pane include checkbox: link (attach full) / unlink (detach) a file
   * chunk from its message. The blocks list updates incrementally by card id
   * (no full rebuild) and the settings card is never removed/re-created. */
  static async toggleBlockInclude(path, messageId, include) {
    if (!messageId) {
      alert('include: no message to attach to');
      return;
    }
    window.appSyncTree();
    const tree = window.appGetTree();
    await engine.setMode(path, tree, messageId, include ? 'full' : 'none');
    window.appSyncTree();
    // Full render so the MESSAGE panel picks up the attach/detach too.
    window.appScheduleRender?.(true);
    this.refreshModes();
  }

  /* Re-attach the settings editor card into the blocks list (called from
   * app.js's renderBlocksPanel after it rebuilds the block cards). */
  static attachSettingsBlock() {
    if (!this.settingsEditor || !this.settingsEditor.el) return;
    const root = this.blocksRoot();
    if (this.settingsEditor.el.parentNode !== root) {
      root.appendChild(this.settingsEditor.el);
    }
  }

  /* Mode cell on a config file: show/hide the editor-only settings block in
   * the blocks list. The block is editable but include=false by default — it
   * is not attached to the chat until the user ticks "include in chat".
   * `initialText` overrides the file content when the file does not exist yet
   * (e.g. a virtual provider before it is saved). */
  static async toggleSettingsEditor(path, initialText = null) {
    if (this.settingsEditorOpenFor(path)) {
      this.closeSettingsEditor();
      return;
    }
    this.closeSettingsEditor();
    let text = initialText;
    if (text === null) {
      try {
        text = await adapter.readText(path);
      } catch (error) {
        text = ''; // allow creating a fresh config
      }
    }
    const el = document.createElement('div');
    el.className = 'settings-editor';
    const caption = document.createElement('div');
    caption.className = 'settings-editor-caption';
    const title = document.createElement('span');
    title.className = 'settings-editor-title';
    title.textContent = `⚙ ${path.split('/').pop()}`;
    const includeLbl = document.createElement('label');
    includeLbl.className = 'settings-editor-include';
    const includeBox = document.createElement('input');
    includeBox.type = 'checkbox';
    includeLbl.append(includeBox, document.createTextNode(' include in chat'));
    const saveBtn = document.createElement('button');
    saveBtn.textContent = 'Save';
    const closeBtn = document.createElement('button');
    closeBtn.textContent = '✕';
    caption.append(title, includeLbl, saveBtn, closeBtn);
    const textarea = document.createElement('textarea');
    textarea.className = 'settings-editor-text';
    textarea.value = text;
    el.append(caption, textarea);
    this.blocksRoot().appendChild(el);

    this.settingsEditor = { path, el, textarea, include: false, includeBox };
    // Init the include checkbox from the store (chunk attached or not).
    this.settingsChunkAttached().then(attached => {
      if (this.settingsEditor && this.settingsEditor.path === path) {
        includeBox.checked = attached;
        this.settingsEditor.include = attached;
      }
    });

    includeBox.addEventListener('change', async () => {
      const include = includeBox.checked;
      this.settingsEditor.include = include;
      try {
        await this.onSettingsInclude(path, include);
      } catch (error) {
        alert(`include failed: ${error.message || error}`);
        includeBox.checked = !include;
      }
    });
    // Live sync: every keystroke persists to disk and, when included, keeps
    // the linked message chunk up to date (the "link" semantics).
    textarea.addEventListener('input', async () => {
      if (!this.settingsEditor || this.settingsEditor.path !== path) return;
      const content = textarea.value;
      this.settingsEditor.textarea = textarea;
      try {
        await adapter.writeText(path, content);
        if (this.settingsEditor.include) {
          await this.onSettingsInclude(path, true, content);
        }
      } catch (error) {
        // ignore transient write failures while typing
      }
    });
    saveBtn.addEventListener('click', async () => {
      try {
        const content = textarea.value;
        await adapter.writeText(path, content);
        alert(`saved ${path}`);
      } catch (error) {
        alert(`save failed: ${error.message || error}`);
      }
    });
    closeBtn.addEventListener('click', () => this.closeSettingsEditor());
    this.refreshModes();
  }

  /* Attach / detach the settings config to the active message so it is (or is
   * not) part of the chat history / LLM prompt. When attaching with `content`
   * and the chunk is already linked, its body is updated in place (sync).
   * Always triggers a full render so the MESSAGE panel shows the chunk. */
  static async onSettingsInclude(path, include, content = null) {
    if (!activeMessageId) {
      alert('include: click or focus on a message first');
      return;
    }
    window.appSyncTree();
    const tree = window.appGetTree();
    if (include && content !== null) {
      const current = await engine.modeFor(path, activeMessageId);
      if (current === 'full') {
        await engine.updateAttachedBody(path, tree, activeMessageId, content);
        window.appSyncTree();
        window.appScheduleRender?.(true);
        this.refreshModes();
        return;
      }
    }
    const target = include ? 'full' : 'none';
    await engine.setMode(path, tree, activeMessageId, target);
    window.appSyncTree();
    window.appScheduleRender?.(true);
    this.refreshModes();
  }

  /* Virtual ◇ provider rows pinned above the folder tree: one per discovered
   * / saved provider. Click the row name to SELECT (blue), the mode cell to
   * SAVE/SELECT/ACTIVATE, and the ⚙ button to open the settings file in the
   * editor (include=false — not attached to chat). */
  static renderVirtualProviders() {
    const manager = window.appGetLlm?.();
    if (!manager || !this.treeRoot) return;
    for (const old of [...this.treeRoot.querySelectorAll('.tree-node.virtual-provider')]) {
      old.remove();
    }
    const providers = manager.providers || [];
    const savedMap = manager._savedProviders ? manager._savedProviders() : {};
    const fragment = document.createDocumentFragment();
    for (const provider of providers) {
      const li = document.createElement('li');
      const active = manager.active && manager.active.id === provider.id;
      li.className = 'tree-node virtual-provider' + (active ? ' provider-active' : '');
      li.dataset.virtual = 'provider';
      const row = document.createElement('div');
      row.className = 'tree-row';
      const icon = document.createElement('span');
      icon.className = 'tree-icon';
      icon.textContent = '◇';
      const name = document.createElement('span');
      name.className = 'tree-name';
      name.textContent = provider.displayLabel;
      name.title = `${provider.baseUrl} / ${provider.model}${provider.online ? ' (online)' : ''}`;
      const saved = Boolean(savedMap[provider.id]);
      const settingsPath = `_models/${safeId(provider.id)}.provider.json`;
      const editorOpen = this.settingsEditorOpenFor(settingsPath);
      const modeCell = document.createElement('span');
      modeCell.className = 'tree-mode';
      modeCell.textContent = editorOpen ? 'HIDE' : 'EDIT';
      modeCell.title = 'Toggle config editor (include checkbox inside)';
      const gear = document.createElement('span');
      gear.className = 'tree-mode';
      gear.textContent = '⚙';
      gear.title = 'Toggle config editor (include checkbox inside)';
      row.append(icon, name, modeCell, gear);
      li.append(row);
      fragment.appendChild(li);

      // Click on the row name selects the provider (blue highlight).
      name.addEventListener('click', async (e) => {
        e.stopPropagation();
        try {
          manager.select(provider);
          this.renderVirtualProviders();
        } catch (error) {
          alert(`provider select failed: ${error.message || error}`);
        }
      });
      // Mode cell: toggle the config editor (EDIT/HIDE). Ensure a file exists
      // first so the editor opens with the provider JSON, not empty.
      const toggleProviderEditor = async () => {
        try {
          if (!saved) {
            manager.saveProvider(provider);
            if (adapter && adapter.capabilities && adapter.capabilities().canWrite) {
              try {
                await adapter.writeText(settingsPath, JSON.stringify({ ...provider, virtual: false }, null, 2));
              } catch (error) { /* localStorage fallback is enough */ }
            }
          }
          await this.toggleSettingsEditor(settingsPath, JSON.stringify({ ...provider, virtual: false }, null, 2));
        } catch (error) {
          alert(`provider editor failed: ${error.message || error}`);
        }
      };
      modeCell.addEventListener('click', (e) => {
        e.stopPropagation();
        toggleProviderEditor();
      });
      gear.addEventListener('click', (e) => {
        e.stopPropagation();
        toggleProviderEditor();
      });
    }
    if (fragment.childNodes.length) this.treeRoot.prepend(fragment);
  }

  static async renderBatch(parentElement, items, parentNode) {
    items = items.filter(item => {
      const lower = item.name.toLowerCase();
      return !(lower.endsWith('.gguf') || lower.endsWith('.gguf.toml'));
    });
    // batch rendering 200 nodes per frame
    let index = 0;
    const batchSize = 200;
    
    const processBatch = () => {
      const limit = Math.min(index + batchSize, items.length);
      for (let i = index; i < limit; i++) {
        const item = items[i];
        const li = document.createElement('li');
        li.className = 'tree-node';
        li.dataset.path = item.path;
        li.dataset.isDirectory = item.isDirectory;
        
        const row = document.createElement('div');
        row.className = 'tree-row';
        
        const toggle = document.createElement('span');
        toggle.className = 'tree-toggle';
        toggle.textContent = item.isDirectory ? '▸' : '';
        
        const icon = document.createElement('span');
        icon.className = 'tree-icon';
        icon.textContent = item.isDirectory ? '📁' : '📄';
        
        const name = document.createElement('span');
        name.className = 'tree-name';
        name.textContent = item.name;
        
        const modeCell = document.createElement('span');
        modeCell.className = 'tree-mode';
        modeCell.textContent = 'NONE';
        
        row.append(toggle, icon, name, modeCell);
        li.append(row);
        
        if (item.isDirectory) {
          const ul = document.createElement('ul');
          ul.className = 'tree-children hidden';
          li.append(ul);
          
          row.addEventListener('click', async (e) => {
            if (e.target === modeCell) return;
            const isExpanded = expandedFolders.has(item.path);
            if (isExpanded) {
              expandedFolders.delete(item.path);
              toggle.textContent = '▸';
              ul.classList.add('hidden');
            } else {
              expandedFolders.add(item.path);
              toggle.textContent = '▼';
              ul.classList.remove('hidden');
              if (ul.children.length === 0) {
                ul.innerHTML = '<li class="tree-node" style="padding-left:14px;color:var(--muted)">Loading...</li>';
                const subItems = await adapter.listDir(item.path);
                ul.innerHTML = '';
                await this.renderBatch(ul, subItems, li);
              }
            }
          });
        } else {
          // Double-click to open
          row.addEventListener('dblclick', async () => {
            try {
              const file = await adapter.readText(item.path);
              const blob = new Blob([file], { type: 'text/plain' });
              const url = URL.createObjectURL(blob);
              window.open(url, '_blank');
            } catch (e) {
              alert(`Cannot open file: ${e.message}`);
            }
          });
        }
        
        modeCell.addEventListener('click', (e) => {
          e.stopPropagation();
          if (this.isConfigFile(item.path)) {
            this.toggleSettingsEditor(item.path);
          } else {
            cycleRowMode(item.path, item.isDirectory);
          }
        });
        
        parentElement.appendChild(li);
      }
      
      index = limit;
      if (index < items.length) {
        requestAnimationFrame(processBatch);
      }
    };
    
    processBatch();
  }

  static async refreshModes() {
    if (!engine) return;
    
    // Update active message label
    const treeObj = window.appGetTree();
    const activeMsg = treeObj.messages.find(m => m.id === activeMessageId);
    const infoEl = document.getElementById('explorerInfo');
    if (activeMsg) {
      const ordinal = activeMsg.ordinal + 1;
      infoEl.textContent = `target: ${activeMsg.role} #${ordinal}`;
    } else {
      infoEl.textContent = "target: none — click a message";
    }

    const rows = this.treeRoot.querySelectorAll('.tree-node');
    for (const row of rows) {
      const path = row.dataset.path;
      const isDir = row.dataset.isDirectory === 'true';
      const modeCell = row.querySelector('.tree-mode');
      
      // Config files: the mode cell reflects the editor-only settings panel
      // (EDIT/HIDE), not the include mode.
      if (!isDir && this.isConfigFile(path)) {
        modeCell.textContent = this.settingsEditorOpenFor(path) ? 'HIDE' : 'EDIT';
        // A .provider.json row is blue when its base_url+model match the
        // currently selected provider.
        if (path.toLowerCase().endsWith('.provider.json')) {
          const manager = window.appGetLlm?.();
          const active = manager && manager.active;
          if (active && path === `_models/${safeId(active.id)}.provider.json`) {
            row.className = 'tree-node provider-active';
          } else {
            row.className = 'tree-node';
          }
        } else {
          row.className = 'tree-node';
        }
        continue;
      }
      let mode = "";
      if (isDir) {
        mode = await engine.folderMode(path, activeMessageId);
      } else {
        mode = await engine.modeFor(path, activeMessageId);
      }
      
      modeCell.textContent = mode ? mode : 'NONE';
      row.className = 'tree-node';
      if (mode === 'full') row.classList.add('mode-full');
      if (mode === 'signature') row.classList.add('mode-signature');
      if (mode === 'preview') row.classList.add('mode-preview');
      if (mode === '...') row.classList.add('mode-mixed');
      
      // Sniff binary or missing for files
      if (!isDir) {
        try {
          const isBinary = await isBinaryPath(path);
          if (isBinary) {
            row.classList.add('is-binary');
          }
        } catch (e) {
          row.classList.add('is-missing');
        }
        
        // Image preview logic
        const ext = window.FileBlocks.extFor(path);
        const isImg = ["png", "jpg", "jpeg", "gif", "webp", "svg"].includes(ext);
        let existingPreview = row.querySelector('.image-thumbnail');
        
        if (isImg && mode === 'preview') {
          if (!existingPreview) {
            try {
              const fileHandle = await adapter.getHandleAtPath(path, { file: true });
              const file = await fileHandle.getFile();
              const url = getBlobUrl(path, file);
              const img = document.createElement('img');
              img.className = 'image-thumbnail';
              img.src = url;
              row.appendChild(img);
            } catch (e) {
              console.error("Cannot load image preview", e);
            }
          }
        } else {
          if (existingPreview) {
            existingPreview.remove();
          }
        }
      }
    }
  }

  static setActiveMessage(id) {
    if (activeMessageId === id) return;
    activeMessageId = id;
    
    // Highlight message card in messages pane
    const cards = document.querySelectorAll('.pane.messages .card');
    for (const card of cards) {
      const area = card.querySelector('textarea');
      if (area && area.dataset.id === id) {
        card.classList.add('active-message');
      } else {
        card.classList.remove('active-message');
      }
    }
    
    this.refreshModes();
  }

  static async clearMessageAttachments() {
    if (!activeMessageId || !engine) return;
    const recordList = await engine.attachmentsForMessage(activeMessageId);
    window.appSyncTree();
    for (const record of recordList) {
      if (record.mode !== "none") {
        await engine.setMode(engine.absPath(record.path), window.appGetTree(), activeMessageId, "none");
        window.appSyncTree();
      }
    }
    window.appScheduleRender();
    setTimeout(() => this.refreshModes(), 100);
  }

  static async syncAllToDisk() {
    if (!engine || !adapter) return;
    const caps = adapter.capabilities();
    if (!caps.canWrite) {
      alert("Current folder is read-only (snapshot mode).");
      return;
    }
    
    window.appSyncTree();
    const treeObj = window.appGetTree();
    let writeCount = 0;
    
    for (const block of (treeObj.blocks || [])) {
      if (block.name && !block.unnamed) {
        const record = await store.get(block.name, block.messageId);
        if (record && record.mode === 'full') {
          // get current text of block from backend
          const text = window.appGetBackend().text();
          const blockBody = text.slice(parseInt(block.bodyStart, 10), parseInt(block.bodyEnd, 10));
          try {
            await adapter.writeText(block.name, blockBody);
            record.disk_digest = await window.FileBlocks.digest(blockBody);
            await store.put(record);
            writeCount++;
          } catch (e) {
            console.error(`Failed writing ${block.name}`, e);
          }
        }
      }
    }
    
    alert(`Successfully synced ${writeCount} file(s) to disk.`);
  }

  static getEngine() {
    return engine;
  }
}

window.ExplorerUI = ExplorerUI;
})();
