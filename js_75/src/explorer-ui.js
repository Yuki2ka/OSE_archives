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
     this.refreshModes();
   }

  static async renderBatch(parentElement, items, parentNode) {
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
          cycleRowMode(item.path, item.isDirectory);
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
