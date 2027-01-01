/* Ports signature_extractor.py for multi-language signature extraction */
(() => {
'use strict';

const SUPPORTED_SIGNATURE_EXTS = new Set([
  "py", "js", "ts", "jsx", "tsx",
  "html", "htm", "wgsl", "glsl", "vert", "frag",
  "java", "cpp", "c", "h", "go", "rs", "cs", "php"
]);

function stripCommonComments(content) {
  content = content.replace(/\/\*[\s\S]*?\*\//g, "");
  return content.replace(/\/\/.*$/gm, "");
}

const PythonExtractor = {
  stripComments(content) {
    content = content.replace(/"""[\s\S]*?"""/g, "");
    content = content.replace(/'''[\s\S]*?'''/g, "");
    return content.replace(/#.*$/gm, "");
  },
  getPatterns() {
    return [
      "\\bdef\\s+\\w+\\s*\\(.*?\\)",
      "\\bclass\\s+\\w+(?:\\s*\\([^)]*\\))?"
    ];
  },
  cleanSignature(sig) {
    sig = sig.replace(/@\w+(?:\(.*?\)|)/g, "");
    sig = sig.replace(/\s+/g, " ").trim();
    return sig.replace(/:$/, "").trim();
  }
};

const ShaderExtractor = {
  stripComments(content) {
    return stripCommonComments(content);
  },
  getPatterns() {
    return [
      "\\bstruct\\s+\\w+",
      "\\bfn\\s+\\w+\\s*\\(.*?\\)(?:\\s*->\\s*[\\w<>]+)?",
      "\\b(?:void|vec[234]|mat[234]|float|int)\\s+\\w+\\s*\\(.*?\\)",
      "\\b(?:uniform|var)\\s+[^;\\{]+"
    ];
  },
  cleanSignature(sig) {
    sig = sig.replace(/\b(attribute|uniform|varying)\b/g, "");
    sig = sig.replace(/@\w+(?:\(.*?\)|)/g, "");
    return sig.replace(/\s+/g, " ").trim();
  }
};

const CLikeExtractor = {
  stripComments(content) {
    return stripCommonComments(content);
  },
  getPatterns() {
    return [
      "\\bclass\\s+\\w+",
      "\\b(?:public|private|protected|static|final)\\s+.*?\\s+\\w+\\s*\\(.*?\\)\\s*\\{?",
      "\\b(?:void|int|float|double|bool|char|long|byte)\\s+\\w+\\s*\\(.*?\\)\\s*\\{?",
      "\\bfunc\\s+(?:\\([^)]*\\)\\s*)?\\w+\\s*\\(.*?\\)[^{]*"
    ];
  },
  cleanSignature(sig) {
    sig = sig.replace(/\b(public|private|protected|static|final)\b/g, "");
    sig = sig.replace(/\s+/g, " ");
    return sig.replace(/;/g, "").replace(/\{+$/, "").trim();
  }
};

const RustExtractor = {
  stripComments(content) {
    return stripCommonComments(content);
  },
  getPatterns() {
    return [
      "\\b(?:pub\\s+)?fn\\s+\\w+\\s*\\(.*?\\)(?:\\s*->\\s*[^{]+)?",
      "\\b(?:pub\\s+)?struct\\s+\\w+(?:\\s*\\{[^}]*\\})?",
      "\\b(?:pub\\s+)?enum\\s+\\w+(?:\\s*\\{[^}]*\\})?",
      "\\b(?:pub\\s+)?trait\\s+\\w+",
      "\\b(?:pub\\s+)?impl\\s+(?:\\w+(?:<[^>]+>)?\\s+for\\s+)?\\w+(?:<[^>]+>)?"
    ];
  },
  cleanSignature(sig) {
    sig = sig.replace(/\s+/g, " ").trim();
    sig = sig.replace(/\s*\(\s*/g, "(");
    sig = sig.replace(/\s*\)\s*/g, ")");
    sig = sig.replace(/\s*,\s*/g, ", ");
    sig = sig.replace(/\s*\{[^}]*\}\s*/g, " ");
    return sig.trim();
  }
};

function jsStripComments(content, mode) {
  if (mode === "A" || mode === "B") {
    content = content.replace(/\/\*\*[\s\S]*?\*\//g, "");
  }
  content = content.replace(/\/\*[\s\S]*?\*\//g, "");
  return content.replace(/\/\/.*$/gm, "");
}

function jsCleanSignature(sig, mode) {
  if (mode === "A") {
    sig = sig.replace(/\bexport\b/g, "");
    sig = sig.replaceAll("declare ", "");
    sig = sig.replace(/<[^>]+>/g, "");
    sig = sig.replace(/\s+/g, " ");
    sig = sig.replace(/\{[^}]*\}/g, "");
    sig = sig.replace(/\s+/g, " ");
    sig = sig.replace(/[&|:=;{\s]+$/, "").trim();
    if (sig.includes("`") || sig.includes("</span>") || sig.includes("/**")) {
      if (!/^(export|class|function|public|type|interface|const)\b/.test(sig)) {
        return "";
      }
    }
    return sig;
  }
  if (mode === "B") {
    sig = sig.replace(/\bexport\b/g, "");
    sig = sig.replaceAll("declare ", "");
    sig = sig.replace(/\s+/g, " ");
    sig = sig.replace(/\{[^}]*\}/g, "");
    sig = sig.replace(/\{[^}]*\}/g, "");
    sig = sig.replace(/[=\s]+$/, "").trim();
    return sig;
  }
  // DEFAULT
  sig = sig.replace(/\b(export|default|async)\b/g, "");
  sig = sig.replace(/@\w+(?:\(.*?\)|)/g, "");
  sig = sig.replace(/\s+/g, " ");
  sig = sig.replace(/\{[^}]*\}/g, "");
  sig = sig.replaceAll(";", "");
  sig = sig.replace(/\bfunction\b/g, "fun");
  return sig.trim();
}

function jsExtractModeA(content) {
  const cleaned = jsStripComments(content, "A");
  const startPattern = /^\s*(export\s+(?:class|function|interface|type|enum|const)\b|class\s+|public\s+|const\s+\w+\s*:|function\s+)/;
  const cleanLines = [];
  let currentSig = "";
  let braceCount = 0;
  let parenCount = 0;
  const lines = cleaned.split(/\r?\n/);
  for (const line of lines) {
    const stripped = line.trim();
    if (!stripped) continue;
    if (!currentSig) {
      if (startPattern.test(line)) {
        currentSig = stripped;
      } else {
        continue;
      }
    } else {
      currentSig += " " + stripped;
    }

    braceCount += (stripped.split("{").length - 1) - (stripped.split("}").length - 1);
    parenCount += (stripped.split("(").length - 1) - (stripped.split(")").length - 1);

    let isComplete = false;
    if (stripped.includes(";") && braceCount <= 0 && parenCount <= 0) {
      isComplete = true;
    } else if (braceCount === 0 && parenCount === 0) {
      isComplete = true;
    }

    if (isComplete || braceCount < 0 || parenCount < 0) {
      const cleanedSig = jsCleanSignature(currentSig, "A");
      if (cleanedSig && !cleanedSig.startsWith("export *") && !["export type", "export interface", "export class"].includes(cleanedSig)) {
        cleanLines.push(cleanedSig);
      }
      currentSig = "";
      braceCount = 0;
      parenCount = 0;
    }
  }
  return [cleanLines.join("\n"), cleanLines.length];
}

function jsExtractNonModeA(content, mode) {
  const cleaned = jsStripComments(content, mode);
  const patterns = mode === "B"
    ? ["((?:export\\s+)?(?:class|function|interface|type|enum|const)\\s+[^;]+|public\\s+[^;]+)"]
    : [
        "\\bfunction\\s+\\w+\\s*\\(.*?\\)",
        "\\bconst\\s+\\w+\\s*=\\s*\\(.*?\\)\\s*=>",
        "\\bclass\\s+\\w+",
        "^\\s*(?:async\\s+)?\\b(?!if|for|while|switch|catch\\b)\\w+\\s*\\(.*?\\)\\s*\\{"
      ];
  const regex = new RegExp(patterns.join("|"), "gms");
  const cleanLines = [];
  let match;
  while ((match = regex.exec(cleaned)) !== null) {
    const sig = match[0].trim();
    if (mode === "B") {
      if (sig === "export" || sig === "export *" || sig === "export default" || sig.startsWith("export * from")) {
        continue;
      }
    }
    const cleanedSig = jsCleanSignature(sig, mode).replace(/\{+$/, "").trim();
    if (mode === "B" && (!cleanedSig || cleanedSig === "export type" || cleanedSig === "export interface")) {
      continue;
    }
    if (cleanedSig) {
      cleanLines.push(cleanedSig);
    }
  }
  const lines = cleanLines.filter(line => line.trim() !== "");
  return [lines.join("\n"), lines.length];
}

function extractFromHtml(content) {
  const regex = /<script[\s\S]*?>([\s\S]*?)<\/script>/gi;
  const scriptBlocks = [];
  let match;
  while ((match = regex.exec(content)) !== null) {
    scriptBlocks.push(match[1]);
  }
  const jsContent = scriptBlocks.join("\n");
  return jsExtractModeA(jsContent);
}

function extractBase(content, extractor) {
  const cleaned = extractor.stripComments(content);
  const patterns = extractor.getPatterns();
  if (!patterns || !patterns.length) return ["", 0];
  const regex = new RegExp(patterns.join("|"), "gms");
  const cleanLines = [];
  let match;
  while ((match = regex.exec(cleaned)) !== null) {
    const sig = match[0].trim();
    const cleanedSig = extractor.cleanSignature(sig).replace(/\{+$/, "").trim();
    if (cleanedSig) {
      cleanLines.push(cleanedSig);
    }
  }
  const lines = cleanLines.filter(line => line.trim() !== "");
  return [lines.join("\n"), lines.length];
}

function supportsSignatures(extension) {
  return SUPPORTED_SIGNATURE_EXTS.has((extension || "").toLowerCase());
}

function extractSignatures(content, extension, mode = "A") {
  const ext = (extension || "").toLowerCase();
  if (!SUPPORTED_SIGNATURE_EXTS.has(ext)) {
    return ["", 0];
  }
  if (ext === "html" || ext === "htm") {
    return extractFromHtml(content);
  }
  if (["js", "ts", "jsx", "tsx"].includes(ext)) {
    const activeMode = mode || "A";
    if (activeMode === "A") {
      return jsExtractModeA(content);
    } else {
      return jsExtractNonModeA(content, activeMode);
    }
  }
  let extractor = null;
  if (ext === "py") extractor = PythonExtractor;
  else if (["wgsl", "glsl", "vert", "frag"].includes(ext)) extractor = ShaderExtractor;
  else if (["java", "cpp", "c", "h", "cs", "php", "go"].includes(ext)) extractor = CLikeExtractor;
  else if (ext === "rs") extractor = RustExtractor;

  if (extractor) {
    return extractBase(content, extractor);
  }
  return ["", 0];
}

window.SignatureExtractor = {
  supportsSignatures,
  extractSignatures
};
})();
