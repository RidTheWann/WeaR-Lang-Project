import math
def a(i, j): return 1.0 / ((i + j) * (i + j + 1) // 2 + i + 1)
def mul_av(v, out):
    for i in range(len(v)):
        s = 0.0
        for j in range(len(v)): s += a(i, j) * v[j]
        out[i] = s
def mul_atv(v, out):
    for i in range(len(v)):
        s = 0.0
        for j in range(len(v)): s += a(j, i) * v[j]
        out[i] = s
N = 2000
u, v, t = [1.0] * N, [0.0] * N, [0.0] * N
for _ in range(10): mul_av(u, t); mul_atv(t, v); mul_av(v, t); mul_atv(t, u)
print(f"{math.sqrt(sum(x * y for x, y in zip(u, v)) / sum(x * x for x in v)):.9f}")
