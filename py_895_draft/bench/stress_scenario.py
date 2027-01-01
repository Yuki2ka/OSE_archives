"""
Python port of rust_88/core/src/stress_scenario.rs — backend- and GUI-independent
scripted workload for the stress-test button, matching rust_88 exactly.
"""
from __future__ import annotations
from dataclasses import dataclass
from typing import Optional

# Import the reference ChatML parser used by rust_88 for validation
from src.chatml_parser import START, END, parse
from src.chat_document import ChatDocument as MessageChatDocument, Message


# Keep the GUI stress button responsive while retaining every edit category and
# the same final eight completed code-block cards at scale 1.  The old workload
# used twice as many streamed chunks, turns, and code lines.
CODE_LINES_PER_BLOCK = 10
STREAM_TURNS_PER_SCALE = 1
STREAM_CHUNKS_PER_TURN = 6
FINAL_STREAM_CHUNKS = 4


@dataclass
class StressContent:
    # Legacy dataclass kept for backward compatibility with old stress runners
    phase1: str
    block_edits: list[str]
    deletes: list[Optional[list[int]]]
    expected: str


@dataclass
class StressOp:
    pass


@dataclass
class LoadOp(StressOp):
    text: str


@dataclass
class AppendMessageOp(StressOp):
    role: str
    content: str


@dataclass
class StreamIntoLastOp(StressOp):
    chunks: list[str]


@dataclass
class EditMessageOp(StressOp):
    index: int
    at: int
    text: str


@dataclass
class EditBlockBodyOp(StressOp):
    index: int
    at: int
    text: str


@dataclass
class MoveMessageOp(StressOp):
    index: int
    by: int


@dataclass
class DeleteMessageOp(StressOp):
    index: int


# Alias for compatibility
StressOp = LoadOp | AppendMessageOp | StreamIntoLastOp | EditMessageOp | EditBlockBodyOp | MoveMessageOp | DeleteMessageOp


@dataclass
class StressScenario:
    label: str
    ops: list

    def total_edits(self) -> int:
        n = 0
        for op in self.ops:
            if isinstance(op, StreamIntoLastOp):
                n += len(op.chunks)
            else:
                n += 1
        return n


def initial_doc(scale: int = 1) -> str:
    # Rust's format string inserts a separator newline after the generated
    # markdown (which already ends in one); keep the exact source text in all
    # GUI ports.
    return f"{START}system\nYou are a concise, careful assistant.\n{END}\n{START}user\n{build_big_markdown(scale)}\n{END}\n"


def build_big_markdown(scale: int = 1) -> str:
    s = "# System Setup Guide\n\n"
    for (lang, title) in [
        ("rust", "Rust backend"),
        ("python", "Python pipeline"),
        ("js", "JS frontend"),
    ]:
        for b in range(scale):
            s += f"## {title} — component {b}\n\n"
            s += "Below is the reference implementation plus review notes.\n\n"
            s += f"```{lang}\n"
            for i in range(CODE_LINES_PER_BLOCK * scale):
                s += code_line(lang, i)
            s += "```\n\n"
    s += "## Conclusion\n\nAll systems reviewed; see per-component notes.\n"
    return s


def code_line(lang: str, i: int) -> str:
    if lang == "rust":
        return f"    let value_{i} = compute(&ctx); // record {i}\n"
    elif lang == "python":
        return f"    result_{i} = process(items[{i}], config=cfg, verbose=True)  # item {i}\n"
    else:
        return f"  const item{i} = await store.get({i}, {{ recursive: true }}); // {i}\n"


def stream_snippet(i: int) -> str:
    """One of six compact LLM-style chunks.

    A complete response still exercises two fenced-code projections, but it
    needs only six visual stream updates instead of twelve.  Keeping both
    fences in the abbreviated response preserves the scale-1 final state of
    eight visible completed blocks.
    """
    lines = [
        "The implementation looks correct overall.\n",
        "I found a few bottlenecks worth addressing:\n\n",
        "  1. The inner loop recomputes the hash every iteration.\n  2. Memory is re-allocated per batch instead of pooled.\n",
        "  3. The fallback path is quadratic in the worst case.\n\nHere is a compact revised hot path:\n```rust\npub fn fast(items: &[Item]) -> Vec<&Item> {\n    items.iter().filter(|it| it.active).collect()\n}\n```\n\n",
        "A matching small Python path:\n```python\ndef fast(items):\n    return [item for item in items if item.active]\n```\n\n",
        "Let me know if you'd like it tuned to your data size.\n",
    ]
    return lines[i % len(lines)]


def final_stream_snippet(i: int) -> str:
    """Compact fence-free final answer chunks for the last streamed turn."""
    lines = [
        "Final summary: the structure is sound.\n",
        "Prioritize the hot loop and allocation path first.\n",
        "Measure the fallback path before changing its API.\n",
        "Verdict: optimize incrementally and keep the current tests.\n",
    ]
    return lines[i % len(lines)]


