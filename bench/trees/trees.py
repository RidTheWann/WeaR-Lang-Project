class Node:
    __slots__ = ("left", "right")
    def __init__(self, l, r): self.left, self.right = l, r
def build(d): return Node(None, None) if d == 0 else Node(build(d - 1), build(d - 1))
def check(n): return 1 if n.left is None else 1 + check(n.left) + check(n.right)
MAX = 18
print(f"stretch tree of depth {MAX + 1}\t check: {check(build(MAX + 1))}")
live = build(MAX)
for d in range(4, MAX + 1, 4):
    it = 1 << (MAX - d + 4)
    print(f"{it}\t trees of depth {d}\t check: {sum(check(build(d)) for _ in range(it))}")
print(f"long lived tree of depth {MAX}\t check: {check(live)}")
