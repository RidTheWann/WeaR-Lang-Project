#include <cstdio>
#include <vector>
using M = std::vector<std::vector<double>>;
static M matrix(int n, double seed) { M a(n, std::vector<double>(n)); double t = seed / n / n; for (int i = 0; i < n; i++) for (int j = 0; j < n; j++) a[i][j] = t * (i - j) * (i + j); return a; }
static M mul(const M& a, const M& b) {
    size_t n = a.size(), m = b[0].size(), p = b.size();
    M c(m, std::vector<double>(p)), o(n, std::vector<double>(m));
    for (size_t i = 0; i < p; i++) for (size_t j = 0; j < m; j++) c[j][i] = b[i][j];
    for (size_t i = 0; i < n; i++) for (size_t j = 0; j < m; j++) { double s = 0; for (size_t k = 0; k < p; k++) s += a[i][k] * c[j][k]; o[i][j] = s; }
    return o;
}
int main() { const int N = 1000; M c = mul(matrix(N, 1), matrix(N, 2)); printf("%.6f\n", c[N / 2][N / 2]); }
