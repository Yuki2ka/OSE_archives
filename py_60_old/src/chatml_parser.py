"""
Python port of js/src/chatml-parser.js - reference ChatML parser.
Must produce identical semanticShape to JS reference for benchmark validation.

Original JS uses delimiter tokens to mark message boundaries:
 - START token marks the beginning of a message (followed by role name)
 - END token marks the end of a message
 - messages are delimited by START + role and END
 - inside each message, fenced code blocks: ``` or ~~~ with title
 - stable ID allocation via previous tree map (role|ordinal -> id)
"""
from __future__ import annotations
import re
import hashlib
from typing import List, Dict, Any, Optional

from .image_reference_parser import assign_stable_image_ids, find_image_references
from .audio_reference_parser import assign_stable_audio_ids, find_audio_references
from .path_reference_parser import assign_stable_file_ids, find_file_references

def _build_delim(inner: str) -> str:
    return chr(60) + chr(124) + inner + chr(124) + chr(62)

START = _build_delim("im_start")
END = _build_delim("im_end")

START_RE = re.compile(r"^" + re.escape(START) + r"(.*)$")
END_RE = re.compile(r"^" + re.escape(END) + r"\s*$")
FENCE_RE = re.compile(r"^\s*(`{3,}|~{3,})(.*)$")

def is_bare_fence(line: str) -> bool:
    m = FENCE_RE.match(line)
    return bool(m and not m.group(2).strip())

def previous_block_name(lines: List[Dict[str, Any]], line_index: int, message: Dict[str, Any]) -> Dict[str, Any]:
    if line_index <= 0:
        return {"name": "Unnamed block", "unnamed": True}
    prev = lines[line_index - 1]
    if prev["start"] < message["bodyStart"]:
        return {"name": "Unnamed block", "unnamed": True}
    candidate = prev["text"].strip()
    if not candidate or is_bare_fence(candidate):
        return {"name": "Unnamed block", "unnamed": True}
    return {"name": candidate, "unnamed": False}

def lines_of(text: str) -> List[Dict[str, Any]]:
    out = []
    start = 0
    n = len(text)
    while start <= n:
        nl = text.find("\n", start)
        if nl < 0:
            end = n
            nxt = n
        else:
            end = nl
            nxt = nl + 1
        out.append({"start": start, "end": end, "next": nxt, "text": text[start:end]})
        if nl < 0:
            break
        start = nl + 1
    return out

