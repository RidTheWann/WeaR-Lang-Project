import math
SOLAR_MASS = 4 * math.pi * math.pi
DAYS = 365.24
class Body:
    __slots__ = ("x", "y", "z", "vx", "vy", "vz", "mass")
    def __init__(self, x, y, z, vx, vy, vz, m):
        self.x, self.y, self.z = x, y, z
        self.vx, self.vy, self.vz, self.mass = vx * DAYS, vy * DAYS, vz * DAYS, m * SOLAR_MASS
def energy(s):
    e = 0.0
    for i, b in enumerate(s):
        e += 0.5 * b.mass * (b.vx * b.vx + b.vy * b.vy + b.vz * b.vz)
        for c in s[i + 1:]:
            dx, dy, dz = b.x - c.x, b.y - c.y, b.z - c.z
            e -= b.mass * c.mass / math.sqrt(dx * dx + dy * dy + dz * dz)
    return e
def advance(s, dt):
    n = len(s)
    for i in range(n):
        a = s[i]
        for j in range(i + 1, n):
            b = s[j]
            dx, dy, dz = a.x - b.x, a.y - b.y, a.z - b.z
            d2 = dx * dx + dy * dy + dz * dz
            mag = dt / (d2 * math.sqrt(d2))
            mi, mj = a.mass * mag, b.mass * mag
            a.vx -= dx * mj; a.vy -= dy * mj; a.vz -= dz * mj
            b.vx += dx * mi; b.vy += dy * mi; b.vz += dz * mi
    for b in s:
        b.x += dt * b.vx; b.y += dt * b.vy; b.z += dt * b.vz
s = [Body(0, 0, 0, 0, 0, 0, 1),
     Body(4.84143144246472090, -1.16032004402742839, -0.103622044471123109, 0.00166007664274403694, 0.00769901118419740425, -0.0000690460016972063023, 0.000954791938424326609),
     Body(8.34336671824457987, 4.12479856412430479, -0.403523417114151186, -0.00276742510726411831, 0.00499852801234917238, 0.0000230417297573763929, 0.000285885980666130812),
     Body(12.8943695621391310, -15.1111514016986312, -0.223307578892655734, 0.00296460137564761618, 0.00237847173959480950, -0.0000296589568540237556, 0.0000436624404335156298),
     Body(15.3796971148509165, -25.9193146099879641, 0.179258772950371181, 0.00268067772490389322, 0.00162824170038242295, -0.0000951592254519715870, 0.0000515138902046611451)]
s[0].vx = -sum(b.vx * b.mass for b in s) / SOLAR_MASS
s[0].vy = -sum(b.vy * b.mass for b in s) / SOLAR_MASS
s[0].vz = -sum(b.vz * b.mass for b in s) / SOLAR_MASS
print(f"{energy(s):.9f}")
for _ in range(5_000_000): advance(s, 0.01)
print(f"{energy(s):.9f}")
