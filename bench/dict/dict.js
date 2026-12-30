const words = []; let x = 42;
for (let i = 0; i < 1000000; i++) { x = Number((BigInt(x) * 1103515245n + 12345n) % 2147483648n); words.push("w" + (x % 50000)); }
let best = "", top = 0;
for (let r = 0; r < 10; r++) {
  const counts = new Map();
  for (const w of words) counts.set(w, (counts.get(w) ?? 0) + 1);
  for (const [k, v] of counts) if (v > top || (v === top && k < best)) { best = k; top = v; }
}
console.log(best, top);
