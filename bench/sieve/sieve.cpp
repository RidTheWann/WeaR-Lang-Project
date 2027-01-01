#include <cstdint>
#include <cstdio>
#include <vector>
static int64_t count_primes(int64_t n) {
    std::vector<char> composite(n + 1);
    int64_t count = 0;
    for (int64_t i = 2; i <= n; i++)
        if (!composite[i]) { count++; for (int64_t j = i * i; j <= n; j += i) composite[j] = 1; }
    return count;
}
int main() { int64_t t = 0; for (int r = 0; r < 5; r++) t += count_primes(20000000); printf("%ld\n", (long)t); }
