const PI: f64 = 3.141592653589793;
const SOLAR_MASS: f64 = 4.0 * PI * PI;
const DAYS: f64 = 365.24;
struct Body { x: f64, y: f64, z: f64, vx: f64, vy: f64, vz: f64, mass: f64 }
fn energy(s: &[Body]) -> f64 {
    let mut e = 0.0;
    for i in 0..s.len() {
        let b = &s[i];
        e += 0.5 * b.mass * (b.vx * b.vx + b.vy * b.vy + b.vz * b.vz);
        for c in &s[i + 1..] {
            let (dx, dy, dz) = (b.x - c.x, b.y - c.y, b.z - c.z);
            e -= b.mass * c.mass / (dx * dx + dy * dy + dz * dz).sqrt();
        }
    }
    e
}
fn advance(s: &mut Vec<Body>, dt: f64) {
    let n = s.len();
    for i in 0..n {
        for j in i + 1..n {
            let (dx, dy, dz) = (s[i].x - s[j].x, s[i].y - s[j].y, s[i].z - s[j].z);
            let d2 = dx * dx + dy * dy + dz * dz;
            let mag = dt / (d2 * d2.sqrt());
            let (mi, mj) = (s[i].mass * mag, s[j].mass * mag);
            s[i].vx -= dx * mj; s[i].vy -= dy * mj; s[i].vz -= dz * mj;
            s[j].vx += dx * mi; s[j].vy += dy * mi; s[j].vz += dz * mi;
        }
    }
    for b in s.iter_mut() { b.x += dt * b.vx; b.y += dt * b.vy; b.z += dt * b.vz; }
}
fn b(x: f64, y: f64, z: f64, vx: f64, vy: f64, vz: f64, m: f64) -> Body {
    Body { x, y, z, vx: vx * DAYS, vy: vy * DAYS, vz: vz * DAYS, mass: m * SOLAR_MASS }
}
fn main() {
    let mut s = vec![
        b(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0),
        b(4.84143144246472090, -1.16032004402742839, -0.103622044471123109, 0.00166007664274403694, 0.00769901118419740425, -0.0000690460016972063023, 0.000954791938424326609),
        b(8.34336671824457987, 4.12479856412430479, -0.403523417114151186, -0.00276742510726411831, 0.00499852801234917238, 0.0000230417297573763929, 0.000285885980666130812),
        b(12.8943695621391310, -15.1111514016986312, -0.223307578892655734, 0.00296460137564761618, 0.00237847173959480950, -0.0000296589568540237556, 0.0000436624404335156298),
        b(15.3796971148509165, -25.9193146099879641, 0.179258772950371181, 0.00268067772490389322, 0.00162824170038242295, -0.0000951592254519715870, 0.0000515138902046611451),
    ];
    let (mut px, mut py, mut pz) = (0.0, 0.0, 0.0);
    for b in &s { px += b.vx * b.mass; py += b.vy * b.mass; pz += b.vz * b.mass; }
    s[0].vx = -px / SOLAR_MASS; s[0].vy = -py / SOLAR_MASS; s[0].vz = -pz / SOLAR_MASS;
    println!("{:.9}", energy(&s));
    for _ in 0..5_000_000 { advance(&mut s, 0.01); }
    println!("{:.9}", energy(&s));
}
