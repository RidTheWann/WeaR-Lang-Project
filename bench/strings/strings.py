def caesar(s, k):
    out = ""
    for ch in s:
        c = ord(ch)
        if 97 <= c <= 122: out += chr((c - 97 + k) % 26 + 97)
        else: out += ch
    return out
s = " ".join(["the quick brown fox jumps over the lazy dog"] * 20000)
for k in range(1, 26): s = caesar(s, k)
parts = s.split(" ")
longest = 0
for p in parts: longest = max(longest, len(p))
print(len(s), len(parts), longest, s[:43])
