"""Multi-language signature extraction (ported from the 2way explorer project).

Routes a file's text to a language-specific extractor by extension and
returns a compact list of declaration signatures.  Used by the explorer
panel's "signature" attach mode.
"""

from __future__ import annotations

import re
from abc import ABC, abstractmethod
from functools import lru_cache
from typing import Dict, Literal, Optional, Type


@lru_cache(maxsize=None)
def _compile_patterns(patterns: tuple[str, ...]) -> re.Pattern:
    return re.compile("|".join(patterns), re.MULTILINE)


SUPPORTED_SIGNATURE_EXTS = {
    "py", "js", "ts", "jsx", "tsx",
    "html", "htm", "wgsl", "glsl", "vert", "frag",
    "java", "cpp", "c", "h", "go", "rs", "cs", "php",
}


class SignatureExtractor(ABC):
    """Base class for language-specific signature extraction."""

    @abstractmethod
    def strip_comments(self, content: str) -> str:
        ...

    @abstractmethod
    def clean_signature(self, sig: str) -> str:
        ...

    def get_patterns(self) -> list[str]:
        return []

    def extract(self, content: str) -> tuple[str, int]:
        cleaned_content = self.strip_comments(content)
        patterns = self.get_patterns()
        if not patterns:
            return ("", 0)

        pattern = _compile_patterns(tuple(patterns))
        clean_lines = []
        for match in pattern.finditer(cleaned_content):
            sig = match.group(0).strip()
            cleaned_sig = self.clean_signature(sig).rstrip("{").strip()
            if cleaned_sig:
                clean_lines.append(cleaned_sig)
        return ("\n".join(line for line in clean_lines if line.strip()), len(clean_lines))


class PythonExtractor(SignatureExtractor):
    def strip_comments(self, content: str) -> str:
        content = re.sub(r'"""[\s\S]*?"""', "", content)
        content = re.sub(r"'''[\s\S]*?'''", "", content)
        return re.sub(r"#.*$", "", content, flags=re.MULTILINE)

    def get_patterns(self) -> list[str]:
        return [
            r"\bdef\s+\w+\s*\(.*?\)",
            r"\bclass\s+\w+(?:\s*\([^)]*\))?",
        ]

    def clean_signature(self, sig: str) -> str:
        sig = re.sub(r"@\w+(?:\(.*?\)|)", "", sig)
        sig = re.sub(r"\s+", " ", sig).strip()
        return sig.rstrip(":")


