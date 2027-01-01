function countPrimes(n) {
  const composite = new Uint8Array(n + 1);
  let count = 0;
  for (let i = 2; i <= n; i++) if (!composite[i]) { count++; for (let j = i * i; j <= n; j += i) composite[j] = 1; }
  return count;
}
let t = 0; for (let r = 0; r < 5; r++) t += countPrimes(20000000); console.log(t);
