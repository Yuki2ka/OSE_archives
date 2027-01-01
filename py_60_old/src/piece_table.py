from __future__ import annotations
import random
from dataclasses import dataclass, field
from typing import Optional, List


class PieceNode:
    __slots__ = ('source', 'chunk', 'start', 'length', 'size', 'priority', 'left', 'right')
    def __init__(self, source: int, chunk: int, start: int, length: int,
                 left: Optional[PieceNode] = None, right: Optional[PieceNode] = None,
                 priority: float | None = None):
        self.source = source
        self.chunk = chunk
        self.start = start
        self.length = length
        self.size = length
        self.priority = priority if priority is not None else random.Random(1).random()  # deterministic for tests
        self.left = left
        self.right = right


class PieceTable:
    def __init__(self, text: str = ""):
        self.original = text
        self.additions: list[str] = []
        self.root: Optional[PieceNode] = None
        self._dirty = True
        self._text_cache: Optional[str] = None
        self.reset(text)

    def reset(self, text: str) -> None:
        self.original = text
        self.additions.clear()
        self.root = PieceNode(0, 0, 0, len(text)) if text else None
        self._dirty = True
        self._text_cache = None

    def _invalidate(self) -> None:
        self._dirty = True
        self._text_cache = None

    def _node_size(self, node: Optional[PieceNode]) -> int:
        return node.size if node else 0

    def _update(self, node: Optional[PieceNode]) -> Optional[PieceNode]:
        if node:
            node.size = node.length + self._node_size(node.left) + self._node_size(node.right)
        return node

    def merge(self, left: Optional[PieceNode], right: Optional[PieceNode]) -> Optional[PieceNode]:
        if not left:
            return right
        if not right:
            return left
        if left.priority < right.priority:
            left.right = self.merge(left.right, right)
            return self._update(left)
        right.left = self.merge(left, right.left)
        return self._update(right)

    def split(self, node: Optional[PieceNode], index: int) -> tuple[Optional[PieceNode], Optional[PieceNode]]:
        if not node:
            return None, None
        left_size = self._node_size(node.left)
        piece_end = left_size + node.length

        if index < left_size:
            left, remainder = self.split(node.left, index)
            node.left = remainder
            return left, self._update(node)
        if index > piece_end:
            remainder, right = self.split(node.right, index - piece_end)
            node.right = remainder
            return self._update(node), right
        if index == left_size:
            left = node.left
            node.left = None
            return left, self._update(node)
        if index == piece_end:
            right = node.right
            node.right = None
            return self._update(node), right

        cut = index - left_size
        left_piece = PieceNode(node.source, node.chunk, node.start, cut)
        right_piece = PieceNode(node.source, node.chunk, node.start + cut, node.length - cut)
        return (
            self.merge(node.left, left_piece),
            self.merge(right_piece, node.right),
        )

    def replace(self, start: int, end: int, text: str) -> None:
        length = self._node_size(self.root)
        start = max(0, min(start, length))
        end = max(start, min(end, length))

        before_and_cut, after = self.split(self.root, end)
        before, _removed = self.split(before_and_cut, start)

        insertion = None
        if text:
            self.additions.append(text)
            chunk = len(self.additions) - 1
            insertion = PieceNode(1, chunk, 0, len(text))

        self.root = self.merge(self.merge(before, insertion), after)
        self._invalidate()

    def slice(self, start: int, end: int) -> str:
        length = self._node_size(self.root)
        start = max(0, min(start, length))
        end = max(start, min(end, length))
        output: list[str] = []

        def visit(node: Optional[PieceNode], offset: int) -> None:
            if not node:
                return
            left_size = self._node_size(node.left)
            piece_start = offset + left_size
            piece_end = piece_start + node.length

            if start < piece_start:
                visit(node.left, offset)
            if end > piece_start and start < piece_end:
                local_start = max(0, start - piece_start)
                local_end = min(node.length, end - piece_start)
                source = self.original if node.source == 0 else self.additions[node.chunk]
                if node.start + local_end <= len(source) and node.start + local_start <= len(source):
                    output.append(source[node.start + local_start:node.start + local_end])
            if end > piece_end:
                visit(node.right, piece_end)

        visit(self.root, 0)
        return "".join(output)

    def to_string(self) -> str:
        if self._dirty or self._text_cache is None:
            output: list[str] = []
            stack: list[PieceNode] = []
            node = self.root
            while stack or node:
                while node:
                    stack.append(node)
                    node = node.left
                node = stack.pop()
                source = self.original if node.source == 0 else self.additions[node.chunk]
                if node.start + node.length <= len(source):
                    output.append(source[node.start:node.start + node.length])
                node = node.right
            self._text_cache = "".join(output)
            self._dirty = False
        return self._text_cache

    def __len__(self) -> int:
        return self._node_size(self.root)
