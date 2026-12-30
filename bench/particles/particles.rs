struct Particle { x: f64, y: f64, vx: f64, vy: f64, life: i64 }
impl Particle { fn step(&mut self, dt: f64) { self.vy += 9.8 * dt; self.x += self.vx * dt; self.y += self.vy * dt; if self.y > 100.0 { self.y = 200.0 - self.y; self.vy *= -0.9; } self.life -= 1; } }
fn main() {
    let mut ps: Vec<Particle> = (0..100_000i64).map(|i| Particle { x: (i % 100) as f64, y: (i % 37) as f64, vx: (i % 7 - 3) as f64, vy: 0.0, life: i }).collect();
    for _ in 0..1000 { for i in 0..ps.len() { ps[i].step(0.016); } }
    let (mut sx, mut sy, mut alive) = (0.0, 0.0, 0); for p in &ps { sx += p.x; sy += p.y; if p.life > 0 { alive += 1; } }
    println!("{sx:.4} {sy:.4} {alive}");
}
