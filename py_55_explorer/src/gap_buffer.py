class GapBuffer:
    def __init__(self, initial: str = ""):
        self.text = initial

    @property
    def length(self) -> int:
        return len(self.text)

    def move_gap(self, _pos: int) -> None:
        pass

    def splice(self, pos: int, delete_count: int, insert: str) -> None:
        length = len(self.text)
        pos = max(0, min(pos, length))
        delete_count = max(0, min(delete_count, length - pos))
        if delete_count == 0 and not insert:
            return
        self.text = self.text[:pos] + insert + self.text[pos + delete_count:]

    def set(self, text: str) -> None:
        self.text = text

    def __str__(self) -> str:
        return self.text
