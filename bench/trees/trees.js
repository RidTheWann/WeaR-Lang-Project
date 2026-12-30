class Node { constructor(l, r) { this.left = l; this.right = r; } }
const build = (d) => (d === 0 ? new Node(null, null) : new Node(build(d - 1), build(d - 1)));
const check = (n) => (n.left && n.right ? 1 + check(n.left) + check(n.right) : 1);
const MAX = 18;
console.log(`stretch tree of depth ${MAX + 1}\t check: ${check(build(MAX + 1))}`);
const live = build(MAX);
for (let d = 4; d <= MAX; d += 4) { const it = 2 ** (MAX - d + 4); let t = 0; for (let i = 0; i < it; i++) t += check(build(d)); console.log(`${it}\t trees of depth ${d}\t check: ${t}`); }
console.log(`long lived tree of depth ${MAX}\t check: ${check(live)}`);
