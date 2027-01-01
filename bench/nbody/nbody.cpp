#include <cmath>
#include <cstdio>
#include <vector>
const double PI = 3.141592653589793, SOLAR_MASS = 4 * PI * PI, DAYS = 365.24;
struct Body { double x, y, z, vx, vy, vz, mass; };
static double energy(const std::vector<Body>& s) {
    double e = 0;
    for (size_t i = 0; i < s.size(); i++) {
        const Body& b = s[i];
        e += 0.5 * b.mass * (b.vx * b.vx + b.vy * b.vy + b.vz * b.vz);
        for (size_t j = i + 1; j < s.size(); j++) {
            const Body& c = s[j];
            double dx = b.x - c.x, dy = b.y - c.y, dz = b.z - c.z;
            e -= b.mass * c.mass / std::sqrt(dx * dx + dy * dy + dz * dz);
        }
    }
    return e;
}
static void advance(std::vector<Body>& s, double dt) {
    size_t n = s.size();
    for (size_t i = 0; i < n; i++)
        for (size_t j = i + 1; j < n; j++) {
            double dx = s[i].x - s[j].x, dy = s[i].y - s[j].y, dz = s[i].z - s[j].z;
            double d2 = dx * dx + dy * dy + dz * dz, mag = dt / (d2 * std::sqrt(d2));
            double mi = s[i].mass * mag, mj = s[j].mass * mag;
            s[i].vx -= dx * mj; s[i].vy -= dy * mj; s[i].vz -= dz * mj;
            s[j].vx += dx * mi; s[j].vy += dy * mi; s[j].vz += dz * mi;
        }
    for (auto& b : s) { b.x += dt * b.vx; b.y += dt * b.vy; b.z += dt * b.vz; }
}
int main() {
    std::vector<Body> s = {
        {0, 0, 0, 0, 0, 0, SOLAR_MASS},
        {4.84143144246472090, -1.16032004402742839, -0.103622044471123109, 0.00166007664274403694 * DAYS, 0.00769901118419740425 * DAYS, -0.0000690460016972063023 * DAYS, 0.000954791938424326609 * SOLAR_MASS},
        {8.34336671824457987, 4.12479856412430479, -0.403523417114151186, -0.00276742510726411831 * DAYS, 0.00499852801234917238 * DAYS, 0.0000230417297573763929 * DAYS, 0.000285885980666130812 * SOLAR_MASS},
        {12.8943695621391310, -15.1111514016986312, -0.223307578892655734, 0.00296460137564761618 * DAYS, 0.00237847173959480950 * DAYS, -0.0000296589568540237556 * DAYS, 0.0000436624404335156298 * SOLAR_MASS},
        {15.3796971148509165, -25.9193146099879641, 0.179258772950371181, 0.00268067772490389322 * DAYS, 0.00162824170038242295 * DAYS, -0.0000951592254519715870 * DAYS, 0.0000515138902046611451 * SOLAR_MASS},
    };
    double px = 0, py = 0, pz = 0;
    for (auto& b : s) { px += b.vx * b.mass; py += b.vy * b.mass; pz += b.vz * b.mass; }
    s[0].vx = -px / SOLAR_MASS; s[0].vy = -py / SOLAR_MASS; s[0].vz = -pz / SOLAR_MASS;
    printf("%.9f\n", energy(s));
    for (int i = 0; i < 5000000; i++) advance(s, 0.01);
    printf("%.9f\n", energy(s));
}
