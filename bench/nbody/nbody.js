const PI = Math.PI, SOLAR_MASS = 4 * PI * PI, DAYS = 365.24;
class Body { constructor(x, y, z, vx, vy, vz, m) { this.x = x; this.y = y; this.z = z; this.vx = vx * DAYS; this.vy = vy * DAYS; this.vz = vz * DAYS; this.mass = m * SOLAR_MASS; } }
function energy(s) {
  let e = 0;
  for (let i = 0; i < s.length; i++) {
    const b = s[i];
    e += 0.5 * b.mass * (b.vx * b.vx + b.vy * b.vy + b.vz * b.vz);
    for (let j = i + 1; j < s.length; j++) { const c = s[j], dx = b.x - c.x, dy = b.y - c.y, dz = b.z - c.z; e -= b.mass * c.mass / Math.sqrt(dx * dx + dy * dy + dz * dz); }
  }
  return e;
}
function advance(s, dt) {
  const n = s.length;
  for (let i = 0; i < n; i++) {
    const a = s[i];
    for (let j = i + 1; j < n; j++) {
      const b = s[j], dx = a.x - b.x, dy = a.y - b.y, dz = a.z - b.z, d2 = dx * dx + dy * dy + dz * dz, mag = dt / (d2 * Math.sqrt(d2)), mi = a.mass * mag, mj = b.mass * mag;
      a.vx -= dx * mj; a.vy -= dy * mj; a.vz -= dz * mj; b.vx += dx * mi; b.vy += dy * mi; b.vz += dz * mi;
    }
  }
  for (const b of s) { b.x += dt * b.vx; b.y += dt * b.vy; b.z += dt * b.vz; }
}
const s = [new Body(0, 0, 0, 0, 0, 0, 1),
  new Body(4.84143144246472090, -1.16032004402742839, -0.103622044471123109, 0.00166007664274403694, 0.00769901118419740425, -0.0000690460016972063023, 0.000954791938424326609),
  new Body(8.34336671824457987, 4.12479856412430479, -0.403523417114151186, -0.00276742510726411831, 0.00499852801234917238, 0.0000230417297573763929, 0.000285885980666130812),
  new Body(12.8943695621391310, -15.1111514016986312, -0.223307578892655734, 0.00296460137564761618, 0.00237847173959480950, -0.0000296589568540237556, 0.0000436624404335156298),
  new Body(15.3796971148509165, -25.9193146099879641, 0.179258772950371181, 0.00268067772490389322, 0.00162824170038242295, -0.0000951592254519715870, 0.0000515138902046611451)];
let px = 0, py = 0, pz = 0;
for (const b of s) { px += b.vx * b.mass; py += b.vy * b.mass; pz += b.vz * b.mass; }
s[0].vx = -px / SOLAR_MASS; s[0].vy = -py / SOLAR_MASS; s[0].vz = -pz / SOLAR_MASS;
console.log(energy(s).toFixed(9));
for (let i = 0; i < 5000000; i++) advance(s, 0.01);
console.log(energy(s).toFixed(9));
