/* Unified parser to discover image, audio, and video references in ChatML-compatible text */
(() => {
'use strict';

const IMAGE_EXT = new Set(["apng", "avif", "bmp", "gif", "heic", "jpeg", "jpg", "png", "svg", "tif", "tiff", "webp"]);
const AUDIO_EXT = new Set(["aac", "aiff", "flac", "m4a", "mka", "mp3", "oga", "ogg", "opus", "wav", "weba", "wma"]);
const VIDEO_EXT = new Set(["mp4", "webm", "ogv", "mov", "mkv", "avi", "3gp", "flv"]);

function getExt(url) {
  const path = url.split(/[?#]/)[0].replace(/[\\/]$/, "");
  const parts = path.split(".");
  return parts.length > 1 ? parts[parts.length - 1].toLowerCase() : "";
}

function getMediaKind(url) {
  const ext = getExt(url);
  if (IMAGE_EXT.has(ext)) return "image";
  if (AUDIO_EXT.has(ext)) return "audio";
  if (VIDEO_EXT.has(ext)) return "video";
  return null;
}

function findMediaReferences(text) {
  const references = [];
  const seenSources = new Set();
  
  // 1. Parse markdown image/link patterns: ![alt](url) or [alt](url)
  const markdownRegex = /!?\[([^\]]*)\]\(([^)\s]+)(?:\s+[^)]*)?\)/g;
  let match;
  while ((match = markdownRegex.exec(text)) !== null) {
    const url = match[2].trim();
    const kind = getMediaKind(url);
    if (kind) {
      references.push({
        kind,
        source: url,
        start: match.index,
        end: match.index + match[0].length
      });
      seenSources.add(url);
    }
  }
  
  // 2. Parse absolute URLs: http://, https://, file://
  const urlRegex = /(?:https?:\/\/|file:\/\/)[^\s<>()]+/gi;
  while ((match = urlRegex.exec(text)) !== null) {
    const url = match[0].replace(/[.,;:!?]+$/, "");
    const kind = getMediaKind(url);
    if (kind && !seenSources.has(url)) {
      references.push({
        kind,
        source: url,
        start: match.index,
        end: match.index + url.length
      });
      seenSources.add(url);
    }
  }
  
  // 3. Parse standalone lines with relative paths
  const lines = text.split(/\r?\n/);
  let offset = 0;
  for (const line of lines) {
    const stripped = line.trim();
    const kind = getMediaKind(stripped);
    if (kind && !stripped.startsWith("![") && !stripped.startsWith("[")) {
      if (!seenSources.has(stripped)) {
        const start = offset + line.indexOf(stripped);
        references.push({
          kind,
          source: stripped,
          start,
          end: start + stripped.length
        });
        seenSources.add(stripped);
      }
    }
    offset += line.length + 1;
  }
  
  return references;
}

window.MediaParser = {
  findMediaReferences,
  getMediaKind
};
})();
