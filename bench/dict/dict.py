words, x = [], 42
for _ in range(1_000_000):
    x = (x * 1103515245 + 12345) % 2147483648
    words.append("w" + str(x % 50000))
best, top = "", 0
for _ in range(10):
    counts = {}
    for w in words: counts[w] = counts.get(w, 0) + 1
    for k, v in counts.items():
        if v > top or v == top and k < best: best, top = k, v
print(best, top)
