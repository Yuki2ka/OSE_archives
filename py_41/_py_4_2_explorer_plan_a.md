# Unified Text Projection & File System Binding Architecture (Next-Gen)

This document outlines the system design and implementation plan for the next version of the unified editing engine. It introduces **Swappable Text Projections** and **Bi-directional File System Bindings**, built upon the core philosophy of keeping the underlying document as the single source of truth without polluting it with proprietary metadata tags.

---

## 1. System Philosophy & Core Design

The editing engine manages a ChatML document as its **authoritative truth**. Instead of introducing separate, complicated "modes" or vendor-specific tags to ChatML, we treat the text in the buffer as a **malleable representation**. The editor transforms code, images, and text block structures dynamically on-screen while caching the full fidelity state out-of-band.

### 1.1 Core Components
```
 ┌──────────────────────────────────────────────────────────┐
 │                     User Interface                       │
 └───────────────────────────┬──────────────────────────────┘
                             │ (Views / Project edits)
                             ▼
 ┌──────────────────────────────────────────────────────────┐
 │                  Projection Manager                      │
 └──────┬────────────────────┬──────────────────────┬───────┘
        │                    │                      │
        ▼                    ▼                      ▼
 ┌──────────────┐     ┌──────────────┐      ┌───────────────┐
 │   ChatML     │     │  Originals   │      │ File System   │
 │ Document     │     │    Store     │      │   Registry    │
 └──────────────┘     └──────────────┘      └───────────────┘
  (Active Buffer)     (Cached Full-          (Disk Bindings)
                       text / Data)
```

1. **Active ChatML Document**: The actual text stored in the backend model (`PieceTable` or `SlotBackend`). This is what is sent back to the LLM. It can be folded, compressed, or represented as a path/signature.
2. **Originals Store (`OriginalsStore`)**: A decoupled, in-memory cache mapping unique block IDs to their full un-collapsed original content. If a block is "folded to signatures" or "collapsed to stats," the active document contains only the signature/stats text, but the full body remains cached in the `OriginalsStore`.
3. **File System Registry (`FileSystemRegistry`)**: Manages the connection between a block/ID and an active path on the physical hard drive, facilitating bi-directional live sync.

---

## 2. Part 1: Use Cases & Projections

### Use Case 1: Code Folding to Signatures (Round-trip)
* **Goal**: Enable the user to view and edit only function signatures to understand code structure, while preserving full implementation detail.
* **Flow**:
  1. The user clicks **"Replace functions with signatures"** on a block.
  2. The system parses the code block, extracts the full text, and caches it in `OriginalsStore` under the block ID.
  3. The system generates a compact signature view (e.g. `def foo(x): ...`) and replaces the block body in ChatML with this signature.
  4. The model in the next chat turn "sees" only the folded signatures.
  5. The user can click **"Restore Full Code"** to swap the implementation back from `OriginalsStore` into ChatML.
  6. If the user edits the signatures while folded, those signature changes are merged back into the full implementation using AST (Abstract Syntax Tree) matching.

### Use Case 2: Image Path Detection, Base64 Roundtrips & Previews
* **Goal**: Seamlessly render, edit, and transmit images using either relative paths, absolute paths, or Base64 string blobs.
* **Flow**:
  1. The ChatML parser scans the document and detects image paths:
     - Markdown: `![alt](file:///path/to/img.png)` or `![alt](data:image/png;base64,...)`
     - Custom:
       ```
       path/name.png
       ```lang
       ...
       ```
  2. If detected, the block creates a swappable representation:
     - **Preview Mode**: Renders the image in a native image preview frame.
     - **Base64 Mode**: Displays the raw Base64 string for direct editing.
     - **Statistics Mode**: Replaces the data with metrics (e.g. resolution, image size in KB).
  3. **Base64 Roundtrip**: If the user edits the Base64 string, the system decodes the modification and validates the binary data. If they select "Embed as Base64", the active ChatML document is updated with the Base64 content. If they select "Save to Path", it writes the bytes to disk and updates ChatML to point to the local path.

---

## 3. Part 2: File System Binding (FS Sync)

This binding establishes a direct connection between a ChatML code block and a file on disk.

```
       ┌───────────────────┐
       │   Code Editor     │
       └─────┬───────────▲─┘
             │ (writes)  │ (warns/updates)
             ▼           │
       ┌───────────┐     │
       │   Disk    │─────┘
       │  Binding  │ (watches file changes)
       └───────────┘
