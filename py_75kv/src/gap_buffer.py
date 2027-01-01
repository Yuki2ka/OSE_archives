class GapBuffer:
    def __init__(self, initial: str = ""):
        self.text = initial
        self.gap_start = len(initial)
        self.gap_end = len(initial)

    @property
    def length(self) -> int:
        return len(self.text) - (self.gap_end - self.gap_start)

    def _expand_gap(self, new_gap: int) -> None:
        if self.gap_end - self.gap_start >= new_gap:
            return
        self.text = (
            self.text[: self.gap_start]
            + "\0" * new_gap
            + self.text[self.gap_end :]
        )
        self.gap_end = self.gap_start + new_gap

    def move_gap(self, pos: int) -> None:
        if pos < 0:
            pos = 0
        if pos > self.length:
            pos = self.length
        if pos == self.gap_start:
            return
        old_gap_size = self.gap_end - self.gap_start
        text = self.text
        gap_start = self.gap_start
        gap_end = self.gap_end
        if pos < gap_start:
            self.text = "".join((
                text[:pos],
                text[gap_start:gap_end],
                text[pos:gap_start],
                text[gap_end:],
            ))
        else:
            delta = pos - gap_start
            self.text = "".join((
                text[:gap_start],
                text[gap_end:gap_end + delta],
                text[gap_start:gap_end],
                text[gap_end + delta:],
            ))
        self.gap_start = pos
        self.gap_end = pos + old_gap_size

    def splice(self, pos: int, delete_count: int, insert: str) -> None:
        length = self.length
        pos = max(0, min(pos, length))
        delete_count = max(0, min(delete_count, length - pos))
        if delete_count == 0 and not insert:
            return
        gap_start = self.gap_start
        gap_end = self.gap_end
        old_gap_size = gap_end - gap_start
        insert_len = len(insert) if insert else 0
        if pos == gap_start:
            if delete_count:
                self.gap_end += delete_count
            if insert:
                if insert_len > old_gap_size:
                    new_gap = max(1024, insert_len)
                    self.text = "".join((
                        self.text[:gap_start],
                        insert,
                        "\0" * (new_gap - insert_len),
                        self.text[gap_start:],
                    ))
                    self.gap_start = gap_start + insert_len
                    self.gap_end = gap_start + new_gap
                else:
                    self.text = "".join((
                        self.text[:gap_start],
                        insert,
                        self.text[gap_start:],
                    ))
                    self.gap_start = gap_start + insert_len
                    self.gap_end = gap_end + insert_len
        else:
            text = self.text
            if pos < gap_start:
                if insert:
                    if insert_len > old_gap_size:
                        new_gap = max(1024, insert_len)
                        self.text = "".join((
                            text[:pos],
                            insert,
                            "\0" * (new_gap - insert_len),
                            text[pos:gap_start],
                            text[gap_end:],
                        ))
                        self.gap_start = pos + insert_len
                        self.gap_end = pos + new_gap
                    else:
                        self.text = "".join((
                            text[:pos],
                            insert,
                            text[gap_start:gap_end],
                            text[pos:gap_start],
                            text[gap_end:],
                        ))
                        self.gap_start = pos + insert_len
                        self.gap_end = pos + old_gap_size
                else:
                    self.text = "".join((
                        text[:pos],
                        text[gap_start:gap_end],
                        text[pos:gap_start],
                        text[gap_end:],
                    ))
                    self.gap_start = pos
                    self.gap_end = pos + old_gap_size
            else:
                delta = pos - gap_start
                if insert:
                    if insert_len > old_gap_size:
                        new_gap = max(1024, insert_len)
                        self.text = "".join((
                            text[:gap_start],
                            text[gap_end:gap_end + delta],
                            insert,
                            "\0" * (new_gap - insert_len),
                            text[gap_start:gap_end],
                            text[gap_end + delta:],
                        ))
                        self.gap_start = pos + insert_len
                        self.gap_end = pos + new_gap
                    else:
                        self.text = "".join((
                            text[:gap_start],
                            text[gap_end:gap_end + delta],
                            insert,
                            text[gap_start:gap_end],
                            text[gap_end + delta:],
                        ))
                        self.gap_start = pos + insert_len
                        self.gap_end = pos + old_gap_size
                else:
                    self.text = "".join((
                        text[:gap_start],
                        text[gap_end:gap_end + delta],
                        text[gap_start:gap_end],
                        text[gap_end + delta:],
                    ))
                    self.gap_start = pos
                    self.gap_end = pos + old_gap_size
            if delete_count:
                self.gap_end += delete_count
        if self.gap_end - self.gap_start > 8192:
            self.text = self.text[: self.gap_start] + self.text[self.gap_end :]
            self.gap_end = self.gap_start

    def set(self, text: str) -> None:
        self.text = text
        self.gap_start = len(text)
        self.gap_end = len(text)

    def __str__(self) -> str:
        return self.text[: self.gap_start] + self.text[self.gap_end :]

    def __len__(self) -> int:
        return self.length
