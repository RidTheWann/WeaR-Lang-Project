def matrix(n, seed):
    t = seed / n / n
    return [[t * (i - j) * (i + j) for j in range(n)] for i in range(n)]
def mul(a, b):
    n, m, p = len(a), len(b[0]), len(b)
    c = [[b[i][j] for i in range(p)] for j in range(m)]
    out = []
    for i in range(n):
        row, ai = [0.0] * m, a[i]
        for j in range(m):
            cj, s = c[j], 0.0
            for k in range(p): s += ai[k] * cj[k]
            row[j] = s
        out.append(row)
    return out
N = 1000
print(f"{mul(matrix(N, 1), matrix(N, 2))[N // 2][N // 2]:.6f}")
