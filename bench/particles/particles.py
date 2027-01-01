class Particle:
    __slots__ = ("x", "y", "vx", "vy", "life")
    def __init__(self, x, y, vx, vy, life): self.x, self.y, self.vx, self.vy, self.life = x, y, vx, vy, life
    def step(self, dt):
        self.vy += 9.8 * dt
        self.x += self.vx * dt
        self.y += self.vy * dt
        if self.y > 100:
            self.y = 200 - self.y
            self.vy *= -0.9
        self.life -= 1
ps = [Particle(float(i % 100), float(i % 37), float(i % 7 - 3), 0.0, i) for i in range(100_000)]
for _ in range(1000):
    for i in range(len(ps)): ps[i].step(0.016)
print(f"{sum(p.x for p in ps):.4f} {sum(p.y for p in ps):.4f} {sum(p.life > 0 for p in ps)}")
