#include <cstdint>
#include <cstdio>
#include <string>
#include <unordered_map>
#include <vector>
int main() {
    std::vector<std::string> words; int64_t x = 42;
    for (int i = 0; i < 1000000; i++) { x = (x * 1103515245 + 12345) % 2147483648LL; words.push_back("w" + std::to_string(x % 50000)); }
    std::string best; int64_t top = 0;
    for (int r = 0; r < 10; r++) {
        std::unordered_map<std::string, int64_t> counts;
        for (auto& w : words) counts[w]++;
        for (auto& [k, v] : counts) if (v > top || (v == top && k < best)) { best = k; top = v; }
    }
    printf("%s %ld\n", best.c_str(), (long)top);
}