def parse(text: str, previous: Optional[Dict[str, Any]] = None) -> Dict[str, Any]:
    if previous is None:
        previous = {"messages": []}
    result: Dict[str, Any] = {"messages": [], "blocks": [], "images": [], "audios": [], "files": [], "diagnostics": []}
    # A role and its ordinal are presentation metadata, not identity.  Keep
    # cards, file links, and editor widgets attached when a role is renamed or
    # whole messages are reordered.  The previous parse stores a body digest;
    # matching it first is stable for those structural edits.  Role/ordinal is
    # only a deterministic fallback for genuinely new or edited messages.
    old: Dict[str, str] = {}
    old_by_body: Dict[str, List[str]] = {}
    for m in previous.get("messages", []):
        old[f"{m.get('role')}|{m.get('ordinal',0)}"] = m.get("id", "")
        digest = str(m.get("bodyDigest", ""))
        if digest:
            old_by_body.setdefault(digest, []).append(str(m.get("id", "")))
    used_old_ids: set[str] = set()

    lines = lines_of(text)
    roles: Dict[str, int] = {}
    active: Optional[Dict[str, Any]] = None

    for line in lines:
        mt = START_RE.match(line["text"])
        if mt:
            if active is not None:
                active["bodyEnd"] = line["start"]
                result["messages"].append(active)
                result["diagnostics"].append(f"unclosed {active['role']}")
            role = (mt.group(1).strip() or "unnamed")
            ordinal = roles.get(role, 0)
            roles[role] = ordinal + 1
            id_key = f"{role}|{ordinal}"
            active = {
                "id": "",
                "role": role,
                "ordinal": ordinal,
                "openStart": line["start"],
                "openEnd": line["next"],
                "bodyStart": line["next"],
                "bodyEnd": len(text),
                "closed": False,
            }
            continue
        if END_RE.match(line["text"]):
            if active is None:
                result["diagnostics"].append(f"stray message end at {line['start']}")
                continue
            active["bodyEnd"] = line["start"]
            active["closeStart"] = line["start"]
            active["closeEnd"] = line["next"]
            active["closed"] = True
            result["messages"].append(active)
            active = None

    if active is not None:
        result["messages"].append(active)
        result["diagnostics"].append(f"unclosed {active['role']}")

    # Assign identities only after each body span is known.  A digest survives
    # role changes and moving a complete message.  Consume candidates once so
    # duplicate bodies still receive distinct, deterministic identities.
    for message in result["messages"]:
        body = text[int(message["bodyStart"]):int(message["bodyEnd"])]
        digest = hashlib.blake2b(body.encode("utf-8")).hexdigest()
        message["bodyDigest"] = digest
        candidates = old_by_body.get(digest, [])
        msg_id = next((candidate for candidate in candidates if candidate and candidate not in used_old_ids), "")
        if not msg_id:
            fallback = old.get(f"{message['role']}|{message['ordinal']}", "")
            if fallback and fallback not in used_old_ids:
                msg_id = fallback
        if not msg_id:
            msg_id = f"m:{message['role']}:{message['ordinal']}"
        message["id"] = msg_id
        used_old_ids.add(msg_id)

    # Now scan fenced blocks inside each message
    for message in result["messages"]:
        fence = None
        index = 0
        for line_index, line in enumerate(lines):
            if line["start"] < message["bodyStart"] or line["start"] >= message["bodyEnd"]:
                continue
            m = FENCE_RE.match(line["text"])
            if not m:
                continue
            if fence is None:
                named = previous_block_name(lines, line_index, message)
                fence = {
                    "mark": m.group(1)[0],
                    "length": len(m.group(1)),
                    "openStart": line["start"],
                    "openEnd": line["next"],
                    "bodyStart": line["next"],
                    "title": (m.group(2).strip() or "plain text"),
                    "name": named["name"],
                    "unnamed": named["unnamed"],
                    "index": index,
                }
                index += 1
                continue
            if m.group(1)[0] == fence["mark"] and len(m.group(1)) >= fence["length"]:
                body_end = line["start"]
                if body_end > fence["bodyStart"] and body_end>0 and text[body_end-1] == "\n":
                    body_end -= 1
                result["blocks"].append({
                    **fence,
                    "id": f"{message['id']}:b:{fence['index']}",
                    "messageId": message["id"],
                    "messageRole": message["role"],
                    "bodyEnd": body_end,
                    "closeStart": line["start"],
                    "closeEnd": line["next"],
                    "closed": True,
                })
                fence = None
        if fence is not None:
            result["blocks"].append({
                **fence,
                "id": f"{message['id']}:b:{fence['index']}",
                "messageId": message["id"],
                "messageRole": message["role"],
                "bodyEnd": message["bodyEnd"],
                "closed": False,
            })
            result["diagnostics"].append(f"unclosed code fence in {message['role']}")

    result["images"] = assign_stable_image_ids(
        previous.get("images", []), find_image_references(text, result["messages"]),
    )
    result["audios"] = assign_stable_audio_ids(
        previous.get("audios", []), find_audio_references(text, result["messages"]),
    )
    result["files"] = assign_stable_file_ids(
        previous.get("files", []), find_file_references(text, result["messages"]),
    )
    return result

def semantic_shape(tree: Dict[str, Any]) -> Dict[str, Any]:
    return {
        "messages": [
            {
                "role": m["role"],
                "closed": bool(m.get("closed", False)),
                "bodyStart": m["bodyStart"],
                "bodyEnd": m["bodyEnd"],
            }
            for m in tree.get("messages", [])
        ],
        "blocks": [
            {
                "messageRole": b["messageRole"],
                "title": b["title"],
                "closed": bool(b.get("closed", False)),
                "bodyStart": b["bodyStart"],
                "bodyEnd": b["bodyEnd"],
            }
            for b in tree.get("blocks", [])
        ],
        "diagnostics": list(tree.get("diagnostics", [])),
    }

def same_shape(a: Dict[str, Any], b: Dict[str, Any]) -> bool:
    import json
    return json.dumps(a, sort_keys=True) == json.dumps(b, sort_keys=True)
