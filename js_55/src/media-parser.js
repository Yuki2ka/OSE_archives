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
    }
  }
  
  // 2. Parse absolute URLs: http://, https://, file://
  const urlRegex = /(?:https?:\/\/|file:\/\/)[^\s<>()]+/gi;
  while ((match = urlRegex.exec(text)) !== null) {
    const url = match[0].replace(/[.,;:!?]+$/, ""); // trim trailing punctuation
    const kind = getMediaKind(url);
    if (kind) {
      const alreadyCaptured = references.some(r => r.start <= match.index && r.end >= match.index + url.length);
      if (!alreadyCaptured) {
        references.push({
          kind,
          source: url,
          start: match.index,
          end: match.index + url.length
        });
      }
    }
  }
  
  // 3. Parse standalone lines with relative paths
  const lines = text.split(/\r?\n/);
  let offset = 0;
  for (const line of lines) {
    const stripped = line.trim();
    const kind = getMediaKind(stripped);
    if (kind && !stripped.startsWith("![") && !stripped.startsWith("[")) {
      const alreadyCaptured = references.some(r => r.start <= offset && r.end >= offset + line.length);
      if (!alreadyCaptured) {
        const start = offset + line.indexOf(stripped);
        references.push({
          kind,
          source: stripped,
          start,
          end: start + stripped.length
        });
      }
    }
    offset += line.length + 1; // +1 for the newline character
  }
  
  return references;
}

window.MediaParser = {
  findMediaReferences,
  getMediaKind
};
})();
