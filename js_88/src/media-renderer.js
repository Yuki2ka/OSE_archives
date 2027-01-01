/* Asynchronous media reference resolver and interactive player renderer for ChatML messages */
(() => {
'use strict';

const renderedMediaUrls = new Map(); // ownerId -> array of blobUrls
const renderedMediaVersions = new Map(); // ownerId -> monotonically increasing render token

const styleEl = document.createElement('style');
styleEl.textContent = `
.card-media-container {
  display: flex;
  flex-direction: column;
  gap: 10px;
  padding: 10px 15px;
  background: var(--bg);
  border-top: 1px solid var(--line);
}
.media-widget {
  border: 1px solid var(--ink);
  border-radius: 4px;
  background: var(--panel);
  overflow: hidden;
  box-shadow: 3px 3px 0 rgba(23,23,19,.1);
}
.media-widget-header {
  display: flex;
  justify-content: space-between;
  align-items: center;
  background: var(--bg);
  border-bottom: 1px solid var(--line);
  padding: 6px 10px;
  font: 800 8px ui-monospace, monospace;
  text-transform: uppercase;
  color: var(--muted);
}
.media-widget-kind {
  font-weight: 900;
  color: var(--accent);
}
.media-widget-source {
  margin-left: 8px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  flex: 1;
  text-align: right;
  direction: rtl;
}
.media-widget-body {
  padding: 10px;
  display: flex;
  justify-content: center;
  align-items: center;
}
.media-img {
  max-width: 100%;
  max-height: 250px;
  border-radius: 2px;
  border: 1px solid var(--line);
}
.media-audio {
  width: 100%;
}
.media-video {
  max-width: 100%;
  max-height: 300px;
  outline: none;
}
`;
document.head.appendChild(styleEl);

function clearMediaUrls(messageId) {
  if (renderedMediaUrls.has(messageId)) {
    for (const url of renderedMediaUrls.get(messageId)) {
      if (url && url.startsWith("blob:")) {
        URL.revokeObjectURL(url);
      }
    }
    renderedMediaUrls.delete(messageId);
  }
}

async function resolveMediaUrl(source) {
  if (source.startsWith("http://") || source.startsWith("https://") || source.startsWith("data:") || source.startsWith("blob:")) {
    return source;
  }
  
  // Clean file:// protocol if present
  let cleanSource = source;
  if (source.toLowerCase().startsWith("file://")) {
    cleanSource = source.slice(7);
  }

  // Attempt resolving from active FsAdapter
  if (window.ExplorerUI) {
    const engine = window.ExplorerUI.getEngine();
    if (engine && engine.adapter) {
      try {
        const absPath = engine.absPath(cleanSource);
        const buf = await engine.adapter.readBuffer(absPath);
        
        // Find correct MIME type based on extension
        const ext = window.FileBlocks.extFor(absPath);
        let mime = "application/octet-stream";
        if (["png", "jpg", "jpeg", "gif", "webp", "svg", "apng", "avif"].includes(ext)) {
          mime = `image/${ext === "jpg" ? "jpeg" : ext}`;
        } else if (["mp3", "wav", "ogg", "aac", "m4a", "opus", "flac"].includes(ext)) {
          mime = `audio/${ext === "mp3" ? "mpeg" : ext}`;
        } else if (["mp4", "webm", "ogv", "mov", "mkv"].includes(ext)) {
          mime = `video/${ext === "mov" ? "quicktime" : ext}`;
        }
        
        const blob = new Blob([buf], { type: mime });
        return URL.createObjectURL(blob);
      } catch (e) {
        console.warn("Failed resolving local media via adapter:", cleanSource, e);
      }
    }
  }
  
  return source;
}

async function renderMediaReferences(ownerId, container, refs) {
  const version = (renderedMediaVersions.get(ownerId) || 0) + 1;
  renderedMediaVersions.set(ownerId, version);
  clearMediaUrls(ownerId);
  if (!refs || refs.length === 0) {
    container.innerHTML = '';
    container.style.display = 'none';
    return;
  }

  const existing = new Map();
  for (const child of container.children) {
    const id = child.dataset?.id;
    if (id) existing.set(id, child);
  }

  container.style.display = 'flex';
  const urlsToTrack = [];
  renderedMediaUrls.set(ownerId, urlsToTrack);

  let index = 1;
  for (const ref of refs) {
    const refId = `${ref.kind}:${ref.source}`;
    let widget = existing.get(refId);
    if (!widget) {
      widget = document.createElement('div');
      widget.className = 'media-widget';
      widget.dataset.id = refId;

      const header = document.createElement('div');
      header.className = 'media-widget-header';

      const kindLabel = document.createElement('span');
      kindLabel.className = 'media-widget-kind';
      kindLabel.textContent = `${ref.kind} #${String(index++).padStart(2, '0')}`;

      const sourceLabel = document.createElement('span');
      sourceLabel.className = 'media-widget-source';
      sourceLabel.textContent = ref.source;
      sourceLabel.title = ref.source;

      header.append(kindLabel, sourceLabel);
      widget.append(header);

      const body = document.createElement('div');
      body.className = 'media-widget-body';

      const resolvedUrl = await resolveMediaUrl(ref.source);
      if (renderedMediaVersions.get(ownerId) !== version) {
        if (resolvedUrl && resolvedUrl.startsWith("blob:")) URL.revokeObjectURL(resolvedUrl);
        return;
      }
      if (resolvedUrl && resolvedUrl.startsWith("blob:")) urlsToTrack.push(resolvedUrl);

      if (ref.kind === 'image') {
        const img = document.createElement('img');
        img.className = 'media-img';
        img.src = resolvedUrl;
        img.loading = 'lazy';
        img.onerror = () => {
          body.innerHTML = `<span style="font-size:10px;color:var(--muted)">Image failed to load: ${ref.source}</span>`;
        };
        body.append(img);
      } else if (ref.kind === 'audio') {
        const audio = document.createElement('audio');
        audio.className = 'media-audio';
        audio.src = resolvedUrl;
        audio.controls = true;
        audio.onerror = () => {
          body.innerHTML = `<span style="font-size:10px;color:var(--muted)">Audio playback failed: ${ref.source}</span>`;
        };
        body.append(audio);
      } else if (ref.kind === 'video') {
        const video = document.createElement('video');
        video.className = 'media-video';
        video.src = resolvedUrl;
        video.controls = true;
        video.onerror = () => {
          body.innerHTML = `<span style="font-size:10px;color:var(--muted)">Video playback failed: ${ref.source}</span>`;
        };
        body.append(video);
      }

      widget.append(body);
    } else {
      existing.delete(refId);
    }

    container.appendChild(widget);
  }

  for (const [, orphan] of existing) {
    orphan.remove();
  }
}

async function renderMessageMedia(messageId, container, text) {
  // Backwards-compatible wrapper.  app.js v60 renders media in the blocks
  // panel, not in message cards, but tools may still call this directly.
  return renderMediaReferences(messageId, container, window.MediaParser.findMediaReferences(text));
}

window.MediaRenderer = {
  renderMessageMedia,
  renderMediaReferences,
  clearMediaUrls
};
})();
