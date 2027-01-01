class Particle { constructor(x, y, vx, vy, life) { this.x = x; this.y = y; this.vx = vx; this.vy = vy; this.life = life; }
  step(dt) { this.vy += 9.8 * dt; this.x += this.vx * dt; this.y += this.vy * dt; if (this.y > 100) { this.y = 200 - this.y; this.vy *= -0.9; } this.life -= 1; } }
const ps = []; for (let i = 0; i < 100000; i++) ps.push(new Particle(i % 100, i % 37, i % 7 - 3, 0, i));
for (let f = 0; f < 1000; f++) for (let i = 0; i < ps.length; i++) ps[i].step(0.016);
let sx = 0, sy = 0, alive = 0; for (const p of ps) { sx += p.x; sy += p.y; if (p.life > 0) alive++; }
console.log(`${sx.toFixed(4)} ${sy.toFixed(4)} ${alive}`);
