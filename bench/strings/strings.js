const caesar = (s, k) => { let o = ""; for (const ch of s) { const c = ch.codePointAt(0); o += c >= 97 && c <= 122 ? String.fromCharCode((c - 97 + k) % 26 + 97) : ch; } return o; };
let s = new Array(20000).fill("the quick brown fox jumps over the lazy dog").join(" ");
for (let k = 1; k < 26; k++) s = caesar(s, k);
const parts = s.split(" "); let longest = 0; for (const p of parts) longest = Math.max(longest, p.length);
console.log(s.length, parts.length, longest, s.slice(0, 43));
