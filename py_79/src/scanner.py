import re
from dataclasses import dataclass
from typing import List, Dict, Optional


@dataclass
class FencedBlock:
    id: str = ""
    open_start: int = 0
    open_end: int = 0
    body_start: int = 0
    body_end: int = 0
    close_start: int = 0
    close_end: int = 0
    fence_length: int = 0
    name: str = "Unnamed block"
    name_start: Optional[int] = None
    name_end: Optional[int] = None
    unnamed: bool = True
    mapping_valid: bool = False
    _index: int = 0


def scan_structure(text: str) -> List[FencedBlock]:
    lines = []
    start = 0
    text_len = len(text)
    while start <= text_len:
        newline = text.find("\n", start)
        physical_end = text_len if newline == -1 else newline
        content_end = physical_end
        if content_end > start and text[content_end - 1] == "\r":
            content_end -= 1
        lines.append({
            "start": start,
            "end": content_end,
            "next": text_len if newline == -1 else newline + 1,
            "text": text[start:content_end]
        })
        if newline == -1:
            break
        start = newline + 1

    found: List[FencedBlock] = []
    opening = None
    for index, line in enumerate(lines):
        trimmed = line["text"].strip()
        if not opening:
            # The source editor and ChatML parser both support language/info
            # strings after an opening fence (for example a Python fence).  A
            # closing fence remains bare and is handled by the opening branch
            # below, so it cannot be confused with a new opener while a block
            # is active.
            match = re.match(r'^( {0,3})(`{3,}).*$', line["text"])
            if not match:
                continue
            previous = lines[index - 1] if index > 0 else None
            previous_text = previous["text"].strip() if previous else ""
            has_name = bool(previous_text) and not re.match(r'^`{3,}$', previous_text)
            leading = previous["text"].find(previous_text) if has_name else 0
            opening = {
                "open_start": line["start"],
                "open_end": line["end"],
                "body_start": line["next"],
                "fence_length": len(match.group(2)),
                "name": previous_text if has_name else "Unnamed block",
                "name_start": previous["start"] + leading if has_name else None,
                "name_end": previous["start"] + leading + len(previous_text) if has_name else None,
                "unnamed": not has_name
            }
        else:
            if not re.match(r'^`{3,}$', trimmed) or len(trimmed) < opening["fence_length"]:
                continue
            body_end = line["start"]
            if body_end > opening["body_start"] and text[body_end - 1] == "\n":
                body_end -= 1
            if body_end > opening["body_start"] and text[body_end - 1] == "\r":
                body_end -= 1
            found.append(FencedBlock(
                id="",
                open_start=opening["open_start"],
                open_end=opening["open_end"],
                body_start=opening["body_start"],
                body_end=body_end,
                close_start=line["start"],
                close_end=line["next"],
                fence_length=opening["fence_length"],
                name=opening["name"],
                name_start=opening["name_start"],
                name_end=opening["name_end"],
                unnamed=opening["unnamed"],
                mapping_valid=True,
                _index=len(found)
            ))
            opening = None

    return found


def parse_fence_info(rest: str) -> Dict[str, str]:
    info = ""
    lang = ""
    rest = rest.strip()
    if rest:
        parts = rest.split(None, 1)
        lang = parts[0] if parts else ""
        if len(parts) > 1:
            info = parts[1].strip()
    return {"lang": lang, "info": info}


def assign_stable_ids(
    old_blocks: List[FencedBlock],
    next_blocks: List[FencedBlock],
    next_block_id: int
) -> tuple[List[FencedBlock], int]:
    name_map: Dict[str, List[int]] = {}
    for old_idx, old in enumerate(old_blocks):
        name_map.setdefault(old.name, []).append(old_idx)

    used = set()
    result = []
    for index, next_block in enumerate(next_blocks):
        candidate = None
        best_dist = float("inf")

        same_name = name_map.get(next_block.name)
        if same_name:
            for old_idx in same_name:
                if old_blocks[old_idx].id in used:
                    continue
                old = old_blocks[old_idx]
                distance = abs(old.open_start - next_block.open_start)
                if distance < best_dist:
                    best_dist = distance
                    candidate = old

        if not candidate and index < len(old_blocks) and old_blocks[index].id not in used:
            candidate = old_blocks[index]

        if not candidate:
            for old in old_blocks:
                if old.id not in used:
                    candidate = old
                    break

        if candidate:
            block_id = candidate.id
        else:
            block_id = f"block-{next_block_id}"
            next_block_id += 1
        used.add(block_id)
        nb = FencedBlock(
            id=block_id,
            open_start=next_block.open_start,
            open_end=next_block.open_end,
            body_start=next_block.body_start,
            body_end=next_block.body_end,
            close_start=next_block.close_start,
            close_end=next_block.close_end,
            fence_length=next_block.fence_length,
            name=next_block.name,
            name_start=next_block.name_start,
            name_end=next_block.name_end,
            unnamed=next_block.unnamed,
            mapping_valid=True,
            _index=index,
        )
        result.append(nb)

    return result, next_block_id