```

* **Linking**: The user types a path (e.g., `/src/app.js`) and clicks **"Link to Disk"**. The system instantly creates or updates the target file.
* **Live Sync**:
  - **Editor to File**: Every local keystroke or debounced save writes the block content to disk.
  - **File to Editor**: A file system watcher monitors the file. If an external change is detected, the editor prompts the user to reload, or merges the change using a non-blocking background three-way merge.
* **Unlinking**: Disabling the connection keeps the local file as is, but turns the editor back into a standard decoupled chat block.

---

## 4. Multi-Language Implementation Strategy

To keep the project identical in capabilities across all target runtime hosts, we implement specific modules tailored to the strengths of each platform.

### 4.1 JavaScript (Browser & Electron)
* **FS API**: Uses the modern **File System Access API** (`showSaveFilePicker`, `FileSystemFileHandle`).
* **Caching**: Leverages `IndexedDB` or `localStorage` to persist the `OriginalsStore` and `FileSystemRegistry` across page reloads.

### 4.2 Rust (Native Desktop backend / Tauri)
* **FS API**: Employs `std::fs` for native file read/write operations and `notify` crate for high-performance cross-platform file watching.
* **Concurrency**: Relies on background worker threads to read/write files and pushes events to the UI thread via non-blocking channels.

### 4.3 Python (CLI & Server-Side Backend)
* **FS API**: Standard `os` and `io` operations combined with `watchdog` to handle asynchronous file system change notifications.
* **Persistence**: Uses a local SQLite db or JSON store file to keep cached bindings between sessions.

---

## 5. Architectural API Contracts & Interfaces

To maintain parity and structure across JavaScript, Python, and Rust, we define standard interfaces below:

### 5.1 Swappable Projections Interface

```typescript
// JavaScript Interface Definition
interface Projection {
  id: string;
  type: 'full' | 'stats' | 'signatures' | 'preview' | 'base64';
  
  // Computes the representation to write into ChatML
  toRepresentedText(originalText: string): string;
  
  // Merges edits made in the projection back into the original text
  mergeEdits(representedText: string, originalText: string): string;
}
```

```rust
// Rust Struct & Trait Definition
pub enum ProjectionType {
    Full,
    Stats,
    Signatures,
    Preview,
    Base64,
}

pub trait TextProjection {
    fn id(&self) -> &str;
    fn projection_type(&self) -> ProjectionType;
    fn to_represented_text(&self, original: &str) -> String;
    fn merge_edits(&self, represented: &str, original: &str) -> String;
}
```

### 5.2 Originals Store Interface

```typescript
class OriginalsStore {
  private cache: Map<string, string> = new Map();

  get(id: string): string | undefined {
    return this.cache.get(id);
  }

  set(id: string, fullText: string): void {
    this.cache.set(id, fullText);
  }

  has(id: string): boolean {
    return this.cache.has(id);
  }
}
```

### 5.3 File System Registry Interface

```rust
// Rust File Sync Registry Struct
pub struct FileBinding {
    pub block_id: String,
    pub file_path: std::path::PathBuf,
    pub is_active: bool,
    pub last_synced_mtime: std::time::SystemTime,
}

pub struct FileSystemRegistry {
    bindings: HashMap<String, FileBinding>,
}

impl FileSystemRegistry {
    pub fn link(&mut self, block_id: &str, path: std::path::PathBuf) -> std::io::Result<()> {
        // Creates the binding and writes the initial file
        Ok(())
    }
    pub fn unlink(&mut self, block_id: &str) {
        // Disables the active sync
    }
}
```

---

## 6. Document Formatting / Escaped Representation

To remain strictly compliant with **Protocol-marker safety** and prevent chat transport truncation:
* Do not store raw control tokens in sample configurations or markdown documents.
* In files, configurations, and documentation, write start and end markers in HTML-safe entities:
  - Start: `&lt;|im_start|&gt;`
  - End: `&lt;|im_end|&gt;`
* When parsing ChatML delimiters, build them programmatically at runtime using character arrays or string joining (e.g. `String.fromCharCode(60, 124)`) instead of using raw string literals.
