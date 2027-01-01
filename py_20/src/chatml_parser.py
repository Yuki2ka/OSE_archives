import re
from typing import Any


def _build_delim(inner: str) -> str:
    return chr(60) + chr(124) + inner + chr(124) + chr(62)


START = _build_delim("im_start")
END = _build_delim("im_end")


def lines_of(text: str) -> list[dict[str, Any]]:
    out: list[dict[str, Any]] = []
    start = 0
    text_len = len(text)
    while start <= text_len:
        nl = text.find("\n", start)
        end = text_len if nl < 0 else nl
        out.append({
            "start": start,
            "end": end,
            "next": text_len if nl < 0 else nl + 1,
            "text": text[start:end],
        })
        if nl < 0:
            break
        start = nl + 1
    return out


def parse_chatml(text: str, previous: dict[str, Any] | None = None) -> dict[str, Any]:
    if previous is None:
        previous = {"messages": []}

    text_len = len(text)
    result = {"messages": [], "blocks": [], "diagnostics": []}
    old: dict[str, Any] = {}
    for m in previous.get("messages", []):
        old[f"{m['role']}|{m['ordinal']}"] = m["id"]

    lines = lines_of(text)
    roles: dict[str, int] = {}
    active = None
    start_re = '^' + re.escape(START) + r'(.*)$'
    end_re = '^' + re.escape(END) + r'\s*$'

    for line in lines:
        match = re.match(start_re, line["text"])
        if match:
            if active:
                active["bodyEnd"] = line["start"]
                result["messages"].append(active)
                result["diagnostics"].append(f"unclosed {active['role']}")
            role = match.group(1).strip() or "unnamed"
            ordinal = roles.get(role, 0)
            roles[role] = ordinal + 1
            active = {
                "id": old.get(f"{role}|{ordinal}", f"m:{role}:{ordinal}"),
                "role": role,
                "ordinal": ordinal,
                "openStart": line["start"],
                "openEnd": line["next"],
                "bodyStart": line["next"],
                "bodyEnd": text_len,
                "closed": False,
            }
            continue

        if re.match(end_re, line["text"]):
            if not active:
                result["diagnostics"].append(f"stray message end at {line['start']}")
                continue
            active["bodyEnd"] = line["start"]
            active["closeStart"] = line["start"]
            active["closeEnd"] = line["next"]
            active["closed"] = True
            result["messages"].append(active)
            active = None

    if active:
        result["messages"].append(active)
        result["diagnostics"].append(f"unclosed {active['role']}")

    for message in result["messages"]:
        fence = None
        index = 0
        for line in lines:
            if line["start"] < message["bodyStart"] or line["start"] >= message["bodyEnd"]:
                continue
            m = re.match(r'^\s*(`{3,}|~{3,})(.*)$', line["text"])
            if not m:
                continue
            if not fence:
                fence = {
                    "mark": m.group(1)[0],
                    "length": len(m.group(1)),
                    "openStart": line["start"],
                    "openEnd": line["next"],
                    "bodyStart": line["next"],
                    "title": m.group(2).strip() or "plain text",
                    "index": index,
                }
                index += 1
                continue
            if m.group(1)[0] == fence["mark"] and len(m.group(1)) >= fence["length"]:
                body_end = line["start"]
                if body_end > fence["bodyStart"] and text[body_end - 1] == "\n":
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
        if fence:
            result["blocks"].append({
                **fence,
                "id": f"{message['id']}:b:{fence['index']}",
                "messageId": message["id"],
                "messageRole": message["role"],
                "bodyEnd": message["bodyEnd"],
                "closed": False,
            })
            result["diagnostics"].append(f"unclosed code fence in {message['role']}")

    return result


def semantic_shape(tree: dict[str, Any]) -> dict[str, Any]:
    return {
        "messages": [{
            "role": m["role"],
            "closed": bool(m["closed"]),
            "bodyStart": m["bodyStart"],
            "bodyEnd": m["bodyEnd"],
        } for m in tree["messages"]],
        "blocks": [{
            "messageRole": b["messageRole"],
            "title": b["title"],
            "closed": bool(b["closed"]),
            "bodyStart": b["bodyStart"],
            "bodyEnd": b["bodyEnd"],
        } for b in tree["blocks"]],
        "diagnostics": list(tree["diagnostics"]),
    }


def same_shape(a: dict[str, Any], b: dict[str, Any]) -> bool:
    import json
    return json.dumps(a, sort_keys=True) == json.dumps(b, sort_keys=True)


def first_difference(actual: str, expected: str) -> dict[str, Any] | None:
    n = min(len(actual), len(expected))
    pos = 0
    while pos < n and actual[pos] == expected[pos]:
        pos += 1
    if pos == len(actual) and pos == len(expected):
        return None
    return {
        "position": pos,
        "expected": expected[pos:pos + 80],
        "actual": actual[pos:pos + 80],
    }
