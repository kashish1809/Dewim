"""Hit counts and log messages for breakpoints in GDB (see src/debug.ts).

GDB forgets a breakpoint's count each time the breakpoints of a file are set, and
its own log points ignore the condition. So Dewim adds a function to the condition:
$dewim_point(id, first, ...) is true from the `first` time on. Any further numbers
are a message to write instead of stopping, seven bytes in each: Rust has no plain
strings to pass.
"""

import os
import re

import gdb


class DewimPoint(gdb.Function):
    def __init__(self):
        super().__init__("dewim_point")
        self.hits = {}

    def invoke(self, point, first, *message):
        point = int(point)
        self.hits[point] = self.hits.get(point, 0) + 1
        if self.hits[point] < int(first):
            return False
        if not message:
            return True
        numbers = [int(n) for n in message]
        text = b"".join(n.to_bytes((n.bit_length() + 7) // 8, "big") for n in numbers).decode("utf-8", "replace")
        # Every second part is an expression.
        parts = re.split("{(.*?)}", text)
        text = "".join(self.value(part) if i % 2 else part for i, part in enumerate(parts))
        # The program's own output pipe: GDB drops what gdb.write says while the program runs.
        os.write(1, f"{text}\n".encode("utf-8", "replace"))
        return False

    @staticmethod
    def value(expression):
        try:
            return str(gdb.parse_and_eval(expression))
        except gdb.error as e:
            return f"<{e}>"


DewimPoint()