class JSLikeExtractor(SignatureExtractor):
    """Handles JS, TS, JSX, TSX with a state-machine pass (mode 'A')."""

    def __init__(self, mode: Literal["A", "B", "DEFAULT"] = "A"):
        self.mode = mode

    def strip_comments(self, content: str) -> str:
        if self.mode in ("A", "B"):
            content = re.sub(r"/\*\*[\s\S]*?\*/", "", content)
        content = re.sub(r"/\*[\s\S]*?\*/", "", content)
        return re.sub(r"//.*$", "", content, flags=re.MULTILINE)

    def clean_signature(self, sig: str) -> str:
        if self.mode == "A":
            sig = re.sub(r"\bexport\b", "", sig)
            sig = sig.replace("declare ", "")
            sig = re.sub(r"<[^>]+>", "", sig)
            sig = re.sub(r"\s+", " ", sig)
            sig = re.sub(r"\{[^}]*\}", "", sig)
            sig = re.sub(r"\s+", " ", sig)
            sig = sig.rstrip("&|=:;{ ").strip()
            if any(bad in sig for bad in ["`", "</span>", "/**"]):
                if not sig.startswith(("export", "class", "function", "public", "type", "interface", "const")):
                    return ""
            return sig
        if self.mode == "B":
            sig = re.sub(r"\bexport\b", "", sig)
            sig = sig.replace("declare ", "")
            sig = re.sub(r"\s+", " ", sig)
            sig = re.sub(r"\{[^}]*\}", "", sig)
            sig = sig.rstrip("= ").strip()
            return sig
        sig = re.sub(r"\b(export|default|async)\b", "", sig)
        sig = re.sub(r"@\w+(?:\(.*?\)|)", "", sig)
        sig = re.sub(r"\s+", " ", sig)
        sig = re.sub(r"\{[^}]*\}", "", sig)
        sig = sig.replace(";", "")
        sig = re.sub(r"\bfunction\b", "fun", sig)
        return sig.strip()

    def get_patterns(self) -> list[str]:
        if self.mode == "B":
            return [r"((?:export\s+)?(?:class|function|interface|type|enum|const)\s+[^;]+|public\s+[^;]+)"]
        return [
            r"\bfunction\s+\w+\s*\(.*?\)",
            r"\bconst\s+\w+\s*=\s*\(.*?\)\s*=>",
            r"\bclass\s+\w+",
            r"^\s*(?:async\s+)?\b(?!if|for|while|switch|catch\b)\w+\s*\(.*?\)\s*\{",
        ]

    def extract(self, content: str) -> tuple[str, int]:
        if self.mode == "A":
            content = self.strip_comments(content)
            start_pattern = re.compile(
                r"^\s*(export\s+(?:class|function|interface|type|enum|const)\b|class\s+|public\s+|const\s+\w+\s*:|function\s+)"
            )
            clean_lines = []
            current_sig = ""
            brace_count = 0
            paren_count = 0
            for line in content.splitlines():
                stripped = line.strip()
                if not stripped:
                    continue
                if not current_sig:
                    if start_pattern.match(line):
                        current_sig = stripped
                    else:
                        continue
                else:
                    current_sig += " " + stripped

                stripped_no_strings = re.sub(r'"(?:\\.|[^"\\])*"', "", stripped)
                stripped_no_strings = re.sub(r"'(?:\\.|[^'\\])*'", "", stripped_no_strings)
                stripped_no_strings = re.sub(r"`(?:\\.|[^`\\])*`", "", stripped_no_strings)
                brace_count += stripped_no_strings.count("{") - stripped_no_strings.count("}")
                paren_count += stripped_no_strings.count("(") - stripped_no_strings.count(")")

                is_complete = False
                if ";" in stripped and brace_count <= 0 and paren_count <= 0:
                    is_complete = True
                elif brace_count == 0 and paren_count == 0:
                    is_complete = True

                if is_complete or brace_count < 0 or paren_count < 0:
                    cleaned = self.clean_signature(current_sig)
                    if cleaned and not cleaned.startswith("export *") and cleaned not in ["export type", "export interface", "export class"]:
                        clean_lines.append(cleaned)
                    current_sig, brace_count, paren_count = "", 0, 0
            return ("\n".join(clean_lines), len(clean_lines))

        cleaned_content = self.strip_comments(content)
        pattern = re.compile("|".join(self.get_patterns()), re.MULTILINE | re.DOTALL)
        clean_lines = []
        for match in pattern.finditer(cleaned_content):
            sig = match.group(0).strip()
            if self.mode == "B":
                if sig in ["export", "export *", "export default"] or sig.startswith("export * from"):
                    continue
            cleaned_sig = self.clean_signature(sig).rstrip("{").strip()
            if self.mode == "B" and (not cleaned_sig or cleaned_sig in ["export type", "export interface"]):
                continue
            if cleaned_sig:
                clean_lines.append(cleaned_sig)
        return ("\n".join(line for line in clean_lines if line.strip()), len(clean_lines))


class ShaderExtractor(SignatureExtractor):
    def strip_comments(self, content: str) -> str:
        content = re.sub(r"/\*[\s\S]*?\*/", "", content)
        return re.sub(r"//.*$", "", content, flags=re.MULTILINE)

    def get_patterns(self) -> list[str]:
        return [
            r"\bstruct\s+\w+",
            r"\bfn\s+\w+\s*\(.*?\)(?:\s*->\s*[\w<>]+)?",
            r"\b(?:void|vec[234]|mat[234]|float|int)\s+\w+\s*\(.*?\)",
            r"\b(?:uniform|var)\s+[^;\{]+",
        ]

    def clean_signature(self, sig: str) -> str:
        sig = re.sub(r"\b(attribute|uniform|varying)\b", "", sig)
        sig = re.sub(r"@\w+(?:\(.*?\)|)", "", sig)
        return re.sub(r"\s+", " ", sig).strip()


