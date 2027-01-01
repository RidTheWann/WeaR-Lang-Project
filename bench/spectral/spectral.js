const a = (i, j) => 1 / ((i + j) * (i + j + 1) / 2 + i + 1);
function mulAv(v, o) { for (let i = 0; i < v.length; i++) { let s = 0; for (let j = 0; j < v.length; j++) s += a(i, j) * v[j]; o[i] = s; } }
function mulAtv(v, o) { for (let i = 0; i < v.length; i++) { let s = 0; for (let j = 0; j < v.length; j++) s += a(j, i) * v[j]; o[i] = s; } }
const N = 2000, u = new Array(N).fill(1.0), v = new Array(N).fill(0.0), t = new Array(N).fill(0.0);
for (let i = 0; i < 10; i++) { mulAv(u, t); mulAtv(t, v); mulAv(v, t); mulAtv(t, u); }
let vbv = 0, vv = 0;
for (let i = 0; i < N; i++) { vbv += u[i] * v[i]; vv += v[i] * v[i]; }
console.log(Math.sqrt(vbv / vv).toFixed(9));
