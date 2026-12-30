const matrix = (n, seed) => { const t = seed / n / n; return Array.from({ length: n }, (_, i) => Array.from({ length: n }, (_, j) => t * (i - j) * (i + j))); };
function mul(a, b) {
  const n = a.length, m = b[0].length, p = b.length, c = Array.from({ length: m }, (_, j) => Array.from({ length: p }, (_, i) => b[i][j])), o = [];
  for (let i = 0; i < n; i++) { const row = new Array(m).fill(0.0), ai = a[i]; for (let j = 0; j < m; j++) { const cj = c[j]; let s = 0; for (let k = 0; k < p; k++) s += ai[k] * cj[k]; row[j] = s; } o.push(row); }
  return o;
}
const N = 1000; console.log(mul(matrix(N, 1), matrix(N, 2))[N / 2][N / 2].toFixed(6));