class CLikeExtractor(SignatureExtractor):
    """Handles Java, C, C++, C#, PHP, Go headers."""

    def strip_comments(self, content: str) -> str:
        content = re.sub(r"/\*[\s\S]*?\*/", "", content)
        return re.sub(r"//.*$", "", content, flags=re.MULTILINE)

    def get_patterns(self) -> list[str]:
        return [
            r"\bclass\s+\w+",
            r"\b(?:public|private|protected|static|final)\s+.*?\s+\w+\s*\(.*?\)\s*\{?",
            r"\b(?:void|int|float|double|bool|char|long|byte)\s+\w+\s*\(.*?\)\s*\{?",
            r"\bfunc\s+(?:\([^)]*\)\s*)?\w+\s*\(.*?\)[^{]*",
        ]

    def clean_signature(self, sig: str) -> str:
        sig = re.sub(r"\b(public|private|protected|static|final)\b", "", sig)
        sig = re.sub(r"\s+", " ", sig)
        return sig.replace(";", "").rstrip("{").strip()


class RustExtractor(SignatureExtractor):
    def strip_comments(self, content: str) -> str:
        content = re.sub(r"/\*[\s\S]*?\*/", "", content)
        return re.sub(r"//.*$", "", content, flags=re.MULTILINE)

    def get_patterns(self) -> list[str]:
        return [
            r"\b(?:pub\s+)?fn\s+\w+\s*\(.*?\)(?:\s*->\s*[^{]+)?",
            r"\b(?:pub\s+)?struct\s+\w+",
            r"\b(?:pub\s+)?enum\s+\w+",
            r"\b(?:pub\s+)?trait\s+\w+",
            r"\b(?:pub\s+)?impl\s+(?:\w+(?:<[^>]+>)?\s+for\s+)?\w+(?:<[^>]+>)?",
        ]

    def clean_signature(self, sig: str) -> str:
        sig = re.sub(r"\s+", " ", sig).strip()
        sig = re.sub(r"\s*\(\s*", "(", sig)
        sig = re.sub(r"\s*\)\s*", ")", sig)
        sig = re.sub(r"\s*,\s*", ", ", sig)
        sig = self._remove_braces(sig)
        return sig.strip()

    @staticmethod
    def _remove_braces(text: str) -> str:
        result = []
        i = 0
        depth = 0
        while i < len(text):
            ch = text[i]
            if ch == '{':
                depth += 1
                i += 1
                continue
            if ch == '}':
                if depth > 0:
                    depth -= 1
                i += 1
                continue
            if depth == 0:
                result.append(ch)
            i += 1
        return ''.join(result).strip()


_EXTRACTOR_MAP: Dict[str, Type[SignatureExtractor]] = {
    "py": PythonExtractor,
    "js": JSLikeExtractor,
    "ts": JSLikeExtractor,
    "jsx": JSLikeExtractor,
    "tsx": JSLikeExtractor,
    "wgsl": ShaderExtractor,
    "glsl": ShaderExtractor,
    "vert": ShaderExtractor,
    "frag": ShaderExtractor,
    "java": CLikeExtractor,
    "cpp": CLikeExtractor,
    "c": CLikeExtractor,
    "h": CLikeExtractor,
    "cs": CLikeExtractor,
    "php": CLikeExtractor,
    "go": CLikeExtractor,
    "rs": RustExtractor,
}


def _extract_from_html(content: str) -> tuple[str, int]:
    script_blocks = re.findall(r"<script[\s\S]*?>([\s\S]*?)</script>", content)
    js_content = "\n".join(script_blocks) if script_blocks else ""
    return JSLikeExtractor(mode="A").extract(js_content)


def supports_signatures(extension: str) -> bool:
    return (extension or "").lower() in SUPPORTED_SIGNATURE_EXTS


def extract_signatures(
    content: str,
    extension: str,
    mode: Optional[Literal["A", "B", "DEFAULT"]] = None,
) -> tuple[str, int]:
    """Main entry point.  Routes to the correct extractor by file extension."""
    ext = (extension or "").lower()
    if ext not in SUPPORTED_SIGNATURE_EXTS:
        return ("", 0)
    if ext in ("html", "htm"):
        return _extract_from_html(content)
    extractor_class = _EXTRACTOR_MAP.get(ext)
    if extractor_class:
        init_kwargs = {"mode": mode} if mode and extractor_class is JSLikeExtractor else {}
        return extractor_class(**init_kwargs).extract(content)
    return ("", 0)
