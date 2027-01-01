class PositionShiftIndex:
    def __init__(self):
        self.size = 0
        self.tree: list[int] = [0] * 2

    def reset(self, size: int) -> None:
        self.size = size
        self.tree = [0] * (size + 2)

    def add_suffix(self, index: int, delta: int) -> None:
        if delta == 0 or index >= self.size or not self.tree or index < 0:
            return
        cursor = index + 1
        while cursor < len(self.tree):
            self.tree[cursor] += delta
            cursor += cursor & -cursor

    def at(self, index: int) -> int:
        if not self.tree or index >= self.size or index < 0:
            return 0
        total = 0
        cursor = index + 1
        while cursor > 0 and cursor < len(self.tree):
            total += self.tree[cursor]
            cursor -= cursor & -cursor
        return total
