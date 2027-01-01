/* File system adapters: FileSystemAccessAdapter, SnapshotAdapter, MemoryFsAdapter
 * Updated to automatically strip working root prefix from relative paths so they resolve perfectly relative to the selected root folder.
 */
(() => {
'use strict';

class FileSystemAccessAdapter {
  constructor(rootHandle) {
    this.rootHandle = rootHandle;
    this.handleCache = new Map(); // path -> handle
  }

  capabilities() {
    return { canWrite: true, isSnapshot: false };
  }

  cleanPath(path) {
    let clean = String(path || "").replace(/\\/g, "/").replace(/\/+/g, "/");
    const rootName = this.rootHandle ? this.rootHandle.name : "";
    if (rootName && (clean === rootName || clean.startsWith(rootName + "/"))) {
      clean = clean.slice(rootName.length);
      if (clean.startsWith("/")) {
        clean = clean.slice(1);
      }
    }
    return clean;
  }

  async getHandleAtPath(path, options = {}) {
    const clean = this.cleanPath(path);
    if (!clean || clean === "." || clean === "/") {
      return this.rootHandle;
    }
    if (this.handleCache.has(clean) && !options.create) {
      return this.handleCache.get(clean);
    }
    const parts = clean.split("/").filter(Boolean);
    let current = this.rootHandle;
    for (let i = 0; i < parts.length; i++) {
      const part = parts[i];
      const isLast = (i === parts.length - 1);
      if (isLast && options.file) {
        current = await current.getFileHandle(part, { create: !!options.create });
      } else {
        current = await current.getDirectoryHandle(part, { create: !!options.create });
      }
    }
    if (!options.create) {
      this.handleCache.set(clean, current);
    }
    return current;
  }

  async listDir(path) {
    const clean = this.cleanPath(path);
    const dirHandle = await this.getHandleAtPath(clean, { create: false });
    const results = [];
    for await (const [name, handle] of dirHandle.entries()) {
      if (name === ".git" || name === "node_modules" || name === "__pycache__" || name === ".arena") {
        continue;
      }
      const relativePath = clean ? `${clean}/${name}` : name;
      results.push({
        name,
        path: relativePath,
        isDirectory: handle.kind === "directory",
        isFile: handle.kind === "file"
      });
    }
    results.sort((a, b) => {
      if (a.isDirectory && !b.isDirectory) return -1;
      if (!a.isDirectory && b.isDirectory) return 1;
      return a.name.localeCompare(b.name);
    });
    return results;
  }

  async readText(path) {
    const clean = this.cleanPath(path);
    const fileHandle = await this.getHandleAtPath(clean, { file: true });
    const file = await fileHandle.getFile();
    const text = await file.text();
    return text.replace(/\r\n/g, "\n").replace(/\r/g, "\n");
  }

  async readBuffer(path) {
    const clean = this.cleanPath(path);
    const fileHandle = await this.getHandleAtPath(clean, { file: true });
    const file = await fileHandle.getFile();
    return await file.arrayBuffer();
  }

  async writeText(path, text) {
    const clean = this.cleanPath(path);
    const fileHandle = await this.getHandleAtPath(clean, { file: true, create: true });
    const writable = await fileHandle.createWritable();
    await writable.write(text);
    await writable.close();
  }

  async stat(path) {
    const clean = this.cleanPath(path);
    const fileHandle = await this.getHandleAtPath(clean, { file: true });
    const file = await fileHandle.getFile();
    return {
      lastModified: file.lastModified,
      size: file.size
    };
  }
}

class SnapshotAdapter {
  constructor(fileList) {
    this.files = new Map(); // relativePath -> File
    this.dirs = new Set();  // relativePath -> boolean
    this.init(fileList);
  }

  init(fileList) {
    for (let i = 0; i < fileList.length; i++) {
      const file = fileList[i];
      const relPath = file.webkitRelativePath || file.name;
      const parts = relPath.split("/");
      let relativePath = relPath;
      if (parts.length > 1) {
        relativePath = parts.slice(1).join("/");
      }
      this.files.set(relativePath, file);
      
      const pathParts = relativePath.split("/");
      for (let j = 1; j < pathParts.length; j++) {
        const parent = pathParts.slice(0, j).join("/");
        if (parent) {
          this.dirs.add(parent);
        }
      }
    }
  }

  capabilities() {
    return { canWrite: false, isSnapshot: true };
  }

  cleanPath(path) {
    let clean = String(path || "").replace(/\\/g, "/").replace(/\/+/g, "/");
    const rootName = "snapshot_root";
    if (clean === rootName || clean.startsWith(rootName + "/")) {
      clean = clean.slice(rootName.length);
      if (clean.startsWith("/")) {
        clean = clean.slice(1);
      }
    }
    return clean;
  }

  async listDir(path) {
    const clean = this.cleanPath(path);
    const prefix = clean ? `${clean}/` : "";
    const results = [];
    const seen = new Set();

    for (const [relPath, file] of this.files) {
      if (clean && !relPath.startsWith(prefix)) continue;
      const sub = relPath.slice(prefix.length);
      const firstSegment = sub.split("/")[0];
      if (!firstSegment || seen.has(firstSegment)) continue;
      
      const parts = sub.split("/");
      if (parts.length === 1) {
        seen.add(firstSegment);
        results.push({
          name: firstSegment,
          path: clean ? `${clean}/${firstSegment}` : firstSegment,
          isDirectory: false,
          isFile: true
        });
      } else {
        seen.add(firstSegment);
        results.push({
          name: firstSegment,
          path: clean ? `${clean}/${firstSegment}` : firstSegment,
          isDirectory: true,
          isFile: false
        });
      }
    }

    for (const dirPath of this.dirs) {
      if (clean && !dirPath.startsWith(prefix)) continue;
      const sub = dirPath.slice(prefix.length);
      const firstSegment = sub.split("/")[0];
      if (!firstSegment || seen.has(firstSegment)) continue;
      seen.add(firstSegment);
      results.push({
        name: firstSegment,
        path: clean ? `${clean}/${firstSegment}` : firstSegment,
        isDirectory: true,
        isFile: false
      });
    }

    results.sort((a, b) => {
      if (a.isDirectory && !b.isDirectory) return -1;
      if (!a.isDirectory && b.isDirectory) return 1;
      return a.name.localeCompare(b.name);
    });
    return results;
  }

  async readText(path) {
    const clean = this.cleanPath(path);
    const file = this.files.get(clean);
    if (!file) throw new Error(`File not found: ${clean}`);
    const text = await file.text();
    return text.replace(/\r\n/g, "\n").replace(/\r/g, "\n");
  }

  async readBuffer(path) {
    const clean = this.cleanPath(path);
    const file = this.files.get(clean);
    if (!file) throw new Error(`File not found: ${clean}`);
    return await file.arrayBuffer();
  }

  async writeText(path, text) {
    throw new Error("SnapshotAdapter is read-only.");
  }

  async stat(path) {
    const clean = this.cleanPath(path);
    const file = this.files.get(clean);
    if (!file) throw new Error(`File not found: ${clean}`);
    return {
      lastModified: file.lastModified,
      size: file.size
    };
  }
}

class MemoryFsAdapter {
  constructor(initialFiles = {}) {
    this.files = new Map();
    for (const [path, content] of Object.entries(initialFiles)) {
      this.files.set(path, {
        content: content,
        mtime: Date.now(),
        size: content.length
      });
    }
  }

  capabilities() {
    return { canWrite: true, isSnapshot: false };
  }

  cleanPath(path) {
    // MemoryFsAdapter works with relative paths directly
    return String(path || "").replace(/\\/g, "/").replace(/\/+/g, "/");
  }

  async listDir(path) {
    const clean = this.cleanPath(path);
    const prefix = clean ? `${clean}/` : "";
    const results = [];
    const seen = new Set();
    for (const relPath of this.files.keys()) {
      if (clean && !relPath.startsWith(prefix)) continue;
      const sub = relPath.slice(prefix.length);
      const firstSegment = sub.split("/")[0];
      if (!firstSegment || seen.has(firstSegment)) continue;
      seen.add(firstSegment);
      const isDir = sub.includes("/");
      results.push({
        name: firstSegment,
        path: clean ? `${clean}/${firstSegment}` : firstSegment,
        isDirectory: isDir,
        isFile: !isDir
      });
    }
    results.sort((a, b) => {
      if (a.isDirectory && !b.isDirectory) return -1;
      if (!a.isDirectory && b.isDirectory) return 1;
      return a.name.localeCompare(b.name);
    });
    return results;
  }

  async readText(path) {
    const clean = this.cleanPath(path);
    const file = this.files.get(clean);
    if (!file) {
      // Try resolving with trailing path segment fallback (in case absPath was passed)
      for (const [k, v] of this.files.entries()) {
        if (clean.endsWith("/" + k)) {
          return v.content.replace(/\r\n/g, "\n").replace(/\r/g, "\n");
        }
      }
      throw new Error(`File not found: ${clean}`);
    }
    return file.content.replace(/\r\n/g, "\n").replace(/\r/g, "\n");
  }

  async readBuffer(path) {
    const clean = this.cleanPath(path);
    const file = this.files.get(clean);
    if (!file) {
      for (const [k, v] of this.files.entries()) {
        if (clean.endsWith("/" + k)) {
          return new TextEncoder().encode(v.content).buffer;
        }
      }
      throw new Error(`File not found: ${clean}`);
    }
    return new TextEncoder().encode(file.content).buffer;
  }

  async writeText(path, text) {
    const clean = this.cleanPath(path);
    this.files.set(clean, {
      content: text,
      mtime: Date.now(),
      size: text.length
    });
  }

  async stat(path) {
    const clean = this.cleanPath(path);
    const file = this.files.get(clean);
    if (!file) {
      for (const [k, v] of this.files.entries()) {
        if (clean.endsWith("/" + k)) {
          return { lastModified: v.mtime, size: v.size };
        }
      }
      throw new Error(`File not found: ${clean}`);
    }
    return {
      lastModified: file.mtime,
      size: file.size
    };
  }
}

async function traverseDirectoryEntry(entry, path = "") {
  const files = [];
  if (entry.isFile) {
    const file = await new Promise((resolve, reject) => entry.file(resolve, reject));
    Object.defineProperty(file, "webkitRelativePath", {
      value: path ? `${path}/${file.name}` : file.name,
      writable: true
    });
    files.push(file);
  } else if (entry.isDirectory) {
    const dirReader = entry.createReader();
    const readAllEntries = async () => {
      const all = [];
      while (true) {
        const batch = await new Promise((resolve, reject) => {
          dirReader.readEntries(resolve, reject);
        });
        if (batch.length === 0) break;
        all.push(...batch);
      }
      return all;
    };
    const entries = await readAllEntries();
    for (const child of entries) {
      const childFiles = await traverseDirectoryEntry(child, path ? `${path}/${entry.name}` : entry.name);
      files.push(...childFiles);
    }
  }
  return files;
}

window.FsAdapters = {
  FileSystemAccessAdapter,
  SnapshotAdapter,
  MemoryFsAdapter,
  traverseDirectoryEntry
};
})();