def build_full_scenario(scale: int = 1) -> StressScenario:
    scale = max(1, min(5, scale))
    ops: list = []
    # 1. Load initial document
    ops.append(LoadOp(text=initial_doc(scale)))

    # 2. Append second big-markdown message
    ops.append(AppendMessageOp(role="user", content=build_big_markdown(scale)))

    # 3. One compact assistant turn per scale, streamed like LLM inference
    for turn in range(STREAM_TURNS_PER_SCALE * scale):
        ops.append(AppendMessageOp(
            role="user",
            content=f"Prompt {turn}: summarize the code above and list the three biggest bottlenecks.",
        ))
        ops.append(AppendMessageOp(role="assistant", content=""))
        chunks = [stream_snippet(c) for c in range(STREAM_CHUNKS_PER_TURN * scale)]
        ops.append(StreamIntoLastOp(chunks=chunks))

    # 4. Paste a line into middle of existing message body
    ops.append(EditMessageOp(index=1, at=3, text="// NOTE: pasted into middle\n"))

    # 5. Edit inside first fenced code block
    ops.append(EditBlockBodyOp(index=0, at=0, text="// edited block body\n"))

    # 6. Reorder: move early message down one
    ops.append(MoveMessageOp(index=1, by=1))

    # 7. Final compact streamed answer, then delete a middle message
    ops.append(AppendMessageOp(role="user", content="Wrap up: give the final verdict."))
    ops.append(AppendMessageOp(role="assistant", content=""))
    final_chunks = [final_stream_snippet(c) for c in range(FINAL_STREAM_CHUNKS * scale)]
    ops.append(StreamIntoLastOp(chunks=final_chunks))
    ops.append(DeleteMessageOp(index=3))

    label = f"full-{len(ops)} (scale {scale})"
    return StressScenario(label=label, ops=ops)


# ─── Reference model (Python port of rust_88 RefModel) ─────────────────────────

class MessageRecord:
    def __init__(self, id: str, role: str, content: str):
        self.id = id
        self.role = role
        self.content = content

    def content_len(self) -> int:
        return len(self.content)


class ChatDocument:
    def __init__(self):
        self.messages: list[MessageRecord] = []
        self.revision = 0

    def reset_chatml(self, text: str):
        tree = parse(text, None)
        self.messages = []
        for msg in tree.get("messages", []):
            body_start = msg.get("body_start", 0)
            body_end = msg.get("body_end", 0)
            content = text[body_start:body_end] if body_start < body_end else ""
            self.messages.append(MessageRecord(
                id=msg.get("id", f"m:{msg.get('role', 'unknown')}:0"),
                role=msg.get("role", "user"),
                content=content,
            ))
        self.revision = 0

    def to_chatml(self) -> str:
        out = ""
        for msg in self.messages:
            out += f"{START}{msg.role}\n{msg.content}{END}\n"
        return out

    def edit_message_content(self, msg_id: str, start: int, end: int, text: str):
        for msg in self.messages:
            if msg.id == msg_id:
                msg.content = msg.content[:start] + text + msg.content[end:]
                self.revision += 1
                return True
        return False

    def scan_blocks(self) -> list:
        # Simplified scan for benchmark validation
        return []

    def edit_block_body(self, block_id: str, start: int, end: int, text: str) -> bool:
        return False

    def move_message(self, msg_id: str, by: int) -> bool:
        idx = None
        for i, msg in enumerate(self.messages):
            if msg.id == msg_id:
                idx = i
                break
        if idx is None:
            return False
        target = idx + by
        if target < 0 or target >= len(self.messages):
            return False
        msg = self.messages.pop(idx)
        target = max(0, min(target, len(self.messages) - 1))
        self.messages.insert(target, msg)
        self.revision += 1
        return True

    def delete_message(self, msg_id: str) -> bool:
        for i, msg in enumerate(self.messages):
            if msg.id == msg_id:
                self.messages.pop(i)
                self.revision += 1
                return True
        return False


class RefModel:
    """Reference model for stress validation, matching Rust RefModel."""

    def __init__(self):
        self.doc = MessageChatDocument()

    def apply(self, op):
        if isinstance(op, LoadOp):
            self.doc.load_chatml(op.text)
        elif isinstance(op, AppendMessageOp):
            msg_id = f"m:ref:{len(self.doc.messages)}"
            self.doc.messages.append(Message(msg_id, op.role, op.content))
            self.doc.revision += 1
            self.doc._invalidate_structure()
        elif isinstance(op, StreamIntoLastOp):
            if not self.doc.messages:
                return
            msg = self.doc.messages[-1]
            at = msg.content_len
            for chunk in op.chunks:
                self.doc.edit_message_content(msg.id, at, at, chunk)
                at += len(chunk)
        elif isinstance(op, EditMessageOp):
            if op.index >= len(self.doc.messages):
                return
            msg = self.doc.messages[op.index]
            at = min(op.at, msg.content_len)
            self.doc.edit_message_content(msg.id, at, at, op.text)
        elif isinstance(op, EditBlockBodyOp):
            blocks = self.doc.scan_blocks()
            if op.index < len(blocks):
                self.doc.edit_block_body(blocks[op.index].id, op.at, op.at, op.text)
        elif isinstance(op, MoveMessageOp):
            if op.index < len(self.doc.messages):
                self.doc.move_message(self.doc.messages[op.index].id, op.by)
        elif isinstance(op, DeleteMessageOp):
            if op.index < len(self.doc.messages):
                self.doc.delete_message(self.doc.messages[op.index].id)
        else:
            raise TypeError(f"Unknown op: {op}")

    def serialize(self) -> str:
        return self.doc.to_chatml()


# Keep legacy build_stress_content for backward compatibility with old runners
from .stress_content import build_stress_content, build_expected_block_bodies
