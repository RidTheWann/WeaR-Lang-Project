#include <cstdint>
#include <cstdio>
#include <vector>
struct Particle { double x, y, vx, vy; int64_t life;
    void step(double dt) { vy += 9.8 * dt; x += vx * dt; y += vy * dt; if (y > 100) { y = 200 - y; vy *= -0.9; } life -= 1; } };
int main() {
    std::vector<Particle> ps; for (int64_t i = 0; i < 100000; i++) ps.push_back({double(i % 100), double(i % 37), double(i % 7 - 3), 0, i});
    for (int f = 0; f < 1000; f++) for (size_t i = 0; i < ps.size(); i++) ps[i].step(0.016);
    double sx = 0, sy = 0; int64_t alive = 0; for (auto& p : ps) { sx += p.x; sy += p.y; alive += p.life > 0; }
    printf("%.4f %.4f %ld\n", sx, sy, (long)alive);
}
