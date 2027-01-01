#include <cmath>
#include <cstdint>
#include <cstdio>
#include <vector>
using V = std::vector<double>;
static inline double a(int64_t i, int64_t j) { return 1.0 / double((i + j) * (i + j + 1) / 2 + i + 1); }
static void mul_av(const V& v, V& o) { for (size_t i = 0; i < v.size(); i++) { double s = 0; for (size_t j = 0; j < v.size(); j++) s += a(i, j) * v[j]; o[i] = s; } }
static void mul_atv(const V& v, V& o) { for (size_t i = 0; i < v.size(); i++) { double s = 0; for (size_t j = 0; j < v.size(); j++) s += a(j, i) * v[j]; o[i] = s; } }
int main() {
    const int N = 2000;
    V u(N, 1.0), v(N), t(N);
    for (int i = 0; i < 10; i++) { mul_av(u, t); mul_atv(t, v); mul_av(v, t); mul_atv(t, u); }
    double vbv = 0, vv = 0;
    for (int i = 0; i < N; i++) { vbv += u[i] * v[i]; vv += v[i] * v[i]; }
    printf("%.9f\n", std::sqrt(vbv / vv));
}
